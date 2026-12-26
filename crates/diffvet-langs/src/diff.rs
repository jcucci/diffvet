//! Language-agnostic before/after Tree-sitter AST equivalence, comment-only, and import-only
//! hunk classification.
//!
//! Operates purely on parsed Tree-sitter trees, [`LanguageSemantics`], and
//! [`DiffEquivalenceOptions`] so every built-in and custom [`crate::LanguageSupport`] pack
//! automatically gets formatting-only, comment-only, and import-only hunk classification
//! without language-specific branches in downstream crates.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::ops::Range as ByteRange;

use tree_sitter::Node;

use crate::analysis::TextSpan;
use crate::embedded::{EmbeddedSource, EmbeddedTree, LineIndex, merge_byte_ranges};
use crate::support::LanguageSemantics;

/// 1-based inclusive before/after line ranges describing a diff hunk for AST equivalence checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HunkLineSpan {
    /// 1-based inclusive `(start_line, end_line)` covered by this hunk in the before-file
    /// (`None` when the hunk covers zero old lines, e.g., pure insertions with zero context).
    pub old_lines: Option<(u32, u32)>,
    /// 1-based inclusive `(start_line, end_line)` covered by this hunk in the after-file
    /// (`None` when the hunk covers zero new lines, e.g., pure deletions with zero context).
    pub new_lines: Option<(u32, u32)>,
    /// 1-based anchor line in the before-file (`hunk.old_start`), used to detect pure insertions
    /// that split an existing multi-line leaf token (such as a multi-line string literal).
    pub old_anchor: u32,
    /// 1-based anchor line in the after-file (`hunk.new_start`), used to detect pure deletions
    /// that split a remaining multi-line leaf token.
    pub new_anchor: u32,
}

impl HunkLineSpan {
    /// Builds a [`HunkLineSpan`] from standard unified diff hunk header coordinates.
    #[must_use]
    pub const fn from_counts(
        old_start: u32,
        old_count: u32,
        new_start: u32,
        new_count: u32,
    ) -> Self {
        let old_lines = if old_count > 0 && old_start > 0 {
            Some((old_start, old_start.saturating_add(old_count - 1)))
        } else {
            None
        };
        let new_lines = if new_count > 0 && new_start > 0 {
            Some((new_start, new_start.saturating_add(new_count - 1)))
        } else {
            None
        };
        Self {
            old_lines,
            new_lines,
            old_anchor: old_start,
            new_anchor: new_start,
        }
    }
}

/// Optional AST equivalence settings controlling opt-in canonicalizations during hunk
/// classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DiffEquivalenceOptions {
    /// When `true`, object/mapping/table key reordering is normalized as formatting-only in
    /// structured-data languages declaring [`LanguageSemantics::supports_unordered_keys`]
    /// (such as JSON, YAML, and TOML). Ordered arrays and sequences remain order-sensitive.
    pub ignore_structured_data_key_order: bool,
}

/// Semantic AST classification of a diff hunk comparing before and after Tree-sitter parse trees.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HunkAstKind {
    /// Zero semantic AST difference (whitespace, indentation, line wrapping, trailing commas,
    /// or language-safe formatter transformations such as optional braces/semicolons/quotes/parens).
    FormattingOnly,
    /// Only comments changed (plus optional formatting); non-comment AST is semantically identical.
    CommentOnly,
    /// Only non-exported import/using/use declarations (plus optional formatting) changed.
    ImportOnly,
    /// Substantive semantic AST change.
    SemanticChange,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CanonicalToken<'a> {
    pub(crate) start_line: u32,
    pub(crate) end_line: u32,
    pub(crate) sort_byte: usize,
    pub(crate) ancestor_hash: u128,
    pub(crate) kind: &'static str,
    pub(crate) text: Cow<'a, str>,
    pub(crate) is_import: bool,
    pub(crate) is_comment: bool,
}

impl CanonicalToken<'_> {
    fn semantic_eq(&self, other: &Self) -> bool {
        self.ancestor_hash == other.ancestor_hash
            && self.kind == other.kind
            && self.text == other.text
    }

    fn semantic_cmp(&self, other: &Self) -> Ordering {
        self.ancestor_hash
            .cmp(&other.ancestor_hash)
            .then_with(|| self.kind.cmp(other.kind))
            .then_with(|| self.text.as_ref().cmp(other.text.as_ref()))
    }

    const fn overlaps_range(&self, start: u32, end: u32) -> bool {
        self.start_line <= end && self.end_line >= start
    }

    const fn strictly_spans_anchor(&self, anchor: u32) -> bool {
        anchor > 0 && self.start_line <= anchor && self.end_line > anchor
    }
}

struct IndexedTokens<'a> {
    tokens: Vec<CanonicalToken<'a>>,
    /// Running prefix maximum of `token.end_line`, enabling `O(log N)` lower-bound search
    /// for line ranges while handling arbitrary multi-line and reordered tokens.
    prefix_max_end_line: Vec<u32>,
    /// Running suffix minimum of `token.start_line`, enabling `O(log N)` upper-bound search
    /// even when unordered structured-data map entries are canonically sorted.
    suffix_min_start_line: Vec<u32>,
}

impl<'a> IndexedTokens<'a> {
    fn from_tokens(tokens: Vec<CanonicalToken<'a>>) -> Self {
        let len = tokens.len();
        let mut prefix_max_end_line = Vec::with_capacity(len);
        let mut max_end = 0u32;
        for tok in &tokens {
            max_end = max_end.max(tok.end_line);
            prefix_max_end_line.push(max_end);
        }

        let mut suffix_min_start_line = vec![u32::MAX; len];
        let mut min_start = u32::MAX;
        for idx in (0..len).rev() {
            min_start = min_start.min(tokens[idx].start_line);
            suffix_min_start_line[idx] = min_start;
        }

        Self {
            tokens,
            prefix_max_end_line,
            suffix_min_start_line,
        }
    }

    fn iter_for_side(
        &self,
        range: Option<(u32, u32)>,
        anchor: u32,
    ) -> impl Iterator<Item = &CanonicalToken<'a>> {
        let (start_idx, end_idx) = match range {
            Some((start, end)) => {
                let first = self
                    .prefix_max_end_line
                    .partition_point(|&max_end| max_end < start);
                let limit = self
                    .suffix_min_start_line
                    .partition_point(|&min_start| min_start <= end);
                (first, limit.max(first))
            }
            None if anchor > 0 => {
                let first = self
                    .prefix_max_end_line
                    .partition_point(|&max_end| max_end <= anchor);
                let limit = self
                    .suffix_min_start_line
                    .partition_point(|&min_start| min_start <= anchor);
                (first, limit.max(first))
            }
            None => (0, 0),
        };

        self.tokens[start_idx..end_idx]
            .iter()
            .filter(move |tok| match range {
                Some((start, end)) => tok.overlaps_range(start, end),
                None => tok.strictly_spans_anchor(anchor),
            })
    }
}

/// Input bundle describing one side (before or after) of a parsed file for AST hunk classification.
#[derive(Clone, Copy)]
pub(crate) struct DiffTreeInput<'a> {
    pub(crate) source: &'a str,
    pub(crate) root: Node<'a>,
    pub(crate) semantics: LanguageSemantics,
    pub(crate) embedded: &'a [EmbeddedTree<'a>],
    pub(crate) host_covered_spans: Option<&'a [ByteRange<usize>]>,
    pub(crate) host_comment_spans: &'a [ByteRange<usize>],
    pub(crate) preserve_uncovered_blank_lines: bool,
}

