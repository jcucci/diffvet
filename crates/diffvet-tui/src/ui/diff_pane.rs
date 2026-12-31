//! Diff pane widget with old/new line numbers, hunk headers, inline smell triage banners,
//! inline reviewer comments, on-demand expanded context lines, and smooth scrolling.
//!
//! Structured cleanly around [`DiffRow`] and modular gutter/content helpers so #17 (Tree-sitter
//! syntax highlighting & configurable line-number gutters) and #18 (Vim diff navigation & search
//! highlighting) can extend it naturally.

use std::fmt::Write as _;

use diffvet_core::{
    DiffLineKind, FileAnalysis, Finding, HunkMoveProvenance, KeyAction, LineNumberMode,
    MechanicalReason, MoveDirection, MoveKind, RuleSeverity, ThemeToken,
};
use ratatui::Frame;
use ratatui::layout::{Margin, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
};

use crate::composer::{CommentEntry, format_anchor_badge};
use crate::highlight::{
    FileHighlights, IntralineHighlightOverlay, SearchHighlightOverlay, render_diff_code_spans,
    render_diff_code_spans_with_intraline,
};
use crate::intraline::FileIntralineDiff;
use crate::search::SearchMatchSide;
use crate::state::{AppState, DiffRow, FocusPane, HunkReviewState, SmellTriageState};
use crate::symbols::{BreadcrumbPartRole, ResolvedSymbolChain, format_breadcrumb_segments};
use crate::theme::ResolvedTheme;
use crate::ui::side_by_side::{
    SplitLayoutMetrics, render_split_dimmed_context_line, render_split_line,
};
use crate::ui::{
    border_type, display_width, file_status_title_tag, sanitize_display_text, truncate_right,
};

/// Precomputed column widths for the line-number gutter of the active file.
#[derive(Debug, Clone, Copy)]
pub(crate) struct GutterMetrics {
    pub(crate) mode: LineNumberMode,
    pub(crate) old_width: usize,
    pub(crate) new_width: usize,
    pub(crate) rel_width: usize,
}

impl GutterMetrics {
    pub(crate) fn for_file(
        mode: LineNumberMode,
        max_old: u32,
        max_new: u32,
        total_rows: usize,
    ) -> Self {
        let old_width = digit_count(max_old).max(3);
        let rel_width = digit_count(u32::try_from(total_rows).unwrap_or(u32::MAX)).max(2);
        let base_new = digit_count(max_new).max(3);
        let new_width = if mode == LineNumberMode::Hybrid {
            base_new.max(rel_width)
        } else {
            base_new
        };
        Self {
            mode,
            old_width,
            new_width,
            rel_width,
        }
    }

    pub(crate) const fn cell_width(self) -> usize {
        match self.mode {
            LineNumberMode::Absolute | LineNumberMode::Hybrid => {
                self.old_width + 1 + self.new_width + 1
            }
            LineNumberMode::Relative => self.rel_width + 1,
            LineNumberMode::Off | _ => 0,
        }
    }
}

/// Renders the diff pane for the currently selected file into `area`.
pub fn render(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    if state.is_structural_diff_mode() && !state.is_raw_diff_mode() {
        crate::ui::structural::render(frame, area, state);
        return;
    }

    let focused = state.focus() == FocusPane::Diff;
    let inner_width_est = usize::from(area.width.saturating_sub(2));
    state.sync_diff_layout_for_pane_width(inner_width_est);

    let theme = state.theme();
    let title = build_diff_title(
        state.selected_file_analysis(),
        theme,
        focused,
        state.is_raw_diff_mode(),
        state.is_side_by_side_effective(),
    );
    let mut block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(border_type(state.config().ui.border_style))
        .border_style(theme.border_style(focused))
        .style(theme.base_style());

    let inner = block.inner(area);

    if inner.width == 0 || inner.height == 0 {
        frame.render_widget(block, area);
        return;
    }

    let inner_height = usize::from(inner.height);
    let inner_width = usize::from(inner.width);

    if state.selected_file_analysis().is_none() || state.diff_view().rows.is_empty() {
        state.diff_view_mut().set_viewport_height(inner_height);
        frame.render_widget(block, area);
        let theme = state.theme();
        let empty_msg = if state.report().files.is_empty() {
            " Working tree is clean — no diff hunks to review."
        } else {
            " No visible file selected (press `m` to toggle Mechanical lane)."
        };
        let empty = Paragraph::new(Line::from(Span::styled(empty_msg, theme.muted_style())))
            .style(theme.base_style());
        frame.render_widget(empty, inner);
        return;
    }

    let (sticky_breadcrumb, rows_height) =
        sync_viewport_and_breadcrumb(state, inner_width, inner_height);

    let (gutter, split_layout) = sync_content_budget_and_layout(state, inner_width);

    let total_rows = state.diff_view().rows.len();
    let progress =
        ScrollProgress::compute(state.diff_view().scroll_offset, rows_height, total_rows);
    let scroll = progress.scroll_offset;
    let cursor = state.diff_view().cursor;
    let scroll_x = state.diff_view().horizontal_scroll;
    let theme = state.theme();

    block = block.title_bottom(build_scroll_badge(progress, theme, focused));
    frame.render_widget(block, area);

    let rows_area = render_optional_breadcrumb(frame, inner, sticky_breadcrumb.as_ref(), theme);

    let ctx = RowRenderCtx {
        cursor,
        scroll_x,
        gutter,
        split_layout,
        inner_width,
    };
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
        rendered_lines.push(render_row(row, row_idx, ctx, state, theme));
    }

    frame.render_widget(
        Paragraph::new(rendered_lines).style(theme.base_style()),
        rows_area,
    );
    render_border_scrollbar(frame, area, progress, theme, focused);
}

/// Scroll position classification for the diff pane's compact bottom-right border badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScrollBadgeKind {
    /// Entire diff fits within the viewport (`total_rows <= viewport_height`).
    All,
    /// Overflowing diff positioned at the very top (`scroll_offset == 0`).
    Top,
    /// Overflowing diff positioned with the final row visible at the bottom.
    Bot,
    /// Overflowing diff at an intermediate scroll position (`1..=99`).
    Percent(u8),
}

