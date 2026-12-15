//! Round-2 `--since-last` checkpoint delta banner and scrollable checklist overlay.
//!
//! Displays resolved vs. remaining (modified / unchanged) items from the prior review round
//! compactly above the diff workspace, and expands into a navigable checklist modal (`r`)
//! allowing one-keypress jumps to any tracked file/line.

use diffvet_core::{CheckpointResolution, ResolutionStatus, RuleSeverity};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::state::{ActiveOverlay, AppState};
use crate::theme::ResolvedTheme;
use crate::ui::{border_type, centered_rect, display_width, sanitize_display_text, truncate_right};

/// Maximum number of inline checklist preview rows rendered in the compact Round-2 banner.
const MAX_BANNER_PREVIEW_ITEMS: usize = 3;

/// Computes the vertical height (in terminal rows) reserved for the compact Round-2 banner
/// above the main sidebar/diff layout. Returns `0` when not in `--since-last` mode or when
/// the terminal is too short.
#[must_use]
pub fn compact_banner_height(area_height: u16, state: &AppState) -> u16 {
    let Some(res) = state.checkpoint_resolution() else {
        return 0;
    };
    if area_height < 12 {
        return 0;
    }

    let item_count = res.findings.len() + res.comments.len();
    if item_count == 0 || area_height < 18 {
        return 1;
    }

    let preview_items = item_count.min(MAX_BANNER_PREVIEW_ITEMS);
    let has_more = item_count > preview_items;
    let total_rows = 1 + preview_items + usize::from(has_more);
    u16::try_from(total_rows).unwrap_or(5).min(5)
}

