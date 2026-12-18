//! Theme-aware Tree-sitter syntax highlighting cache and UTF-8-safe span rendering for `diffvet-tui`.
//!
//! Consumes [`diffvet_langs::LanguageRegistry`] so any registered language pack with a
//! `highlights.scm` query automatically lights up inside the diff pane, while binary or
//! unsupported file types fall back in `O(1)` with zero parsing overhead.

use std::collections::HashMap;
use std::hash::BuildHasher;
use std::path::Path;

use diffvet_core::{
    CompiledLanguageOverrides, DiffLineKind, FileDiff, FileStatus, Hunk, HunkId, LanguagesConfig,
};
use diffvet_langs::{HighlightKind, LanguageRegistry, LanguageSupport, LineHighlightSpan};
use ratatui::style::Style;
use ratatui::text::Span;

use crate::context::HunkContextExpansion;
use crate::intraline::{IntralineSpan, IntralineSpanKind};
use crate::search::SearchMatch;
use crate::theme::ResolvedTheme;
use crate::ui::char_display_width;

/// Optional intra-line token/delimiter diff overlay layered atop syntax highlights and beneath
/// in-diff search match overlays in [`render_diff_code_spans_with_intraline`].
#[derive(Debug, Clone, Copy)]
pub struct IntralineHighlightOverlay<'a> {
    /// Sorted, non-overlapping intra-line decoration spans over line-relative UTF-8 byte offsets.
    pub spans: &'a [IntralineSpan],
    /// Diff line kind (`Added` or `Removed`) determining add/remove emphasis styling.
    pub diff_kind: DiffLineKind,
    /// Active resolved theme used to compose emphasis and indentation-dimming styles.
    pub theme: &'a ResolvedTheme,
}

/// Optional in-diff search match overlay layered atop syntax highlights in [`render_diff_code_spans`].
#[derive(Debug, Clone, Copy)]
pub struct SearchHighlightOverlay<'a> {
    /// Sorted non-overlapping matches within the rendered line's raw text.
    pub matches: &'a [SearchMatch],
    /// Byte range `(start_byte, end_byte)` of the currently focused match on this line, if any.
    pub active_span: Option<(usize, usize)>,
    /// Style applied to non-active search matches.
    pub match_style: Style,
    /// Style applied to the currently focused search match.
    pub current_match_style: Style,
}

/// Cached per-line Tree-sitter highlight spans for a single [`FileDiff`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileHighlights {
    old_active: bool,
    new_active: bool,
    old_lines: HashMap<u32, Vec<LineHighlightSpan>>,
    new_lines: HashMap<u32, Vec<LineHighlightSpan>>,
    hunk_lines: HashMap<(usize, usize), Vec<LineHighlightSpan>>,
}

impl FileHighlights {
    /// Returns `true` when syntax highlighting is active for at least one side of this file.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.old_active || self.new_active
    }

    /// Returns `true` when syntax highlighting is active for a diff line of `kind`.
    ///
    /// Tracks old/new sides independently so cross-extension renames (e.g. `old.rs` -> `new.txt`)
    /// highlight the supported side while preserving plain diff colors on the unsupported side.
    #[must_use]
    pub const fn is_active_for(&self, kind: DiffLineKind) -> bool {
        match kind {
            DiffLineKind::Removed => self.old_active,
            DiffLineKind::Added | DiffLineKind::Context => self.new_active,
        }
    }

    /// Returns `true` when syntax highlighting is active for an expanded-context line.
    #[must_use]
    pub const fn is_active_for_expanded(
        &self,
        old_line_no: Option<u32>,
        new_line_no: Option<u32>,
    ) -> bool {
        if new_line_no.is_some() {
            self.new_active
        } else if old_line_no.is_some() {
            self.old_active
        } else {
            false
        }
    }

    /// Returns the sorted, non-overlapping highlight spans for a [`crate::DiffRow::DiffLine`].
    #[must_use]
    pub fn for_diff_line(
        &self,
        hunk_index: usize,
        line_index: usize,
        kind: DiffLineKind,
        old_line_no: Option<u32>,
        new_line_no: Option<u32>,
    ) -> &[LineHighlightSpan] {
        if !self.is_active_for(kind) {
            return &[];
        }
        if let Some(spans) = self.hunk_lines.get(&(hunk_index, line_index)) {
            return spans.as_slice();
        }
        let primary = match kind {
            DiffLineKind::Removed => old_line_no.and_then(|n| self.old_lines.get(&n)),
            DiffLineKind::Added | DiffLineKind::Context => new_line_no
                .and_then(|n| self.new_lines.get(&n))
                .or_else(|| old_line_no.and_then(|n| self.old_lines.get(&n))),
        };
        primary.map_or(&[], Vec::as_slice)
    }

    /// Returns the sorted, non-overlapping highlight spans for a [`crate::DiffRow::ExpandedContext`] row.
    #[must_use]
    pub fn for_expanded_context(
        &self,
        old_line_no: Option<u32>,
        new_line_no: Option<u32>,
    ) -> &[LineHighlightSpan] {
        if !self.is_active_for_expanded(old_line_no, new_line_no) {
            return &[];
        }
        new_line_no
            .and_then(|n| self.new_lines.get(&n))
            .or_else(|| old_line_no.and_then(|n| self.old_lines.get(&n)))
            .map_or(&[], Vec::as_slice)
    }
}