/// Classifies each hunk in `hunks` by comparing canonical AST token streams extracted once
/// from `before` and `after` (including any cleanly parsed embedded sub-language trees).
#[must_use]
pub(crate) fn classify_hunks(
    before: DiffTreeInput<'_>,
    after: DiffTreeInput<'_>,
    hunks: &[HunkLineSpan],
    options: DiffEquivalenceOptions,
) -> Vec<HunkAstKind> {
    if hunks.is_empty() {
        return Vec::new();
    }

    let before_tokens = extract_file_canonical_tokens(before, options);
    let after_tokens = extract_file_canonical_tokens(after, options);

    // Whole-file fast path: if the entire before and after ASTs are semantically identical,
    // every hunk in the file is guaranteed formatting-only.
    if token_slices_semantic_eq(&before_tokens, &after_tokens) {
        return vec![HunkAstKind::FormattingOnly; hunks.len()];
    }

    let before_indexed = IndexedTokens::from_tokens(before_tokens);
    let after_indexed = IndexedTokens::from_tokens(after_tokens);

    hunks
        .iter()
        .map(|hunk| classify_single_hunk(&before_indexed, &after_indexed, *hunk))
        .collect()
}

fn classify_single_hunk(
    before_tokens: &IndexedTokens<'_>,
    after_tokens: &IndexedTokens<'_>,
    hunk: HunkLineSpan,
) -> HunkAstKind {
    let before_side: Vec<&CanonicalToken<'_>> = before_tokens
        .iter_for_side(hunk.old_lines, hunk.old_anchor)
        .collect();
    let after_side: Vec<&CanonicalToken<'_>> = after_tokens
        .iter_for_side(hunk.new_lines, hunk.new_anchor)
        .collect();

    if before_side.len() == after_side.len()
        && before_side
            .iter()
            .zip(after_side.iter())
            .all(|(x, y)| x.semantic_eq(y))
    {
        return HunkAstKind::FormattingOnly;
    }

    let has_comment_tokens =
        before_side.iter().any(|t| t.is_comment) || after_side.iter().any(|t| t.is_comment);
    if has_comment_tokens
        && token_iters_semantic_eq(
            before_side.iter().copied().filter(|t| !t.is_comment),
            after_side.iter().copied().filter(|t| !t.is_comment),
        )
    {
        return HunkAstKind::CommentOnly;
    }

    let has_import_tokens =
        before_side.iter().any(|t| t.is_import) || after_side.iter().any(|t| t.is_import);
    if has_import_tokens
        && token_iters_semantic_eq(
            before_side.iter().copied().filter(|t| !t.is_import),
            after_side.iter().copied().filter(|t| !t.is_import),
        )
    {
        return HunkAstKind::ImportOnly;
    }

    HunkAstKind::SemanticChange
}

fn token_slices_semantic_eq(a: &[CanonicalToken<'_>], b: &[CanonicalToken<'_>]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.semantic_eq(y))
}

fn token_iters_semantic_eq<'a>(
    mut a: impl Iterator<Item = &'a CanonicalToken<'a>>,
    mut b: impl Iterator<Item = &'a CanonicalToken<'a>>,
) -> bool {
    loop {
        match (a.next(), b.next()) {
            (Some(x), Some(y)) if x.semantic_eq(y) => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

enum ExtractStep<'tree> {
    Enter {
        node: Node<'tree>,
        is_subtree_root: bool,
    },
    Gap {
        start_byte: usize,
        end_byte: usize,
        start_line: u32,
        end_line: u32,
        kind: &'static str,
    },
    Exit {
        popped_ancestor: bool,
        exited_import: bool,
    },
}

/// Maximum nesting depth for recursive unordered-map key sorting before falling back to
/// ordered iterative traversal, preventing call-stack overflow on pathologically nested inputs.
const MAX_UNORDERED_MAP_DEPTH: usize = 64;

#[derive(Clone, Copy)]
struct ExtractContext<'src, 'ctx> {
    source: &'src str,
    semantics: LanguageSemantics,
    options: DiffEquivalenceOptions,
    skip_spans: &'ctx [ByteRange<usize>],
    byte_window: Option<(usize, usize)>,
    fixed_sort_byte: Option<usize>,
    source_mode: Option<&'ctx EmbeddedSource>,
}

impl ExtractContext<'_, '_> {
    fn is_skipped(&self, start_byte: usize, end_byte: usize) -> bool {
        if let Some((win_start, win_end)) = self.byte_window {
            if start_byte < win_start || end_byte > win_end {
                return true;
            }
        }
        self.skip_spans
            .iter()
            .any(|span| start_byte >= span.start && end_byte <= span.end)
    }

    fn map_line(&self, line: u32) -> u32 {
        self.source_mode.map_or(line, |mode| mode.map_line(line))
    }

    fn sort_byte_for(&self, start_byte: usize) -> usize {
        self.fixed_sort_byte.unwrap_or(start_byte)
    }
}

fn extract_file_canonical_tokens<'a>(
    input: DiffTreeInput<'a>,
    options: DiffEquivalenceOptions,
) -> Vec<CanonicalToken<'a>> {
    if input.embedded.is_empty()
        && input.host_covered_spans.is_none()
        && input.host_comment_spans.is_empty()
    {
        return extract_canonical_tokens(
            input.root,
            input.source,
            input.semantics,
            options,
            &[],
            None,
            None,
            None,
            FNV_OFFSET_BASIS,
        );
    }

    let mut clean_embedded: Vec<&'a EmbeddedTree<'_>> = Vec::new();
    collect_clean_embedded_trees(input.embedded, &mut clean_embedded);

    // Spans handled by cleanly parsed embedded trees override host raw-text leaves.
    let mut embedded_spans: Vec<ByteRange<usize>> = Vec::new();
    for sub in &clean_embedded {
        for range in &sub.ranges {
            if range.start_byte < range.end_byte {
                embedded_spans.push(range.start_byte..range.end_byte);
            }
        }
    }
    let merged_embedded_spans = merge_byte_ranges(&embedded_spans, input.source.len());

    let host_skip_spans = build_host_skip_spans(
        input.source.len(),
        &merged_embedded_spans,
        input.host_covered_spans,
    );

    // 1. Host AST tokens outside excluded and embedded-covered ranges.
    let mut tokens = extract_canonical_tokens(
        input.root,
        input.source,
        input.semantics,
        options,
        &host_skip_spans,
        None,
        None,
        None,
        FNV_OFFSET_BASIS,
    );

    // 2. Embedded sub-language AST tokens (using each embedded language's own semantics).
    append_embedded_canonical_tokens(input.source, &clean_embedded, options, &mut tokens);

    // 3. Host-level comment spans and uncovered literal prose/directive tokens.
    if input.host_covered_spans.is_some() || !input.host_comment_spans.is_empty() {
        let index = LineIndex::new(input.source);
        append_host_comment_and_literal_tokens(input, &merged_embedded_spans, &index, &mut tokens);
    }

    tokens.sort_by_key(|t| t.sort_byte);
    tokens
}

fn build_host_skip_spans(
    source_len: usize,
    merged_embedded_spans: &[ByteRange<usize>],
    host_covered_spans: Option<&[ByteRange<usize>]>,
) -> Vec<ByteRange<usize>> {
    let mut host_skip_raw = merged_embedded_spans.to_vec();
    if let Some(host_spans) = host_covered_spans {
        let merged_host = merge_byte_ranges(host_spans, source_len);
        let mut cursor = 0usize;
        for span in merged_host {
            if span.start > cursor {
                host_skip_raw.push(cursor..span.start);
            }
            cursor = cursor.max(span.end);
        }
        if cursor < source_len {
            host_skip_raw.push(cursor..source_len);
        }
    }
    merge_byte_ranges(&host_skip_raw, source_len)
}

fn collect_clean_nested_spans(sub: &EmbeddedTree<'_>) -> Vec<ByteRange<usize>> {
    sub.nested
        .iter()
        .filter(|nested| !nested.tree.root_node().has_error())
        .flat_map(|nested| nested.ranges.iter())
        .filter(|r| r.start_byte < r.end_byte)
        .map(|r| r.start_byte..r.end_byte)
        .collect()
}