/// Vertical scroll metrics used to render the diff pane scrollbar and bottom-right badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScrollProgress {
    pub(crate) scroll_offset: usize,
    pub(crate) viewport_height: usize,
    pub(crate) total_rows: usize,
    pub(crate) max_scroll: usize,
    pub(crate) badge: ScrollBadgeKind,
}

impl ScrollProgress {
    /// Computes clamped vertical scroll progress for `scroll_offset`, `viewport_height`, and
    /// `total_rows`.
    #[must_use]
    pub(crate) fn compute(scroll_offset: usize, viewport_height: usize, total_rows: usize) -> Self {
        let viewport_height = viewport_height.max(1);
        let max_scroll = total_rows.saturating_sub(viewport_height);
        let clamped_scroll = scroll_offset.min(max_scroll);

        let badge = if max_scroll == 0 {
            ScrollBadgeKind::All
        } else if clamped_scroll == 0 {
            ScrollBadgeKind::Top
        } else if clamped_scroll >= max_scroll {
            ScrollBadgeKind::Bot
        } else {
            let num = u128::try_from(clamped_scroll).unwrap_or(u128::MAX) * 100;
            let den = u128::try_from(max_scroll).unwrap_or(u128::MAX).max(1);
            let rounded = ((num + den / 2) / den).clamp(1, 99);
            let pct = u8::try_from(rounded).unwrap_or(99);
            ScrollBadgeKind::Percent(pct)
        };

        Self {
            scroll_offset: clamped_scroll,
            viewport_height,
            total_rows,
            max_scroll,
            badge,
        }
    }

    /// Returns `true` when content overflows the viewport and a vertical scrollbar should render.
    #[must_use]
    pub(crate) const fn overflows(self) -> bool {
        self.max_scroll > 0
    }

    /// Formats the compact Vim-style border badge label (`" All "`, `" Top "`, `" NN% "`, `" Bot "`).
    #[must_use]
    pub(crate) fn badge_label(self) -> String {
        match self.badge {
            ScrollBadgeKind::All => " All ".to_owned(),
            ScrollBadgeKind::Top => " Top ".to_owned(),
            ScrollBadgeKind::Bot => " Bot ".to_owned(),
            ScrollBadgeKind::Percent(pct) => format!(" {pct}% "),
        }
    }

    /// Builds a Ratatui [`ScrollbarState`] whose thumb size is proportional to
    /// `viewport_height / total_rows` and reaches the exact bottom at `max_scroll`.
    #[must_use]
    pub(crate) const fn scrollbar_state(self) -> ScrollbarState {
        // Ratatui computes `max_position = content_length.saturating_sub(1)` and
        // `max_viewport_position = max_position + viewport_content_length`.
        // Setting `content_length = max_scroll + 1` makes `max_viewport_position == total_rows`,
        // so the thumb spans `viewport_height / total_rows` of the track and sits flush at the
        // bottom when `scroll_offset == max_scroll`.
        ScrollbarState::new(self.max_scroll.saturating_add(1))
            .position(self.scroll_offset)
            .viewport_content_length(self.viewport_height)
    }
}

/// Builds the right-aligned bottom-border scroll progress badge for the diff pane `Block`.
#[must_use]
pub(crate) fn build_scroll_badge(
    progress: ScrollProgress,
    theme: &ResolvedTheme,
    focused: bool,
) -> Line<'static> {
    Line::from(Span::styled(
        progress.badge_label(),
        theme.scroll_badge_style(focused),
    ))
    .right_aligned()
}

/// Renders a border-embedded vertical scrollbar along the right border of `pane_area` whenever
/// `progress.overflows()` is `true`, preserving the top-right and bottom-right border corners
/// without consuming any horizontal code columns.
pub(crate) fn render_border_scrollbar(
    frame: &mut Frame<'_>,
    pane_area: Rect,
    progress: ScrollProgress,
    theme: &ResolvedTheme,
    focused: bool,
) {
    if !progress.overflows() || pane_area.width < 2 || pane_area.height < 3 {
        return;
    }
    let track_area = pane_area.inner(Margin {
        vertical: 1,
        horizontal: 0,
    });
    if track_area.height == 0 {
        return;
    }
    let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
        .begin_symbol(None)
        .end_symbol(None)
        .track_symbol(None)
        .thumb_style(theme.scrollbar_thumb_style(focused));
    let mut scrollbar_state = progress.scrollbar_state();
    frame.render_stateful_widget(scrollbar, track_area, &mut scrollbar_state);
}

/// Computes gutter & optional side-by-side split layout metrics for `inner_width` and updates
/// the diff view's horizontal content-width budget.
pub(crate) fn sync_content_budget_and_layout(
    state: &mut AppState,
    inner_width: usize,
) -> (GutterMetrics, Option<SplitLayoutMetrics>) {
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
    (gutter, split_layout)
}

pub(crate) fn sync_viewport_and_breadcrumb(
    state: &mut AppState,
    inner_width: usize,
    inner_height: usize,
) -> (Option<ResolvedSymbolChain>, usize) {
    let mut sticky_breadcrumb = state.active_sticky_breadcrumb(inner_width, inner_height);
    let mut rows_height = if sticky_breadcrumb.is_some() {
        inner_height.saturating_sub(1).max(1)
    } else {
        inner_height
    };
    let prev_scroll = state.diff_view().scroll_offset;
    state.diff_view_mut().set_viewport_height(rows_height);
    if state.diff_view().scroll_offset != prev_scroll {
        sticky_breadcrumb = state.active_sticky_breadcrumb(inner_width, inner_height);
        let next_height = if sticky_breadcrumb.is_some() {
            inner_height.saturating_sub(1).max(1)
        } else {
            inner_height
        };
        if next_height != rows_height {
            rows_height = next_height;
            state.diff_view_mut().set_viewport_height(rows_height);
        }
    }
    (sticky_breadcrumb, rows_height)
}

pub(crate) fn render_optional_breadcrumb(
    frame: &mut Frame<'_>,
    inner: Rect,
    chain: Option<&ResolvedSymbolChain>,
    theme: &ResolvedTheme,
) -> Rect {
    let Some(chain) = chain else {
        return inner;
    };
    let breadcrumb_area = Rect::new(inner.x, inner.y, inner.width, 1);
    let breadcrumb_line = render_sticky_breadcrumb(chain, usize::from(inner.width), theme);
    frame.render_widget(
        Paragraph::new(breadcrumb_line).style(theme.base_style()),
        breadcrumb_area,
    );
    Rect::new(
        inner.x,
        inner.y.saturating_add(1),
        inner.width,
        inner.height.saturating_sub(1),
    )
}