/// Computes cached syntax highlights for `file_diff` using the shared built-in [`LanguageRegistry`].
///
/// - Binary files, empty files with zero hunks, and unsupported file extensions return an
///   inactive [`FileHighlights`] immediately without parsing.
/// - When full `before_content` / `after_content` are attached to `file_diff`, Tree-sitter parses
///   the full file once and restricts query execution to the hunk and expanded-context line ranges
///   so multi-line comments/strings highlight accurately and 10,000+ line files stay fast.
/// - When full contents are absent (e.g., `StdinPatch` diffs), each hunk's before/after lines are
///   reconstructed into synthetic buffers and highlighted gracefully.
#[must_use]
pub fn build_file_highlights<S: BuildHasher>(
    file_diff: &FileDiff,
    expanded_contexts: &HashMap<HunkId, HunkContextExpansion, S>,
) -> FileHighlights {
    build_file_highlights_with_languages(file_diff, expanded_contexts, &LanguagesConfig::default())
}

/// Computes cached syntax highlights for `file_diff` using the shared built-in [`LanguageRegistry`]
/// while honoring configured `[languages.overrides]` glob mappings and `#!` shebang detection.
#[must_use]
pub fn build_file_highlights_with_languages<S: BuildHasher>(
    file_diff: &FileDiff,
    expanded_contexts: &HashMap<HunkId, HunkContextExpansion, S>,
    languages: &LanguagesConfig,
) -> FileHighlights {
    let compiled = languages.compile_overrides();
    build_file_highlights_with_compiled_overrides(file_diff, expanded_contexts, &compiled)
}

/// Computes cached syntax highlights for `file_diff` using a precompiled
/// [`CompiledLanguageOverrides`] matcher (avoiding per-file glob recompilation in TUI loops)
/// and `#!` shebang detection.
#[must_use]
pub fn build_file_highlights_with_compiled_overrides<S: BuildHasher>(
    file_diff: &FileDiff,
    expanded_contexts: &HashMap<HunkId, HunkContextExpansion, S>,
    overrides: &CompiledLanguageOverrides,
) -> FileHighlights {
    if file_diff.status == FileStatus::Binary || file_diff.hunks.is_empty() {
        return FileHighlights::default();
    }

    let Ok(registry) = LanguageRegistry::shared_defaults() else {
        return FileHighlights::default();
    };

    let after_path = file_diff.path.as_path();
    let before_path = file_diff.old_path.as_deref().unwrap_or(after_path);
    let after_source = file_diff.after_content();
    let before_source = file_diff.before_content();

    let after_resolved_id = resolve_side_highlight_id(
        registry,
        file_diff,
        after_path,
        overrides,
        after_source.as_deref(),
        false,
    );
    let before_resolved_id = resolve_side_highlight_id(
        registry,
        file_diff,
        before_path,
        overrides,
        before_source.as_deref(),
        true,
    );

    let new_active = after_resolved_id.is_some();
    let old_active = before_resolved_id.is_some();

    if !old_active && !new_active {
        return FileHighlights::default();
    }

    let ranges = collect_visible_line_ranges(file_diff, expanded_contexts);

    let new_lines = highlight_full_side(
        registry,
        after_path,
        after_resolved_id,
        after_source.as_deref(),
        &ranges.new,
    );
    let old_lines = highlight_full_side(
        registry,
        before_path,
        before_resolved_id,
        before_source.as_deref(),
        &ranges.old,
    );

    let mut hunk_lines = HashMap::new();
    let need_after_fallback = new_active && after_source.is_none();
    let need_before_fallback = old_active && before_source.is_none();
    if need_after_fallback || need_before_fallback {
        highlight_hunks_fallback(
            registry,
            before_path,
            before_resolved_id,
            after_path,
            after_resolved_id,
            file_diff,
            need_before_fallback,
            need_after_fallback,
            &mut hunk_lines,
        );
    }

    FileHighlights {
        old_active,
        new_active,
        old_lines,
        new_lines,
        hunk_lines,
    }
}