fn append_embedded_canonical_tokens<'a>(
    host_source: &'a str,
    clean_embedded: &[&'a EmbeddedTree<'_>],
    options: DiffEquivalenceOptions,
    tokens: &mut Vec<CanonicalToken<'a>>,
) {
    for sub in clean_embedded {
        let nested_spans = collect_clean_nested_spans(sub);
        let sub_source = sub.source_mode.parse_source(host_source);
        let sub_tokens = extract_canonical_tokens(
            sub.tree.root_node(),
            sub_source,
            sub.semantics,
            options,
            &nested_spans,
            sub.source_mode.inner_byte_window(),
            Some(sub.start_byte),
            Some(&sub.source_mode),
            extend_hash(FNV_OFFSET_BASIS, sub.language_id),
        );
        tokens.extend(sub_tokens);
    }
}

fn append_host_comment_and_literal_tokens<'a>(
    input: DiffTreeInput<'a>,
    merged_embedded_spans: &[ByteRange<usize>],
    index: &LineIndex,
    tokens: &mut Vec<CanonicalToken<'a>>,
) {
    for span in input.host_comment_spans {
        if let Some(raw) = input.source.get(span.start..span.end) {
            let start_pt = index.point_at(span.start);
            let end_pt = index.point_at(span.end.saturating_sub(1).max(span.start));
            tokens.push(CanonicalToken {
                start_line: u32::try_from(start_pt.row.saturating_add(1)).unwrap_or(u32::MAX),
                end_line: u32::try_from(end_pt.row.saturating_add(1)).unwrap_or(u32::MAX),
                sort_byte: span.start,
                ancestor_hash: FNV_OFFSET_BASIS,
                kind: "comment",
                text: normalize_comment_text(raw),
                is_import: false,
                is_comment: true,
            });
        }
    }

    if let Some(host_spans) = input.host_covered_spans {
        let mut covered = Vec::with_capacity(
            host_spans.len() + merged_embedded_spans.len() + input.host_comment_spans.len(),
        );
        covered.extend(host_spans.iter().cloned());
        covered.extend(merged_embedded_spans.iter().cloned());
        covered.extend(input.host_comment_spans.iter().cloned());
        let merged_covered = merge_byte_ranges(&covered, input.source.len());
        emit_uncovered_literal_tokens(
            input.source,
            &merged_covered,
            index,
            input.preserve_uncovered_blank_lines,
            tokens,
        );
    }
}

fn collect_clean_embedded_trees<'a>(
    embedded: &'a [EmbeddedTree<'a>],
    out: &mut Vec<&'a EmbeddedTree<'a>>,
) {
    for sub in embedded {
        if !sub.tree.root_node().has_error() {
            out.push(sub);
        }
        if !sub.nested.is_empty() {
            collect_clean_embedded_trees(&sub.nested, out);
        }
    }
}

fn emit_uncovered_literal_tokens<'a>(
    source: &'a str,
    covered: &[ByteRange<usize>],
    index: &LineIndex,
    preserve_blank_lines: bool,
    tokens: &mut Vec<CanonicalToken<'a>>,
) {
    let mut cursor = 0usize;
    for span in covered {
        if span.start > cursor {
            emit_literal_lines_for_slice(
                source,
                cursor,
                span.start,
                index,
                preserve_blank_lines,
                tokens,
            );
        }
        cursor = cursor.max(span.end);
    }
    if cursor < source.len() {
        emit_literal_lines_for_slice(
            source,
            cursor,
            source.len(),
            index,
            preserve_blank_lines,
            tokens,
        );
    }
}

fn emit_literal_lines_for_slice<'a>(
    source: &'a str,
    start: usize,
    end: usize,
    index: &LineIndex,
    preserve_blank_lines: bool,
    tokens: &mut Vec<CanonicalToken<'a>>,
) {
    let Some(slice) = source.get(start..end) else {
        return;
    };
    let mut rel = 0usize;
    while rel < slice.len() {
        let rest = &slice[rel..];
        let (line_len, next_rel) = match rest.find('\n') {
            Some(nl) => (nl, rel + nl + 1),
            None => (rest.len(), slice.len()),
        };
        let raw_line = &rest[..line_len];
        let trimmed_cr = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let is_blank = trimmed_cr.trim().is_empty();
        if !is_blank || preserve_blank_lines {
            let abs_start = start + rel;
            let pt = index.point_at(abs_start);
            let line_no = u32::try_from(pt.row.saturating_add(1)).unwrap_or(u32::MAX);
            tokens.push(CanonicalToken {
                start_line: line_no,
                end_line: line_no,
                sort_byte: abs_start,
                ancestor_hash: FNV_OFFSET_BASIS,
                kind: if is_blank {
                    "blank_line"
                } else {
                    "raw_literal"
                },
                text: if is_blank {
                    Cow::Borrowed("")
                } else {
                    Cow::Borrowed(trimmed_cr)
                },
                is_import: false,
                is_comment: false,
            });
        }
        rel = next_rel;
    }
}

pub(crate) fn extract_subtree_canonical_tokens<'src>(
    root: Node<'_>,
    source: &'src str,
    semantics: LanguageSemantics,
    options: DiffEquivalenceOptions,
) -> Vec<CanonicalToken<'src>> {
    extract_canonical_tokens(
        root,
        source,
        semantics,
        options,
        &[],
        None,
        None,
        None,
        FNV_OFFSET_BASIS,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal canonical token extractor accepts optional embedded skip/window/mapping parameters"
)]
fn extract_canonical_tokens<'src>(
    root: Node<'_>,
    source: &'src str,
    semantics: LanguageSemantics,
    options: DiffEquivalenceOptions,
    skip_spans: &[ByteRange<usize>],
    byte_window: Option<(usize, usize)>,
    fixed_sort_byte: Option<usize>,
    source_mode: Option<&EmbeddedSource>,
    initial_ancestor_hash: u128,
) -> Vec<CanonicalToken<'src>> {
    let ctx = ExtractContext {
        source,
        semantics,
        options,
        skip_spans,
        byte_window,
        fixed_sort_byte,
        source_mode,
    };
    let mut tokens = Vec::new();
    let mut ancestor_hashes = vec![initial_ancestor_hash];
    extract_subtree_tokens(root, ctx, &mut ancestor_hashes, 0, 0, &mut tokens);
    tokens
}

