//! Risk-grouped file sidebar widget (`Flagged`, `Core Logic`, and `Mechanical` lanes).

use diffvet_core::{FileAnalysis, ReviewLane, RuleSeverity};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

use crate::state::{AppState, FocusPane, SidebarRow};
use crate::ui::{border_type, display_width, sanitize_display_text, truncate_path_left};

/// Renders the risk-grouped sidebar into `area`.
pub fn render(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    let focused = state.focus() == FocusPane::Sidebar;
    let inner_height = usize::from(area.height.saturating_sub(2));
    if inner_height > 0 {
        state.set_sidebar_viewport_height(inner_height);
    }

    let theme = state.theme();
    let title = format!(" Files ({}) ", state.report().budget.total_files);
    let block = Block::default()
        .title(Span::styled(
            title,
            if focused {
                theme.accent_bold_style()
            } else {
                theme.text_style()
            },
        ))
        .borders(Borders::ALL)
        .border_type(border_type(state.config().ui.border_style))
        .border_style(theme.border_style(focused))
        .style(theme.base_style());

    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let rows = state.sidebar_rows();
    if rows.is_empty() {
        let empty = Paragraph::new(Line::from(Span::styled(
            " No changes to review",
            theme.muted_style(),
        )))
        .style(theme.base_style());
        frame.render_widget(empty, inner);
        return;
    }

    let scroll = state.sidebar_scroll();
    let max_rows = usize::from(inner.height);
    let width = usize::from(inner.width);
    let selected_idx = state.selected_file_index();

    let mut rendered_lines = Vec::with_capacity(max_rows);
    for row in rows.iter().skip(scroll).take(max_rows) {
        match *row {
            SidebarRow::LaneHeader {
                lane,
                file_count,
                collapsed,
            } => {
                rendered_lines.push(render_lane_header(lane, file_count, collapsed, theme));
            }
            SidebarRow::File { analysis_index } => {
                if let Some(file) = state.report().files.get(analysis_index) {
                    let is_selected = selected_idx == Some(analysis_index);
                    let progress = state.file_progress(file);
                    let comment_count = state.comment_count_for_file(&file.path);
                    rendered_lines.push(render_file_row(
                        file,
                        progress,
                        comment_count,
                        is_selected,
                        width,
                        theme,
                    ));
                }
            }
        }
    }

    frame.render_widget(
        Paragraph::new(rendered_lines).style(theme.base_style()),
        inner,
    );
}

fn render_lane_header(
    lane: ReviewLane,
    file_count: usize,
    collapsed: bool,
    theme: &crate::theme::ResolvedTheme,
) -> Line<'static> {
    let icon = if collapsed { "▶" } else { "▼" };
    let suffix = if collapsed {
        format!(" ({file_count} hidden)")
    } else {
        format!(" ({file_count})")
    };

    Line::from(vec![
        Span::styled(format!("{icon} {}", lane.as_str()), theme.lane_style(lane)),
        Span::styled(suffix, theme.muted_style()),
    ])
}

fn render_file_row(
    file: &FileAnalysis,
    (reviewed, total): (usize, usize),
    comment_count: usize,
    is_selected: bool,
    inner_width: usize,
    theme: &crate::theme::ResolvedTheme,
) -> Line<'static> {
    // Progress icon: ✓ all reviewed, ◐ partially reviewed, ○ unreviewed (or · for 0-hunk file).
    let (progress_glyph, progress_style) = if total == 0 {
        ("·", theme.muted_style())
    } else if reviewed >= total {
        ("✓", theme.approved_style().add_modifier(Modifier::BOLD))
    } else if reviewed > 0 {
        ("◐", theme.accent_style())
    } else {
        ("○", theme.muted_style())
    };

    // Per-file smell / comment / hunk indicator badge shown on the right.
    let (badge_text, badge_style) = build_file_badge(file, comment_count, theme);

    let prefix_width = 3usize; // " ✓ "
    let badge_width = if badge_text.is_empty() {
        0
    } else {
        display_width(&badge_text) + 1
    };
    let path_budget = inner_width.saturating_sub(prefix_width + badge_width);
    let sanitized_path = sanitize_display_text(&file.path.to_string_lossy());
    let display_path = truncate_path_left(&sanitized_path, path_budget);
    let used = prefix_width + display_width(&display_path) + badge_width;
    let pad = inner_width.saturating_sub(used);

    if is_selected {
        let sel = theme.selection_style();
        let mut spans = vec![
            Span::styled(format!(" {progress_glyph} "), sel),
            Span::styled(display_path, sel),
        ];
        if pad > 0 {
            spans.push(Span::styled(" ".repeat(pad), sel));
        }
        if !badge_text.is_empty() {
            spans.push(Span::styled(format!(" {badge_text}"), sel));
        }
        Line::from(spans)
    } else {
        let mut spans = vec![
            Span::raw(" "),
            Span::styled(progress_glyph, progress_style),
            Span::raw(" "),
            Span::styled(display_path, theme.text_style()),
        ];
        if pad > 0 {
            spans.push(Span::raw(" ".repeat(pad)));
        }
        if !badge_text.is_empty() {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(badge_text, badge_style));
        }
        Line::from(spans)
    }
}

fn build_file_badge(
    file: &FileAnalysis,
    comment_count: usize,
    theme: &crate::theme::ResolvedTheme,
) -> (String, Style) {
    let finding_count = file.finding_indices.len();
    if finding_count > 0 {
        let sev = file.max_severity.unwrap_or(RuleSeverity::Info);
        let glyph = match sev {
            RuleSeverity::Error => "!",
            RuleSeverity::Warn => "▲",
            RuleSeverity::Info | RuleSeverity::Off => "i",
        };
        if comment_count > 0 {
            return (
                format!("{glyph}{finding_count} ✎{comment_count}"),
                theme.severity_style(sev),
            );
        }
        return (format!("{glyph}{finding_count}"), theme.severity_style(sev));
    }

    if comment_count > 0 {
        return (format!("✎{comment_count}"), theme.accent_bold_style());
    }

    if !file.hunks.is_empty() {
        return (format!("{}h", file.hunks.len()), theme.muted_style());
    }

    (String::new(), theme.muted_style())
}