fn render_sticky_breadcrumb(
    chain: &ResolvedSymbolChain,
    inner_width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let prefix = " ↳ ";
    let prefix_w = display_width(prefix);
    let content_budget = inner_width.saturating_sub(prefix_w);
    let parts = format_breadcrumb_segments(&chain.segments, content_budget);

    let sep_style = theme.breadcrumb_separator_style();
    let mut spans = Vec::with_capacity(parts.len() + 2);
    spans.push(Span::styled(prefix, sep_style));
    let mut used = prefix_w;

    for part in parts {
        used = used.saturating_add(display_width(&part.text));
        let style = match part.role {
            BreadcrumbPartRole::Separator => sep_style,
            BreadcrumbPartRole::Symbol { kind, is_innermost } => {
                theme.breadcrumb_symbol_style(kind, is_innermost)
            }
        };
        spans.push(Span::styled(part.text, style));
    }

    if let Some(bg) = theme.breadcrumb_bar_bg() {
        if used < inner_width {
            spans.push(Span::styled(
                " ".repeat(inner_width - used),
                Style::default().bg(bg),
            ));
        }
    }

    Line::from(spans)
}

pub(crate) fn search_overlay_for_row<'a>(
    state: &'a AppState,
    theme: &ResolvedTheme,
    row_idx: usize,
) -> Option<SearchHighlightOverlay<'a>> {
    if !state.search().has_highlights() {
        return None;
    }
    let (matches, active_span) = state.search().matches_for_row(row_idx);
    (!matches.is_empty()).then(|| SearchHighlightOverlay {
        matches,
        active_span,
        match_style: theme.search_match_style(),
        current_match_style: theme.search_current_match_style(),
    })
}

pub(crate) fn search_overlay_for_row_side<'a>(
    state: &'a AppState,
    theme: &ResolvedTheme,
    row_idx: usize,
    side: SearchMatchSide,
) -> Option<SearchHighlightOverlay<'a>> {
    if !state.search().has_highlights() {
        return None;
    }
    let (matches, active_span) = state.search().matches_for_row_side(row_idx, side);
    (!matches.is_empty()).then(|| SearchHighlightOverlay {
        matches,
        active_span,
        match_style: theme.search_match_style(),
        current_match_style: theme.search_current_match_style(),
    })
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RowRenderCtx {
    pub(crate) cursor: usize,
    pub(crate) scroll_x: usize,
    pub(crate) gutter: GutterMetrics,
    pub(crate) split_layout: Option<SplitLayoutMetrics>,
    pub(crate) inner_width: usize,
}

pub(crate) fn render_row(
    row: &DiffRow,
    row_idx: usize,
    ctx: RowRenderCtx,
    state: &AppState,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let is_cursor = row_idx == ctx.cursor;
    let search_overlay = search_overlay_for_row(state, theme, row_idx);

    match row {
        DiffRow::HunkHeader { .. } => render_hunk_header_row(
            row,
            is_cursor,
            ctx.inner_width,
            search_overlay,
            state,
            theme,
        ),
        DiffRow::GroupedHunkSeparator {
            header,
            enclosing_kind,
            ..
        } => render_grouped_hunk_separator(
            header,
            enclosing_kind.as_deref(),
            is_cursor,
            ctx.inner_width,
            theme,
        ),
        DiffRow::CollapsedReindented {
            line_count,
            old_line_span,
            new_line_span,
            ..
        } => render_collapsed_reindented_row(
            *line_count,
            *old_line_span,
            *new_line_span,
            &state.keymap().binding_label(KeyAction::ExpandContext),
            row_idx,
            ctx.cursor,
            ctx.gutter,
            ctx.inner_width,
            theme,
        ),
        DiffRow::ReindentedLine {
            hunk_index,
            old_line_no,
            new_line_no,
            content,
            ..
        }
        | DiffRow::ExpandedContext {
            hunk_index,
            old_line_no,
            new_line_no,
            content,
            ..
        } => {
            let marker = if matches!(row, DiffRow::ReindentedLine { .. }) {
                "≈"
            } else {
                "·"
            };
            render_dimmed_context_row(
                *hunk_index,
                *old_line_no,
                *new_line_no,
                content,
                marker,
                row_idx,
                ctx,
                state,
                search_overlay,
                theme,
            )
        }
        DiffRow::DiffLine { .. } => {
            render_diff_line_row(row, row_idx, ctx, state, search_overlay, theme)
        }
        DiffRow::SplitLine {
            hunk_index,
            left,
            right,
        } => render_split_line_row(
            *hunk_index,
            left.as_ref(),
            right.as_ref(),
            row_idx,
            ctx,
            state,
            theme,
        ),
        DiffRow::InlineFinding { finding_index, .. } => {
            let triage = state.smell_state(*finding_index);
            state.report().findings.get(*finding_index).map_or_else(
                || Line::from(""),
                |finding| render_inline_finding(finding, triage, is_cursor, ctx.inner_width, theme),
            )
        }
        DiffRow::InlineComment { comment_id, .. } => state.comment_by_id(*comment_id).map_or_else(
            || Line::from(""),
            |entry| render_inline_comment(entry, is_cursor, ctx.inner_width, theme),
        ),
        DiffRow::Notice(msg) => render_notice_row(msg, is_cursor, ctx.inner_width, theme),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Dispatches dimmed context rows between split two-column and unified single-column renderers"
)]
fn render_dimmed_context_row(
    hunk_index: usize,
    old_line_no: Option<u32>,
    new_line_no: Option<u32>,
    content: &str,
    marker: &'static str,
    row_idx: usize,
    ctx: RowRenderCtx,
    state: &AppState,
    search_overlay: Option<SearchHighlightOverlay<'_>>,
    theme: &ResolvedTheme,
) -> Line<'static> {
    if let Some(layout) = ctx
        .split_layout
        .filter(|_| state.diff_view().is_hunk_split(hunk_index))
    {
        render_split_dimmed_context_line(
            old_line_no,
            new_line_no,
            content,
            marker,
            row_idx,
            ctx.cursor,
            ctx.scroll_x,
            layout,
            state.selected_file_highlights(),
            search_overlay,
            theme,
        )
    } else {
        render_dimmed_context_line(
            old_line_no,
            new_line_no,
            content,
            marker,
            row_idx,
            ctx.cursor,
            ctx.scroll_x,
            ctx.gutter,
            ctx.inner_width,
            state.selected_file_highlights(),
            search_overlay,
            theme,
        )
    }
}