fn extract_subtree_tokens<'src>(
    root: Node<'_>,
    ctx: ExtractContext<'src, '_>,
    ancestor_hashes: &mut Vec<u128>,
    mut import_depth: usize,
    map_depth: usize,
    tokens: &mut Vec<CanonicalToken<'src>>,
) {
    let mut stack = vec![ExtractStep::Enter {
        node: root,
        is_subtree_root: true,
    }];
    while let Some(step) = stack.pop() {
        match step {
            ExtractStep::Exit {
                popped_ancestor,
                exited_import,
            } => {
                if popped_ancestor {
                    let _ = ancestor_hashes.pop();
                }
                if exited_import {
                    import_depth = import_depth.saturating_sub(1);
                }
            }
            ExtractStep::Gap {
                start_byte,
                end_byte,
                start_line,
                end_line,
                kind,
            } => {
                if ctx.skip_spans.is_empty() && ctx.byte_window.is_none() {
                    let raw = ctx.source.get(start_byte..end_byte).unwrap_or("");
                    let ancestor_hash = *ancestor_hashes.last().unwrap_or(&FNV_OFFSET_BASIS);
                    tokens.push(CanonicalToken {
                        start_line: ctx.map_line(start_line),
                        end_line: ctx.map_line(end_line),
                        sort_byte: ctx.sort_byte_for(start_byte),
                        ancestor_hash,
                        kind,
                        text: Cow::Borrowed(raw),
                        is_import: import_depth > 0,
                        is_comment: false,
                    });
                } else {
                    // Clip gap against byte_window and subtract any skipped/excluded spans so
                    // disjoint host included-range gaps never leak excluded or embedded bytes.
                    let (win_start, win_end) =
                        ctx.byte_window.map_or((start_byte, end_byte), |(ws, we)| {
                            (start_byte.max(ws), end_byte.min(we))
                        });
                    if win_start < win_end {
                        let ancestor_hash = *ancestor_hashes.last().unwrap_or(&FNV_OFFSET_BASIS);
                        let mut cur = win_start;
                        for skip in ctx.skip_spans {
                            if skip.end <= cur {
                                continue;
                            }
                            if skip.start >= win_end {
                                break;
                            }
                            if skip.start > cur {
                                push_clipped_gap_token(
                                    ctx,
                                    start_byte,
                                    start_line,
                                    cur,
                                    skip.start,
                                    ancestor_hash,
                                    kind,
                                    import_depth > 0,
                                    tokens,
                                );
                            }
                            cur = cur.max(skip.end);
                        }
                        if cur < win_end {
                            push_clipped_gap_token(
                                ctx,
                                start_byte,
                                start_line,
                                cur,
                                win_end,
                                ancestor_hash,
                                kind,
                                import_depth > 0,
                                tokens,
                            );
                        }
                    }
                }
            }
            ExtractStep::Enter {
                node,
                is_subtree_root,
            } => enter_ast_node(
                node,
                is_subtree_root,
                ctx,
                &mut stack,
                ancestor_hashes,
                &mut import_depth,
                map_depth,
                tokens,
            ),
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal gap token emission helper forwards clipped byte span and context metadata"
)]
fn push_clipped_gap_token<'src>(
    ctx: ExtractContext<'src, '_>,
    gap_start_byte: usize,
    gap_start_line: u32,
    start_byte: usize,
    end_byte: usize,
    ancestor_hash: u128,
    kind: &'static str,
    is_import: bool,
    tokens: &mut Vec<CanonicalToken<'src>>,
) {
    let Some(raw) = ctx.source.get(start_byte..end_byte) else {
        return;
    };
    let keep = if is_whitespace_significant_literal(kind) {
        !raw.is_empty()
    } else {
        !raw.trim().is_empty()
    };
    if !keep {
        return;
    }
    let leading_newlines = ctx
        .source
        .get(gap_start_byte..start_byte)
        .map_or(0usize, |prefix| {
            prefix.bytes().filter(|&b| b == b'\n').count()
        });
    let clipped_start_line =
        gap_start_line.saturating_add(u32::try_from(leading_newlines).unwrap_or(u32::MAX));
    let trimmed_for_end = raw.strip_suffix('\n').unwrap_or(raw);
    let inner_newlines = trimmed_for_end.bytes().filter(|&b| b == b'\n').count();
    let clipped_end_line =
        clipped_start_line.saturating_add(u32::try_from(inner_newlines).unwrap_or(u32::MAX));

    tokens.push(CanonicalToken {
        start_line: ctx.map_line(clipped_start_line),
        end_line: ctx.map_line(clipped_end_line),
        sort_byte: ctx.sort_byte_for(start_byte),
        ancestor_hash,
        kind,
        text: Cow::Borrowed(raw),
        is_import,
        is_comment: false,
    });
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal AST walker passes traversal state by mutable reference without allocating a wrapper struct"
)]
fn enter_ast_node<'tree, 'src>(
    node: Node<'tree>,
    is_subtree_root: bool,
    ctx: ExtractContext<'src, '_>,
    stack: &mut Vec<ExtractStep<'tree>>,
    ancestor_hashes: &mut Vec<u128>,
    import_depth: &mut usize,
    map_depth: usize,
    tokens: &mut Vec<CanonicalToken<'src>>,
) {
    let kind = node.kind();
    if kind == "line_continuation" {
        return;
    }

    let ancestor_hash = *ancestor_hashes.last().unwrap_or(&FNV_OFFSET_BASIS);
    if try_emit_atomic_node(node, ctx, ancestor_hash, *import_depth > 0, tokens) {
        return;
    }

    // Never peek at `node.parent()` outside an isolated subtree root (keeps standalone
    // block/move fingerprinting independent of the enclosing parent context).
    if !is_subtree_root && try_unwrap_transparent_container(node, ctx.semantics, stack) {
        return;
    }

    if ctx.options.ignore_structured_data_key_order
        && ctx.semantics.supports_unordered_keys
        && map_depth < MAX_UNORDERED_MAP_DEPTH
    {
        if let Some(spec) = unordered_map_spec(node, ctx.source) {
            extract_unordered_map_node(
                node,
                ctx,
                ancestor_hashes,
                *import_depth,
                map_depth,
                spec,
                tokens,
            );
            return;
        }
    }

    let child_count = node.child_count();
    if child_count == 0 {
        emit_leaf_token(node, ctx, ancestor_hash, *import_depth > 0, tokens);
        return;
    }

    let entered_import = is_plain_import_node(node, ctx.source, ctx.semantics);
    if entered_import {
        *import_depth = import_depth.saturating_add(1);
    }

    let pushed_ancestor = node.is_named();
    if pushed_ancestor {
        ancestor_hashes.push(extend_hash(ancestor_hash, kind));
    }

    stack.push(ExtractStep::Exit {
        popped_ancestor: pushed_ancestor,
        exited_import: entered_import,
    });

    push_children_with_gaps(stack, node, ctx.source, kind, child_count);
}

fn try_unwrap_transparent_container<'tree>(
    node: Node<'tree>,
    semantics: LanguageSemantics,
    stack: &mut Vec<ExtractStep<'tree>>,
) -> bool {
    if semantics.normalize_optional_braces && is_unwrappable_single_stmt_block(node) {
        push_children_skipping_outer_delimiters(stack, node, "{", "}");
        return true;
    }
    if semantics.normalize_redundant_parens && is_unwrappable_parens(node) {
        push_children_skipping_outer_delimiters(stack, node, "(", ")");
        return true;
    }
    false
}

/// Emits a single canonical token for comment nodes and quote-normalized plain string literals.
/// Returns `true` when `node` was fully handled and should not be descended into.
fn try_emit_atomic_node<'src>(
    node: Node<'_>,
    ctx: ExtractContext<'src, '_>,
    ancestor_hash: u128,
    is_import: bool,
    tokens: &mut Vec<CanonicalToken<'src>>,
) -> bool {
    if is_comment_node(node) {
        if ctx.is_skipped(node.start_byte(), node.end_byte()) {
            return true;
        }
        let raw = ctx
            .source
            .get(node.start_byte()..node.end_byte())
            .unwrap_or("");
        let span = TextSpan::from_node_in_source(node, ctx.source);
        tokens.push(CanonicalToken {
            start_line: ctx.map_line(span.start_line),
            end_line: ctx.map_line(span.end_line),
            sort_byte: ctx.sort_byte_for(node.start_byte()),
            ancestor_hash,
            kind: "comment",
            text: normalize_comment_text(raw),
            is_import: false,
            is_comment: true,
        });
        return true;
    }

    if ctx.semantics.normalize_string_quotes {
        if let Some((canonical_kind, normalized)) = try_normalize_string_node(node, ctx.source) {
            if ctx.is_skipped(node.start_byte(), node.end_byte()) {
                return true;
            }
            let span = TextSpan::from_node_in_source(node, ctx.source);
            tokens.push(CanonicalToken {
                start_line: ctx.map_line(span.start_line),
                end_line: ctx.map_line(span.end_line),
                sort_byte: ctx.sort_byte_for(node.start_byte()),
                ancestor_hash,
                kind: canonical_kind,
                text: normalized,
                is_import,
                is_comment: false,
            });
            return true;
        }
    }

    false
}

