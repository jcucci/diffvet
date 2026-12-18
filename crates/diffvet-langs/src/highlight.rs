//! Tree-sitter syntax-highlighting span extraction and per-line projection.
//!
//! Executes a language pack's precompiled `highlights.scm` query against an already-parsed
//! syntax tree, resolves overlapping or nested captures deterministically into flat
//! non-overlapping spans, and slices multi-line captures cleanly onto 1-based source lines.

use std::collections::HashMap;

use tree_sitter::{Node, Point, Query, QueryCursor, StreamingIterator};

use crate::embedded::EmbeddedTree;
use crate::queries::HighlightKind;

/// Non-overlapping syntax highlight span over UTF-8 byte offsets of the full source buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HighlightSpan {
    /// Inclusive UTF-8 start byte offset in the source buffer.
    pub start_byte: usize,
    /// Exclusive UTF-8 end byte offset in the source buffer.
    pub end_byte: usize,
    /// Resolved highlight category.
    pub kind: HighlightKind,
}

impl HighlightSpan {
    /// Slices the highlighted substring from `source`.
    #[must_use]
    pub fn slice<'a>(&self, source: &'a str) -> Option<&'a str> {
        source.get(self.start_byte..self.end_byte)
    }
}

/// Non-overlapping syntax highlight span with 0-based UTF-8 byte offsets relative to a single line
/// (excluding any trailing `\r` or `\n`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LineHighlightSpan {
    /// Inclusive 0-based UTF-8 start byte offset within the line.
    pub start_byte: usize,
    /// Exclusive 0-based UTF-8 end byte offset within the line.
    pub end_byte: usize,
    /// Resolved highlight category.
    pub kind: HighlightKind,
}

#[derive(Debug, Clone, Copy)]
struct RawCapture {
    start_byte: usize,
    end_byte: usize,
    kind: HighlightKind,
    pattern_index: usize,
    layer: u8,
}

/// Runs `highlights_query` over the full tree rooted at `root`, merges optional lightweight host
/// highlight spans and embedded sub-language captures, and returns flat, sorted, non-overlapping
/// [`HighlightSpan`]s.
#[must_use]
pub(crate) fn extract_highlight_spans(
    source: &str,
    root: Node<'_>,
    highlights_query: Option<&Query>,
    host_highlights: &[HighlightSpan],
    embedded: &[EmbeddedTree<'_>],
) -> Vec<HighlightSpan> {
    let mut raw = Vec::new();
    let mut cursor = QueryCursor::new();
    let mut capture_cache: HashMap<usize, Vec<Option<HighlightKind>>> = HashMap::new();
    if let Some(query) = highlights_query {
        let kinds = cached_capture_kinds(&mut capture_cache, query);
        collect_raw_captures_with_cursor(
            source,
            root,
            query,
            kinds,
            &mut cursor,
            None,
            0,
            &mut raw,
        );
    }
    push_host_highlight_spans(host_highlights, source.len(), None, &mut raw);
    collect_embedded_raw_captures(
        source,
        embedded,
        None,
        2,
        &mut cursor,
        &mut capture_cache,
        &mut raw,
    );
    flatten_captures(raw)
}

/// Runs `highlights_query` (plus optional lightweight host spans and embedded sub-language
/// highlights) over the inclusive 1-based line ranges in `ranges` and returns per-line
/// [`LineHighlightSpan`] lists keyed by 1-based line number.
///
/// Uses `QueryCursor::set_point_range` for each merged line range so highlighting a small hunk
/// inside a 10,000+ line file only inspects matching AST subtrees.
#[must_use]
pub(crate) fn extract_highlight_line_ranges(
    source: &str,
    root: Node<'_>,
    highlights_query: Option<&Query>,
    host_highlights: &[HighlightSpan],
    embedded: &[EmbeddedTree<'_>],
    ranges: &[(u32, u32)],
) -> HashMap<u32, Vec<LineHighlightSpan>> {
    if source.is_empty() || ranges.is_empty() {
        return HashMap::new();
    }

    let line_bounds = compute_line_byte_bounds(source);
    let total_lines = u32::try_from(line_bounds.len()).unwrap_or(u32::MAX);
    if total_lines == 0 {
        return HashMap::new();
    }

    let merged_ranges = merge_line_ranges(ranges, total_lines);
    if merged_ranges.is_empty() {
        return HashMap::new();
    }

    let mut cursor = QueryCursor::new();
    let mut capture_cache: HashMap<usize, Vec<Option<HighlightKind>>> = HashMap::new();
    let mut per_line: HashMap<u32, Vec<LineHighlightSpan>> = HashMap::new();

    for (start_line, end_line) in merged_ranges {
        let start_row = usize::try_from(start_line.saturating_sub(1)).unwrap_or(0);
        let end_row = usize::try_from(end_line).unwrap_or(usize::MAX);
        let point_range = Point::new(start_row, 0)..Point::new(end_row, 0);

        let mut raw = Vec::new();
        if let Some(query) = highlights_query {
            let kinds = cached_capture_kinds(&mut capture_cache, query);
            collect_raw_captures_with_cursor(
                source,
                root,
                query,
                kinds,
                &mut cursor,
                Some(point_range),
                0,
                &mut raw,
            );
        }

        let start_byte_bound = line_bounds
            .get(start_row)
            .map_or(0, |&(line_start, _)| line_start);
        let end_line_idx = usize::try_from(end_line.saturating_sub(1))
            .unwrap_or(line_bounds.len().saturating_sub(1))
            .min(line_bounds.len().saturating_sub(1));
        let end_byte_bound = line_bounds
            .get(end_line_idx)
            .map_or(source.len(), |&(_, line_end)| line_end);
        push_host_highlight_spans(
            host_highlights,
            source.len(),
            Some((start_byte_bound, end_byte_bound)),
            &mut raw,
        );
        collect_embedded_raw_captures(
            source,
            embedded,
            Some((start_line, end_line)),
            2,
            &mut cursor,
            &mut capture_cache,
            &mut raw,
        );

        let flat = flatten_captures(raw);
        project_spans_onto_lines(&flat, &line_bounds, start_line, end_line, &mut per_line);
    }

    per_line
}

fn cached_capture_kinds<'cache>(
    cache: &'cache mut HashMap<usize, Vec<Option<HighlightKind>>>,
    query: &Query,
) -> &'cache [Option<HighlightKind>] {
    let key = std::ptr::from_ref(query) as usize;
    cache
        .entry(key)
        .or_insert_with(|| {
            query
                .capture_names()
                .iter()
                .map(|name| HighlightKind::from_capture_name(name))
                .collect()
        })
        .as_slice()
}