fn render_split_line_row(
    hunk_index: usize,
    left: Option<&crate::state::SplitCell>,
    right: Option<&crate::state::SplitCell>,
    row_idx: usize,
    ctx: RowRenderCtx,
    state: &AppState,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let left_dimmed = left.is_some_and(|cell| {
        is_unchanged_moved_line(state, hunk_index, cell.kind, cell.line_no, None)
    });
    let right_dimmed = right.is_some_and(|cell| {
        is_unchanged_moved_line(state, hunk_index, cell.kind, None, cell.line_no)
    });
    if let Some(layout) = ctx.split_layout {
        let left_search = search_overlay_for_row_side(state, theme, row_idx, SearchMatchSide::Left);
        let right_search =
            search_overlay_for_row_side(state, theme, row_idx, SearchMatchSide::Right);
        render_split_line(
            hunk_index,
            left,
            right,
            row_idx,
            ctx.cursor,
            ctx.scroll_x,
            layout,
            state.selected_file_highlights(),
            state.selected_file_intraline(),
            left_search,
            right_search,
            left_dimmed,
            right_dimmed,
            theme,
        )
    } else if let Some(cell) = right.or(left) {
        let (fallback_side, fallback_dimmed) = if right.is_some() {
            (SearchMatchSide::Right, right_dimmed)
        } else {
            (SearchMatchSide::Left, left_dimmed)
        };
        let fallback_search = search_overlay_for_row_side(state, theme, row_idx, fallback_side);
        render_diff_line(
            hunk_index,
            cell.line_index,
            cell.kind,
            left.and_then(|c| c.line_no),
            right.and_then(|c| c.line_no),
            &cell.content,
            row_idx,
            ctx.cursor,
            ctx.scroll_x,
            ctx.gutter,
            ctx.inner_width,
            state.selected_file_highlights(),
            state.selected_file_intraline(),
            fallback_search,
            fallback_dimmed,
            theme,
        )
    } else {
        Line::from("")
    }
}

fn render_notice_row(
    msg: &str,
    is_cursor: bool,
    inner_width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            if is_cursor { "▸ " } else { "  " },
            theme.line_number_style(is_cursor),
        ),
        Span::styled(
            truncate_right(msg, inner_width.saturating_sub(2)),
            theme.muted_style(),
        ),
    ])
}

fn render_diff_line_row(
    row: &DiffRow,
    row_idx: usize,
    ctx: RowRenderCtx,
    state: &AppState,
    search_overlay: Option<SearchHighlightOverlay<'_>>,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let DiffRow::DiffLine {
        hunk_index,
        line_index,
        kind,
        old_line_no,
        new_line_no,
        content,
    } = row
    else {
        return Line::from("");
    };
    let dimmed_moved =
        is_unchanged_moved_line(state, *hunk_index, *kind, *old_line_no, *new_line_no);
    render_diff_line(
        *hunk_index,
        *line_index,
        *kind,
        *old_line_no,
        *new_line_no,
        content,
        row_idx,
        ctx.cursor,
        ctx.scroll_x,
        ctx.gutter,
        ctx.inner_width,
        state.selected_file_highlights(),
        state.selected_file_intraline(),
        search_overlay,
        dimmed_moved,
        theme,
    )
}

fn is_unchanged_moved_line(
    state: &AppState,
    hunk_index: usize,
    kind: DiffLineKind,
    old_line_no: Option<u32>,
    new_line_no: Option<u32>,
) -> bool {
    if state.is_raw_diff_mode() {
        return false;
    }
    let Some(hunk) = state
        .selected_file_analysis()
        .and_then(|file| file.hunks.get(hunk_index))
    else {
        return false;
    };
    if hunk.move_provenance.is_empty() {
        return false;
    }
    let (target_dir, Some(line_no)) = (
        match kind {
            DiffLineKind::Added => MoveDirection::MovedFrom,
            DiffLineKind::Removed => MoveDirection::MovedTo,
            DiffLineKind::Context => return false,
        },
        match kind {
            DiffLineKind::Added => new_line_no,
            DiffLineKind::Removed => old_line_no,
            DiffLineKind::Context => None,
        },
    ) else {
        return false;
    };

    hunk.move_provenance.iter().any(|prov| {
        prov.direction == target_dir
            && prov.kind == MoveKind::Modified
            && prov.unchanged_local_lines.binary_search(&line_no).is_ok()
    })
}

fn format_hunk_move_badge(provenance: &[HunkMoveProvenance]) -> Option<String> {
    let primary = provenance
        .iter()
        .find(|p| p.direction == MoveDirection::MovedFrom)
        .or_else(|| provenance.first())?;
    let mut badge = primary.badge_label();
    if provenance.len() > 1 {
        let extra = provenance.len() - 1;
        let _ = write!(badge, " +{extra}");
    }
    Some(badge)
}

fn render_hunk_header_row(
    row: &DiffRow,
    is_cursor: bool,
    inner_width: usize,
    search_overlay: Option<SearchHighlightOverlay<'_>>,
    state: &AppState,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let DiffRow::HunkHeader {
        hunk_index,
        hunk_id,
        lane,
        header,
        additions,
        deletions,
        mechanical_reason,
        finding_count,
        comment_count,
        collapsed,
        hidden_line_count,
        expanded_label,
        grouped_member_count,
    } = row
    else {
        return Line::from("");
    };
    let review_state = state.hunk_state(hunk_id);
    let hunk_analysis = state
        .selected_file_analysis()
        .and_then(|file| file.hunks.get(*hunk_index));
    let group = hunk_analysis.map_or_else(
        || diffvet_core::ReviewGroup::from(*lane),
        diffvet_core::HunkAnalysis::review_group,
    );
    let move_badge = if state.is_raw_diff_mode() {
        None
    } else {
        hunk_analysis.and_then(|hunk| format_hunk_move_badge(&hunk.move_provenance))
    };
    render_hunk_header(
        header,
        group,
        review_state,
        *additions,
        *deletions,
        *mechanical_reason,
        move_badge.as_deref(),
        *finding_count,
        *comment_count,
        *collapsed,
        *hidden_line_count,
        expanded_label.as_deref(),
        *grouped_member_count,
        is_cursor,
        inner_width,
        search_overlay,
        theme,
    )
}