/// Emits a canonical token for a leaf AST node, skipping pure-whitespace layout tokens, optional
/// trailing commas, and (when enabled by `semantics`) optional statement-terminating semicolons.
fn emit_leaf_token<'src>(
    node: Node<'_>,
    ctx: ExtractContext<'src, '_>,
    ancestor_hash: u128,
    is_import: bool,
    tokens: &mut Vec<CanonicalToken<'src>>,
) {
    if ctx.is_skipped(node.start_byte(), node.end_byte()) {
        return;
    }
    let raw = ctx
        .source
        .get(node.start_byte()..node.end_byte())
        .unwrap_or("");

    // Skip pure-whitespace unnamed layout tokens emitted by external scanners (e.g., implicit
    // newlines/terminators). Structural nesting changes are already captured by `ancestor_hash`.
    if !node.is_named() && raw.trim().is_empty() {
        return;
    }

    // Normalize optional formatting-only trailing commas in non-tuple containers.
    if !node.is_named() && raw == "," && is_optional_trailing_comma(node) {
        return;
    }

    // Normalize optional statement-terminating semicolons (e.g., JS/TS Prettier `semi: false`)
    // without affecting `empty_statement` or `for`-header separators.
    if ctx.semantics.normalize_optional_semicolons
        && !node.is_named()
        && raw == ";"
        && is_optional_statement_semicolon(node)
    {
        return;
    }

    let span = TextSpan::from_node_in_source(node, ctx.source);
    tokens.push(CanonicalToken {
        start_line: ctx.map_line(span.start_line),
        end_line: ctx.map_line(span.end_line),
        sort_byte: ctx.sort_byte_for(node.start_byte()),
        ancestor_hash,
        kind: node.kind(),
        text: Cow::Borrowed(raw),
        is_import,
        is_comment: false,
    });
}

/// Pushes a composite node's children onto `stack` in reverse traversal order, omitting its
/// leading `open` and trailing `close` unnamed delimiter tokens.
fn push_children_skipping_outer_delimiters<'tree>(
    stack: &mut Vec<ExtractStep<'tree>>,
    node: Node<'tree>,
    open: &str,
    close: &str,
) {
    let count = u32::try_from(node.child_count()).unwrap_or(u32::MAX);
    if count == 0 {
        return;
    }
    let last_idx = count - 1;
    let mut children = Vec::with_capacity(node.child_count());
    for idx in 0..count {
        let Some(child) = node.child(idx) else {
            continue;
        };
        if idx == 0 && !child.is_named() && child.kind() == open {
            continue;
        }
        if idx == last_idx && !child.is_named() && child.kind() == close {
            continue;
        }
        children.push(ExtractStep::Enter {
            node: child,
            is_subtree_root: false,
        });
    }
    for step in children.into_iter().rev() {
        stack.push(step);
    }
}

/// Returns the single named non-comment child of `node` when `node` is wrapped by unnamed
/// `open` and `close` delimiter tokens and contains no other non-comment children.
fn single_delimited_named_child<'tree>(
    node: Node<'tree>,
    open: &str,
    close: &str,
) -> Option<Node<'tree>> {
    let count = u32::try_from(node.child_count()).unwrap_or(0);
    if count < 3 {
        return None;
    }
    let first_matches = node
        .child(0)
        .is_some_and(|c| !c.is_named() && c.kind() == open);
    let last_matches = node
        .child(count - 1)
        .is_some_and(|c| !c.is_named() && c.kind() == close);
    if !first_matches || !last_matches {
        return None;
    }

    let mut single: Option<Node<'tree>> = None;
    for idx in 1..(count - 1) {
        let Some(child) = node.child(idx) else {
            continue;
        };
        if child.is_extra() || is_comment_node(child) {
            continue;
        }
        if !child.is_named() || single.is_some() {
            return None;
        }
        single = Some(child);
    }
    single
}

/// Returns `true` when `node` is a single-statement `{ stmt }` control-flow block whose braces
/// can be safely unwrapped without changing scoping or dangling-else semantics.
fn is_unwrappable_single_stmt_block(node: Node<'_>) -> bool {
    if !matches!(node.kind(), "block" | "statement_block") {
        return false;
    }
    let Some(parent) = node.parent() else {
        return false;
    };
    if !is_optional_brace_parent(parent.kind()) {
        return false;
    }
    let Some(stmt) = single_delimited_named_child(node, "{", "}") else {
        return false;
    };

    // Never unwrap declarations or nested blocks where `{ ... }` creates lexical scope or
    // changes statement grammar (e.g., `let`/`const`/`using var` declarations, empty `;`).
    if matches!(
        stmt.kind(),
        "block"
            | "statement_block"
            | "empty_statement"
            | "lexical_declaration"
            | "variable_declaration"
            | "local_declaration_statement"
            | "local_function_statement"
            | "function_declaration"
            | "class_declaration"
            | "labeled_statement"
    ) {
        return false;
    }

    // Dangling-else guard: never unwrap `if (a) { if (b) x(); } else y();` where the braces
    // bind `else` to the outer `if` rather than the inner `if`.
    !(stmt.kind() == "if_statement"
        && parent.kind() == "if_statement"
        && if_has_else_branch(parent)
        && !is_else_branch_child(parent, node))
}

fn is_optional_brace_parent(kind: &str) -> bool {
    matches!(
        kind,
        "if_statement"
            | "else_clause"
            | "for_statement"
            | "for_in_statement"
            | "foreach_statement"
            | "for_each_statement"
            | "while_statement"
            | "do_statement"
            | "with_statement"
            | "fixed_statement"
            | "lock_statement"
            | "using_statement"
    )
}

fn if_has_else_branch(if_node: Node<'_>) -> bool {
    if if_node.child_by_field_name("alternative").is_some() {
        return true;
    }
    let count = u32::try_from(if_node.child_count()).unwrap_or(0);
    for idx in 0..count {
        if let Some(child) = if_node.child(idx) {
            if child.kind() == "else_clause" || (!child.is_named() && child.kind() == "else") {
                return true;
            }
        }
    }
    false
}

fn is_else_branch_child(if_node: Node<'_>, child: Node<'_>) -> bool {
    if if_node
        .child_by_field_name("alternative")
        .is_some_and(|alt| alt.id() == child.id())
    {
        return true;
    }
    let mut prev = child.prev_sibling();
    while let Some(sib) = prev {
        if sib.is_extra() || is_comment_node(sib) {
            prev = sib.prev_sibling();
            continue;
        }
        return !sib.is_named() && sib.kind() == "else";
    }
    false
}

/// Returns `true` when `node` is a `parenthesized_expression` wrapping a single inner expression
/// whose parentheses do not change call/tuple/sequence semantics.
///
/// Operator precedence and associativity remain preserved automatically because Tree-sitter
/// encodes them in the nesting of surrounding expression nodes (`ancestor_hash`).
fn is_unwrappable_parens(node: Node<'_>) -> bool {
    if node.kind() != "parenthesized_expression" {
        return false;
    }
    let Some(inner_expr) = single_delimited_named_child(node, "(", ")") else {
        return false;
    };

    // Never unwrap comma/sequence or tuple expressions (e.g. `foo((a, b))` vs `foo(a, b)`).
    if matches!(
        inner_expr.kind(),
        "sequence_expression" | "comma_expression" | "tuple" | "tuple_expression"
    ) {
        return false;
    }

    // Never unwrap callee parens in call/invocation/new expressions:
    // - Rust `(self.cb)(arg)` invokes a field closure vs `self.cb(arg)` calling a method.
    // - Go `(*T)(x)` is a type conversion requiring parentheses around `*T`.
    // - JS/TS `new (a())()` differs from `new a()()`.
    if let Some(parent) = node.parent() {
        if matches!(
            parent.kind(),
            "call_expression" | "invocation_expression" | "new_expression"
        ) && is_call_callee(parent, node)
        {
            return false;
        }
    }

    true
}