fn resolve_side_highlight_id(
    registry: &LanguageRegistry,
    file_diff: &FileDiff,
    path: &Path,
    overrides: &CompiledLanguageOverrides,
    source: Option<&str>,
    is_before: bool,
) -> Option<&'static str> {
    let hint = source.or_else(|| first_hunk_line_for_side(file_diff, is_before));
    resolve_highlight_pack(registry, path, overrides.resolve(path), hint).map(LanguageSupport::id)
}

fn resolve_highlight_pack<'a>(
    registry: &'a LanguageRegistry,
    path: &Path,
    override_id: Option<&str>,
    content_hint: Option<&str>,
) -> Option<&'a dyn LanguageSupport> {
    let pack = if let Some(id) = override_id {
        registry.get(id)
    } else if let Some(source) = content_hint {
        registry.for_path_and_content(path, source)
    } else {
        registry.for_path(path)
    }?;
    (pack.queries().highlights.is_some() || !pack.sub_languages().is_empty()).then_some(pack)
}

fn first_hunk_line_for_side(file_diff: &FileDiff, is_before: bool) -> Option<&str> {
    let first_hunk = file_diff.hunks.first()?;
    for line in &first_hunk.lines {
        let matches_line_one = if is_before {
            line.old_line_no == Some(1)
        } else {
            line.new_line_no == Some(1)
        };
        if matches_line_one {
            return Some(line.content.as_str());
        }
    }
    None
}

fn highlight_full_side(
    registry: &LanguageRegistry,
    path: &Path,
    language_id: Option<&str>,
    source: Option<&str>,
    ranges: &[(u32, u32)],
) -> HashMap<u32, Vec<LineHighlightSpan>> {
    let (Some(lang_id), Some(text)) = (language_id, source) else {
        return HashMap::new();
    };
    if ranges.is_empty() {
        return HashMap::new();
    }
    registry
        .parse_with_id_for_path(lang_id, path, text)
        .ok()
        .map_or_else(HashMap::new, |parsed| parsed.highlight_line_ranges(ranges))
}

struct VisibleLineRanges {
    old: Vec<(u32, u32)>,
    new: Vec<(u32, u32)>,
}

struct HunkRanges {
    old: Option<(u32, u32)>,
    new: Option<(u32, u32)>,
}

fn collect_visible_line_ranges<S: BuildHasher>(
    file_diff: &FileDiff,
    expanded_contexts: &HashMap<HunkId, HunkContextExpansion, S>,
) -> VisibleLineRanges {
    let is_deleted = file_diff.status == FileStatus::Deleted;
    let mut old_ranges = Vec::new();
    let mut new_ranges = Vec::new();

    for hunk in &file_diff.hunks {
        let ranges = collect_hunk_ranges(hunk, is_deleted, expanded_contexts.get(&hunk.id));
        if let Some(span) = ranges.old {
            old_ranges.push(span);
        }
        if let Some(span) = ranges.new {
            new_ranges.push(span);
        }
    }

    VisibleLineRanges {
        old: old_ranges,
        new: new_ranges,
    }
}

fn collect_hunk_ranges(
    hunk: &Hunk,
    is_deleted: bool,
    expansion: Option<&HunkContextExpansion>,
) -> HunkRanges {
    let mut old_span: Option<(u32, u32)> = None;
    let mut new_span: Option<(u32, u32)> = None;

    for line in &hunk.lines {
        if line.kind == DiffLineKind::Removed || is_deleted {
            extend_line_bounds(&mut old_span, line.old_line_no);
        }
        extend_line_bounds(&mut new_span, line.new_line_no);
    }

    if let Some(exp) = expansion {
        for line in exp.before_lines.iter().chain(&exp.after_lines) {
            if is_deleted {
                extend_line_bounds(&mut old_span, line.old_line_no);
            } else {
                extend_line_bounds(&mut new_span, line.new_line_no);
            }
        }
    }

    HunkRanges {
        old: old_span,
        new: new_span,
    }
}

