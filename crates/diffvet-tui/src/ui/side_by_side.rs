//! Side-by-side split diff row pairing, auto-collapsing, layout metrics, and cell rendering.
//!
//! Inspired by Difftastic's smart side-by-side layout:
//! - Pairs unchanged context lines and aligned `-`/`+` line runs across left (old) and right (new)
//!   columns using the same order-preserving similarity alignment as [`crate::intraline`], zipping
//!   unmatched gaps positionally so replacements stay compact without wasting vertical space.
//! - Auto-collapses purely added or purely removed hunks/files (including pure-wrapper hunks whose
//!   unchanged re-indented interiors are folded) to a single full-width column.
//! - Computes exact per-column line-number gutter widths for `absolute`, `relative`, `hybrid`, and
//!   `off` modes and gracefully falls back to unified layout whenever the diff pane is too narrow.

use diffvet_core::{DiffLineKind, LineNumberMode};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::highlight::{
    FileHighlights, IntralineHighlightOverlay, SearchHighlightOverlay, render_diff_code_spans,
    render_diff_code_spans_with_intraline,
};
use crate::intraline::{FileIntralineDiff, pair_line_slices};
use crate::state::{DiffRow, SplitCell};
use crate::theme::ResolvedTheme;
use crate::ui::diff_pane::{GutterMetrics, format_opt_line_no};

/// Minimum inner diff-pane width (in terminal columns) required to render two side-by-side columns.
/// Below this threshold, side-by-side layout gracefully falls back to unified single-column view.
pub const MIN_SPLIT_PANE_WIDTH: usize = 60;

/// Minimum code-content width (in terminal columns) guaranteed for each column in side-by-side view.
pub const MIN_SPLIT_COLUMN_CONTENT_WIDTH: usize = 16;

/// Precomputed exact cell geometry for a side-by-side split diff pane of width `inner_width`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitLayoutMetrics {
    /// Active line-number gutter mode (`absolute`, `relative`, `hybrid`, or `off`).
    pub mode: LineNumberMode,
    /// Digit width for the left (old) line-number column.
    pub left_num_width: usize,
    /// Digit width for the right (new) line-number column.
    pub right_num_width: usize,
    /// Total rendered width of the left gutter including its `│` divider (`0` in `off` mode).
    pub left_gutter_width: usize,
    /// Total rendered width of the right gutter including its `│` divider (`0` in `off` mode).
    pub right_gutter_width: usize,
    /// Rendered code content width (in cells) for the left (old) column.
    pub left_content_width: usize,
    /// Rendered code content width (in cells) for the right (new) column.
    pub right_content_width: usize,
}

impl SplitLayoutMetrics {
    /// Computes exact side-by-side column geometry for a diff pane of `inner_width` cells given
    /// the file's line-number mode and line/row counts, returning `None` when the pane is too
    /// narrow to render two readable columns cleanly.
    #[must_use]
    pub fn for_file(
        inner_width: usize,
        mode: LineNumberMode,
        max_old: u32,
        max_new: u32,
        total_rows: usize,
    ) -> Option<Self> {
        let gutter = GutterMetrics::for_file(mode, max_old, max_new, total_rows);
        Self::compute(inner_width, gutter)
    }

