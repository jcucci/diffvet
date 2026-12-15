//! Compact Review Budget header widget.
//!
//! Displays session context, files changed, LOC `+/-`, `% mechanical`, remaining unreviewed hunk
//! count, active smell counts, live kept-smell / comment counters, and elapsed session timer
//! cleanly within two rows on `80x24`+.

use std::time::Duration;

use diffvet_core::{ReviewLane, RuleSeverity, ThemeToken};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::state::AppState;
use crate::ui::{display_width, sanitize_display_text};

/// Formats an elapsed [`Duration`] as `MM:SS` (or `H:MM:SS` once >= 1 hour).
#[must_use]
pub fn format_elapsed(elapsed: Duration) -> String {
    let total_secs = elapsed.as_secs();
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

/// Renders the two-row compact Review Budget header into `area`.
pub fn render(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let lines = vec![
        build_title_row(usize::from(area.width), state),
        build_budget_row(state),
    ];
    frame.render_widget(
        Paragraph::new(lines).style(state.theme().base_style()),
        area,
    );
}

fn build_title_row(width: usize, state: &AppState) -> Line<'static> {
    let theme = state.theme();
    let elapsed_str = format_elapsed(state.elapsed());

    let mut spans = vec![
        Span::styled(" diffvet review ", theme.accent_bold_style()),
        Span::styled("· ", theme.muted_style()),
        Span::styled(
            sanitize_display_text(&state.report().source_label),
            theme.text_style(),
        ),
    ];

    if let Some(resolution) = state.checkpoint_resolution() {
        spans.push(Span::styled(" · ", theme.muted_style()));
        spans.push(Span::styled(
            format!(
                "round-2 ({}/{} resolved)",
                resolution.summary.resolved, resolution.summary.total
            ),
            theme.approved_style(),
        ));
    }

    let timer_label = format!(" {elapsed_str} ");
    let left_len: usize = spans.iter().map(Span::width).sum();
    let right_len = display_width(&timer_label);
    if width > left_len.saturating_add(right_len) {
        let pad = width - left_len - right_len;
        spans.push(Span::raw(" ".repeat(pad)));
    } else {
        spans.push(Span::raw(" "));
    }
    spans.push(Span::styled(
        timer_label,
        Style::default()
            .fg(theme.color(ThemeToken::Accent))
            .add_modifier(Modifier::BOLD),
    ));

    Line::from(spans)
}

fn build_budget_row(state: &AppState) -> Line<'static> {
    let theme = state.theme();
    let budget = &state.report().budget;
    let remaining = state.remaining_unreviewed_hunks();

    let file_word = if budget.total_files == 1 {
        "file"
    } else {
        "files"
    };
    let mech_pct = format!("{:.0}%", budget.mechanical_pct.round());

    let mut spans = vec![
        Span::styled(
            format!(" {} {file_word}", budget.total_files),
            theme.text_style().add_modifier(Modifier::BOLD),
        ),
        Span::styled(" │ ", theme.muted_style()),
        Span::styled(
            format!("+{}", budget.lines_added),
            Style::default()
                .fg(theme.color(ThemeToken::DiffAddFg))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("/", theme.muted_style()),
        Span::styled(
            format!("-{}", budget.lines_removed),
            Style::default()
                .fg(theme.color(ThemeToken::DiffDelFg))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" │ ", theme.muted_style()),
        Span::styled(
            format!("{mech_pct} mech"),
            theme.lane_style(ReviewLane::Mechanical),
        ),
        Span::styled(" │ ", theme.muted_style()),
        Span::styled(
            format!("Unreviewed: {remaining}/{}", budget.total_hunks),
            if remaining == 0 {
                theme.approved_style().add_modifier(Modifier::BOLD)
            } else {
                theme.accent_bold_style()
            },
        ),
    ];

    append_finding_counts(&mut spans, budget, theme);

    let kept = state.kept_smell_count();
    let notes = state.comments().len();
    if kept > 0 || notes > 0 {
        spans.push(Span::styled(" │ ", theme.muted_style()));
        if kept > 0 {
            spans.push(Span::styled(
                format!("{kept} kept"),
                theme.severity_style(RuleSeverity::Warn),
            ));
        }
        if kept > 0 && notes > 0 {
            spans.push(Span::styled(" ", theme.muted_style()));
        }
        if notes > 0 {
            let word = if notes == 1 { "note" } else { "notes" };
            spans.push(Span::styled(
                format!("{notes} {word}"),
                theme.accent_bold_style(),
            ));
        }
    }

    Line::from(spans)
}

fn append_finding_counts(
    spans: &mut Vec<Span<'static>>,
    budget: &diffvet_core::ReviewBudget,
    theme: &crate::theme::ResolvedTheme,
) {
    if budget.total_findings == 0 {
        return;
    }

    spans.push(Span::styled(" │ ", theme.muted_style()));
    let mut first_sev = true;
    for (count, suffix, severity) in [
        (budget.error_findings, "E", RuleSeverity::Error),
        (budget.warn_findings, "W", RuleSeverity::Warn),
        (budget.info_findings, "I", RuleSeverity::Info),
    ] {
        if count == 0 {
            continue;
        }
        if !first_sev {
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(
            format!("{count}{suffix}"),
            theme.severity_style(severity),
        ));
        first_sev = false;
    }
}