/// Renders the compact Round-2 checkpoint delta banner into `area`.
pub fn render_banner(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let Some(res) = state.checkpoint_resolution() else {
        return;
    };
    if area.width == 0 || area.height == 0 {
        return;
    }

    let theme = state.theme();
    let width = usize::from(area.width);
    let remaining = res.summary.modified + res.summary.unchanged;

    let clean_id = sanitize_display_text(&res.checkpoint_id);
    let resolved_label = format!("✓ {} resolved", res.summary.resolved);
    let modified_label = format!("~ {} modified", res.summary.modified);
    let unchanged_label = format!("○ {} unchanged", res.summary.unchanged);
    let show_hint = remaining > 0 || res.summary.total > 0;

    let prefix_width = display_width(" Round-2 ") + 1;
    let counts_width = display_width(&resolved_label)
        + 3
        + display_width(&modified_label)
        + 3
        + display_width(&unchanged_label);
    let hint_width = if show_hint {
        3 + 1 + display_width(" checklist")
    } else {
        0
    };
    let id_budget = width.saturating_sub(prefix_width + 3 + counts_width + hint_width);

    let mut summary_spans = vec![
        Span::styled(" Round-2 ", theme.selection_style()),
        Span::raw(" "),
    ];
    if id_budget >= 4 && !clean_id.is_empty() {
        summary_spans.push(Span::styled(
            truncate_right(&clean_id, id_budget),
            theme.accent_bold_style(),
        ));
        summary_spans.push(Span::styled(" │ ", theme.muted_style()));
    }
    summary_spans.extend([
        Span::styled(
            resolved_label,
            theme.approved_style().add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · ", theme.muted_style()),
        Span::styled(modified_label, theme.severity_style(RuleSeverity::Warn)),
        Span::styled(" · ", theme.muted_style()),
        Span::styled(
            unchanged_label,
            if res.summary.unchanged > 0 {
                theme.severity_style(RuleSeverity::Error)
            } else {
                theme.muted_style()
            },
        ),
    ]);

    let used_width: usize = summary_spans.iter().map(Span::width).sum();
    if show_hint && used_width.saturating_add(hint_width) <= width {
        summary_spans.push(Span::styled(" │ ", theme.muted_style()));
        summary_spans.push(Span::styled("r", theme.accent_bold_style()));
        summary_spans.push(Span::styled(" checklist", theme.muted_style()));
    }

    let mut lines = vec![Line::from(summary_spans)];

    if area.height > 1 {
        let items = collect_checklist_rows(res);
        let max_body_rows = usize::from(area.height - 1);
        let overflow = items.len() > max_body_rows;
        let show_count = if overflow {
            max_body_rows.saturating_sub(1)
        } else {
            items.len().min(max_body_rows)
        };

        for item in items.iter().take(show_count) {
            lines.push(render_checklist_item_line(item, false, width, theme));
        }

        if overflow {
            let extra = items.len().saturating_sub(show_count);
            let more_text = truncate_right(
                &format!("   … +{extra} more round-2 items (press `r` to view full checklist)"),
                width,
            );
            lines.push(Line::from(vec![Span::styled(
                more_text,
                theme.muted_style(),
            )]));
        }
    }

    frame.render_widget(Paragraph::new(lines).style(theme.base_style()), area);
}

/// Renders the centered, scrollable Round-2 `--since-last` checklist overlay (`r`).
pub fn render_overlay(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    let popup_area = centered_rect(area, 80, 76);
    if popup_area.width < 18 || popup_area.height < 8 {
        return;
    }

    let inner_height = usize::from(popup_area.height.saturating_sub(4)).max(1);
    state.sync_round2_overlay_scroll(inner_height);

    let Some(res) = state.checkpoint_resolution() else {
        return;
    };

    let (scroll, selected) = match state.overlay() {
        ActiveOverlay::Round2Checklist { scroll, selected } => (scroll, selected),
        _ => (0, 0),
    };

    let theme = state.theme();
    let title = format!(
        " Round-2 Checklist: {} ({}/{} resolved) ",
        sanitize_display_text(&res.checkpoint_id),
        res.summary.resolved,
        res.summary.total
    );
    let block = Block::default()
        .title(Span::styled(title, theme.accent_bold_style()))
        .borders(Borders::ALL)
        .border_type(border_type(state.config().ui.border_style))
        .border_style(theme.border_style(true))
        .style(theme.base_style());

    let inner = block.inner(popup_area);
    frame.render_widget(Clear, popup_area);
    frame.render_widget(block, popup_area);

    if inner.width < 8 || inner.height < 3 {
        return;
    }

    let width = usize::from(inner.width);
    let items = collect_checklist_rows(res);
    let list_budget = usize::from(inner.height.saturating_sub(2));

    let mut lines = Vec::with_capacity(usize::from(inner.height));
    lines.push(Line::from(vec![
        Span::styled(
            format!(" ✓ {} resolved", res.summary.resolved),
            theme.approved_style().add_modifier(Modifier::BOLD),
        ),
        Span::styled("  ·  ", theme.muted_style()),
        Span::styled(
            format!("~ {} modified", res.summary.modified),
            theme.severity_style(RuleSeverity::Warn),
        ),
        Span::styled("  ·  ", theme.muted_style()),
        Span::styled(
            format!("○ {} unchanged", res.summary.unchanged),
            if res.summary.unchanged > 0 {
                theme.severity_style(RuleSeverity::Error)
            } else {
                theme.muted_style()
            },
        ),
    ]));

    if items.is_empty() {
        lines.push(Line::from(Span::styled(
            " No prior smells or comments were recorded in this checkpoint.",
            theme.muted_style(),
        )));
    } else {
        for (idx, item) in items.iter().enumerate().skip(scroll).take(list_budget) {
            lines.push(render_checklist_item_line(
                item,
                idx == selected,
                width,
                theme,
            ));
        }
    }

    // Pad to push footer hint to the bottom row of the modal.
    while lines.len() + 1 < usize::from(inner.height) {
        lines.push(Line::from(""));
    }
    lines.push(Line::from(vec![
        Span::raw(" "),
        Span::styled("j/k", theme.accent_bold_style()),
        Span::styled(" select · ", theme.muted_style()),
        Span::styled("Enter", theme.accent_bold_style()),
        Span::styled(" jump to file · ", theme.muted_style()),
        Span::styled("Esc/r", theme.accent_bold_style()),
        Span::styled(" close", theme.muted_style()),
    ]));

    frame.render_widget(Paragraph::new(lines).style(theme.base_style()), inner);
}

struct ChecklistRow {
    status: ResolutionStatus,
    kind_tag: &'static str,
    location: String,
    summary: String,
}

fn collect_checklist_rows(res: &CheckpointResolution) -> Vec<ChecklistRow> {
    let mut rows = Vec::with_capacity(res.findings.len() + res.comments.len());

    for item in &res.findings {
        let loc = match (&item.current_path, item.current_line_span) {
            (Some(path), Some((s, e))) => format!("{}:L{s}-L{e}", path.display()),
            (Some(path), None) => path.display().to_string(),
            (None, _) => format!(
                "{}:L{}-L{}",
                item.finding.path.display(),
                item.finding.line_start,
                item.finding.line_end
            ),
        };
        rows.push(ChecklistRow {
            status: item.status,
            kind_tag: "smell",
            location: loc,
            summary: format!("({}) {}", item.finding.rule_id, item.finding.title),
        });
    }

    for item in &res.comments {
        let loc = match (&item.current_path, item.current_line_span) {
            (Some(path), Some((s, e))) => format!("{}:L{s}-L{e}", path.display()),
            (Some(path), None) => path.display().to_string(),
            (None, _) => item
                .comment
                .anchor
                .format_location()
                .unwrap_or_else(|| "overall".to_owned()),
        };
        let first_line = item.comment.body.lines().next().unwrap_or("").trim();
        rows.push(ChecklistRow {
            status: item.status,
            kind_tag: "note",
            location: loc,
            summary: first_line.to_owned(),
        });
    }

    rows
}

fn render_checklist_item_line(
    item: &ChecklistRow,
    is_selected: bool,
    width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let (badge, badge_style): (&'static str, Style) = match item.status {
        ResolutionStatus::Resolved => (
            "[✓ resolved]",
            theme.approved_style().add_modifier(Modifier::BOLD),
        ),
        ResolutionStatus::Modified => ("[~ modified]", theme.severity_style(RuleSeverity::Warn)),
        ResolutionStatus::Unchanged => ("[○ remaining]", theme.severity_style(RuleSeverity::Error)),
    };

    let prefix = if is_selected { "▸ " } else { "  " };
    let tag = format!(" [{}] ", item.kind_tag);
    let loc = sanitize_display_text(&item.location);
    let loc_part = format!("{loc} — ");
    let summary = sanitize_display_text(&item.summary);

    let used = display_width(prefix)
        + display_width(badge)
        + display_width(&tag)
        + display_width(&loc_part);
    let summary_budget = width.saturating_sub(used);
    let truncated_summary = truncate_right(&summary, summary_budget);

    if is_selected {
        let sel = theme.selection_style();
        let full = format!("{prefix}{badge}{tag}{loc_part}{truncated_summary}");
        let padded = format!(
            "{full}{}",
            " ".repeat(width.saturating_sub(display_width(&full)))
        );
        Line::from(Span::styled(padded, sel))
    } else {
        let text_style = if item.status == ResolutionStatus::Resolved {
            theme.muted_style()
        } else {
            theme.text_style()
        };
        Line::from(vec![
            Span::raw(prefix),
            Span::styled(badge, badge_style),
            Span::styled(tag, theme.muted_style()),
            Span::styled(loc_part, theme.accent_style()),
            Span::styled(truncated_summary, text_style),
        ])
    }
}