    /// Computes exact side-by-side column geometry for `inner_width` and `gutter`, returning `None`
    /// when the diff pane is too narrow to render two readable columns cleanly.
    #[must_use]
    pub(crate) const fn compute(inner_width: usize, gutter: GutterMetrics) -> Option<Self> {
        if inner_width < MIN_SPLIT_PANE_WIDTH {
            return None;
        }

        let (left_num_width, right_num_width, left_gutter_width, right_gutter_width) =
            match gutter.mode {
                LineNumberMode::Absolute => (
                    gutter.old_width,
                    gutter.new_width,
                    gutter.old_width + 1,
                    gutter.new_width + 1,
                ),
                LineNumberMode::Relative => (
                    gutter.rel_width,
                    gutter.rel_width,
                    gutter.rel_width + 1,
                    gutter.rel_width + 1,
                ),
                LineNumberMode::Hybrid => {
                    let lw = if gutter.old_width > gutter.rel_width {
                        gutter.old_width
                    } else {
                        gutter.rel_width
                    };
                    let rw = if gutter.new_width > gutter.rel_width {
                        gutter.new_width
                    } else {
                        gutter.rel_width
                    };
                    (lw, rw, lw + 1, rw + 1)
                }
                LineNumberMode::Off | _ => (0, 0, 0, 0),
            };

        // Fixed cells per row:
        // [cursor:1][left_gutter][left_sign:1][left_code][center_div:1][right_gutter][right_sign:1][right_code]
        let fixed = 1 + left_gutter_width + 1 + 1 + right_gutter_width + 1;
        if inner_width <= fixed {
            return None;
        }
        let remaining = inner_width - fixed;
        let left_content_width = remaining / 2;
        let right_content_width = remaining - left_content_width;
        if left_content_width < MIN_SPLIT_COLUMN_CONTENT_WIDTH
            || right_content_width < MIN_SPLIT_COLUMN_CONTENT_WIDTH
        {
            return None;
        }

        Some(Self {
            mode: gutter.mode,
            left_num_width,
            right_num_width,
            left_gutter_width,
            right_gutter_width,
            left_content_width,
            right_content_width,
        })
    }

    /// Returns the narrower code-column width (used as the horizontal-scroll viewport budget).
    #[must_use]
    pub const fn min_content_width(self) -> usize {
        if self.left_content_width < self.right_content_width {
            self.left_content_width
        } else {
            self.right_content_width
        }
    }
}

/// Returns `true` when a diff pane of `inner_width` cells can render side-by-side columns cleanly
/// for the given `gutter` metrics.
#[must_use]
pub(crate) const fn can_render_split(inner_width: usize, gutter: GutterMetrics) -> bool {
    SplitLayoutMetrics::compute(inner_width, gutter).is_some()
}

struct LineWithAnnotations {
    hunk_index: usize,
    cell: SplitCell,
    annotations: Vec<DiffRow>,
}

fn hunk_has_both_sides(rows: &[DiffRow]) -> bool {
    let mut has_removed = false;
    let mut has_added = false;
    for row in rows {
        match row {
            DiffRow::DiffLine {
                kind: DiffLineKind::Removed,
                ..
            } => has_removed = true,
            DiffRow::DiffLine {
                kind: DiffLineKind::Added,
                ..
            } => has_added = true,
            _ => {}
        }
        if has_removed && has_added {
            return true;
        }
    }
    false
}

fn split_context_row(
    hunk_index: usize,
    line_index: usize,
    old_line_no: Option<u32>,
    new_line_no: Option<u32>,
    content: String,
) -> DiffRow {
    DiffRow::SplitLine {
        hunk_index,
        left: Some(SplitCell {
            line_index,
            kind: DiffLineKind::Context,
            line_no: old_line_no,
            content: content.clone(),
        }),
        right: Some(SplitCell {
            line_index,
            kind: DiffLineKind::Context,
            line_no: new_line_no,
            content,
        }),
    }
}

/// Transforms a single hunk's unified body rows into paired side-by-side rows.
///
/// Returns `(rows, is_split)`:
/// - Purely added, purely removed, or context-only hunks (zero emitted `Removed` or zero emitted
///   `Added` lines, including pure-wrapper hunks whose unchanged interior is folded) auto-collapse
///   to single full-width column and return `(hunk_rows, false)`.
/// - Mixed hunks containing both removals and additions return paired [`DiffRow::SplitLine`] rows
///   with all attached [`DiffRow::InlineFinding`] and [`DiffRow::InlineComment`] rows preserved
///   directly beneath their paired line and `is_split = true`.
#[must_use]
pub(crate) fn transform_hunk_rows(hunk_rows: Vec<DiffRow>) -> (Vec<DiffRow>, bool) {
    if !hunk_has_both_sides(&hunk_rows) {
        return (hunk_rows, false);
    }

    let mut out = Vec::with_capacity(hunk_rows.len());
    let mut iter = hunk_rows.into_iter().peekable();

    while let Some(row) = iter.next() {
        match row {
            DiffRow::DiffLine {
                hunk_index,
                line_index,
                kind: DiffLineKind::Context,
                old_line_no,
                new_line_no,
                content,
            } => out.push(split_context_row(
                hunk_index,
                line_index,
                old_line_no,
                new_line_no,
                content,
            )),
            DiffRow::DiffLine {
                hunk_index,
                line_index,
                kind: DiffLineKind::Removed,
                old_line_no,
                content,
                ..
            } => {
                let first_removed = LineWithAnnotations {
                    hunk_index,
                    cell: SplitCell {
                        line_index,
                        kind: DiffLineKind::Removed,
                        line_no: old_line_no,
                        content,
                    },
                    annotations: drain_line_annotations(&mut iter),
                };
                let (removed_run, added_run) = collect_change_run(first_removed, &mut iter);
                emit_paired_change_run(removed_run, added_run, &mut out);
            }
            DiffRow::DiffLine {
                hunk_index,
                line_index,
                kind: DiffLineKind::Added,
                new_line_no,
                content,
                ..
            } => {
                let annotations = drain_line_annotations(&mut iter);
                out.push(DiffRow::SplitLine {
                    hunk_index,
                    left: None,
                    right: Some(SplitCell {
                        line_index,
                        kind: DiffLineKind::Added,
                        line_no: new_line_no,
                        content,
                    }),
                });
                out.extend(annotations);
            }
            other => out.push(other),
        }
    }

    (out, true)
}

