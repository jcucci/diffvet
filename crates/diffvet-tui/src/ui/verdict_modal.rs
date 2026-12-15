//! Centered Gate Verdict modal overlay (`v` / configured `[keybindings].gate_verdict`).
//!
//! Displays the session recap card, `REQUEST_CHANGES` / `APPROVE` toggle pills, exact scrollable
//! compiled Markdown prompt preview, configured output target badge, and dispatch controls.

use diffvet_core::{GateVerdict, RuleSeverity};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::state::AppState;
use crate::theme::ResolvedTheme;
use crate::ui::{border_type, centered_rect, sanitize_display_text, truncate_right};
use crate::verdict::GateVerdictState;

/// Renders the centered Gate Verdict screen over `area`.
pub fn render(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    let popup_area = centered_rect(area, 86, 86);
    if popup_area.width < 24 || popup_area.height < 10 {
        return;
    }

    // Vertical overhead inside `popup_area`: 2 outer borders + 3 summary + 2 selector + 1 footer + 2 preview borders = 10.
    let preview_inner_height = usize::from(popup_area.height.saturating_sub(10)).max(1);
    let total_preview_lines = state
        .gate_verdict_state()
        .map_or(0, |gv| gv.active_prompt().markdown.lines().count());
    state.clamp_verdict_preview_scroll(total_preview_lines.saturating_sub(preview_inner_height));

    let Some(gv) = state.gate_verdict_state() else {
        return;
    };

    let theme = state.theme();
    let border = border_type(state.config().ui.border_style);
    let block = Block::default()
        .title(Span::styled(" Gate Verdict ", theme.accent_bold_style()))
        .borders(Borders::ALL)
        .border_type(border)
        .border_style(theme.border_style(true))
        .style(theme.base_style());

    let inner = block.inner(popup_area);
    frame.render_widget(Clear, popup_area);
    frame.render_widget(block, popup_area);

    if inner.width < 16 || inner.height < 6 {
        return;
    }

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Session summary card
            Constraint::Length(2), // Verdict selector + delivery target
            Constraint::Min(3),    // Compiled Markdown prompt preview
            Constraint::Length(1), // Action hints
        ])
        .split(inner);

    render_summary_card(frame, sections[0], gv, theme);
    render_verdict_selector(frame, sections[1], gv, state, theme);
    render_prompt_preview(frame, sections[2], gv, border, theme);
    render_action_footer(frame, sections[3], theme);
}

fn render_summary_card(
    frame: &mut Frame<'_>,
    area: Rect,
    gv: &GateVerdictState,
    theme: &ResolvedTheme,
) {
    let width = usize::from(area.width);
    let recap = sanitize_display_text(&gv.summary.recap_line());
    let detail_line = Line::from(vec![
        Span::styled(" Hunks: ", theme.muted_style()),
        Span::styled(
            format!("{}/{}", gv.summary.hunks_reviewed, gv.summary.total_hunks),
            if gv.summary.hunks_reviewed >= gv.summary.total_hunks {
                theme.approved_style().add_modifier(Modifier::BOLD)
            } else {
                theme.accent_bold_style()
            },
        ),
        Span::styled(" │ Smells: ", theme.muted_style()),
        Span::styled(
            format!("{} kept", gv.summary.smells_kept),
            if gv.summary.smells_kept > 0 {
                theme.severity_style(RuleSeverity::Warn)
            } else {
                theme.muted_style()
            },
        ),
        Span::styled(
            format!(
                " / {} dismissed ({} total)",
                gv.summary.smells_dismissed, gv.summary.total_smells
            ),
            theme.muted_style(),
        ),
        Span::styled(" │ Comments: ", theme.muted_style()),
        Span::styled(
            gv.summary.comments_added.to_string(),
            theme.accent_bold_style(),
        ),
    ]);

    let summary_lines = vec![
        Line::from(vec![
            Span::raw(" "),
            Span::styled(
                truncate_right(&recap, width.saturating_sub(2)),
                theme.text_style().add_modifier(Modifier::BOLD),
            ),
        ]),
        detail_line,
    ];
    let summary_block = Block::default()
        .borders(Borders::BOTTOM)
        .border_style(theme.border_style(false))
        .style(theme.base_style());
    frame.render_widget(
        Paragraph::new(summary_lines)
            .block(summary_block)
            .style(theme.base_style()),
        area,
    );
}

