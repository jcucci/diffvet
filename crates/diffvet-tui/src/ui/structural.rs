//! Dedicated Ratatui renderer for opt-in structural Tree-diff mode (`--structural` / `T`).
//!
//! Dispatched cleanly from [`crate::ui::diff_pane::render`] when structural mode is enabled:
//! - Renders a `[TREE]` title badge when structural AST diffing is active, or `[TREE: fallback]`
//!   paired with a subtle 1-line fallback notice banner when a file exceeds `graph_limit`,
//!   `parse_error_limit`, `max_file_bytes`, or has an unsupported language.
//! - Applies AST-derived novel-token emphasis spans directly to changed tokens & delimiters
//!   while dimming purely reformatted/rewrapped lines (`≈`) that have zero novel AST tokens.
//! - Preserves exact 1-based before/after line coordinates across unified and side-by-side
//!   layouts so comments (`path:Lstart-Lend`), smell triage (`f`/`d`), search, sticky breadcrumbs,
//!   and checkpoints operate identically to standard diff mode.

use diffvet_core::{
    DiffLineKind, FileAnalysis, FileStatus, LineNumberMode, RuleSeverity, ThemeToken,
};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

use crate::highlight::{
    FileHighlights, IntralineHighlightOverlay, SearchHighlightOverlay,
    render_diff_code_spans_with_intraline,
};
use crate::search::SearchMatchSide;
use crate::state::{AppState, DiffRow, FocusPane, SplitCell};
use crate::structural::{FileStructuralDiff, StructuralFileView, format_fallback_notice};
use crate::theme::ResolvedTheme;
use crate::ui::diff_pane::{
    GutterMetrics, RowRenderCtx, append_gutter_spans, format_opt_line_no,
    render_optional_breadcrumb, render_row, search_overlay_for_row, search_overlay_for_row_side,
};
use crate::ui::side_by_side::SplitLayoutMetrics;
use crate::ui::{border_type, sanitize_display_text, truncate_right};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StructuralBadge {
    Active,
    Fallback,
}

/// Renders the diff pane in opt-in structural tree-diff mode (or standard diff with a subtle
/// fallback notice when the current file tripped a safety valve or is unsupported).
pub fn render(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    let focused = state.focus() == FocusPane::Diff;
    let inner_width_est = usize::from(area.width.saturating_sub(2));
    state.sync_diff_layout_for_pane_width(inner_width_est);

    let fallback_banner = state
        .selected_file_structural_fallback()
        .map(format_fallback_notice);
    let badge = if fallback_banner.is_some() {
        StructuralBadge::Fallback
    } else {
        StructuralBadge::Active
    };

    let theme = state.theme();
    let title = build_structural_diff_title(
        state.selected_file_analysis(),
        theme,
        focused,
        state.is_raw_diff_mode(),
        state.is_side_by_side_effective(),
        badge,
    );
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(border_type(state.config().ui.border_style))
        .border_style(theme.border_style(focused))
        .style(theme.base_style());

    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let inner_height = usize::from(inner.height);
    let inner_width = usize::from(inner.width);

    if state.selected_file_analysis().is_none() || state.diff_view().rows.is_empty() {
        render_empty_diff_pane(frame, inner, inner_height, state);
        return;
    }

    let (body_area, avail_height) =
        render_optional_fallback_banner(frame, inner, fallback_banner.as_deref(), state.theme());

    let (sticky_breadcrumb, rows_height) =
        sync_viewport_and_breadcrumb(state, inner_width, avail_height);

    let gutter = GutterMetrics::for_file(
        state.line_number_mode(),
        state.diff_view().max_old_line_no,
        state.diff_view().max_new_line_no,
        state.diff_view().rows.len(),
    );
    let split_layout = state
        .is_side_by_side_effective()
        .then(|| SplitLayoutMetrics::compute(inner_width, gutter))
        .flatten();
    let content_budget = match split_layout {
        Some(sl) if state.diff_view().has_split_rows() => sl.min_content_width(),
        _ => inner_width.saturating_sub(1 + gutter.cell_width() + 1),
    };
    if content_budget > 0 {
        state
            .diff_view_mut()
            .set_viewport_content_width(content_budget);
    }

    let scroll = state.diff_view().scroll_offset;
    let ctx = RowRenderCtx {
        cursor: state.diff_view().cursor,
        scroll_x: state.diff_view().horizontal_scroll,
        gutter,
        split_layout,
        inner_width,
    };
    let theme = state.theme();
    let rows_area = render_optional_breadcrumb(frame, body_area, sticky_breadcrumb.as_ref(), theme);

    let structural_view = state
        .selected_file_structural()
        .and_then(FileStructuralDiff::as_ready);
    let mut rendered_lines = Vec::with_capacity(rows_height);
    for (offset, row) in state
        .diff_view()
        .rows
        .iter()
        .skip(scroll)
        .take(rows_height)
        .enumerate()
    {
        let row_idx = scroll + offset;
        let line = match structural_view {
            Some(view) => render_structural_row(row, row_idx, ctx, view, state, theme),
            None => render_row(row, row_idx, ctx, state, theme),
        };
        rendered_lines.push(line);
    }

    frame.render_widget(
        Paragraph::new(rendered_lines).style(theme.base_style()),
        rows_area,
    );
}

