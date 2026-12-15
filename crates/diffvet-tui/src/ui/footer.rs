//! Compact status bar and dynamic keyhint footer widget.

use diffvet_core::ThemeToken;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::state::{ActiveOverlay, AppState, FocusPane};
use crate::ui::{display_width, sanitize_display_text, truncate_right};

/// Renders the two-row footer (status/chord line + dynamic keyhint line) into `area`.
pub fn render(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let theme = state.theme();
    let width = usize::from(area.width);

    // Row 0: Focus badge + active position / pending chord / status message + theme preset on right.
    let focus_badge = match state.focus() {
        FocusPane::Sidebar => " FILES ",
        FocusPane::Diff => " DIFF ",
    };

    let mut status_spans = vec![
        Span::styled(focus_badge, theme.selection_style()),
        Span::raw(" "),
    ];

    let preset_tag = format!(" theme: {} ", theme.preset());
    let right_len = display_width(&preset_tag);
    let msg_budget = width
        .saturating_sub(display_width(focus_badge) + 1 + right_len + 1)
        .max(1);

    if let Some(pending) = state.dispatcher().pending_display() {
        status_spans.push(Span::styled(
            format!("Chord: {pending}"),
            theme.accent_bold_style(),
        ));
    } else if let Some(msg) = state.status_message() {
        let sanitized = sanitize_display_text(msg);
        status_spans.push(Span::styled(
            truncate_right(&sanitized, msg_budget),
            theme.accent_style(),
        ));
    } else if let Some(file) = state.selected_file_analysis() {
        let total_rows = state.diff_view().rows.len();
        let row_pos = if total_rows == 0 {
            0
        } else {
            state.diff_view().cursor + 1
        };
        let hunk_info = match state.diff_view().active_hunk_index() {
            Some(idx) => format!("Hunk {}/{}", idx + 1, file.hunks.len().max(1)),
            None => format!("{} hunks", file.hunks.len()),
        };
        status_spans.push(Span::styled(
            format!("Row {row_pos}/{total_rows} · {hunk_info}"),
            theme.muted_style(),
        ));
    } else {
        status_spans.push(Span::styled("No file selected", theme.muted_style()));
    }

    let left_len: usize = status_spans.iter().map(Span::width).sum();
    if width > left_len.saturating_add(right_len) {
        status_spans.push(Span::raw(" ".repeat(width - left_len - right_len)));
        status_spans.push(Span::styled(preset_tag, theme.muted_style()));
    }

    // Row 1: Dynamic keyhints rendered directly from the resolved active Keymap or active overlay.
    let hints = hints_for_overlay(state);

    let mut hint_spans = vec![Span::raw(" ")];
    let mut used = 1usize;
    let key_style = Style::default()
        .fg(theme.color(ThemeToken::Accent))
        .add_modifier(Modifier::BOLD);

    for (idx, hint) in hints.iter().enumerate() {
        let sep = if idx == 0 { "" } else { " · " };
        let piece_len =
            display_width(sep) + display_width(&hint.keys) + 1 + display_width(hint.label);

        if used.saturating_add(piece_len) > width {
            break;
        }

        if !sep.is_empty() {
            hint_spans.push(Span::styled(sep, theme.muted_style()));
        }
        hint_spans.push(Span::styled(hint.keys.clone(), key_style));
        hint_spans.push(Span::raw(" "));
        hint_spans.push(Span::styled(hint.label, theme.muted_style()));
        used = used.saturating_add(piece_len);
    }

    let lines = vec![Line::from(status_spans), Line::from(hint_spans)];
    frame.render_widget(Paragraph::new(lines).style(theme.base_style()), area);
}

fn hints_for_overlay(state: &AppState) -> Vec<crate::keymap::FooterHint> {
    match state.overlay() {
        ActiveOverlay::Help { .. } => state.keymap().footer_hints(true),
        ActiveOverlay::Comment => vec![
            crate::keymap::FooterHint {
                keys: "Enter/Ctrl+S".to_owned(),
                label: "save",
            },
            crate::keymap::FooterHint {
                keys: "Tab".to_owned(),
                label: "scope",
            },
            crate::keymap::FooterHint {
                keys: "Ctrl+J".to_owned(),
                label: "newline",
            },
            crate::keymap::FooterHint {
                keys: "Esc".to_owned(),
                label: "cancel",
            },
        ],
        ActiveOverlay::Round2Checklist { .. } => vec![
            crate::keymap::FooterHint {
                keys: "j/k".to_owned(),
                label: "select",
            },
            crate::keymap::FooterHint {
                keys: "Enter".to_owned(),
                label: "jump",
            },
            crate::keymap::FooterHint {
                keys: "Esc/r".to_owned(),
                label: "close",
            },
        ],
        ActiveOverlay::GateVerdict => vec![
            crate::keymap::FooterHint {
                keys: "Tab/←/→".to_owned(),
                label: "switch verdict",
            },
            crate::keymap::FooterHint {
                keys: "j/k".to_owned(),
                label: "scroll",
            },
            crate::keymap::FooterHint {
                keys: "Enter".to_owned(),
                label: "dispatch",
            },
            crate::keymap::FooterHint {
                keys: "Esc".to_owned(),
                label: "back",
            },
        ],
        ActiveOverlay::None => state.keymap().footer_hints(false),
    }
}