fn render_verdict_selector(
    frame: &mut Frame<'_>,
    area: Rect,
    gv: &GateVerdictState,
    state: &AppState,
    theme: &ResolvedTheme,
) {
    let width = usize::from(area.width);
    let rc_selected = gv.selected == GateVerdict::RequestChanges;
    let approve_selected = gv.selected == GateVerdict::Approve;

    let rc_style = if rc_selected {
        theme
            .severity_style(RuleSeverity::Warn)
            .add_modifier(Modifier::REVERSED)
    } else {
        theme.muted_style()
    };

    let approve_style = if approve_selected {
        theme
            .approved_style()
            .add_modifier(Modifier::BOLD | Modifier::REVERSED)
    } else {
        theme.muted_style()
    };

    let selector_line = Line::from(vec![
        Span::styled(" Decision: ", theme.muted_style()),
        Span::styled(
            if rc_selected {
                " ● [1] REQUEST_CHANGES "
            } else {
                " ○ [1] REQUEST_CHANGES "
            },
            rc_style,
        ),
        Span::raw("  "),
        Span::styled(
            if approve_selected {
                " ● [2] APPROVE "
            } else {
                " ○ [2] APPROVE "
            },
            approve_style,
        ),
    ]);

    let target_str = sanitize_display_text(&state.config().output.default_target.to_string());
    let hook_note = if state.config().aidlc.command_hook.is_some() {
        " + command_hook"
    } else {
        ""
    };
    let checkpoint_note = if rc_selected {
        " · auto-saves local checkpoint"
    } else {
        ""
    };
    let delivery_line = Line::from(vec![
        Span::styled(" Output:   ", theme.muted_style()),
        Span::styled(
            truncate_right(
                &format!("{target_str}{hook_note}{checkpoint_note}"),
                width.saturating_sub(12),
            ),
            theme.accent_style(),
        ),
    ]);

    frame.render_widget(
        Paragraph::new(vec![selector_line, delivery_line]).style(theme.base_style()),
        area,
    );
}

fn render_prompt_preview(
    frame: &mut Frame<'_>,
    area: Rect,
    gv: &GateVerdictState,
    border: ratatui::widgets::BorderType,
    theme: &ResolvedTheme,
) {
    let prompt = gv.active_prompt();
    let finding_word = if prompt.finding_count == 1 {
        "finding"
    } else {
        "findings"
    };
    let note_word = if prompt.comment_count == 1 {
        "note"
    } else {
        "notes"
    };
    let preview_title = format!(
        " Compiled Prompt Preview ({} · {} {finding_word}, {} {note_word}) ",
        prompt.verdict, prompt.finding_count, prompt.comment_count
    );
    let preview_block = Block::default()
        .title(Span::styled(preview_title, theme.accent_style()))
        .borders(Borders::ALL)
        .border_type(border)
        .border_style(theme.border_style(false))
        .style(theme.base_style());
    let preview_inner = preview_block.inner(area);
    frame.render_widget(preview_block, area);

    if preview_inner.width == 0 || preview_inner.height == 0 {
        return;
    }

    let max_w = usize::from(preview_inner.width).saturating_sub(1);
    let max_h = usize::from(preview_inner.height);
    let mut preview_lines = Vec::with_capacity(max_h);

    for raw in prompt.markdown.lines().skip(gv.preview_scroll).take(max_h) {
        let sanitized = sanitize_display_text(raw);
        let style = if sanitized.starts_with("## ") || sanitized.starts_with("### ") {
            theme.accent_bold_style()
        } else if sanitized.starts_with("- `") || sanitized.starts_with("- ") {
            theme.text_style()
        } else if sanitized.starts_with("**Scope:**") {
            theme.hunk_header_style()
        } else {
            theme.muted_style()
        };
        preview_lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(truncate_right(&sanitized, max_w), style),
        ]));
    }

    frame.render_widget(
        Paragraph::new(preview_lines).style(theme.base_style()),
        preview_inner,
    );
}

fn render_action_footer(frame: &mut Frame<'_>, area: Rect, theme: &ResolvedTheme) {
    let hints = Line::from(vec![
        Span::raw(" "),
        Span::styled("Tab/←/→", theme.accent_bold_style()),
        Span::styled(" switch · ", theme.muted_style()),
        Span::styled("j/k", theme.accent_bold_style()),
        Span::styled(" scroll preview · ", theme.muted_style()),
        Span::styled("Enter", theme.approved_style().add_modifier(Modifier::BOLD)),
        Span::styled(" dispatch verdict · ", theme.muted_style()),
        Span::styled("Esc", theme.accent_bold_style()),
        Span::styled(" back", theme.muted_style()),
    ]);
    frame.render_widget(Paragraph::new(hints).style(theme.base_style()), area);
}