fn collect_change_run<I>(
    first_removed: LineWithAnnotations,
    iter: &mut std::iter::Peekable<I>,
) -> (Vec<LineWithAnnotations>, Vec<LineWithAnnotations>)
where
    I: Iterator<Item = DiffRow>,
{
    let mut removed_run = vec![first_removed];
    drain_lines_of_kind(DiffLineKind::Removed, iter, &mut removed_run);
    let mut added_run = Vec::new();
    drain_lines_of_kind(DiffLineKind::Added, iter, &mut added_run);
    (removed_run, added_run)
}

fn drain_lines_of_kind<I>(
    target_kind: DiffLineKind,
    iter: &mut std::iter::Peekable<I>,
    out: &mut Vec<LineWithAnnotations>,
) where
    I: Iterator<Item = DiffRow>,
{
    while let Some(DiffRow::DiffLine { kind, .. }) = iter.peek() {
        if *kind != target_kind {
            break;
        }
        if let Some(DiffRow::DiffLine {
            hunk_index,
            line_index,
            old_line_no,
            new_line_no,
            content,
            ..
        }) = iter.next()
        {
            let line_no = if target_kind == DiffLineKind::Removed {
                old_line_no
            } else {
                new_line_no
            };
            out.push(LineWithAnnotations {
                hunk_index,
                cell: SplitCell {
                    line_index,
                    kind: target_kind,
                    line_no,
                    content,
                },
                annotations: drain_line_annotations(iter),
            });
        }
    }
}

fn drain_line_annotations<I>(iter: &mut std::iter::Peekable<I>) -> Vec<DiffRow>
where
    I: Iterator<Item = DiffRow>,
{
    let mut annotations = Vec::new();
    while matches!(
        iter.peek(),
        Some(DiffRow::InlineFinding { .. } | DiffRow::InlineComment { .. })
    ) {
        if let Some(row) = iter.next() {
            annotations.push(row);
        }
    }
    annotations
}

/// Pairs a contiguous `removed_run` and `added_run` into [`DiffRow::SplitLine`] rows.
///
/// Order-preserving similarity anchors (shared with [`crate::intraline`]) keep matching lines
/// aligned horizontally so intra-line token highlights sit directly across from each other, while
/// unmatched sub-runs between anchors are zipped positionally to keep replacements compact.
fn emit_paired_change_run(
    removed_run: Vec<LineWithAnnotations>,
    added_run: Vec<LineWithAnnotations>,
    out: &mut Vec<DiffRow>,
) {
    let anchors = if removed_run.is_empty() || added_run.is_empty() {
        Vec::new()
    } else {
        let rem_texts: Vec<&str> = removed_run
            .iter()
            .map(|item| item.cell.content.as_str())
            .collect();
        let add_texts: Vec<&str> = added_run
            .iter()
            .map(|item| item.cell.content.as_str())
            .collect();
        pair_line_slices(&rem_texts, &add_texts)
    };

    let mut rem_slots: Vec<Option<LineWithAnnotations>> =
        removed_run.into_iter().map(Some).collect();
    let mut add_slots: Vec<Option<LineWithAnnotations>> = added_run.into_iter().map(Some).collect();

    let mut r_pos = 0usize;
    let mut a_pos = 0usize;

    for (anchor_r, anchor_a) in anchors {
        emit_positional_gap(
            &mut rem_slots,
            r_pos..anchor_r,
            &mut add_slots,
            a_pos..anchor_a,
            out,
        );
        emit_split_pair(rem_slots[anchor_r].take(), add_slots[anchor_a].take(), out);
        r_pos = anchor_r + 1;
        a_pos = anchor_a + 1;
    }

    let rem_len = rem_slots.len();
    let add_len = add_slots.len();
    emit_positional_gap(
        &mut rem_slots,
        r_pos..rem_len,
        &mut add_slots,
        a_pos..add_len,
        out,
    );
}