fn is_call_callee(call_node: Node<'_>, candidate: Node<'_>) -> bool {
    if call_node
        .child_by_field_name("function")
        .is_some_and(|f| f.id() == candidate.id())
        || call_node
            .child_by_field_name("constructor")
            .is_some_and(|c| c.id() == candidate.id())
    {
        return true;
    }
    let count = u32::try_from(call_node.child_count()).unwrap_or(0);
    for idx in 0..count {
        if let Some(child) = call_node.child(idx) {
            if child.is_named() && !child.is_extra() && !is_comment_node(child) {
                return child.id() == candidate.id();
            }
        }
    }
    false
}

/// Returns `true` when `node` is an optional statement-terminating `;` token (e.g., JS/TS
/// Prettier `semi: true` <-> `semi: false`), excluding empty statements and `for` separators.
fn is_optional_statement_semicolon(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };

    if matches!(parent.kind(), "empty_statement" | "for_statement") {
        return false;
    }

    // Inside TypeScript `object_type` / `interface_body` / `class_body`, `;` separates
    // member signatures/fields and is optional when newline-separated.
    if matches!(
        parent.kind(),
        "object_type" | "interface_body" | "class_body"
    ) {
        return has_preceding_named_sibling(node);
    }

    // Outside `object_type`, only trailing statement-terminating semicolons are optional.
    let mut next = node.next_sibling();
    while let Some(sib) = next {
        if sib.is_extra() || is_comment_node(sib) {
            next = sib.next_sibling();
            continue;
        }
        return false;
    }

    has_preceding_named_sibling(node)
}

fn has_preceding_named_sibling(node: Node<'_>) -> bool {
    let mut prev = node.prev_sibling();
    while let Some(sib) = prev {
        if sib.is_named() && !sib.is_extra() && !is_comment_node(sib) {
            return true;
        }
        prev = sib.prev_sibling();
    }
    false
}

/// Attempts to canonicalize a plain single- or double-quoted string literal node into an
/// equivalent quote-neutral string value.
///
/// Returns `None` for interpolated strings, template strings, raw/prefixed strings, triple-quoted
/// strings, or any node whose quote style carries semantic meaning.
fn try_normalize_string_node<'a>(
    node: Node<'_>,
    source: &'a str,
) -> Option<(&'static str, Cow<'a, str>)> {
    let kind = node.kind();
    let (canonical_kind, html_verbatim) = match kind {
        "string" | "string_value" => (kind, false),
        // Dart splits adjacent strings into per-segment nodes under `string_literal`; only
        // normalize plain single/double quoted segments so adjacent, raw, and multiline strings
        // retain exact semantics and direct `template_substitution` children are always inspected.
        "string_literal_single_quotes" | "string_literal_double_quotes" => {
            ("string_literal_quoted", false)
        }
        "quoted_attribute_value" => (kind, true),
        _ => return None,
    };

    // Never normalize strings that contain interpolation/substitution AST children.
    let count = u32::try_from(node.child_count()).unwrap_or(0);
    for idx in 0..count {
        if let Some(child) = node.child(idx) {
            if matches!(
                child.kind(),
                "interpolation" | "template_substitution" | "expansion" | "command_substitution"
            ) {
                return None;
            }
        }
    }

    let raw = source.get(node.start_byte()..node.end_byte())?;
    if raw.len() < 2 {
        return None;
    }

    // Reject triple-quoted strings (e.g., Python `'''...'''` / `"""..."""`) so multiline
    // docstrings and block literals keep exact delimiter identity.
    if raw.starts_with("'''") || raw.starts_with("\"\"\"") {
        return None;
    }

    let bytes = raw.as_bytes();
    let first = bytes[0];
    let last = bytes[bytes.len() - 1];
    if !((first == b'\'' && last == b'\'') || (first == b'"' && last == b'"')) {
        // Also rejects any prefixed string literals such as Python `r'...'`, `f'...'`, `b'...'`.
        return None;
    }

    let inner = &raw[1..raw.len() - 1];
    if html_verbatim {
        return Some((canonical_kind, Cow::Borrowed(inner)));
    }

    Some((canonical_kind, canonicalize_c_style_string_inner(inner)))
}

/// Canonicalizes quote-specific escapes (`\'` -> `'`, `\"` -> `"`) inside a plain single- or
/// double-quoted string while preserving all other escape sequences (`\n`, `\t`, `\\`, `\u...`)
/// verbatim.
fn canonicalize_c_style_string_inner(inner: &str) -> Cow<'_, str> {
    if !inner.contains('\\') {
        return Cow::Borrowed(inner);
    }

    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\'') => out.push('\''),
                Some('"') => out.push('"'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    Cow::Owned(out)
}

#[derive(Debug, Clone, Copy)]
struct UnorderedMapSpec {
    entry_kind: &'static str,
    secondary_entry_kind: Option<&'static str>,
    skip_comma_separators: bool,
    reject_yaml_merge_key: bool,
    toml_dotted_keys: bool,
}

fn unordered_map_spec(node: Node<'_>, source: &str) -> Option<UnorderedMapSpec> {
    let spec = match node.kind() {
        "object" => UnorderedMapSpec {
            entry_kind: "pair",
            secondary_entry_kind: None,
            skip_comma_separators: true,
            reject_yaml_merge_key: false,
            toml_dotted_keys: false,
        },
        "inline_table" => UnorderedMapSpec {
            entry_kind: "pair",
            secondary_entry_kind: None,
            skip_comma_separators: true,
            reject_yaml_merge_key: false,
            toml_dotted_keys: true,
        },
        "block_mapping" => UnorderedMapSpec {
            entry_kind: "block_mapping_pair",
            secondary_entry_kind: None,
            skip_comma_separators: false,
            reject_yaml_merge_key: true,
            toml_dotted_keys: false,
        },
        "flow_mapping" => UnorderedMapSpec {
            entry_kind: "flow_pair",
            secondary_entry_kind: None,
            skip_comma_separators: true,
            reject_yaml_merge_key: true,
            toml_dotted_keys: false,
        },
        "table" | "table_array_element" => UnorderedMapSpec {
            entry_kind: "pair",
            secondary_entry_kind: None,
            skip_comma_separators: false,
            reject_yaml_merge_key: false,
            toml_dotted_keys: true,
        },
        "document" => {
            // TOML root documents can reorder top-level pairs among themselves and top-level
            // `[table]` sections among themselves, provided no ordered `[[table_array_element]]`
            // sections are present (array-of-tables order is semantically significant).
            let count = u32::try_from(node.child_count()).unwrap_or(0);
            let mut has_table_array = false;
            let mut has_toml_entries = false;
            for idx in 0..count {
                if let Some(child) = node.child(idx) {
                    match child.kind() {
                        "table_array_element" => has_table_array = true,
                        "pair" | "table" => has_toml_entries = true,
                        _ => {}
                    }
                }
            }
            if !has_toml_entries {
                return None;
            }
            UnorderedMapSpec {
                entry_kind: "pair",
                secondary_entry_kind: (!has_table_array).then_some("table"),
                skip_comma_separators: false,
                reject_yaml_merge_key: false,
                toml_dotted_keys: true,
            }
        }
        _ => return None,
    };

    // Never reorder a map container that has duplicate keys or a YAML merge key (`<<`), where
    // source ordering determines override precedence.
    if !map_keys_are_safely_reorderable(node, source, spec) {
        return None;
    }

    Some(spec)
}

fn map_keys_are_safely_reorderable(node: Node<'_>, source: &str, spec: UnorderedMapSpec) -> bool {
    let count = u32::try_from(node.child_count()).unwrap_or(0);
    let mut primary_keys: HashSet<String> = HashSet::new();
    let mut secondary_keys: HashSet<String> = HashSet::new();

    for idx in 0..count {
        let Some(child) = node.child(idx) else {
            continue;
        };
        let is_primary = child.kind() == spec.entry_kind;
        let is_secondary = spec.secondary_entry_kind.is_some_and(|k| child.kind() == k);
        if !is_primary && !is_secondary {
            continue;
        }
        let Some(raw_key) = extract_map_entry_raw_key(child, source) else {
            return false;
        };
        if spec.reject_yaml_merge_key && raw_key == "<<" {
            return false;
        }
        let canonical_key = canonicalize_map_key_for_uniqueness(
            raw_key,
            spec.toml_dotted_keys,
            spec.reject_yaml_merge_key,
        );
        let target_set = if is_primary {
            &mut primary_keys
        } else {
            &mut secondary_keys
        };
        if !target_set.insert(canonical_key) {
            return false;
        }
    }

    primary_keys.len() > 1 || secondary_keys.len() > 1
}

