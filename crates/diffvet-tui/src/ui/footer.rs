//! Compact status bar and dynamic keyhint footer widget.

use std::fmt::Write as _;

use diffvet_core::{EditorMode, ThemeToken};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::composer::ComposerMode;
use crate::state::{ActiveOverlay, AppState, FocusPane};
use crate::ui::{display_width, sanitize_display_text, truncate_path_left, truncate_right};

/// Renders the two-row footer (status/chord line + dynamic keyhint line) into `area`.
pub fn render(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let theme = state.theme();
    let width = usize::from(area.width);

    // Row 0: Inline search bar, or focus badge + pending chord/count / status / position + theme preset.
    let status_spans = if state.search().is_editing() {
        build_search_input_row(state, width)
    } else {
        build_normal_status_row(state, width)
    };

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

fn build_search_input_row(state: &AppState, width: usize) -> Vec<Span<'static>> {
    let theme = state.theme();
    let search = state.search();
    let badge = " SEARCH ";
    let prompt_char = search.direction().prompt_char();

    let match_tag = if search.query().is_empty() {
        " type to search ".to_owned()
    } else if search.matches().is_empty() {
        " [0/0] ".to_owned()
    } else {
        let active = search.active_match_index().map_or(1, |i| i + 1);
        format!(" [{active}/{}] ", search.matches().len())
    };
    let right_len = display_width(&match_tag);
    // Reserve cells for badge + space + prompt char + `▎` cursor + padding + match tag.
    let query_budget = width
        .saturating_sub(display_width(badge) + 3 + right_len + 1)
        .max(1);

    let (before_cursor, after_cursor) =
        slice_search_prompt_window(search.query(), search.edit_cursor(), query_budget);

    let mut spans = vec![
        Span::styled(badge, theme.selection_style()),
        Span::raw(" "),
        Span::styled(prompt_char.to_string(), theme.accent_bold_style()),
        Span::styled(before_cursor, theme.text_style()),
        Span::styled("▎", theme.accent_bold_style()),
    ];
    if !after_cursor.is_empty() {
        spans.push(Span::styled(after_cursor, theme.text_style()));
    }

    let left_len: usize = spans.iter().map(Span::width).sum();
    if width > left_len.saturating_add(right_len) {
        spans.push(Span::raw(" ".repeat(width - left_len - right_len)));
        let tag_style = if !search.query().is_empty() && search.matches().is_empty() {
            theme.severity_style(diffvet_core::RuleSeverity::Warn)
        } else {
            theme.accent_style()
        };
        spans.push(Span::styled(match_tag, tag_style));
    }

    spans
}