fn render_empty_diff_pane(
    frame: &mut Frame<'_>,
    inner: Rect,
    inner_height: usize,
    state: &mut AppState,
) {
    state.diff_view_mut().set_viewport_height(inner_height);
    let theme = state.theme();
    let empty_msg = if state.report().files.is_empty() {
        " Working tree is clean — no diff hunks to review."
    } else {
        " No visible file selected (press `m` to toggle Mechanical lane)."
    };
    let empty = Paragraph::new(Line::from(Span::styled(empty_msg, theme.muted_style())))
        .style(theme.base_style());
    frame.render_widget(empty, inner);
}

fn render_optional_fallback_banner(
    frame: &mut Frame<'_>,
    inner: Rect,
    message: Option<&str>,
    theme: &ResolvedTheme,
) -> (Rect, usize) {
    let inner_height = usize::from(inner.height);
    let Some(msg) = message else {
        return (inner, inner_height);
    };
    if inner.height < 2 {
        return (inner, inner_height);
    }
    let banner_area = Rect::new(inner.x, inner.y, inner.width, 1);
    let banner = render_fallback_banner(msg, usize::from(inner.width), theme);
    frame.render_widget(
        Paragraph::new(banner).style(theme.base_style()),
        banner_area,
    );
    (
        Rect::new(
            inner.x,
            inner.y.saturating_add(1),
            inner.width,
            inner.height.saturating_sub(1),
        ),
        inner_height.saturating_sub(1).max(1),
    )
}

fn sync_viewport_and_breadcrumb(
    state: &mut AppState,
    inner_width: usize,
    avail_height: usize,
) -> (Option<crate::symbols::ResolvedSymbolChain>, usize) {
    let mut sticky_breadcrumb = state.active_sticky_breadcrumb(inner_width, avail_height);
    let mut rows_height = if sticky_breadcrumb.is_some() {
        avail_height.saturating_sub(1).max(1)
    } else {
        avail_height
    };
    let prev_scroll = state.diff_view().scroll_offset;
    state.diff_view_mut().set_viewport_height(rows_height);
    if state.diff_view().scroll_offset != prev_scroll {
        sticky_breadcrumb = state.active_sticky_breadcrumb(inner_width, avail_height);
        let next_height = if sticky_breadcrumb.is_some() {
            avail_height.saturating_sub(1).max(1)
        } else {
            avail_height
        };
        if next_height != rows_height {
            rows_height = next_height;
            state.diff_view_mut().set_viewport_height(rows_height);
        }
    }
    (sticky_breadcrumb, rows_height)
}

fn render_fallback_banner(
    message: &str,
    inner_width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let text = format!(" ⓘ {}", sanitize_display_text(message));
    Line::from(Span::styled(
        truncate_right(&text, inner_width),
        theme.severity_style(RuleSeverity::Warn),
    ))
}