fn emit_positional_gap(
    rem_slots: &mut [Option<LineWithAnnotations>],
    rem_range: std::ops::Range<usize>,
    add_slots: &mut [Option<LineWithAnnotations>],
    add_range: std::ops::Range<usize>,
    out: &mut Vec<DiffRow>,
) {
    let rem_count = rem_range.end.saturating_sub(rem_range.start);
    let add_count = add_range.end.saturating_sub(add_range.start);
    let steps = rem_count.max(add_count);
    for offset in 0..steps {
        let left = if offset < rem_count {
            rem_slots[rem_range.start + offset].take()
        } else {
            None
        };
        let right = if offset < add_count {
            add_slots[add_range.start + offset].take()
        } else {
            None
        };
        emit_split_pair(left, right, out);
    }
}

fn emit_split_pair(
    left: Option<LineWithAnnotations>,
    right: Option<LineWithAnnotations>,
    out: &mut Vec<DiffRow>,
) {
    let hunk_index = left
        .as_ref()
        .map(|l| l.hunk_index)
        .or_else(|| right.as_ref().map(|r| r.hunk_index));
    let Some(hunk_index) = hunk_index else {
        return;
    };

    let (left_cell, left_ann) = match left {
        Some(item) => (Some(item.cell), item.annotations),
        None => (None, Vec::new()),
    };
    let (right_cell, right_ann) = match right {
        Some(item) => (Some(item.cell), item.annotations),
        None => (None, Vec::new()),
    };

    out.push(DiffRow::SplitLine {
        hunk_index,
        left: left_cell,
        right: right_cell,
    });

    let mut emitted_findings = Vec::new();
    let mut emitted_comments = Vec::new();
    for ann in left_ann.into_iter().chain(right_ann) {
        match ann {
            DiffRow::InlineFinding { finding_index, .. } => {
                if !emitted_findings.contains(&finding_index) {
                    emitted_findings.push(finding_index);
                    out.push(ann);
                }
            }
            DiffRow::InlineComment { comment_id, .. } => {
                if !emitted_comments.contains(&comment_id) {
                    emitted_comments.push(comment_id);
                    out.push(ann);
                }
            }
            other => out.push(other),
        }
    }
}

/// Renders a paired [`DiffRow::SplitLine`] row across left (old) and right (new) columns.
#[expect(
    clippy::too_many_arguments,
    reason = "Pure side-by-side row renderer composes gutters, syntax, intra-line diff, and per-side search overlays"
)]
pub(crate) fn render_split_line(
    hunk_index: usize,
    left: Option<&SplitCell>,
    right: Option<&SplitCell>,
    row_idx: usize,
    cursor_row: usize,
    scroll_x: usize,
    layout: SplitLayoutMetrics,
    highlights: Option<&FileHighlights>,
    intraline: Option<&FileIntralineDiff>,
    left_search: Option<SearchHighlightOverlay<'_>>,
    right_search: Option<SearchHighlightOverlay<'_>>,
    left_dimmed: bool,
    right_dimmed: bool,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let is_cursor = row_idx == cursor_row;
    let mut spans = vec![Span::styled(
        if is_cursor { "▸" } else { " " },
        theme.line_number_style(is_cursor),
    )];
    let paired_old_no = left.and_then(|c| c.line_no);
    let paired_new_no = right.and_then(|c| c.line_no);
    let shared = SplitColumnRenderCtx {
        hunk_index,
        paired_old_no,
        paired_new_no,
        row_idx,
        cursor_row,
        scroll_x,
        mode: layout.mode,
        highlights,
        intraline,
        theme,
    };

    append_split_half(
        &mut spans,
        left,
        paired_old_no,
        true,
        layout.left_num_width,
        layout.left_content_width,
        left_search,
        left_dimmed,
        shared,
    );
    spans.push(Span::styled("│", theme.gutter_divider_style(is_cursor)));
    append_split_half(
        &mut spans,
        right,
        paired_new_no,
        right.is_some(),
        layout.right_num_width,
        layout.right_content_width,
        right_search,
        right_dimmed,
        shared,
    );
    Line::from(spans)
}