fn build_diff_title(
    file: Option<&FileAnalysis>,
    theme: &ResolvedTheme,
    focused: bool,
    raw_diff_mode: bool,
    side_by_side: bool,
) -> Line<'static> {
    let Some(file) = file else {
        return Line::from(Span::styled(
            " Diff ",
            if focused {
                theme.accent_bold_style()
            } else {
                theme.text_style()
            },
        ));
    };

    let status_tag = file_status_title_tag(file.status);

    let path_display = match &file.old_path {
        Some(old) => {
            sanitize_display_text(&format!("{} -> {}", old.display(), file.path.display()))
        }
        None => sanitize_display_text(&file.path.display().to_string()),
    };

    let mut spans = vec![
        Span::raw(" "),
        Span::styled(
            format!("[{status_tag}]"),
            theme.file_status_style(file.status),
        ),
        Span::raw(" "),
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
            format!("[{}]", file.review_group().as_str()),
            theme.group_style(file.review_group()),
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
    ];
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

#[expect(
    clippy::too_many_arguments,
    reason = "Pure hunk-header formatting helper avoids allocating an intermediate view-model struct per frame"
)]
fn render_hunk_header(
    header: &str,
    group: diffvet_core::ReviewGroup,
    review_state: HunkReviewState,
    additions: usize,
    deletions: usize,
    mechanical_reason: Option<diffvet_core::MechanicalReason>,
    move_badge: Option<&str>,
    finding_count: usize,
    comment_count: usize,
    collapsed: bool,
    hidden_line_count: usize,
    expanded_label: Option<&str>,
    grouped_member_count: usize,
    is_cursor: bool,
    inner_width: usize,
    search_overlay: Option<SearchHighlightOverlay<'_>>,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let cursor_prefix = if is_cursor { "▸" } else { " " };
    let (state_badge, state_style) = match review_state {
        HunkReviewState::Unreviewed => ("[ ]", theme.muted_style()),
        HunkReviewState::Approved => ("[✓]", theme.approved_style().add_modifier(Modifier::BOLD)),
        HunkReviewState::Commented => ("[✎]", theme.severity_style(RuleSeverity::Warn)),
    };

    let mut suffix = format!(" +{additions}/-{deletions}");
    if grouped_member_count > 0 {
        let _ = write!(suffix, " [grouped +{grouped_member_count}]");
    }
    if let Some(reason) = mechanical_reason {
        if !(move_badge.is_some() && reason == MechanicalReason::MovedCode) {
            let _ = write!(suffix, " [{reason}]");
        }
    }
    if finding_count > 0 {
        let word = if finding_count == 1 {
            "smell"
        } else {
            "smells"
        };
        let _ = write!(suffix, " ({finding_count} {word})");
    }
    if comment_count > 0 {
        let word = if comment_count == 1 { "note" } else { "notes" };
        let _ = write!(suffix, " ({comment_count} {word})");
    }
    if collapsed {
        let _ = write!(suffix, " [collapsed · {hidden_line_count}L]");
    } else if let Some(label) = expanded_label {
        let clean = sanitize_display_text(label);
        let _ = write!(suffix, " [ctx: {clean}]");
    }
    // Append move provenance badge last so long paths never crowd out higher-priority
    // smell, note, or collapsed badges on narrow terminals.
    if let Some(badge) = move_badge {
        let clean = sanitize_display_text(badge);
        let _ = write!(suffix, " [{clean}]");
    }

    let prefix_width = 1 + 1 + display_width(state_badge) + 1;
    let avail = inner_width.saturating_sub(prefix_width);
    let sanitized_header = sanitize_display_text(header);
    let min_header = display_width(&sanitized_header).min(avail.min(18));
    let suffix_budget = avail.saturating_sub(min_header);
    let truncated_suffix = truncate_right(&suffix, suffix_budget);
    let header_budget = avail.saturating_sub(display_width(&truncated_suffix));

    let header_style = if is_cursor {
        theme.selection_style()
    } else if collapsed {
        theme.muted_style()
    } else {
        theme.hunk_header_style()
    };

    let mut spans = vec![
        Span::styled(cursor_prefix, theme.line_number_style(is_cursor)),
        Span::raw(" "),
        Span::styled(state_badge, state_style),
        Span::raw(" "),
    ];

    if search_overlay.is_some() {
        let (header_spans, _) = render_diff_code_spans(
            header,
            &[],
            0,
            header_budget,
            header_style,
            search_overlay,
            |_| header_style,
        );
        spans.extend(header_spans);
    } else {
        let truncated_header = truncate_right(&sanitized_header, header_budget);
        spans.push(Span::styled(truncated_header, header_style));
    }

    spans.push(Span::styled(truncated_suffix, theme.group_style(group)));
    Line::from(spans)
}

fn render_grouped_hunk_separator(
    header: &str,
    enclosing_kind: Option<&str>,
    is_cursor: bool,
    inner_width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let cursor_prefix = if is_cursor { "▸ " } else { "  " };
    let clean_header = sanitize_display_text(header);
    let label = match enclosing_kind {
        Some(kind) => format!(
            "┄ grouped closing hunk · {clean_header} ({})",
            sanitize_display_text(kind)
        ),
        None => format!("┄ grouped closing hunk · {clean_header}"),
    };
    let style = if is_cursor {
        theme.selection_style()
    } else {
        theme.muted_style().add_modifier(Modifier::DIM)
    };
    Line::from(vec![
        Span::styled(cursor_prefix, theme.line_number_style(is_cursor)),
        Span::styled(truncate_right(&label, inner_width.saturating_sub(2)), style),
    ])
}