fn build_structural_diff_title(
    file: Option<&FileAnalysis>,
    theme: &ResolvedTheme,
    focused: bool,
    raw_diff_mode: bool,
    side_by_side: bool,
    badge: StructuralBadge,
) -> Line<'static> {
    let Some(file) = file else {
        return Line::from(vec![
            Span::styled(
                " Diff ",
                if focused {
                    theme.accent_bold_style()
                } else {
                    theme.text_style()
                },
            ),
            Span::styled("[TREE] ", theme.accent_bold_style()),
        ]);
    };

    let status_tag = match file.status {
        FileStatus::Added => "A",
        FileStatus::Deleted => "D",
        FileStatus::Renamed => "R",
        FileStatus::Binary => "BIN",
        FileStatus::Modified | _ => "M",
    };

    let path_display = match &file.old_path {
        Some(old) => {
            sanitize_display_text(&format!("{} -> {}", old.display(), file.path.display()))
        }
        None => sanitize_display_text(&file.path.display().to_string()),
    };

    let mut spans = vec![
        Span::raw(" "),
        Span::styled(format!("[{status_tag}] "), theme.accent_bold_style()),
        Span::styled(
            path_display,
            if focused {
                theme.text_style().add_modifier(Modifier::BOLD)
            } else {
                theme.text_style()
            },
        ),
        Span::raw(" "),
        Span::styled(
            format!("[{}]", file.lane.as_str()),
            theme.lane_style(file.lane),
        ),
        Span::raw(" "),
        Span::styled(
            format!("+{}", file.additions),
            Style::default().fg(theme.color(ThemeToken::DiffAddFg)),
        ),
        Span::styled("/", theme.muted_style()),
        Span::styled(
            format!("-{}", file.deletions),
            Style::default().fg(theme.color(ThemeToken::DiffDelFg)),
        ),
        Span::raw(" "),
    ];

    match badge {
        StructuralBadge::Fallback => spans.push(Span::styled(
            "[TREE: fallback]",
            theme.severity_style(RuleSeverity::Warn),
        )),
        StructuralBadge::Active => spans.push(Span::styled("[TREE]", theme.accent_bold_style())),
    }

    if raw_diff_mode {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            "[RAW]",
            theme.severity_style(RuleSeverity::Warn),
        ));
    }
    if side_by_side {
        spans.push(Span::raw(" "));
        spans.push(Span::styled("[SPLIT]", theme.accent_style()));
    }
    spans.push(Span::raw(" "));
    Line::from(spans)
}