fn extend_line_bounds(bounds: &mut Option<(u32, u32)>, line_no: Option<u32>) {
    let Some(no) = line_no else {
        return;
    };
    *bounds = Some(match *bounds {
        Some((min, max)) => (min.min(no), max.max(no)),
        None => (no, no),
    });
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal patch-only hunk highlight helper passes resolved language IDs for before/after sides"
)]
fn highlight_hunks_fallback(
    registry: &LanguageRegistry,
    before_path: &Path,
    before_language_id: Option<&str>,
    after_path: &Path,
    after_language_id: Option<&str>,
    file_diff: &FileDiff,
    need_before: bool,
    need_after: bool,
    out: &mut HashMap<(usize, usize), Vec<LineHighlightSpan>>,
) {
    for (hunk_idx, hunk) in file_diff.hunks.iter().enumerate() {
        if need_after {
            if let Some(lang_id) = after_language_id {
                highlight_hunk_side(registry, after_path, lang_id, hunk_idx, hunk, false, out);
            }
        }
        if need_before && hunk.lines.iter().any(|l| l.kind == DiffLineKind::Removed) {
            if let Some(lang_id) = before_language_id {
                highlight_hunk_side(registry, before_path, lang_id, hunk_idx, hunk, true, out);
            }
        }
    }
}

fn highlight_hunk_side(
    registry: &LanguageRegistry,
    path: &Path,
    language_id: &str,
    hunk_idx: usize,
    hunk: &Hunk,
    is_before: bool,
    out: &mut HashMap<(usize, usize), Vec<LineHighlightSpan>>,
) {
    let mut buffer = String::new();
    let mut line_map: Vec<(u32, usize)> = Vec::new();
    let mut synth_line = 0u32;

    for (line_idx, line) in hunk.lines.iter().enumerate() {
        let include = match line.kind {
            DiffLineKind::Context => true,
            DiffLineKind::Removed => is_before,
            DiffLineKind::Added => !is_before,
        };
        if !include {
            continue;
        }
        synth_line = synth_line.saturating_add(1);
        buffer.push_str(&line.content);
        buffer.push('\n');
        // Before-side fallback only needs to store Removed lines; after-side stores Context + Added.
        if !is_before || line.kind == DiffLineKind::Removed {
            line_map.push((synth_line, line_idx));
        }
    }

    if synth_line == 0 || line_map.is_empty() {
        return;
    }
    let Ok(parsed) = registry.parse_with_id_for_path(language_id, path, &buffer) else {
        return;
    };
    let per_line = parsed.highlight_line_ranges(&[(1, synth_line)]);
    for (line_no, line_idx) in line_map {
        if let Some(spans) = per_line.get(&line_no) {
            out.insert((hunk_idx, line_idx), spans.clone());
        }
    }
}

/// Converts raw source line text and line-relative [`LineHighlightSpan`]s into sanitized,
/// tab-expanded, terminal-width-truncated Ratatui [`Span`]s.
///
/// Returns `(spans, rendered_cell_width)` while guaranteeing zero panics on multi-byte UTF-8,
/// tabs, control characters, or narrow widths.
#[must_use]
pub fn render_highlighted_spans(
    raw_content: &str,
    line_spans: &[LineHighlightSpan],
    max_width: usize,
    base_style: Style,
    style_for_kind: impl FnMut(HighlightKind) -> Style,
) -> (Vec<Span<'static>>, usize) {
    render_diff_code_spans(
        raw_content,
        line_spans,
        0,
        max_width,
        base_style,
        None,
        style_for_kind,
    )
}

/// Converts raw source line text, syntax [`LineHighlightSpan`]s, a horizontal cell offset
/// (`scroll_x`), and an optional [`SearchHighlightOverlay`] into sanitized, tab-expanded,
/// terminal-width-clipped Ratatui [`Span`]s.
///
/// Returns `(spans, rendered_cell_width)` while guaranteeing zero panics on multi-byte UTF-8,
/// wide characters straddling `scroll_x`, tabs, control characters, or narrow widths.
#[must_use]
pub fn render_diff_code_spans(
    raw_content: &str,
    line_spans: &[LineHighlightSpan],
    scroll_x: usize,
    max_width: usize,
    base_style: Style,
    search_overlay: Option<SearchHighlightOverlay<'_>>,
    style_for_kind: impl FnMut(HighlightKind) -> Style,
) -> (Vec<Span<'static>>, usize) {
    render_diff_code_spans_with_intraline(
        raw_content,
        line_spans,
        scroll_x,
        max_width,
        base_style,
        None,
        search_overlay,
        style_for_kind,
    )
}