fn build_normal_status_row(state: &AppState, width: usize) -> Vec<Span<'static>> {
    let theme = state.theme();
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
        let label = if state.dispatcher().has_pending_chord() {
            format!("Chord: {pending}")
        } else {
            format!("Count: {pending}")
        };
        status_spans.push(Span::styled(
            truncate_right(&label, msg_budget),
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
        let mut pos_text = format!("Row {row_pos}/{total_rows} · {hunk_info}");
        if state.is_structural_diff_mode() && !state.is_raw_diff_mode() {
            if state.selected_file_structural_fallback().is_some() {
                pos_text.push_str(" · TREE:fallback");
            } else {
                pos_text.push_str(" · TREE");
            }
        }
        let hscroll = state.diff_view().horizontal_scroll;
        if hscroll > 0 {
            let _ = write!(pos_text, " · Col +{hscroll}");
        }
        if state.search().is_active() {
            let prefix = state.search().direction().prompt_char();
            let q = sanitize_display_text(state.search().query());
            let total = state.search().matches().len();
            if total > 0 {
                let active = state.search().active_match_index().map_or(1, |i| i + 1);
                let _ = write!(pos_text, " · {prefix}{q} [{active}/{total}]");
            } else {
                let _ = write!(pos_text, " · {prefix}{q} [0/0]");
            }
        }
        status_spans.push(Span::styled(
            truncate_right(&pos_text, msg_budget),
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

    status_spans
}

fn hints_for_overlay(state: &AppState) -> Vec<crate::keymap::FooterHint> {
    if state.overlay() == ActiveOverlay::None && state.search().is_editing() {
        return vec![
            crate::keymap::FooterHint {
                keys: "Enter".to_owned(),
                label: "confirm",
            },
            crate::keymap::FooterHint {
                keys: "Esc".to_owned(),
                label: "cancel",
            },
            crate::keymap::FooterHint {
                keys: "Backspace".to_owned(),
                label: "delete",
            },
            crate::keymap::FooterHint {
                keys: "Ctrl+U".to_owned(),
                label: "clear",
            },
        ];
    }

    match state.overlay() {
        ActiveOverlay::Help { .. } => state.keymap().footer_hints(true),
        ActiveOverlay::Comment => comment_footer_hints(state),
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

fn comment_footer_hints(state: &AppState) -> Vec<crate::keymap::FooterHint> {
    let Some(composer) = state.comment_composer() else {
        return Vec::new();
    };
    let hint = |keys: &str, label: &'static str| crate::keymap::FooterHint {
        keys: keys.to_owned(),
        label,
    };

    match composer.editor_mode() {
        EditorMode::Vim => match composer.mode() {
            ComposerMode::Normal => vec![
                hint("i/a", "insert"),
                hint("v", "visual"),
                hint("Ctrl+S/:wq", "save"),
                hint("Ctrl+E", "$EDITOR"),
                hint("q/Esc×2", "cancel"),
            ],
            ComposerMode::Insert => vec![
                hint("Esc", "normal"),
                hint("Ctrl+S/Ctrl+Enter", "save"),
                hint("Ctrl+E", "$EDITOR"),
                hint("Tab", "scope"),
                hint("Ctrl+C", "cancel"),
            ],
            ComposerMode::Visual => vec![
                hint("d/c/y", "operate"),
                hint("Esc", "normal"),
                hint("Ctrl+S", "save"),
                hint("Ctrl+E", "$EDITOR"),
                hint("Ctrl+C", "cancel"),
            ],
        },
        EditorMode::Standard | _ => vec![
            hint("Enter/Ctrl+S", "save"),
            hint("Ctrl+E", "$EDITOR"),
            hint("Tab", "scope"),
            hint("Ctrl+J", "newline"),
            hint("Esc", "cancel"),
        ],
    }
}

fn slice_search_prompt_window(
    query: &str,
    cursor_char_idx: usize,
    budget: usize,
) -> (String, String) {
    if budget == 0 || query.is_empty() {
        return (String::new(), String::new());
    }

    let split_byte = query
        .char_indices()
        .nth(cursor_char_idx)
        .map_or(query.len(), |(b, _)| b);
    let before = sanitize_display_text(&query[..split_byte]);
    let after = sanitize_display_text(&query[split_byte..]);

    let before_w = display_width(&before);
    let after_w = display_width(&after);
    if before_w.saturating_add(after_w) <= budget {
        return (before, after);
    }

    let max_before = if after.is_empty() {
        budget
    } else {
        let reserved_after = after_w.min((budget / 3).max(1));
        budget.saturating_sub(reserved_after)
    };
    let vis_before = if before_w <= max_before {
        before
    } else {
        truncate_path_left(&before, max_before)
    };
    let after_budget = budget.saturating_sub(display_width(&vis_before));
    let vis_after = truncate_right(&after, after_budget);
    (vis_before, vis_after)
}

#[cfg(test)]
mod tests {
    use super::slice_search_prompt_window;

    #[test]
    fn search_prompt_window_tracks_mid_query_cursor_and_scrolls_long_queries() {
        // Cursor moved to middle (`abc|def`).
        assert_eq!(
            slice_search_prompt_window("abcdef", 3, 20),
            ("abc".to_owned(), "def".to_owned())
        );
        // Cursor at start (`|abcdef`).
        assert_eq!(
            slice_search_prompt_window("abcdef", 0, 20),
            (String::new(), "abcdef".to_owned())
        );
        // Long query with cursor at end keeps newly typed tail visible with left ellipsis.
        let (before, after) = slice_search_prompt_window("abcdefghijklmnopqrstuvwxyz", 26, 10);
        assert!(before.starts_with('…'), "before={before:?}");
        assert!(before.ends_with("rstuvwxyz"), "before={before:?}");
        assert_eq!(after, "");

        // Long query with cursor in the middle preserves both sides around cursor within budget.
        let (mid_before, mid_after) =
            slice_search_prompt_window("0123456789_middle_abcdefghij", 14, 12);
        assert!(mid_before.starts_with('…'), "mid_before={mid_before:?}");
        assert!(mid_before.ends_with("_mid"), "mid_before={mid_before:?}");
        assert!(mid_after.starts_with("dle"), "mid_after={mid_after:?}");
        assert!(mid_after.ends_with('…'), "mid_after={mid_after:?}");
    }
}