#[derive(Clone, Copy)]
struct SplitColumnRenderCtx<'a> {
    hunk_index: usize,
    paired_old_no: Option<u32>,
    paired_new_no: Option<u32>,
    row_idx: usize,
    cursor_row: usize,
    scroll_x: usize,
    mode: LineNumberMode,
    highlights: Option<&'a FileHighlights>,
    intraline: Option<&'a FileIntralineDiff>,
    theme: &'a ResolvedTheme,
}

#[expect(
    clippy::too_many_arguments,
    reason = "Renders one side (gutter + sign + code + fill) of a SplitLine row"
)]
fn append_split_half(
    spans: &mut Vec<Span<'static>>,
    cell: Option<&SplitCell>,
    line_no: Option<u32>,
    show_relative_on_cell: bool,
    num_width: usize,
    col_width: usize,
    search_overlay: Option<SearchHighlightOverlay<'_>>,
    dimmed: bool,
    ctx: SplitColumnRenderCtx<'_>,
) {
    append_side_gutter_spans(
        spans,
        line_no,
        show_relative_on_cell,
        ctx.row_idx,
        ctx.cursor_row,
        ctx.mode,
        num_width,
        ctx.theme,
    );
    append_split_cell_spans(
        spans,
        ctx.hunk_index,
        cell,
        ctx.paired_old_no,
        ctx.paired_new_no,
        ctx.row_idx == ctx.cursor_row,
        ctx.scroll_x,
        col_width,
        ctx.highlights,
        ctx.intraline,
        search_overlay,
        dimmed,
        ctx.theme,
    );
}

/// Renders a dimmed context row (`ExpandedContext` `·` or `ReindentedLine` `≈`) symmetrically
/// across both left and right columns inside a split hunk.
#[expect(
    clippy::too_many_arguments,
    reason = "Pure symmetric dimmed-context renderer mirrors render_split_line column geometry"
)]
pub(crate) fn render_split_dimmed_context_line(
    old_line_no: Option<u32>,
    new_line_no: Option<u32>,
    content: &str,
    marker: &'static str,
    row_idx: usize,
    cursor_row: usize,
    scroll_x: usize,
    layout: SplitLayoutMetrics,
    highlights: Option<&FileHighlights>,
    search_overlay: Option<SearchHighlightOverlay<'_>>,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let is_cursor = row_idx == cursor_row;
    let mut spans = vec![Span::styled(
        if is_cursor { "▸" } else { " " },
        theme.line_number_style(is_cursor),
    )];

    let syntax_active =
        highlights.is_some_and(|h| h.is_active_for_expanded(old_line_no, new_line_no));
    let line_spans = highlights.map_or(&[][..], |h| {
        h.for_expanded_context(old_line_no, new_line_no)
    });
    let row_bg = theme.diff_row_bg(DiffLineKind::Context, is_cursor);
    let mut marker_style = theme.muted_style();
    if let Some(bg) = row_bg {
        marker_style = marker_style.bg(bg);
    }
    let base_style = if is_cursor {
        theme.diff_code_base_style(DiffLineKind::Context, true, syntax_active)
    } else if syntax_active {
        theme
            .diff_code_base_style(DiffLineKind::Context, false, true)
            .add_modifier(Modifier::DIM)
    } else {
        theme.muted_style()
    };

    let shared = DimmedColumnCtx {
        content,
        marker,
        marker_style,
        base_style,
        row_bg,
        line_spans,
        row_idx,
        cursor_row,
        scroll_x,
        mode: layout.mode,
        search_overlay,
        theme,
    };

    append_dimmed_context_half(
        &mut spans,
        old_line_no,
        layout.left_num_width,
        layout.left_content_width,
        shared,
    );
    spans.push(Span::styled("│", theme.gutter_divider_style(is_cursor)));
    append_dimmed_context_half(
        &mut spans,
        new_line_no,
        layout.right_num_width,
        layout.right_content_width,
        shared,
    );
    Line::from(spans)
}