/// Converts raw source line text, syntax [`LineHighlightSpan`]s, optional intra-line diff
/// decorations ([`IntralineHighlightOverlay`]), horizontal cell offset (`scroll_x`), and an
/// optional [`SearchHighlightOverlay`] into sanitized, tab-expanded, width-clipped Ratatui
/// [`Span`]s.
///
/// Layer precedence (highest to lowest):
/// 1. In-diff `/` search match highlights (`search_overlay`)
/// 2. Intra-line token emphasis or leading-indentation dimming (`intraline_overlay`)
/// 3. Tree-sitter syntax foreground colors (`line_spans`)
/// 4. Base diff line style (`base_style`)
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "Pure span composer layers syntax, intra-line diff, search matches, and horizontal scroll in one pass"
)]
pub fn render_diff_code_spans_with_intraline(
    raw_content: &str,
    line_spans: &[LineHighlightSpan],
    scroll_x: usize,
    max_width: usize,
    base_style: Style,
    intraline_overlay: Option<IntralineHighlightOverlay<'_>>,
    search_overlay: Option<SearchHighlightOverlay<'_>>,
    mut style_for_kind: impl FnMut(HighlightKind) -> Style,
) -> (Vec<Span<'static>>, usize) {
    if max_width == 0 {
        return (Vec::new(), 0);
    }

    let probe_limit = scroll_x.saturating_add(max_width).saturating_add(1);
    let bounded_width = sanitized_width_bounded(raw_content, probe_limit);
    if bounded_width <= scroll_x {
        return (Vec::new(), 0);
    }

    let needs_truncation = bounded_width > scroll_x.saturating_add(max_width);
    if needs_truncation && max_width == 1 {
        return (vec![Span::styled("…", base_style)], 1);
    }

    let char_budget = if needs_truncation {
        max_width - 1
    } else {
        max_width
    };

    let mut acc = SpanAccumulator::new(char_budget, scroll_x);
    let mut span_idx = 0usize;
    let mut intraline_idx = 0usize;
    let mut match_idx = 0usize;

    for (byte_pos, ch) in raw_content.char_indices() {
        let active_kind = active_highlight_at(line_spans, &mut span_idx, byte_pos);
        let intraline_kind = intraline_overlay
            .and_then(|ov| active_intraline_at(ov.spans, &mut intraline_idx, byte_pos));

        let style = if let Some(search_style) =
            search_overlay.and_then(|ov| active_search_style(ov, &mut match_idx, byte_pos))
        {
            search_style
        } else {
            let mut styled = active_kind.map_or(base_style, &mut style_for_kind);
            if let (Some(ov), Some(kind)) = (intraline_overlay, intraline_kind) {
                styled = match kind {
                    IntralineSpanKind::Emphasis => {
                        ov.theme.apply_intraline_emphasis(styled, ov.diff_kind)
                    }
                    IntralineSpanKind::IndentDim => ov.theme.apply_intraline_indent_dim(styled),
                };
            }
            styled
        };
        if !acc.push_raw_char(ch, style, needs_truncation) {
            break;
        }
    }

    acc.finish(needs_truncation, base_style)
}

fn active_span_at<T, R>(
    spans: &[T],
    idx: &mut usize,
    byte_pos: usize,
    extract: impl Fn(&T) -> (usize, usize, R),
) -> Option<R> {
    while *idx < spans.len() && extract(&spans[*idx]).1 <= byte_pos {
        *idx += 1;
    }
    spans.get(*idx).and_then(|span| {
        let (start, end, val) = extract(span);
        (start <= byte_pos && byte_pos < end).then_some(val)
    })
}

fn active_intraline_at(
    spans: &[IntralineSpan],
    idx: &mut usize,
    byte_pos: usize,
) -> Option<IntralineSpanKind> {
    active_span_at(spans, idx, byte_pos, |s| (s.start_byte, s.end_byte, s.kind))
}

fn active_search_style(
    overlay: SearchHighlightOverlay<'_>,
    match_idx: &mut usize,
    byte_pos: usize,
) -> Option<Style> {
    while *match_idx < overlay.matches.len() && overlay.matches[*match_idx].end_byte <= byte_pos {
        *match_idx += 1;
    }
    let m = overlay.matches.get(*match_idx)?;
    if m.start_byte <= byte_pos && byte_pos < m.end_byte {
        if overlay.active_span == Some((m.start_byte, m.end_byte)) {
            Some(overlay.current_match_style)
        } else {
            Some(overlay.match_style)
        }
    } else {
        None
    }
}