#[expect(
    clippy::too_many_arguments,
    reason = "Pure foldable re-indented summary row mirrors diff-line gutter alignment"
)]
fn render_collapsed_reindented_row(
    line_count: usize,
    old_line_span: Option<(u32, u32)>,
    new_line_span: Option<(u32, u32)>,
    expand_key: &str,
    row_idx: usize,
    cursor_row: usize,
    gutter: GutterMetrics,
    inner_width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let is_cursor = row_idx == cursor_row;
    let cursor_glyph = if is_cursor { "▸" } else { " " };
    let mut spans = vec![Span::styled(
        cursor_glyph,
        theme.line_number_style(is_cursor),
    )];
    let gutter_width = append_gutter_spans(
        &mut spans,
        old_line_span.map(|(s, _)| s),
        new_line_span.map(|(s, _)| s),
        row_idx,
        cursor_row,
        gutter,
        theme,
    );

    let noun = if line_count == 1 { "line" } else { "lines" };
    let summary = format!(
        "⋯ {line_count} unchanged re-indented {noun} (press {} to expand)",
        sanitize_display_text(expand_key)
    );
    let budget = inner_width.saturating_sub(1 + gutter_width);
    let style = if is_cursor {
        theme.selection_style()
    } else {
        theme.muted_style().add_modifier(Modifier::DIM)
    };
    spans.push(Span::styled(truncate_right(&summary, budget), style));
    Line::from(spans)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Pure dimmed-context line formatter serves both ExpandedContext and ReindentedLine rows"
)]
fn render_dimmed_context_line(
    old_line_no: Option<u32>,
    new_line_no: Option<u32>,
    content: &str,
    marker: &'static str,
    row_idx: usize,
    cursor_row: usize,
    scroll_x: usize,
    gutter: GutterMetrics,
    inner_width: usize,
    highlights: Option<&FileHighlights>,
    search_overlay: Option<SearchHighlightOverlay<'_>>,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let is_cursor = row_idx == cursor_row;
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
        cursor_row,
        gutter,
        theme,
    );

    let prefix_width = 1 + gutter_width + 1;
    let content_budget = inner_width.saturating_sub(prefix_width);
    let row_bg = theme.diff_row_bg(DiffLineKind::Context, is_cursor);

    let mut marker_style = theme.muted_style();
    if let Some(bg) = row_bg {
        marker_style = marker_style.bg(bg);
    }
    spans.push(Span::styled(marker, marker_style));

    let syntax_active =
        highlights.is_some_and(|h| h.is_active_for_expanded(old_line_no, new_line_no));
    let line_spans = highlights.map_or(&[][..], |h| {
        h.for_expanded_context(old_line_no, new_line_no)
    });

    let base_style = if is_cursor {
        theme.diff_code_base_style(DiffLineKind::Context, true, syntax_active)
    } else if syntax_active {
        theme
            .diff_code_base_style(DiffLineKind::Context, false, true)
            .add_modifier(Modifier::DIM)
    } else {
        theme.muted_style()
    };

    let (code_spans, used_width) = render_diff_code_spans(
        content,
        line_spans,
        scroll_x,
        content_budget,
        base_style,
        search_overlay,
        |hk| theme.expanded_context_syntax_style(hk, is_cursor),
    );
    spans.extend(code_spans);

    if let Some(bg) = row_bg {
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
    reason = "Pure diff-line formatter keeps gutter, signifier, and Tree-sitter syntax spans composable"
)]
fn render_diff_line(
    hunk_index: usize,
    line_index: usize,
    kind: DiffLineKind,
    old_line_no: Option<u32>,
    new_line_no: Option<u32>,
    content: &str,
    row_idx: usize,
    cursor_row: usize,
    scroll_x: usize,
    gutter: GutterMetrics,
    inner_width: usize,
    highlights: Option<&FileHighlights>,
    intraline: Option<&FileIntralineDiff>,
    search_overlay: Option<SearchHighlightOverlay<'_>>,
    dimmed_moved: bool,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let is_cursor = row_idx == cursor_row;
    let cursor_glyph = if is_cursor { "▸" } else { " " };
    let sign = match kind {
        DiffLineKind::Added => "+",
        DiffLineKind::Removed => "-",
        DiffLineKind::Context => " ",
    };

    let mut spans = vec![Span::styled(
        cursor_glyph,
        theme.line_number_style(is_cursor),
    )];
    let gutter_width = append_gutter_spans(
        &mut spans,
        old_line_no,
        new_line_no,
        row_idx,
        cursor_row,
        gutter,
        theme,
    );

    let prefix_width = 1 + gutter_width + 1;
    let content_budget = inner_width.saturating_sub(prefix_width);

    let mut sign_style = theme.diff_sign_style(kind, is_cursor);
    if dimmed_moved && !is_cursor {
        sign_style = sign_style.add_modifier(Modifier::DIM);
    }
    spans.push(Span::styled(sign, sign_style));

    let syntax_active = highlights.is_some_and(|h| h.is_active_for(kind));
    let line_spans = highlights.map_or(&[][..], |h| {
        h.for_diff_line(hunk_index, line_index, kind, old_line_no, new_line_no)
    });
    let mut base_code_style = theme.diff_code_base_style(kind, is_cursor, syntax_active);
    if dimmed_moved && !is_cursor {
        base_code_style = base_code_style.add_modifier(Modifier::DIM);
    }

    let intraline_overlay = intraline
        .map(|il| il.for_diff_line(hunk_index, line_index))
        .filter(|spans| !spans.is_empty())
        .map(|spans| IntralineHighlightOverlay {
            spans,
            diff_kind: kind,
            theme,
        });

    let (code_spans, used_width) = render_diff_code_spans_with_intraline(
        content,
        line_spans,
        scroll_x,
        content_budget,
        base_code_style,
        intraline_overlay,
        search_overlay,
        |hk| {
            let style = theme.syntax_style(hk, kind, is_cursor);
            if dimmed_moved && !is_cursor {
                style.add_modifier(Modifier::DIM)
            } else {
                style
            }
        },
    );
    spans.extend(code_spans);

    if let Some(bg) = theme.diff_row_bg(kind, is_cursor) {
        if used_width < content_budget {
            spans.push(Span::styled(
                " ".repeat(content_budget - used_width),
                Style::default().bg(bg),
            ));
        }
    }

    Line::from(spans)
}