#[derive(Clone, Copy)]
struct DimmedColumnCtx<'a> {
    content: &'a str,
    marker: &'static str,
    marker_style: Style,
    base_style: Style,
    row_bg: Option<ratatui::style::Color>,
    line_spans: &'a [diffvet_langs::LineHighlightSpan],
    row_idx: usize,
    cursor_row: usize,
    scroll_x: usize,
    mode: LineNumberMode,
    search_overlay: Option<SearchHighlightOverlay<'a>>,
    theme: &'a ResolvedTheme,
}

fn append_dimmed_context_half(
    spans: &mut Vec<Span<'static>>,
    line_no: Option<u32>,
    num_width: usize,
    col_width: usize,
    ctx: DimmedColumnCtx<'_>,
) {
    let is_cursor = ctx.row_idx == ctx.cursor_row;
    append_side_gutter_spans(
        spans,
        line_no,
        true,
        ctx.row_idx,
        ctx.cursor_row,
        ctx.mode,
        num_width,
        ctx.theme,
    );
    spans.push(Span::styled(ctx.marker, ctx.marker_style));
    let (code_spans, used) = render_diff_code_spans(
        ctx.content,
        ctx.line_spans,
        ctx.scroll_x,
        col_width,
        ctx.base_style,
        ctx.search_overlay,
        |hk| ctx.theme.expanded_context_syntax_style(hk, is_cursor),
    );
    spans.extend(code_spans);
    pad_column_cells(spans, used, col_width, ctx.row_bg);
}

#[expect(
    clippy::too_many_arguments,
    reason = "Pure single-column gutter helper handles all four LineNumberMode variants cleanly"
)]
fn append_side_gutter_spans(
    spans: &mut Vec<Span<'static>>,
    line_no: Option<u32>,
    show_relative_on_cell: bool,
    row_idx: usize,
    cursor_row: usize,
    mode: LineNumberMode,
    num_width: usize,
    theme: &ResolvedTheme,
) {
    if mode == LineNumberMode::Off || num_width == 0 {
        return;
    }

    let is_cursor = row_idx == cursor_row;
    let num_style = theme.line_number_style(is_cursor);
    let div_style = theme.gutter_divider_style(is_cursor);

    let text = match mode {
        LineNumberMode::Absolute => format_opt_line_no(line_no, num_width),
        LineNumberMode::Relative => {
            if show_relative_on_cell {
                let rel = row_idx.abs_diff(cursor_row);
                format!("{rel:>num_width$}")
            } else {
                " ".repeat(num_width)
            }
        }
        LineNumberMode::Hybrid => {
            if is_cursor {
                format_opt_line_no(line_no, num_width)
            } else if show_relative_on_cell {
                let rel = row_idx.abs_diff(cursor_row);
                format!("{rel:>num_width$}")
            } else {
                " ".repeat(num_width)
            }
        }
        LineNumberMode::Off | _ => return,
    };

    spans.push(Span::styled(text, num_style));
    spans.push(Span::styled("│", div_style));
}