fn render_structural_row(
    row: &DiffRow,
    row_idx: usize,
    ctx: RowRenderCtx,
    view: &StructuralFileView,
    state: &AppState,
    theme: &ResolvedTheme,
) -> Line<'static> {
    match row {
        DiffRow::DiffLine {
            hunk_index,
            line_index,
            kind,
            old_line_no,
            new_line_no,
            content,
        } => render_structural_unified_line(
            *hunk_index,
            *line_index,
            *kind,
            *old_line_no,
            *new_line_no,
            content,
            row_idx,
            ctx,
            view,
            state.selected_file_highlights(),
            search_overlay_for_row(state, theme, row_idx),
            theme,
        ),
        DiffRow::SplitLine {
            hunk_index,
            left,
            right,
        } => {
            if let Some(layout) = ctx.split_layout {
                render_structural_split_line(
                    *hunk_index,
                    left.as_ref(),
                    right.as_ref(),
                    row_idx,
                    ctx.cursor,
                    ctx.scroll_x,
                    layout,
                    view,
                    state.selected_file_highlights(),
                    search_overlay_for_row_side(state, theme, row_idx, SearchMatchSide::Left),
                    search_overlay_for_row_side(state, theme, row_idx, SearchMatchSide::Right),
                    theme,
                )
            } else if let Some(cell) = right.as_ref().or(left.as_ref()) {
                let side = if right.is_some() {
                    SearchMatchSide::Right
                } else {
                    SearchMatchSide::Left
                };
                render_structural_unified_line(
                    *hunk_index,
                    cell.line_index,
                    cell.kind,
                    left.as_ref().and_then(|c| c.line_no),
                    right.as_ref().and_then(|c| c.line_no),
                    &cell.content,
                    row_idx,
                    ctx,
                    view,
                    state.selected_file_highlights(),
                    search_overlay_for_row_side(state, theme, row_idx, side),
                    theme,
                )
            } else {
                Line::from("")
            }
        }
        _ => render_row(row, row_idx, ctx, state, theme),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Unified structural line renderer composes gutter, structural unchanged dimming, novel-token emphasis, syntax, and search"
)]
fn render_structural_unified_line(
    hunk_index: usize,
    line_index: usize,
    kind: DiffLineKind,
    old_line_no: Option<u32>,
    new_line_no: Option<u32>,
    content: &str,
    row_idx: usize,
    ctx: RowRenderCtx,
    view: &StructuralFileView,
    highlights: Option<&FileHighlights>,
    search_overlay: Option<SearchHighlightOverlay<'_>>,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let is_cursor = row_idx == ctx.cursor;
    let cursor_glyph = if is_cursor { "▸" } else { " " };

    let mut spans = vec![Span::styled(
        cursor_glyph,
        theme.line_number_style(is_cursor),
    )];
    let gutter_width = append_gutter_spans(
        &mut spans,
        old_line_no,
        new_line_no,
        row_idx,
        ctx.cursor,
        ctx.gutter,
        theme,
    );

    let prefix_width = 1 + gutter_width + 1;
    let content_budget = ctx.inner_width.saturating_sub(prefix_width);

    let structurally_unchanged = kind != DiffLineKind::Context
        && view.is_line_structurally_unchanged(kind, old_line_no, new_line_no);
    let effective_kind = if structurally_unchanged {
        DiffLineKind::Context
    } else {
        kind
    };

    let sign = if structurally_unchanged {
        "≈"
    } else {
        match kind {
            DiffLineKind::Added => "+",
            DiffLineKind::Removed => "-",
            DiffLineKind::Context => " ",
        }
    };
    let sign_style = if structurally_unchanged {
        let mut s = theme.muted_style().add_modifier(Modifier::DIM);
        if let Some(bg) = theme.diff_row_bg(DiffLineKind::Context, is_cursor) {
            s = s.bg(bg);
        }
        s
    } else {
        theme.diff_sign_style(kind, is_cursor)
    };
    spans.push(Span::styled(sign, sign_style));

    let syntax_active = highlights.is_some_and(|h| h.is_active_for(kind));
    let line_spans = highlights.map_or(&[][..], |h| {
        h.for_diff_line(hunk_index, line_index, kind, old_line_no, new_line_no)
    });
    let base_code_style = if structurally_unchanged && !is_cursor {
        theme
            .diff_code_base_style(DiffLineKind::Context, false, syntax_active)
            .add_modifier(Modifier::DIM)
    } else {
        theme.diff_code_base_style(effective_kind, is_cursor, syntax_active)
    };

    let novel_spans = view.spans_for_diff_line(kind, old_line_no, new_line_no);
    let intraline_overlay = (!novel_spans.is_empty()).then_some(IntralineHighlightOverlay {
        spans: novel_spans,
        diff_kind: kind,
        theme,
    });

    let (code_spans, used_width) = render_diff_code_spans_with_intraline(
        content,
        line_spans,
        ctx.scroll_x,
        content_budget,
        base_code_style,
        intraline_overlay,
        search_overlay,
        |hk| {
            if structurally_unchanged {
                theme.expanded_context_syntax_style(hk, is_cursor)
            } else {
                theme.syntax_style(hk, kind, is_cursor)
            }
        },
    );
    spans.extend(code_spans);

    if let Some(bg) = theme.diff_row_bg(effective_kind, is_cursor) {
        if used_width < content_budget {
            spans.push(Span::styled(
                " ".repeat(content_budget - used_width),
                Style::default().bg(bg),
            ));
        }
    }

    Line::from(spans)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Side-by-side structural row renderer pairs left/right columns with AST novel-token overlays and per-side search"
)]
fn render_structural_split_line(
    hunk_index: usize,
    left: Option<&SplitCell>,
    right: Option<&SplitCell>,
    row_idx: usize,
    cursor_row: usize,
    scroll_x: usize,
    layout: SplitLayoutMetrics,
    view: &StructuralFileView,
    highlights: Option<&FileHighlights>,
    left_search: Option<SearchHighlightOverlay<'_>>,
    right_search: Option<SearchHighlightOverlay<'_>>,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let is_cursor = row_idx == cursor_row;
    let mut spans = vec![Span::styled(
        if is_cursor { "▸" } else { " " },
        theme.line_number_style(is_cursor),
    )];
    let paired_old_no = left.and_then(|c| c.line_no);
    let paired_new_no = right.and_then(|c| c.line_no);

    let shared = SplitStructuralCtx {
        hunk_index,
        paired_old_no,
        paired_new_no,
        row_idx,
        cursor_row,
        scroll_x,
        mode: layout.mode,
        view,
        highlights,
        theme,
    };

    append_structural_split_half(
        &mut spans,
        left,
        paired_old_no,
        true,
        true,
        layout.left_num_width,
        layout.left_content_width,
        left_search,
        shared,
    );
    spans.push(Span::styled("│", theme.gutter_divider_style(is_cursor)));
    append_structural_split_half(
        &mut spans,
        right,
        paired_new_no,
        false,
        right.is_some(),
        layout.right_num_width,
        layout.right_content_width,
        right_search,
        shared,
    );
    Line::from(spans)
}

#[derive(Clone, Copy)]
struct SplitStructuralCtx<'a> {
    hunk_index: usize,
    paired_old_no: Option<u32>,
    paired_new_no: Option<u32>,
    row_idx: usize,
    cursor_row: usize,
    scroll_x: usize,
    mode: LineNumberMode,
    view: &'a StructuralFileView,
    highlights: Option<&'a FileHighlights>,
    theme: &'a ResolvedTheme,
}