fn extract_map_entry_raw_key<'a>(entry: Node<'_>, source: &'a str) -> Option<&'a str> {
    let key_node = entry.child_by_field_name("key").or_else(|| {
        let count = u32::try_from(entry.child_count()).unwrap_or(0);
        (0..count)
            .filter_map(|i| entry.child(i))
            .find(|c| c.is_named() && !c.is_extra() && !is_comment_node(*c))
    })?;
    let trimmed = source
        .get(key_node.start_byte()..key_node.end_byte())?
        .trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// Normalizes a map/table key for duplicate-key detection so equivalent encodings (such as YAML
/// `a` vs `"a"` / `'a'`, or TOML `a.b` vs `a . b` / `"a"."b"`) collide reliably in the
/// uniqueness set instead of masking last-key-wins semantics.
fn canonicalize_map_key_for_uniqueness(
    raw: &str,
    toml_dotted_keys: bool,
    yaml_single_quote_escape: bool,
) -> String {
    if !toml_dotted_keys {
        return unquote_map_key_segment(raw, yaml_single_quote_escape);
    }

    let mut segments = Vec::new();
    let mut seg_start = 0usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let bytes = raw.as_bytes();

    for (idx, &byte) in bytes.iter().enumerate() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
                continue;
            }
            if q == b'"' && byte == b'\\' {
                escaped = true;
            } else if byte == q {
                quote = None;
            }
            continue;
        }
        match byte {
            b'"' | b'\'' => quote = Some(byte),
            b'.' => {
                segments.push(unquote_map_key_segment(&raw[seg_start..idx], false));
                seg_start = idx + 1;
            }
            _ => {}
        }
    }
    segments.push(unquote_map_key_segment(&raw[seg_start..], false));
    segments.join("\0")
}

fn unquote_map_key_segment(segment: &str, yaml_single_quote_escape: bool) -> String {
    let trimmed = segment.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"' {
        return canonicalize_c_style_string_inner(&trimmed[1..trimmed.len() - 1]).into_owned();
    }
    if bytes.len() >= 2 && bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'' {
        let inner = &trimmed[1..trimmed.len() - 1];
        if yaml_single_quote_escape {
            return inner.replace("''", "'");
        }
        return inner.to_owned();
    }
    trimmed.to_owned()
}

fn extract_sorted_map_entries<'src>(
    node: Node<'_>,
    ctx: ExtractContext<'src, '_>,
    ancestor_hashes: &mut Vec<u128>,
    import_depth: usize,
    next_map_depth: usize,
    entry_kind: &'static str,
) -> Vec<Vec<CanonicalToken<'src>>> {
    let count = u32::try_from(node.child_count()).unwrap_or(0);
    let mut entries = Vec::new();
    for idx in 0..count {
        let Some(child) = node.child(idx) else {
            continue;
        };
        if child.kind() == entry_kind {
            let mut entry_tokens = Vec::new();
            extract_subtree_tokens(
                child,
                ctx,
                ancestor_hashes,
                import_depth,
                next_map_depth,
                &mut entry_tokens,
            );
            entries.push(entry_tokens);
        }
    }
    entries.sort_by(|a, b| cmp_token_slices_semantic(a, b));
    entries
}

fn extract_unordered_map_node<'src>(
    node: Node<'_>,
    ctx: ExtractContext<'src, '_>,
    ancestor_hashes: &mut Vec<u128>,
    import_depth: usize,
    map_depth: usize,
    spec: UnorderedMapSpec,
    tokens: &mut Vec<CanonicalToken<'src>>,
) {
    let pushed_ancestor = node.is_named();
    if pushed_ancestor {
        let parent_hash = *ancestor_hashes.last().unwrap_or(&FNV_OFFSET_BASIS);
        ancestor_hashes.push(extend_hash(parent_hash, node.kind()));
    }

    let next_map_depth = map_depth.saturating_add(1);
    let mut primary_iter = extract_sorted_map_entries(
        node,
        ctx,
        ancestor_hashes,
        import_depth,
        next_map_depth,
        spec.entry_kind,
    )
    .into_iter();
    let mut secondary_iter = spec
        .secondary_entry_kind
        .map(|kind| {
            extract_sorted_map_entries(
                node,
                ctx,
                ancestor_hashes,
                import_depth,
                next_map_depth,
                kind,
            )
        })
        .unwrap_or_default()
        .into_iter();

    let count = u32::try_from(node.child_count()).unwrap_or(0);
    for idx in 0..count {
        let Some(child) = node.child(idx) else {
            continue;
        };
        if spec.skip_comma_separators && !child.is_named() && child.kind() == "," {
            continue;
        }
        if child.kind() == spec.entry_kind {
            if let Some(mut entry_tokens) = primary_iter.next() {
                tokens.append(&mut entry_tokens);
            }
        } else if spec.secondary_entry_kind.is_some_and(|k| child.kind() == k) {
            if let Some(mut entry_tokens) = secondary_iter.next() {
                tokens.append(&mut entry_tokens);
            }
        } else {
            extract_subtree_tokens(
                child,
                ctx,
                ancestor_hashes,
                import_depth,
                next_map_depth,
                tokens,
            );
        }
    }

    if pushed_ancestor {
        let _ = ancestor_hashes.pop();
    }
}