fn push_host_highlight_spans(
    spans: &[HighlightSpan],
    source_len: usize,
    byte_window: Option<(usize, usize)>,
    out: &mut Vec<RawCapture>,
) {
    for (idx, span) in spans.iter().enumerate() {
        let start_byte = span.start_byte.min(source_len);
        let end_byte = span.end_byte.min(source_len);
        if start_byte >= end_byte {
            continue;
        }
        if let Some((win_start, win_end)) = byte_window {
            if end_byte <= win_start || start_byte >= win_end {
                continue;
            }
        }
        out.push(RawCapture {
            start_byte,
            end_byte,
            kind: span.kind,
            pattern_index: idx,
            layer: 1,
        });
    }
}

fn collect_embedded_raw_captures(
    host_source: &str,
    embedded: &[EmbeddedTree<'_>],
    line_window: Option<(u32, u32)>,
    layer: u8,
    cursor: &mut QueryCursor,
    capture_cache: &mut HashMap<usize, Vec<Option<HighlightKind>>>,
    out: &mut Vec<RawCapture>,
) {
    for sub in embedded {
        let point_range = match line_window {
            Some((start_line, end_line)) => {
                let Some(pr) = sub.source_mode.host_line_range_to_point_range(
                    start_line,
                    end_line,
                    sub.start_line,
                    sub.end_line,
                ) else {
                    continue;
                };
                Some(pr)
            }
            None => None,
        };

        if let Some(query) = sub.highlights_query {
            collect_single_embedded_captures(
                host_source,
                sub,
                query,
                point_range,
                layer,
                cursor,
                capture_cache,
                out,
            );
        }

        if !sub.nested.is_empty() {
            collect_embedded_raw_captures(
                host_source,
                &sub.nested,
                line_window,
                layer.saturating_add(1),
                cursor,
                capture_cache,
                out,
            );
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal single-sub-tree highlight collector reuses shared cursor and capture_kinds cache"
)]
fn collect_single_embedded_captures(
    host_source: &str,
    sub: &EmbeddedTree<'_>,
    query: &Query,
    point_range: Option<std::ops::Range<Point>>,
    layer: u8,
    cursor: &mut QueryCursor,
    capture_cache: &mut HashMap<usize, Vec<Option<HighlightKind>>>,
    out: &mut Vec<RawCapture>,
) {
    let host_len = host_source.len();
    let sub_source = sub.source_mode.parse_source(host_source);
    let kinds = cached_capture_kinds(capture_cache, query);
    let mut sub_raw = Vec::new();
    collect_raw_captures_with_cursor(
        sub_source,
        sub.tree.root_node(),
        query,
        kinds,
        cursor,
        point_range,
        layer,
        &mut sub_raw,
    );
    for mut cap in sub_raw {
        let Some((mapped_start, mapped_end)) =
            sub.source_mode.map_byte_range(cap.start_byte, cap.end_byte)
        else {
            continue;
        };
        let s = mapped_start.min(host_len);
        let e = mapped_end.min(host_len);
        if s < e && host_source.is_char_boundary(s) && host_source.is_char_boundary(e) {
            cap.start_byte = s;
            cap.end_byte = e;
            out.push(cap);
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal query cursor capture collector avoids reallocating QueryCursor or capture_kinds across line ranges"
)]
fn collect_raw_captures_with_cursor(
    source: &str,
    root: Node<'_>,
    highlights_query: &Query,
    capture_kinds: &[Option<HighlightKind>],
    cursor: &mut QueryCursor,
    point_range: Option<std::ops::Range<Point>>,
    layer: u8,
    raw: &mut Vec<RawCapture>,
) {
    // Always reset or set the point range when reusing a shared QueryCursor across trees.
    if let Some(range) = point_range {
        cursor.set_point_range(range);
    } else {
        cursor.set_point_range(Point::new(0, 0)..Point::new(usize::MAX, usize::MAX));
    }

    let source_bytes = source.as_bytes();
    let source_len = source_bytes.len();

    let mut captures = cursor.captures(highlights_query, root, source_bytes);
    while let Some((query_match, capture_idx)) = captures.next() {
        let Some(capture) = query_match.captures.get(*capture_idx) else {
            continue;
        };
        let Some(Some(kind)) = capture_kinds.get(capture.index as usize) else {
            continue;
        };

        let start_byte = capture.node.start_byte().min(source_len);
        let end_byte = capture.node.end_byte().min(source_len);
        if start_byte >= end_byte {
            continue;
        }

        raw.push(RawCapture {
            start_byte,
            end_byte,
            kind: *kind,
            pattern_index: query_match.pattern_index,
            layer,
        });
    }
}

/// Resolves nested and overlapping captures into sorted, non-overlapping [`HighlightSpan`]s.
///
/// Precedence rules:
/// 1. Narrower spans (more specific child AST nodes) override wider ancestor spans.
/// 2. For identical byte spans, a later query pattern overrides an earlier pattern.
/// 3. Adjacent spans with identical [`HighlightKind`] are coalesced.
fn flatten_captures(raw: Vec<RawCapture>) -> Vec<HighlightSpan> {
    if raw.is_empty() {
        return Vec::new();
    }

    // Collect every unique boundary endpoint where active captures start or end.
    let mut boundaries = Vec::with_capacity(raw.len().saturating_mul(2));
    for cap in &raw {
        boundaries.push(cap.start_byte);
        boundaries.push(cap.end_byte);
    }
    boundaries.sort_unstable();
    boundaries.dedup();

    // Sort captures by start_byte so we can maintain an active set in a single left-to-right sweep.
    let mut sorted = raw;
    sorted.sort_by_key(|c| (c.start_byte, c.end_byte, c.pattern_index));

    let mut active: Vec<RawCapture> = Vec::new();
    let mut next_idx = 0usize;
    let mut out: Vec<HighlightSpan> = Vec::new();

    for window in boundaries.windows(2) {
        let seg_start = window[0];
        let seg_end = window[1];
        if seg_start >= seg_end {
            continue;
        }

        while next_idx < sorted.len() && sorted[next_idx].start_byte <= seg_start {
            if sorted[next_idx].end_byte > seg_start {
                active.push(sorted[next_idx]);
            }
            next_idx += 1;
        }
        active.retain(|cap| cap.end_byte > seg_start);

        if let Some(winner) = select_winning_capture(&active) {
            if let Some(prev) = out.last_mut() {
                if prev.kind == winner.kind && prev.end_byte == seg_start {
                    prev.end_byte = seg_end;
                    continue;
                }
            }
            out.push(HighlightSpan {
                start_byte: seg_start,
                end_byte: seg_end,
                kind: winner.kind,
            });
        }
    }

    out
}

fn select_winning_capture(active: &[RawCapture]) -> Option<RawCapture> {
    active.iter().copied().min_by(|a, b| {
        let len_a = a.end_byte.saturating_sub(a.start_byte);
        let len_b = b.end_byte.saturating_sub(b.start_byte);
        // Embedded sub-language captures (higher layer) override host captures; within the same
        // layer, smaller byte span wins and for equal byte span higher pattern_index wins.
        b.layer
            .cmp(&a.layer)
            .then_with(|| len_a.cmp(&len_b))
            .then_with(|| b.pattern_index.cmp(&a.pattern_index))
    })
}

/// Computes `(line_start_byte, content_end_byte)` for every 1-based line in `source`,
/// stripping trailing `\n` and `\r\n` from `content_end_byte`.
fn compute_line_byte_bounds(source: &str) -> Vec<(usize, usize)> {
    let bytes = source.as_bytes();
    let mut bounds = Vec::new();
    let mut line_start = 0usize;

    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            let content_end = if idx > line_start && bytes[idx - 1] == b'\r' {
                idx - 1
            } else {
                idx
            };
            bounds.push((line_start, content_end));
            line_start = idx + 1;
        }
    }

    if line_start < bytes.len() {
        let content_end = if bytes[bytes.len() - 1] == b'\r' {
            bytes.len() - 1
        } else {
            bytes.len()
        };
        bounds.push((line_start, content_end));
    }

    bounds
}

/// Normalizes, clamps, sorts, and coalesces overlapping or adjacent 1-based inclusive line ranges.
fn merge_line_ranges(ranges: &[(u32, u32)], total_lines: u32) -> Vec<(u32, u32)> {
    let mut normalized: Vec<(u32, u32)> = ranges
        .iter()
        .filter_map(|&(start, end)| {
            if total_lines == 0 || end == 0 || start > end || start > total_lines {
                return None;
            }
            let clamped_start = start.max(1);
            let clamped_end = end.min(total_lines);
            Some((clamped_start, clamped_end))
        })
        .collect();

    if normalized.is_empty() {
        return Vec::new();
    }

    normalized.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::with_capacity(normalized.len());
    for (start, end) in normalized {
        if let Some(last) = merged.last_mut() {
            if start <= last.1.saturating_add(1) {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

fn project_spans_onto_lines(
    spans: &[HighlightSpan],
    line_bounds: &[(usize, usize)],
    start_line: u32,
    end_line: u32,
    out: &mut HashMap<u32, Vec<LineHighlightSpan>>,
) {
    if spans.is_empty() {
        return;
    }

    let first_idx = usize::try_from(start_line.saturating_sub(1)).unwrap_or(0);
    let last_idx = usize::try_from(end_line.saturating_sub(1))
        .unwrap_or(line_bounds.len().saturating_sub(1))
        .min(line_bounds.len().saturating_sub(1));

    let mut span_cursor = 0usize;

    for (line_idx, &(line_start, line_end)) in line_bounds
        .iter()
        .enumerate()
        .skip(first_idx)
        .take(last_idx.saturating_sub(first_idx).saturating_add(1))
    {
        if line_start >= line_end {
            continue;
        }
        let line_spans = collect_line_spans(spans, &mut span_cursor, line_start, line_end);
        if !line_spans.is_empty() {
            let line_no = u32::try_from(line_idx.saturating_add(1)).unwrap_or(u32::MAX);
            out.insert(line_no, line_spans);
        }
    }
}

fn collect_line_spans(
    spans: &[HighlightSpan],
    span_cursor: &mut usize,
    line_start: usize,
    line_end: usize,
) -> Vec<LineHighlightSpan> {
    while *span_cursor < spans.len() && spans[*span_cursor].end_byte <= line_start {
        *span_cursor += 1;
    }

    let mut line_spans = Vec::new();
    let mut idx = *span_cursor;
    while idx < spans.len() && spans[idx].start_byte < line_end {
        let span = spans[idx];
        let seg_start = span.start_byte.max(line_start);
        let seg_end = span.end_byte.min(line_end);
        if seg_start < seg_end {
            push_merged_line_span(
                &mut line_spans,
                seg_start - line_start,
                seg_end - line_start,
                span.kind,
            );
        }
        idx += 1;
    }
    line_spans
}

fn push_merged_line_span(
    line_spans: &mut Vec<LineHighlightSpan>,
    start_byte: usize,
    end_byte: usize,
    kind: HighlightKind,
) {
    if let Some(prev) = line_spans.last_mut() {
        if prev.kind == kind && prev.end_byte == start_byte {
            prev.end_byte = end_byte;
            return;
        }
    }
    line_spans.push(LineHighlightSpan {
        start_byte,
        end_byte,
        kind,
    });
}

#[cfg(test)]
mod tests {
    use super::{
        HighlightKind, HighlightSpan, LineHighlightSpan, RawCapture, compute_line_byte_bounds,
        flatten_captures, merge_line_ranges, project_spans_onto_lines,
    };
    use std::collections::HashMap;

    #[test]
    fn resolves_nested_and_identical_captures_deterministically() {
        let raw = vec![
            // Outer string span 0..20
            RawCapture {
                start_byte: 0,
                end_byte: 20,
                kind: HighlightKind::String,
                pattern_index: 0,
                layer: 0,
            },
            // Inner narrower span 8..12 overrides outer string
            RawCapture {
                start_byte: 8,
                end_byte: 12,
                kind: HighlightKind::Function,
                pattern_index: 1,
                layer: 0,
            },
            // Equal span 8..12 with higher pattern_index overrides Function with Type
            RawCapture {
                start_byte: 8,
                end_byte: 12,
                kind: HighlightKind::Type,
                pattern_index: 5,
                layer: 0,
            },
        ];

        let flat = flatten_captures(raw);
        assert_eq!(
            flat,
            vec![
                HighlightSpan {
                    start_byte: 0,
                    end_byte: 8,
                    kind: HighlightKind::String,
                },
                HighlightSpan {
                    start_byte: 8,
                    end_byte: 12,
                    kind: HighlightKind::Type,
                },
                HighlightSpan {
                    start_byte: 12,
                    end_byte: 20,
                    kind: HighlightKind::String,
                },
            ]
        );
    }

    #[test]
    fn splits_multiline_spans_onto_crlf_and_lf_lines() {
        let source = "/* line1\r\nline2\nend */ let x = 1;\n";
        let bounds = compute_line_byte_bounds(source);
        assert_eq!(bounds.len(), 3);

        let comment_end = source.find(" let").unwrap();
        let let_start = comment_end + 1;
        let let_end = let_start + 3;

        let spans = vec![
            HighlightSpan {
                start_byte: 0,
                end_byte: comment_end,
                kind: HighlightKind::Comment,
            },
            HighlightSpan {
                start_byte: let_start,
                end_byte: let_end,
                kind: HighlightKind::Keyword,
            },
        ];

        let mut per_line = HashMap::new();
        project_spans_onto_lines(&spans, &bounds, 1, 3, &mut per_line);

        assert_eq!(
            per_line.get(&1),
            Some(&vec![LineHighlightSpan {
                start_byte: 0,
                end_byte: 8,
                kind: HighlightKind::Comment,
            }])
        );
        assert_eq!(
            per_line.get(&2),
            Some(&vec![LineHighlightSpan {
                start_byte: 0,
                end_byte: 5,
                kind: HighlightKind::Comment,
            }])
        );
        assert_eq!(
            per_line.get(&3),
            Some(&vec![
                LineHighlightSpan {
                    start_byte: 0,
                    end_byte: 6,
                    kind: HighlightKind::Comment,
                },
                LineHighlightSpan {
                    start_byte: 7,
                    end_byte: 10,
                    kind: HighlightKind::Keyword,
                },
            ])
        );
    }

    #[test]
    fn merges_and_clamps_line_ranges() {
        assert_eq!(
            merge_line_ranges(&[(10, 15), (1, 5), (6, 8), (12, 200)], 50),
            vec![(1, 8), (10, 50)]
        );
        assert_eq!(merge_line_ranges(&[(0, 0)], 10), Vec::<(u32, u32)>::new());
        // Out-of-bounds and inverted ranges must be rejected rather than clamped to `total_lines`.
        assert_eq!(
            merge_line_ranges(&[(20, 30), (20, 15), (8, 4)], 10),
            Vec::<(u32, u32)>::new()
        );
    }
}