/// Appends aligned dual line-number gutter spans and returns the exact rendered cell width.
pub(crate) fn append_gutter_spans(
    spans: &mut Vec<Span<'static>>,
    old_line_no: Option<u32>,
    new_line_no: Option<u32>,
    row_idx: usize,
    cursor_row: usize,
    gutter: GutterMetrics,
    theme: &ResolvedTheme,
) -> usize {
    let is_cursor = row_idx == cursor_row;
    let num_style = theme.line_number_style(is_cursor);
    let div_style = theme.gutter_divider_style(is_cursor);

    match gutter.mode {
        LineNumberMode::Absolute => {
            let old_str = format_opt_line_no(old_line_no, gutter.old_width);
            let new_str = format_opt_line_no(new_line_no, gutter.new_width);
            spans.push(Span::styled(old_str, num_style));
            spans.push(Span::styled("│", div_style));
            spans.push(Span::styled(new_str, num_style));
            spans.push(Span::styled("│", div_style));
            gutter.old_width + 1 + gutter.new_width + 1
        }
        LineNumberMode::Relative => {
            let rel = row_idx.abs_diff(cursor_row);
            spans.push(Span::styled(
                format!("{rel:>width$}", width = gutter.rel_width),
                num_style,
            ));
            spans.push(Span::styled("│", div_style));
            gutter.rel_width + 1
        }
        LineNumberMode::Hybrid => {
            if is_cursor {
                let old_str = format_opt_line_no(old_line_no, gutter.old_width);
                let new_str = format_opt_line_no(new_line_no, gutter.new_width);
                spans.push(Span::styled(old_str, num_style));
                spans.push(Span::styled("│", div_style));
                spans.push(Span::styled(new_str, num_style));
                spans.push(Span::styled("│", div_style));
            } else {
                let rel = row_idx.abs_diff(cursor_row);
                spans.push(Span::styled(" ".repeat(gutter.old_width), num_style));
                spans.push(Span::styled("│", div_style));
                spans.push(Span::styled(
                    format!("{rel:>width$}", width = gutter.new_width),
                    num_style,
                ));
                spans.push(Span::styled("│", div_style));
            }
            gutter.old_width + 1 + gutter.new_width + 1
        }
        LineNumberMode::Off | _ => 0,
    }
}

pub(crate) fn format_opt_line_no(line_no: Option<u32>, width: usize) -> String {
    match line_no {
        Some(n) => format!("{n:>width$}"),
        None => " ".repeat(width),
    }
}

fn render_inline_finding(
    finding: &Finding,
    triage: SmellTriageState,
    is_cursor: bool,
    inner_width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let prefix = if is_cursor { "▸ " } else { "  " };

    if triage == SmellTriageState::Dismissed {
        let dismissed_tag = "[dismissed]";
        let rule_part = format!(" ({}) ", finding.rule_id);
        let used = display_width(prefix) + display_width(dismissed_tag) + display_width(&rule_part);
        let title_budget = inner_width.saturating_sub(used);
        let title = truncate_right(&sanitize_display_text(&finding.title), title_budget);
        let faded = theme.muted_style().add_modifier(Modifier::DIM);
        return Line::from(vec![
            Span::styled(prefix, theme.line_number_style(is_cursor)),
            Span::styled(dismissed_tag, faded),
            Span::styled(rule_part, faded),
            Span::styled(title, faded),
        ]);
    }

    let sev_label = match finding.severity {
        RuleSeverity::Error => "[ERROR]",
        RuleSeverity::Warn => "[WARN]",
        RuleSeverity::Info => "[INFO]",
        RuleSeverity::Off => "[OFF]",
    };
    let kept_prefix = if triage == SmellTriageState::Kept {
        "[KEPT] "
    } else {
        ""
    };
    let rule_part = format!(" ({}) ", finding.rule_id);

    let sanitized_title = sanitize_display_text(&finding.title);
    let sanitized_explanation = sanitize_display_text(&finding.explanation);
    let detail = if sanitized_explanation.is_empty() || sanitized_explanation == sanitized_title {
        sanitized_title
    } else {
        format!("{sanitized_title} — {sanitized_explanation}")
    };

    let used = display_width(prefix)
        + display_width(kept_prefix)
        + display_width(sev_label)
        + display_width(&rule_part);
    let body_budget = inner_width.saturating_sub(used);
    let visible_detail = truncate_right(&detail, body_budget);

    let mut spans = vec![Span::styled(prefix, theme.line_number_style(is_cursor))];
    if !kept_prefix.is_empty() {
        spans.push(Span::styled(
            kept_prefix,
            theme
                .severity_style(RuleSeverity::Warn)
                .add_modifier(Modifier::REVERSED),
        ));
    }
    spans.push(Span::styled(
        sev_label,
        theme.severity_style(finding.severity),
    ));
    spans.push(Span::styled(rule_part, theme.muted_style()));
    spans.push(Span::styled(
        visible_detail,
        if is_cursor || triage == SmellTriageState::Kept {
            theme.text_style().add_modifier(Modifier::BOLD)
        } else {
            theme.text_style()
        },
    ));
    Line::from(spans)
}

fn render_inline_comment(
    entry: &CommentEntry,
    is_cursor: bool,
    inner_width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let prefix = if is_cursor { "▸ " } else { "  " };
    let tag = "[NOTE] ";
    let anchor = format!(
        "({}) ",
        sanitize_display_text(&format_anchor_badge(&entry.comment.anchor))
    );
    let first_line = entry.comment.body.lines().next().unwrap_or("");
    let extra_lines = entry.comment.body.lines().count().saturating_sub(1);
    let body_summary = if extra_lines > 0 {
        format!("{} (+{extra_lines}L)", sanitize_display_text(first_line))
    } else {
        sanitize_display_text(first_line)
    };

    let used = display_width(prefix) + display_width(tag) + display_width(&anchor);
    let body_budget = inner_width.saturating_sub(used);
    let visible_body = truncate_right(&body_summary, body_budget);

    Line::from(vec![
        Span::styled(prefix, theme.line_number_style(is_cursor)),
        Span::styled(tag, theme.accent_bold_style()),
        Span::styled(anchor, theme.muted_style()),
        Span::styled(
            visible_body,
            if is_cursor {
                theme.text_style().add_modifier(Modifier::BOLD)
            } else {
                theme.text_style()
            },
        ),
    ])
}

fn digit_count(mut n: u32) -> usize {
    if n == 0 {
        return 1;
    }
    let mut digits = 0usize;
    while n > 0 {
        n /= 10;
        digits += 1;
    }
    digits
}

#[cfg(test)]
mod tests {
    use diffvet_core::ThemePreset;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;
    use ratatui::widgets::{Block, BorderType, Borders};