fn active_highlight_at(
    line_spans: &[LineHighlightSpan],
    span_idx: &mut usize,
    byte_pos: usize,
) -> Option<HighlightKind> {
    active_span_at(line_spans, span_idx, byte_pos, |s| {
        (s.start_byte, s.end_byte, s.kind)
    })
}

struct SpanAccumulator {
    spans: Vec<Span<'static>>,
    current_text: String,
    current_style: Option<Style>,
    skipped_width: usize,
    scroll_x: usize,
    used_width: usize,
    budget: usize,
}

impl SpanAccumulator {
    const fn new(budget: usize, scroll_x: usize) -> Self {
        Self {
            spans: Vec::new(),
            current_text: String::new(),
            current_style: None,
            skipped_width: 0,
            scroll_x,
            used_width: 0,
            budget,
        }
    }

    /// Pushes one raw source char (expanding tabs, dropping control chars, and skipping `scroll_x`
    /// leading display cells). Returns `false` when the budget is exhausted and scanning should stop.
    fn push_raw_char(&mut self, ch: char, style: Style, needs_truncation: bool) -> bool {
        if ch == '\t' {
            for _ in 0..4 {
                if self.skipped_width < self.scroll_x {
                    self.skipped_width = self.skipped_width.saturating_add(1);
                    continue;
                }
                if self.used_width.saturating_add(1) > self.budget {
                    return false;
                }
                self.push_styled(' ', style);
                self.used_width = self.used_width.saturating_add(1);
            }
            return !(self.used_width >= self.budget && needs_truncation);
        }

        if ch.is_control() {
            return true;
        }

        let ch_width = char_display_width(ch);
        if self.skipped_width.saturating_add(ch_width) <= self.scroll_x {
            self.skipped_width = self.skipped_width.saturating_add(ch_width);
            return true;
        }

        if self.skipped_width < self.scroll_x {
            // Wide character straddles the horizontal scroll boundary: pad visible trailing cells
            // with spaces so subsequent characters align cleanly on column boundaries.
            let visible_tail = self.skipped_width.saturating_add(ch_width) - self.scroll_x;
            self.skipped_width = self.scroll_x;
            for _ in 0..visible_tail {
                if self.used_width.saturating_add(1) > self.budget {
                    return false;
                }
                self.push_styled(' ', style);
                self.used_width = self.used_width.saturating_add(1);
            }
            return !(self.used_width >= self.budget && needs_truncation);
        }

        if self.used_width.saturating_add(ch_width) > self.budget {
            return false;
        }
        self.push_styled(ch, style);
        self.used_width = self.used_width.saturating_add(ch_width);
        true
    }

    fn push_styled(&mut self, ch: char, style: Style) {
        match self.current_style {
            Some(active) if active == style => self.current_text.push(ch),
            Some(active) => {
                if !self.current_text.is_empty() {
                    self.spans
                        .push(Span::styled(std::mem::take(&mut self.current_text), active));
                }
                self.current_text.push(ch);
                self.current_style = Some(style);
            }
            None => {
                self.current_text.push(ch);
                self.current_style = Some(style);
            }
        }
    }

    fn finish(mut self, needs_truncation: bool, base_style: Style) -> (Vec<Span<'static>>, usize) {
        if let Some(style) = self.current_style {
            if !self.current_text.is_empty() {
                self.spans.push(Span::styled(self.current_text, style));
            }
        }
        if needs_truncation {
            self.spans.push(Span::styled("…", base_style));
            self.used_width = self.used_width.saturating_add(1);
        }
        (self.spans, self.used_width)
    }
}

fn sanitized_width_bounded(raw: &str, limit: usize) -> usize {
    if limit == 0 {
        return 0;
    }
    let bytes = raw.as_bytes();
    let prefix_len = bytes.len().min(limit);
    if bytes[..prefix_len]
        .iter()
        .all(|b| (0x20..=0x7e).contains(b))
    {
        return prefix_len;
    }
    let mut width = 0usize;
    for ch in raw.chars() {
        if ch == '\t' {
            width = width.saturating_add(4);
        } else if !ch.is_control() {
            width = width.saturating_add(char_display_width(ch));
        }
        if width >= limit {
            return limit;
        }
    }
    width
}

#[cfg(test)]
mod tests {
    use diffvet_langs::{HighlightKind, LineHighlightSpan};
    use ratatui::style::{Color, Modifier, Style};

    use crate::search::{SearchMatch, SearchMatchSide};

    use super::{SearchHighlightOverlay, render_diff_code_spans, render_highlighted_spans};