#[expect(
    clippy::too_many_arguments,
    reason = "Pure cell renderer handles both populated diff cells and empty filler cells"
)]
fn append_split_cell_spans(
    spans: &mut Vec<Span<'static>>,
    hunk_index: usize,
    cell: Option<&SplitCell>,
    paired_old_no: Option<u32>,
    paired_new_no: Option<u32>,
    is_cursor: bool,
    scroll_x: usize,
    col_width: usize,
    highlights: Option<&FileHighlights>,
    intraline: Option<&FileIntralineDiff>,
    search_overlay: Option<SearchHighlightOverlay<'_>>,
    dimmed: bool,
    theme: &ResolvedTheme,
) {
    let Some(cell) = cell else {
        // Empty filler half-cell opposite a pure addition or pure deletion inside a mixed hunk.
        spans.push(Span::raw(" "));
        spans.push(Span::raw(" ".repeat(col_width)));
        return;
    };

    let sign = match cell.kind {
        DiffLineKind::Added => "+",
        DiffLineKind::Removed => "-",
        DiffLineKind::Context => " ",
    };
    let mut sign_style = theme.diff_sign_style(cell.kind, is_cursor);
    if dimmed && !is_cursor {
        sign_style = sign_style.add_modifier(Modifier::DIM);
    }
    spans.push(Span::styled(sign, sign_style));

    let (old_no, new_no) = match cell.kind {
        DiffLineKind::Removed => (cell.line_no, None),
        DiffLineKind::Added => (None, cell.line_no),
        DiffLineKind::Context => (paired_old_no, paired_new_no),
    };

    let syntax_active = highlights.is_some_and(|h| h.is_active_for(cell.kind));
    let line_spans = highlights.map_or(&[][..], |h| {
        h.for_diff_line(hunk_index, cell.line_index, cell.kind, old_no, new_no)
    });
    let mut base_code_style = theme.diff_code_base_style(cell.kind, is_cursor, syntax_active);
    if dimmed && !is_cursor {
        base_code_style = base_code_style.add_modifier(Modifier::DIM);
    }

    let intraline_overlay = if cell.kind == DiffLineKind::Context {
        None
    } else {
        intraline
            .map(|il| il.for_diff_line(hunk_index, cell.line_index))
            .filter(|il_spans| !il_spans.is_empty())
            .map(|il_spans| IntralineHighlightOverlay {
                spans: il_spans,
                diff_kind: cell.kind,
                theme,
            })
    };

    let (code_spans, used_width) = render_diff_code_spans_with_intraline(
        &cell.content,
        line_spans,
        scroll_x,
        col_width,
        base_code_style,
        intraline_overlay,
        search_overlay,
        |hk| {
            let style = theme.syntax_style(hk, cell.kind, is_cursor);
            if dimmed && !is_cursor {
                style.add_modifier(Modifier::DIM)
            } else {
                style
            }
        },
    );
    spans.extend(code_spans);

    let row_bg = theme.diff_row_bg(cell.kind, is_cursor);
    pad_column_cells(spans, used_width, col_width, row_bg);
}

fn pad_column_cells(
    spans: &mut Vec<Span<'static>>,
    used_width: usize,
    col_width: usize,
    row_bg: Option<ratatui::style::Color>,
) {
    if used_width >= col_width {
        return;
    }
    let pad = " ".repeat(col_width - used_width);
    if let Some(bg) = row_bg {
        spans.push(Span::styled(pad, Style::default().bg(bg)));
    } else {
        spans.push(Span::raw(pad));
    }
}

#[cfg(test)]
mod tests {
    use diffvet_core::{DiffLineKind, LineNumberMode};

    use crate::state::DiffRow;
    use crate::ui::diff_pane::GutterMetrics;

    use super::{
        MIN_SPLIT_COLUMN_CONTENT_WIDTH, MIN_SPLIT_PANE_WIDTH, SplitLayoutMetrics, can_render_split,
        transform_hunk_rows,
    };

    fn diff_row(
        line_index: usize,
        kind: DiffLineKind,
        old: Option<u32>,
        new: Option<u32>,
        content: &str,
    ) -> DiffRow {
        DiffRow::DiffLine {
            hunk_index: 0,
            line_index,
            kind,
            old_line_no: old,
            new_line_no: new,
            content: content.to_owned(),
        }
    }

    #[test]
    fn pure_add_and_pure_delete_hunks_auto_collapse_to_single_column() {
        let pure_add = vec![
            diff_row(0, DiffLineKind::Context, Some(1), Some(1), "fn main() {"),
            diff_row(
                1,
                DiffLineKind::Added,
                None,
                Some(2),
                "    println!(\"hi\");",
            ),
            diff_row(2, DiffLineKind::Context, Some(2), Some(3), "}"),
        ];
        let (rows, is_split) = transform_hunk_rows(pure_add.clone());
        assert!(!is_split);
        assert_eq!(rows, pure_add);

        let pure_del = vec![
            diff_row(0, DiffLineKind::Removed, Some(1), None, "old_call();"),
            diff_row(1, DiffLineKind::Removed, Some(2), None, "old_call_2();"),
        ];
        let (rows, is_split) = transform_hunk_rows(pure_del.clone());
        assert!(!is_split);
        assert_eq!(rows, pure_del);
    }