fn cmp_token_slices_semantic(a: &[CanonicalToken<'_>], b: &[CanonicalToken<'_>]) -> Ordering {
    // Compare non-comment tokens first so comment-only edits inside an entry cannot alter
    // canonical entry ordering and misclassify a CommentOnly hunk as SemanticChange.
    let mut a_code = a.iter().filter(|t| !t.is_comment);
    let mut b_code = b.iter().filter(|t| !t.is_comment);
    loop {
        match (a_code.next(), b_code.next()) {
            (Some(x), Some(y)) => {
                let ord = x.semantic_cmp(y);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => break,
        }
    }

    for (x, y) in a.iter().zip(b.iter()) {
        let ord = x.semantic_cmp(y);
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

/// Pushes a composite node's children onto `stack` in reverse traversal order, interleaving
/// [`ExtractStep::Gap`] items for any significant uncovered byte ranges between children
/// (e.g., CSS `color_value`, YAML quoted scalars, or TOML strings that omit inner text nodes).
fn push_children_with_gaps<'tree>(
    stack: &mut Vec<ExtractStep<'tree>>,
    node: Node<'tree>,
    source: &str,
    kind: &'static str,
    child_count: usize,
) {
    let preserve_ws = is_whitespace_significant_literal(kind);
    let count = u32::try_from(child_count).unwrap_or(u32::MAX);
    let mut child_steps = Vec::with_capacity(child_count.saturating_add(2));
    let mut cursor_byte = node.start_byte();
    let mut cursor_line = u32::try_from(node.start_position().row.saturating_add(1)).unwrap_or(1);

    for idx in 0..count {
        if let Some(child) = node.child(idx) {
            let c_start = child.start_byte();
            if c_start > cursor_byte {
                push_gap_step(
                    &mut child_steps,
                    source,
                    cursor_byte,
                    c_start,
                    cursor_line,
                    kind,
                    preserve_ws,
                );
            }
            child_steps.push(ExtractStep::Enter {
                node: child,
                is_subtree_root: false,
            });
            if child.end_byte() >= cursor_byte {
                cursor_byte = child.end_byte();
                cursor_line =
                    u32::try_from(child.end_position().row.saturating_add(1)).unwrap_or(1);
            }
        }
    }
    if node.end_byte() > cursor_byte {
        push_gap_step(
            &mut child_steps,
            source,
            cursor_byte,
            node.end_byte(),
            cursor_line,
            kind,
            preserve_ws,
        );
    }
    for child_step in child_steps.into_iter().rev() {
        stack.push(child_step);
    }
}

fn is_whitespace_significant_literal(kind: &str) -> bool {
    matches!(
        kind,
        "string"
            | "string_literal"
            | "string_value"
            | "double_quote_scalar"
            | "single_quote_scalar"
            | "block_scalar"
            | "color_value"
            | "raw_string"
            | "ansi_c_string"
            | "heredoc_body"
            | "literal"
            | "triple_quoted_string"
            | "verbatim_string"
            | "format_string"
            | "format_triple_quoted_string"
            | "multiline_string"
            | "charlist"
    )
}

fn push_gap_step(
    steps: &mut Vec<ExtractStep<'_>>,
    source: &str,
    start_byte: usize,
    end_byte: usize,
    start_line: u32,
    kind: &'static str,
    preserve_ws: bool,
) {
    let Some(raw) = source.get(start_byte..end_byte) else {
        return;
    };
    let keep = if preserve_ws {
        !raw.is_empty()
    } else {
        !raw.trim().is_empty()
    };
    if !keep {
        return;
    }

    let span_newlines = raw.bytes().filter(|&b| b == b'\n').count();
    let end_line = start_line.saturating_add(u32::try_from(span_newlines).unwrap_or(u32::MAX));

    steps.push(ExtractStep::Gap {
        start_byte,
        end_byte,
        start_line,
        end_line,
        kind,
    });
}

fn is_plain_import_node(node: Node<'_>, source: &str, semantics: LanguageSemantics) -> bool {
    let matches_kind = semantics.import_node_kinds.contains(&node.kind())
        || is_idiomatic_import_binding(node, source);
    if !matches_kind {
        return false;
    }

    // Re-exports (e.g., Rust `pub use ...`, Zig `pub const ... = @import(...)`, or JS/TS `export ...`)
    // are part of the module's API surface, not private import churn.
    if node
        .parent()
        .is_some_and(|parent| parent.kind() == "export_statement")
    {
        return false;
    }

    // Only module/namespace-level imports are mechanical; conditional or function-local
    // imports (e.g., Python `if debug: import pdb` or Rust function-local `use`) can affect
    // runtime/control-flow behavior and must remain substantive.
    let mut ancestor = node.parent();
    while let Some(parent) = ancestor {
        // The parse tree root is always module/file scope regardless of grammar naming.
        if parent.parent().is_none() {
            break;
        }
        if !is_module_scope_container(parent, source) {
            return false;
        }
        ancestor = parent.parent();
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if matches!(
            child.kind(),
            "visibility_modifier" | "accessibility_modifier" | "access_modifier"
        ) || (!child.is_named() && child.kind() == "pub")
        {
            return false;
        }
    }

    true
}

/// Recognizes non-keyword import declarations in languages where imports reuse call or binding
/// grammar rules:
/// - Elixir `alias` / `import` / `require` (excluding `use`, which invokes compile-time macros)
/// - Zig private `const x = @import("...")`
/// - Lua top-level `local x = require("...")`
fn is_idiomatic_import_binding(node: Node<'_>, source: &str) -> bool {
    match node.kind() {
        // Elixir: `alias Foo.Bar`, `import Enum`, `require Logger`
        "call" => node
            .child_by_field_name("target")
            .filter(|t| t.kind() == "identifier")
            .and_then(|t| source.get(t.start_byte()..t.end_byte()))
            .is_some_and(|kw| matches!(kw.trim(), "alias" | "import" | "require")),
        "variable_declaration" => {
            // Zig: `const std = @import("std");` (must be private — `pub` checked by caller)
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if child.kind() == "builtin_function" {
                    let mut bcur = child.walk();
                    if child.named_children(&mut bcur).any(|bc| {
                        bc.kind() == "builtin_identifier"
                            && source
                                .get(bc.start_byte()..bc.end_byte())
                                .is_some_and(|t| t.trim() == "@import")
                    }) {
                        return true;
                    }
                }
                // Lua: `local mod = require("mod")`
                if child.kind() == "assignment_statement" {
                    if let Some(expr_list) = child
                        .named_children(&mut child.walk())
                        .find(|c| c.kind() == "expression_list")
                    {
                        let mut ecur = expr_list.walk();
                        let exprs: Vec<Node<'_>> = expr_list.named_children(&mut ecur).collect();
                        if exprs.len() == 1
                            && exprs[0].kind() == "function_call"
                            && exprs[0]
                                .child_by_field_name("name")
                                .and_then(|n| source.get(n.start_byte()..n.end_byte()))
                                .is_some_and(|t| t.trim() == "require")
                        {
                            return true;
                        }
                    }
                }
            }
            false
        }
        _ => false,
    }
}

fn is_module_scope_container(node: Node<'_>, source: &str) -> bool {
    match node.kind() {
        "source_file"
        | "program"
        | "module"
        | "compilation_unit"
        | "namespace_declaration"
        | "file_scoped_namespace_declaration"
        | "mod_item"
        | "declaration_list"
        | "file"
        | "named_module"
        | "namespace"
        | "module_defn"
        | "package_clause"
        | "template_body"
        | "import_or_export"
        | "chunk" => true,
        // Elixir `defmodule Foo do ... end` wraps module-body statements in `do_block` inside `call`.
        "do_block" => node
            .parent()
            .is_some_and(|parent| is_elixir_module_call(parent, source)),
        "call" => is_elixir_module_call(node, source),
        _ => false,
    }
}

fn is_elixir_module_call(node: Node<'_>, source: &str) -> bool {
    node.kind() == "call"
        && node
            .child_by_field_name("target")
            .filter(|t| t.kind() == "identifier")
            .and_then(|t| source.get(t.start_byte()..t.end_byte()))
            .is_some_and(|kw| matches!(kw.trim(), "defmodule" | "defprotocol" | "defimpl"))
}

fn is_optional_trailing_comma(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };

    // Never drop trailing commas in tuple/parenthesized constructs where `(x,)` differs
    // semantically from `(x)`.
    if matches!(
        parent.kind(),
        "tuple"
            | "tuple_expression"
            | "tuple_pattern"
            | "tuple_type"
            | "parenthesized_expression"
            | "expression_list"
            | "pattern_list"
    ) {
        return false;
    }

    // Must have at least one preceding named sibling (avoid empty `,)` syntax oddities).
    if !has_preceding_named_sibling(node) {
        return false;
    }

    // Next non-comment, non-extra sibling must be a closing delimiter.
    let mut next = node.next_sibling();
    while let Some(sib) = next {
        if sib.is_extra() || is_comment_node(sib) {
            next = sib.next_sibling();
            continue;
        }
        return !sib.is_named() && matches!(sib.kind(), ")" | "]" | "}");
    }

    false
}

fn is_comment_node(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "comment"
            | "line_comment"
            | "block_comment"
            | "multiline_comment"
            | "doc_comment"
            | "xml_doc"
            | "documentation_comment"
            | "documentation_block_comment"
            | "marginalia"
            | "js_comment"
            | "html_comment"
    )
}

fn normalize_comment_text(raw: &str) -> Cow<'_, str> {
    if !raw.contains('\n') {
        return Cow::Borrowed(raw.trim());
    }
    let normalized = raw.lines().map(str::trim).collect::<Vec<_>>().join("\n");
    Cow::Owned(normalized)
}

const FNV_OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
const FNV_PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

fn extend_hash(mut hash: u128, kind: &str) -> u128 {
    for &byte in kind.as_bytes() {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash ^= 0xff;
    hash.wrapping_mul(FNV_PRIME)
}