    use super::{ScrollBadgeKind, ScrollProgress, build_scroll_badge, render_border_scrollbar};
    use crate::theme::ResolvedTheme;

    #[test]
    fn scroll_progress_classifies_all_top_percent_and_bot_accurately() {
        // Non-overflowing cases always classify as All with no overflow.
        for (scroll, vh, total) in [
            (0, 20, 0),
            (0, 20, 1),
            (0, 20, 10),
            (0, 20, 20),
            (5, 20, 15),
        ] {
            let p = ScrollProgress::compute(scroll, vh, total);
            assert_eq!(p.badge, ScrollBadgeKind::All);
            assert!(!p.overflows());
            assert_eq!(p.badge_label(), " All ");
            assert_eq!(p.scroll_offset, 0);
            assert_eq!(p.max_scroll, 0);
        }

        // Single-row overflow only has Top (0) and Bot (1).
        let top_one = ScrollProgress::compute(0, 20, 21);
        assert_eq!(top_one.badge, ScrollBadgeKind::Top);
        assert!(top_one.overflows());
        assert_eq!(top_one.badge_label(), " Top ");

        let bot_one = ScrollProgress::compute(1, 20, 21);
        assert_eq!(bot_one.badge, ScrollBadgeKind::Bot);
        assert!(bot_one.overflows());
        assert_eq!(bot_one.badge_label(), " Bot ");

        // Exact midpoint and symmetric rounding.
        assert_eq!(
            ScrollProgress::compute(40, 20, 100).badge,
            ScrollBadgeKind::Percent(50)
        );
        assert_eq!(ScrollProgress::compute(40, 20, 100).badge_label(), " 50% ");
        assert_eq!(
            ScrollProgress::compute(1, 10, 13).badge,
            ScrollBadgeKind::Percent(33)
        );
        assert_eq!(
            ScrollProgress::compute(2, 10, 13).badge,
            ScrollBadgeKind::Percent(67)
        );

        // Strictly intermediate offsets clamp to 1..=99 (never 0% or 100%).
        assert_eq!(
            ScrollProgress::compute(1, 20, 1020).badge,
            ScrollBadgeKind::Percent(1)
        );
        assert_eq!(
            ScrollProgress::compute(999, 20, 1020).badge,
            ScrollBadgeKind::Percent(99)
        );

        // Past-end scroll offsets clamp cleanly to Bot.
        let past_end = ScrollProgress::compute(500, 20, 100);
        assert_eq!(past_end.badge, ScrollBadgeKind::Bot);
        assert_eq!(past_end.scroll_offset, 80);

        // Zero viewport height clamps safely to 1 without panicking.
        let zero_vh = ScrollProgress::compute(0, 0, 5);
        assert_eq!(zero_vh.viewport_height, 1);
        assert_eq!(zero_vh.max_scroll, 4);
        assert_eq!(zero_vh.badge, ScrollBadgeKind::Top);
    }

    #[test]
    fn border_scrollbar_sizes_thumb_proportionally_and_preserves_corners_and_code_columns() {
        let theme = ResolvedTheme::from_preset(ThemePreset::Dark);
        let pane = Rect::new(0, 0, 30, 22); // inner height = 20

        let draw_pane = |progress: ScrollProgress| {
            let backend = TestBackend::new(pane.width, pane.height);
            let mut terminal = Terminal::new(backend).expect("test terminal");
            terminal
                .draw(|frame| {
                    let block = Block::default()
                        .borders(Borders::ALL)
                        .border_type(BorderType::Rounded)
                        .border_style(theme.border_style(true))
                        .style(theme.base_style())
                        .title_bottom(build_scroll_badge(progress, &theme, true));
                    frame.render_widget(block, pane);
                    render_border_scrollbar(frame, pane, progress, &theme, true);
                })
                .expect("draw");
            terminal.backend().buffer().clone()
        };

        // 1. Non-overflowing: no thumb cells on right border, badge reads ` All `.
        let all_buf = draw_pane(ScrollProgress::compute(0, 20, 20));
        assert_eq!(all_buf[(pane.width - 1, 0)].symbol(), "╮");
        assert_eq!(all_buf[(pane.width - 1, pane.height - 1)].symbol(), "╯");
        for y in 1..(pane.height - 1) {
            assert_eq!(all_buf[(pane.width - 1, y)].symbol(), "│");
        }

        // 2. Overflowing 20/100 rows -> thumb length = 20/100 * 20 = 4 cells.
        let thumb_rows = |buf: &ratatui::buffer::Buffer| -> Vec<u16> {
            (1..(pane.height - 1))
                .filter(|&y| buf[(pane.width - 1, y)].symbol() == "█")
                .collect()
        };

        let top_buf = draw_pane(ScrollProgress::compute(0, 20, 100));
        assert_eq!(top_buf[(pane.width - 1, 0)].symbol(), "╮");
        assert_eq!(top_buf[(pane.width - 1, pane.height - 1)].symbol(), "╯");
        assert_eq!(thumb_rows(&top_buf), vec![1, 2, 3, 4]);
        // Non-thumb border rows keep the original `│` border glyph intact.
        assert_eq!(top_buf[(pane.width - 1, 5)].symbol(), "│");
        // Inner code column immediately left of right border is never overwritten.
        for y in 1..(pane.height - 1) {
            assert_eq!(top_buf[(pane.width - 2, y)].symbol(), " ");
        }

        let mid_buf = draw_pane(ScrollProgress::compute(40, 20, 100));
        assert_eq!(thumb_rows(&mid_buf), vec![9, 10, 11, 12]);

        let bot_buf = draw_pane(ScrollProgress::compute(80, 20, 100));
        assert_eq!(bot_buf[(pane.width - 1, 0)].symbol(), "╮");
        assert_eq!(bot_buf[(pane.width - 1, pane.height - 1)].symbol(), "╯");
        assert_eq!(thumb_rows(&bot_buf), vec![17, 18, 19, 20]);

        // 3. Very large diff enforces minimum 1-cell thumb at both top and bottom.
        let huge_top = draw_pane(ScrollProgress::compute(0, 20, 10_000));
        assert_eq!(thumb_rows(&huge_top), vec![1]);
        let huge_bot = draw_pane(ScrollProgress::compute(9_980, 20, 10_000));
        assert_eq!(thumb_rows(&huge_bot), vec![20]);
    }
}