    #[test]
    fn horizontal_scroll_slices_wide_unicode_and_layers_search_highlights() {
        let raw = "let alpha = \"日本語_alpha_tail\";";
        let first_alpha = raw.find("alpha").unwrap();
        let second_alpha = raw.rfind("alpha").unwrap();
        let matches = vec![
            SearchMatch {
                row_index: 0,
                side: SearchMatchSide::Both,
                start_byte: first_alpha,
                end_byte: first_alpha + 5,
            },
            SearchMatch {
                row_index: 0,
                side: SearchMatchSide::Both,
                start_byte: second_alpha,
                end_byte: second_alpha + 5,
            },
        ];

        let base = Style::default().fg(Color::White);
        let match_style = Style::default().fg(Color::Black).bg(Color::Yellow);
        let current_style = Style::default()
            .fg(Color::Black)
            .bg(Color::Cyan)
            .add_modifier(Modifier::BOLD);
        let overlay = SearchHighlightOverlay {
            matches: &matches,
            active_span: Some((second_alpha, second_alpha + 5)),
            match_style,
            current_match_style: current_style,
        };

        // At scroll_x = 0 with full width, both matches receive distinct active/inactive styles.
        let (full_spans, _) =
            render_diff_code_spans(raw, &[], 0, 80, base, Some(overlay), |_| base);
        assert!(
            full_spans
                .iter()
                .any(|s| s.content == "alpha" && s.style == match_style)
        );
        assert!(
            full_spans
                .iter()
                .any(|s| s.content == "alpha" && s.style == current_style)
        );

        // Scrolling inside the middle of a 2-cell CJK glyph (`日` starts at col 13, width 2)
        // emits a single padding space without panicking and keeps the active match highlighted.
        let (scrolled, width) =
            render_diff_code_spans(raw, &[], 14, 14, base, Some(overlay), |_| base);
        let text: String = scrolled.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.starts_with(" 本語_alpha"), "scrolled text: {text:?}");
        assert!(text.ends_with('…'), "expected right ellipsis: {text:?}");
        assert_eq!(width, 14);
        assert!(
            scrolled
                .iter()
                .any(|s| s.content == "alpha" && s.style == current_style)
        );