    #[test]
    fn mixed_hunk_aligns_similar_lines_and_preserves_inline_annotations() {
        let input = vec![
            diff_row(0, DiffLineKind::Context, Some(1), Some(1), "fn calc() {"),
            diff_row(
                1,
                DiffLineKind::Removed,
                Some(2),
                None,
                "    let total = base + 1;",
            ),
            DiffRow::InlineFinding {
                hunk_index: Some(0),
                finding_index: 7,
            },
            diff_row(
                2,
                DiffLineKind::Added,
                None,
                Some(2),
                "    // compute updated total",
            ),
            diff_row(
                3,
                DiffLineKind::Added,
                None,
                Some(3),
                "    let total = base + 2;",
            ),
            DiffRow::InlineComment {
                hunk_index: Some(0),
                comment_id: 3,
            },
            diff_row(4, DiffLineKind::Context, Some(3), Some(4), "}"),
        ];

        let (rows, is_split) = transform_hunk_rows(input);
        assert!(is_split);
        // Expected order:
        // 0: Context (`fn calc() {` | `fn calc() {`)
        // 1: Added comment (`None` | `// compute updated total`) — aligned before similar pair!
        // 2: Paired (`let total = base + 1;` | `let total = base + 2;`)
        // 3: InlineFinding(7)
        // 4: InlineComment(3)
        // 5: Context (`}` | `}`)
        assert_eq!(rows.len(), 6);
        assert!(matches!(
            &rows[1],
            DiffRow::SplitLine {
                left: None,
                right: Some(r),
                ..
            } if r.content.contains("compute updated total")
        ));
        assert!(matches!(
            &rows[2],
            DiffRow::SplitLine {
                left: Some(l),
                right: Some(r),
                ..
            } if l.content.contains("base + 1") && r.content.contains("base + 2")
        ));
        assert!(matches!(
            rows[3],
            DiffRow::InlineFinding {
                finding_index: 7,
                ..
            }
        ));
        assert!(matches!(
            rows[4],
            DiffRow::InlineComment { comment_id: 3, .. }
        ));
    }

    #[test]
    fn dissimilar_replacement_zips_positionally_without_wasted_rows() {
        let input = vec![
            diff_row(0, DiffLineKind::Removed, Some(10), None, "alpha();"),
            diff_row(
                1,
                DiffLineKind::Added,
                None,
                Some(10),
                "completely_unrelated_xyz();",
            ),
        ];
        let (rows, is_split) = transform_hunk_rows(input);
        assert!(is_split);
        assert_eq!(rows.len(), 1);
        assert!(matches!(
            &rows[0],
            DiffRow::SplitLine {
                left: Some(l),
                right: Some(r),
                ..
            } if l.content == "alpha();" && r.content == "completely_unrelated_xyz();"
        ));
    }

    #[test]
    fn split_layout_metrics_exact_sum_and_narrow_fallback() {
        for mode in [
            LineNumberMode::Absolute,
            LineNumberMode::Relative,
            LineNumberMode::Hybrid,
            LineNumberMode::Off,
        ] {
            let gutter = GutterMetrics::for_file(mode, 1200, 1250, 500);
            assert!(!can_render_split(MIN_SPLIT_PANE_WIDTH - 1, gutter));
            assert!(!can_render_split(20, gutter));

            for width in [60usize, 80, 100, 141] {
                let metrics = SplitLayoutMetrics::compute(width, gutter).expect("fits split");
                assert!(metrics.left_content_width >= MIN_SPLIT_COLUMN_CONTENT_WIDTH);
                assert!(metrics.right_content_width >= MIN_SPLIT_COLUMN_CONTENT_WIDTH);
                let total = 1
                    + metrics.left_gutter_width
                    + 1
                    + metrics.left_content_width
                    + 1
                    + metrics.right_gutter_width
                    + 1
                    + metrics.right_content_width;
                assert_eq!(
                    total, width,
                    "exact row cell budget for mode={mode:?} w={width}"
                );
            }
        }
    }
}