#[expect(
    clippy::too_many_arguments,
    reason = "Renders one side (gutter + sign + structural code + fill) of a structural SplitLine row"
)]
fn append_structural_split_half(
    spans: &mut Vec<Span<'static>>,
    cell: Option<&SplitCell>,
    line_no: Option<u32>,
    is_left_side: bool,
    show_relative_on_cell: bool,
    num_width: usize,
    col_width: usize,
    search_overlay: Option<SearchHighlightOverlay<'_>>,
    ctx: SplitStructuralCtx<'_>,
) {
    let is_cursor = ctx.row_idx == ctx.cursor_row;
    append_split_side_gutter(
        spans,
        line_no,
        show_relative_on_cell,
        ctx.row_idx,
        ctx.cursor_row,
        ctx.mode,
        num_width,
        ctx.theme,
    );

    let Some(cell) = cell else {
        let fill_style = if is_cursor {
            ctx.theme.selection_style()
        } else {
            ctx.theme.muted_style().add_modifier(Modifier::DIM)
        };
        spans.push(Span::styled(" ", fill_style));
        if col_width > 0 {
            spans.push(Span::styled(" ".repeat(col_width), fill_style));
        }
        return;
    };

    let (old_no, new_no) = if is_left_side {
        (cell.line_no, ctx.paired_new_no)
    } else {
        (ctx.paired_old_no, cell.line_no)
    };
    let structurally_unchanged = cell.kind != DiffLineKind::Context
        && ctx
            .view
            .is_line_structurally_unchanged(cell.kind, old_no, new_no);
    let effective_kind = if structurally_unchanged {
        DiffLineKind::Context
    } else {
        cell.kind
    };

    let (sign, sign_style) =
        structural_sign_and_style(cell.kind, structurally_unchanged, is_cursor, ctx.theme);
    spans.push(Span::styled(sign, sign_style));

    let syntax_active = ctx.highlights.is_some_and(|h| h.is_active_for(cell.kind));
    let line_spans = ctx.highlights.map_or(&[][..], |h| {
        h.for_diff_line(ctx.hunk_index, cell.line_index, cell.kind, old_no, new_no)
    });
    let base_code_style = if structurally_unchanged && !is_cursor {
        ctx.theme
            .diff_code_base_style(DiffLineKind::Context, false, syntax_active)
            .add_modifier(Modifier::DIM)
    } else {
        ctx.theme
            .diff_code_base_style(effective_kind, is_cursor, syntax_active)
    };

    let novel_spans = match cell.kind {
        DiffLineKind::Removed => cell
            .line_no
            .map_or(&[][..], |n| ctx.view.spans_for_old_line(n)),
        DiffLineKind::Added => cell
            .line_no
            .map_or(&[][..], |n| ctx.view.spans_for_new_line(n)),
        DiffLineKind::Context => &[],
    };
    let intraline_overlay = (!novel_spans.is_empty()).then_some(IntralineHighlightOverlay {
        spans: novel_spans,
        diff_kind: cell.kind,
        theme: ctx.theme,
    });

    let (code_spans, used_width) = render_diff_code_spans_with_intraline(
        &cell.content,
        line_spans,
        ctx.scroll_x,
        col_width,
        base_code_style,
        intraline_overlay,
        search_overlay,
        |hk| {
            if structurally_unchanged {
                ctx.theme.expanded_context_syntax_style(hk, is_cursor)
            } else {
                ctx.theme.syntax_style(hk, cell.kind, is_cursor)
            }
        },
    );
    spans.extend(code_spans);

    if used_width < col_width {
        let pad_style = ctx
            .theme
            .diff_row_bg(effective_kind, is_cursor)
            .map_or_else(|| ctx.theme.base_style(), |bg| Style::default().bg(bg));
        spans.push(Span::styled(" ".repeat(col_width - used_width), pad_style));
    }
}

fn structural_sign_and_style(
    kind: DiffLineKind,
    structurally_unchanged: bool,
    is_cursor: bool,
    theme: &ResolvedTheme,
) -> (&'static str, Style) {
    if structurally_unchanged {
        let mut s = theme.muted_style().add_modifier(Modifier::DIM);
        if let Some(bg) = theme.diff_row_bg(DiffLineKind::Context, is_cursor) {
            s = s.bg(bg);
        }
        return ("≈", s);
    }
    let sign = match kind {
        DiffLineKind::Added => "+",
        DiffLineKind::Removed => "-",
        DiffLineKind::Context => " ",
    };
    (sign, theme.diff_sign_style(kind, is_cursor))
}

#[expect(
    clippy::too_many_arguments,
    reason = "Single-column gutter helper handles all four LineNumberMode variants"
)]
fn append_split_side_gutter(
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