        // Scrolling past the end of the line produces zero spans cleanly.
        let (past, past_w) =
            render_diff_code_spans(raw, &[], 200, 40, base, Some(overlay), |_| base);
        assert_eq!(past_w, 0);
        assert_eq!(past, Vec::new());
    }

    #[test]
    fn preserves_highlight_alignment_across_tabs_control_chars_and_unicode() {
        let raw = "\tlet\x1b msg = \"héllo 🚀\";";
        let let_start = raw.find("let").unwrap();
        let let_end = let_start + 3;
        let str_start = raw.find("\"héllo").unwrap();
        let str_end = raw.rfind('"').unwrap() + 1;

        let line_spans = vec![
            LineHighlightSpan {
                start_byte: let_start,
                end_byte: let_end,
                kind: HighlightKind::Keyword,
            },
            LineHighlightSpan {
                start_byte: str_start,
                end_byte: str_end,
                kind: HighlightKind::String,
            },
        ];

        let base = Style::default().fg(Color::White);
        let kw = Style::default().fg(Color::Magenta);
        let st = Style::default().fg(Color::Green);

        let (spans, width) =
            render_highlighted_spans(raw, &line_spans, 80, base, |kind| match kind {
                HighlightKind::Keyword => kw,
                HighlightKind::String => st,
                _ => base,
            });

        let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "    let msg = \"héllo 🚀\";");
        assert!(width > 20);
        assert!(spans.iter().any(|s| s.content == "let" && s.style == kw));
        assert!(
            spans
                .iter()
                .any(|s| s.content == "\"héllo 🚀\"" && s.style == st)
        );
    }

    #[test]
    fn truncates_highlighted_spans_cleanly_at_narrow_width() {
        let raw = "fn compute_very_long_name() {}";
        let line_spans = vec![
            LineHighlightSpan {
                start_byte: 0,
                end_byte: 2,
                kind: HighlightKind::Keyword,
            },
            LineHighlightSpan {
                start_byte: 3,
                end_byte: 25,
                kind: HighlightKind::Function,
            },
        ];

        let base = Style::default().fg(Color::White);
        let kw = Style::default().fg(Color::Magenta);
        let func = Style::default().fg(Color::Blue);

        let (spans, width) =
            render_highlighted_spans(raw, &line_spans, 10, base, |kind| match kind {
                HighlightKind::Keyword => kw,
                HighlightKind::Function => func,
                _ => base,
            });

        let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "fn comput…");
        assert_eq!(width, 10);
        assert_eq!(spans[0].style, kw);
        assert_eq!(spans[2].style, func);

        let (one, w1) = render_highlighted_spans(raw, &line_spans, 1, base, |_| kw);
        assert_eq!(w1, 1);
        assert_eq!(one[0].content, "…");

        let (zero, w0) = render_highlighted_spans(raw, &line_spans, 0, base, |_| kw);
        assert_eq!(w0, 0);
        assert_eq!(zero, Vec::new());
    }

    fn render_intraline_fixture(
        scroll_x: usize,
        width: usize,
    ) -> (Vec<ratatui::text::Span<'static>>, usize) {
        use diffvet_core::{DiffLineKind, ThemePreset};

        use crate::intraline::{IntralineSpan, IntralineSpanKind};
        use crate::theme::ResolvedTheme;

        use super::{IntralineHighlightOverlay, render_diff_code_spans_with_intraline};

        let theme = ResolvedTheme::from_preset(ThemePreset::Dark);
        let raw = "\tlet msg = \"日本語_fresh\";";
        let let_start = raw.find("let").unwrap();
        let str_start = raw.find("\"日本語").unwrap();
        let str_end = raw.rfind('"').unwrap() + 1;
        let fresh_start = raw.find("fresh").unwrap();

        let syntax_spans = [
            LineHighlightSpan {
                start_byte: let_start,
                end_byte: let_start + 3,
                kind: HighlightKind::Keyword,
            },
            LineHighlightSpan {
                start_byte: str_start,
                end_byte: str_end,
                kind: HighlightKind::String,
            },
        ];
        let intraline_spans = [
            IntralineSpan {
                start_byte: 0,
                end_byte: 1,
                kind: IntralineSpanKind::IndentDim,
            },
            IntralineSpan {
                start_byte: str_start,
                end_byte: str_end,
                kind: IntralineSpanKind::Emphasis,
            },
        ];
        let search_matches = [SearchMatch {
            row_index: 0,
            side: SearchMatchSide::Both,
            start_byte: fresh_start,
            end_byte: fresh_start + 5,
        }];
        let base = theme.diff_code_base_style(DiffLineKind::Added, false, true);
        let intraline = IntralineHighlightOverlay {
            spans: &intraline_spans,
            diff_kind: DiffLineKind::Added,
            theme: &theme,
        };
        let search = SearchHighlightOverlay {
            matches: &search_matches,
            active_span: Some((fresh_start, fresh_start + 5)),
            match_style: theme.search_match_style(),
            current_match_style: theme.search_current_match_style(),
        };
        render_diff_code_spans_with_intraline(
            raw,
            &syntax_spans,
            scroll_x,
            width,
            base,
            Some(intraline),
            Some(search),
            |hk| theme.syntax_style(hk, DiffLineKind::Added, false),
        )
    }

    #[test]
    fn layers_syntax_intraline_emphasis_indent_dim_and_search_across_tabs_and_wide_chars() {
        use diffvet_core::{ThemePreset, ThemeToken};

        use crate::theme::ResolvedTheme;

        let theme = ResolvedTheme::from_preset(ThemePreset::Dark);
        let emph_bg = Some(theme.color(ThemeToken::DiffAddEmphasisBg));

        let (spans, _) = render_intraline_fixture(0, 80);
        assert_eq!(spans[0].content, "    ");
        assert!(spans[0].style.add_modifier.contains(Modifier::DIM));
        assert_ne!(spans[0].style.bg, emph_bg);
        assert!(spans.iter().any(|s| s.content == "let"
            && s.style.fg == Some(theme.color(ThemeToken::SyntaxKeyword))
            && s.style.bg == Some(theme.color(ThemeToken::DiffAddBg))));
        assert!(spans.iter().any(|s| s.content == "\"日本語_"
            && s.style.fg == Some(theme.color(ThemeToken::SyntaxString))
            && s.style.bg == emph_bg));
        assert!(
            spans
                .iter()
                .any(|s| s.content == "fresh" && s.style == theme.search_current_match_style())
        );

        let (scrolled, w) = render_intraline_fixture(16, 16);
        let scrolled_text: String = scrolled.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            scrolled_text.starts_with(" 本語_fresh"),
            "scrolled text: {scrolled_text:?}"
        );
        assert_eq!(w, 13);
        assert_eq!(scrolled[0].style.bg, emph_bg);
    }
}
