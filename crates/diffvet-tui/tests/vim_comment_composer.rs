//! End-to-end state-machine and Ratatui `TestBackend` integration tests for Issue #19:
//! Vim modal editing (`NORMAL` / `INSERT` / `VISUAL`), `standard` mode compatibility,
//! Ex save/cancel commands, visual cursor/selection styling, and `$EDITOR` handoff.

use std::path::Path;

use diffvet_core::{Config, EditorMode, KeyCode, KeyStroke};
use diffvet_tui::{ActiveOverlay, ComposerMode, EditorHandoffError, EditorHandoffOutcome};

#[path = "common/cell_search.rs"]
mod cell_search;
mod common;
#[path = "common/input.rs"]
mod input;

#[cfg(test)]
mod helpers {
    use std::time::Duration;

    use diffvet_core::{
        Config, DiffLineKind, DiffSet, KeyCode, KeyModifiers, KeyStroke, RuleEngine,
        parse_unified_diff,
    };
    use diffvet_tui::{AppState, DiffRow, ReviewSessionInput};

    pub fn key(code: KeyCode) -> KeyStroke {
        KeyStroke {
            modifiers: KeyModifiers::NONE,
            code,
        }
    }

    pub fn ctrl(ch: char) -> KeyStroke {
        KeyStroke {
            modifiers: KeyModifiers {
                ctrl: true,
                alt: false,
                shift: false,
            },
            code: KeyCode::Char(ch),
        }
    }

    pub fn ctrl_enter() -> KeyStroke {
        KeyStroke {
            modifiers: KeyModifiers {
                ctrl: true,
                alt: false,
                shift: false,
            },
            code: KeyCode::Enter,
        }
    }

    pub fn sample_patch() -> &'static str {
        concat!(
            "diff --git a/src/auth.rs b/src/auth.rs\n",
            "index 1111111..2222222 100644\n",
            "--- a/src/auth.rs\n",
            "+++ b/src/auth.rs\n",
            "@@ -1,3 +1,4 @@ fn verify()\n",
            " fn verify(token: &str) -> bool {\n",
            "-    !token.is_empty()\n",
            "+    let trimmed = token.trim();\n",
            "+    !trimmed.is_empty()\n",
            " }\n",
        )
    }

    pub fn build_state(config: Config) -> AppState {
        let files = parse_unified_diff(sample_patch().as_bytes()).unwrap();
        let diff = DiffSet::new("working tree", None, files);
        let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
        let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));
        state.set_elapsed_override(Duration::from_secs(42));
        state
    }

    pub fn jump_to_first_added_line(state: &mut AppState) {
        let row = state
            .diff_view()
            .rows
            .iter()
            .position(|r| {
                matches!(
                    r,
                    DiffRow::DiffLine {
                        kind: DiffLineKind::Added,
                        ..
                    }
                )
            })
            .expect("added diff line");
        state.diff_view_mut().jump_to_row(row);
    }
}

use cell_search::find_substring_cell_pos;
use common::{buffer_to_text, render_to_buffer};
use helpers::{build_state, ctrl, ctrl_enter, jump_to_first_added_line, key};
use input::type_text;

#[test]
fn vim_composer_renders_insert_normal_badges_cursor_styles_and_border_hints() {
    let config = Config::from_toml_str(
        "[ui]\neditor_mode = \"vim\"\n[theme]\npreset = \"dark\"\n",
        Path::new("vim.toml"),
    )
    .unwrap();
    assert_eq!(config.ui.editor_mode, EditorMode::Vim);

    let mut state = build_state(config);
    jump_to_first_added_line(&mut state);

    state.handle_key_stroke(KeyStroke::char('c'));
    assert_eq!(state.overlay(), ActiveOverlay::Comment);
    assert_eq!(
        state.comment_composer().unwrap().mode(),
        ComposerMode::Insert
    );

    type_text(&mut state, "Check token expiry");
    state.handle_key_stroke(key(KeyCode::Enter));
    type_text(&mut state, "and rotate key");

    let insert_text = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    for expected in [
        "[INSERT]",
        "▎",
        "Ctrl+S/:wq Save",
        "q/Esc×2 Cancel",
        "Ctrl+E $EDITOR",
    ] {
        assert!(
            insert_text.contains(expected),
            "missing `{expected}`:\n{insert_text}"
        );
    }

    // `Esc` returns to NORMAL mode and arms double-Esc prompt.
    state.handle_key_stroke(key(KeyCode::Esc));
    assert_eq!(
        state.comment_composer().unwrap().mode(),
        ComposerMode::Normal
    );
    assert!(state.comment_composer().unwrap().is_esc_armed());
    let armed_text = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    assert!(
        armed_text.contains("[NORMAL]"),
        "missing NORMAL badge:\n{armed_text}"
    );
    assert!(
        armed_text.contains("Press Esc again"),
        "missing double-Esc prompt:\n{armed_text}"
    );

    // Any motion (`k`, `0`) disarms double-Esc and shows Normal mode hints + block cursor styling.
    state.handle_key_stroke(KeyStroke::char('k'));
    state.handle_key_stroke(KeyStroke::char('0'));
    assert!(!state.comment_composer().unwrap().is_esc_armed());

    let normal_buf = render_to_buffer(&mut state, 100, 28);
    let normal_text = buffer_to_text(&normal_buf);
    assert!(
        normal_text.contains("i/a insert"),
        "missing Normal insert hint:\n{normal_text}"
    );
    assert!(
        normal_text.contains("v visual"),
        "missing Normal visual hint:\n{normal_text}"
    );
    let (cx, cy) =
        find_substring_cell_pos(&normal_buf, "Check token expiry").expect("comment text visible");
    assert_eq!(
        normal_buf[(cx, cy)].bg,
        state.theme().selection_style().bg.unwrap()
    );
}

#[test]
fn vim_composer_renders_pending_operator_visual_selection_and_ex_command_submit() {
    let config = Config::from_toml_str(
        "[ui]\neditor_mode = \"vim\"\n[theme]\npreset = \"dark\"\n",
        Path::new("vim-visual.toml"),
    )
    .unwrap();
    let mut state = build_state(config);
    jump_to_first_added_line(&mut state);

    state.handle_key_stroke(KeyStroke::char('c'));
    type_text(&mut state, "Check token expiry");
    state.handle_key_stroke(key(KeyCode::Enter));
    type_text(&mut state, "and rotate key");
    state.handle_key_stroke(key(KeyCode::Esc));
    state.handle_key_stroke(KeyStroke::char('k'));
    state.handle_key_stroke(KeyStroke::char('0'));

    // Pending operator (`c` -> `i`) renders in modal border before completing `ciw`.
    state.handle_key_stroke(KeyStroke::char('w')); // onto `token`
    state.handle_key_stroke(KeyStroke::char('c'));
    state.handle_key_stroke(KeyStroke::char('i'));
    let pending_text = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    assert!(
        pending_text.contains(" ci "),
        "missing pending operator badge:\n{pending_text}"
    );
    state.handle_key_stroke(KeyStroke::char('w'));
    assert_eq!(
        state.comment_composer().unwrap().mode(),
        ComposerMode::Insert
    );
    type_text(&mut state, "signature");
    state.handle_key_stroke(key(KeyCode::Esc));

    // Visual mode (`v` + `b`) displays `[VISUAL]` badge and highlights the selected range.
    state.handle_key_stroke(KeyStroke::char('v'));
    state.handle_key_stroke(KeyStroke::char('b'));
    assert_eq!(
        state.comment_composer().unwrap().mode(),
        ComposerMode::Visual
    );
    let visual_buf = render_to_buffer(&mut state, 100, 28);
    let visual_text = buffer_to_text(&visual_buf);
    assert!(
        visual_text.contains("[VISUAL]"),
        "missing VISUAL badge:\n{visual_text}"
    );
    let (vx, vy) = find_substring_cell_pos(&visual_buf, "signature").expect("signature text");
    assert_eq!(
        visual_buf[(vx, vy)].bg,
        state.theme().search_current_match_style().bg.unwrap()
    );
    assert_eq!(
        visual_buf[(vx + 1, vy)].bg,
        state.theme().search_match_style().bg.unwrap()
    );

    // Exit Visual -> Normal (`Esc`), open Ex command line (`:wq`), verify prompt renders, submit.
    state.handle_key_stroke(key(KeyCode::Esc));
    state.handle_key_stroke(KeyStroke::char(':'));
    type_text(&mut state, "wq");
    let ex_text = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    assert!(
        ex_text.contains(":wq▎"),
        "missing Ex command prompt:\n{ex_text}"
    );
    state.handle_key_stroke(key(KeyCode::Enter));

    assert_eq!(state.overlay(), ActiveOverlay::None);
    assert_eq!(state.comments().len(), 1);
    assert_eq!(
        state.comments()[0].comment.body,
        "Check signature expiry\nand rotate key"
    );
}

#[test]
fn vim_composer_ctrl_c_q_and_colon_q_cancel_without_quitting_review_session() {
    let mut state = build_state(Config::default());

    // 1. `Ctrl+C` inside comment modal cancels the comment instead of quitting the TUI.
    state.handle_key_stroke(KeyStroke::char('c'));
    type_text(&mut state, "draft to discard");
    state.handle_key_stroke(ctrl('c'));
    assert_eq!(state.overlay(), ActiveOverlay::None);
    assert!(!state.should_quit());
    assert_eq!(state.comments(), []);

    // 2. `q` in Normal mode cancels without saving.
    state.handle_key_stroke(KeyStroke::char('c'));
    type_text(&mut state, "another draft");
    state.handle_key_stroke(key(KeyCode::Esc));
    state.handle_key_stroke(KeyStroke::char('h')); // disarm Esc
    state.handle_key_stroke(KeyStroke::char('q'));
    assert_eq!(state.overlay(), ActiveOverlay::None);
    assert!(!state.should_quit());
    assert_eq!(state.comments(), []);

    // 3. `:q` in Normal mode cancels without saving.
    state.handle_key_stroke(KeyStroke::char('c'));
    type_text(&mut state, "third draft");
    state.handle_key_stroke(key(KeyCode::Esc));
    state.handle_key_stroke(KeyStroke::char(':'));
    type_text(&mut state, "q");
    state.handle_key_stroke(key(KeyCode::Enter));
    assert_eq!(state.overlay(), ActiveOverlay::None);
    assert!(!state.should_quit());
    assert_eq!(state.comments(), []);

    // 4. `Ctrl+Enter` saves directly from Insert mode.
    state.handle_key_stroke(KeyStroke::char('c'));
    type_text(&mut state, "Saved via Ctrl+Enter");
    state.handle_key_stroke(ctrl_enter());
    assert_eq!(state.overlay(), ActiveOverlay::None);
    assert_eq!(state.comments().len(), 1);
    assert_eq!(state.comments()[0].comment.body, "Saved via Ctrl+Enter");
}

#[test]
fn standard_editor_mode_config_renders_standard_badge_and_supports_modeless_editing() {
    let config = Config::from_toml_str(
        "[ui]\neditor_mode = \"standard\"\n",
        Path::new("standard.toml"),
    )
    .unwrap();
    assert_eq!(config.ui.editor_mode, EditorMode::Standard);

    let mut state = build_state(config);
    jump_to_first_added_line(&mut state);

    state.handle_key_stroke(KeyStroke::char('c'));
    let modal_text = buffer_to_text(&render_to_buffer(&mut state, 100, 26));
    assert!(
        modal_text.contains("[STANDARD]"),
        "missing STANDARD badge:\n{modal_text}"
    );
    assert!(
        modal_text.contains("Enter/Ctrl+S Save"),
        "missing standard save hint:\n{modal_text}"
    );
    assert!(
        modal_text.contains("Esc Cancel"),
        "missing standard cancel hint:\n{modal_text}"
    );

    // Single `Esc` cancels immediately in standard mode.
    type_text(&mut state, "discard me");
    state.handle_key_stroke(key(KeyCode::Esc));
    assert_eq!(state.overlay(), ActiveOverlay::None);
    assert_eq!(state.comments(), []);

    // `Ctrl+J` inserts newline and `Enter` submits cleanly.
    state.handle_key_stroke(KeyStroke::char('c'));
    type_text(&mut state, "Line one");
    state.handle_key_stroke(ctrl('j'));
    type_text(&mut state, "Line two");
    state.handle_key_stroke(key(KeyCode::Enter));
    assert_eq!(state.overlay(), ActiveOverlay::None);
    assert_eq!(state.comments().len(), 1);
    assert_eq!(state.comments()[0].comment.body, "Line one\nLine two");
}

#[test]
fn editor_handoff_populates_context_applies_updates_and_preserves_draft_on_error() {
    let mut state = build_state(Config::default());
    jump_to_first_added_line(&mut state);

    state.handle_key_stroke(KeyStroke::char('c'));
    type_text(&mut state, "Initial inline draft");
    state.handle_key_stroke(ctrl('e'));
    assert!(state.has_pending_editor_handoff());

    let req = state
        .take_pending_editor_handoff()
        .expect("pending editor handoff request");
    assert_eq!(req.current_body, "Initial inline draft");
    assert_eq!(req.anchor_label, "src/auth.rs:L2-L2");
    assert!(
        req.context_lines
            .iter()
            .any(|line| line.contains("let trimmed = token.trim();")),
        "expected diff context line in handoff request: {:?}",
        req.context_lines
    );

    // Error and Unchanged outcomes both preserve the draft intact.
    state.apply_editor_handoff_result(Err(EditorHandoffError::NonZeroExit {
        program: "nvim".to_owned(),
        status: Some(1),
    }));
    assert_eq!(
        state.comment_composer().unwrap().body(),
        "Initial inline draft"
    );
    assert!(
        state
            .status_message()
            .unwrap()
            .contains("Editor handoff failed")
    );

    state.apply_editor_handoff_result(Ok(EditorHandoffOutcome::Unchanged));
    assert_eq!(
        state.comment_composer().unwrap().body(),
        "Initial inline draft"
    );

    // Updated note replaces buffer, enters Normal mode, renders, and supports `u`/`Ctrl+R`.
    let external_note = "Detailed review note\n\nPlease validate JWT signature.";
    state.apply_editor_handoff_result(Ok(EditorHandoffOutcome::Updated(external_note.to_owned())));
    assert_eq!(
        state.comment_composer().unwrap().mode(),
        ComposerMode::Normal
    );
    assert_eq!(state.comment_composer().unwrap().body(), external_note);

    let after_handoff = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    assert!(
        after_handoff.contains("Detailed review note"),
        "modal:\n{after_handoff}"
    );
    assert!(
        after_handoff.contains("Please validate JWT signature."),
        "modal:\n{after_handoff}"
    );

    state.handle_key_stroke(KeyStroke::char('u'));
    assert_eq!(
        state.comment_composer().unwrap().body(),
        "Initial inline draft"
    );
    state.handle_key_stroke(ctrl('r'));
    assert_eq!(state.comment_composer().unwrap().body(), external_note);

    state.handle_key_stroke(ctrl('s'));
    assert_eq!(state.overlay(), ActiveOverlay::None);
    assert_eq!(state.comments()[0].comment.body, external_note);
}

#[test]
fn vim_modal_states_render_cleanly_on_tiny_terminals() {
    let mut state = build_state(Config::default());
    state.handle_key_stroke(KeyStroke::char('c'));
    type_text(&mut state, "hello world");

    // Insert mode
    for (w, h) in [(80, 24), (40, 12), (20, 8), (10, 4), (1, 1)] {
        let _ = render_to_buffer(&mut state, w, h);
    }

    // Normal mode (double-Esc armed)
    state.handle_key_stroke(key(KeyCode::Esc));
    for (w, h) in [(80, 24), (30, 10), (16, 8), (1, 1)] {
        let _ = render_to_buffer(&mut state, w, h);
    }

    // Visual mode
    state.handle_key_stroke(KeyStroke::char('v'));
    state.handle_key_stroke(KeyStroke::char('b'));
    for (w, h) in [(80, 24), (30, 10), (16, 8), (1, 1)] {
        let _ = render_to_buffer(&mut state, w, h);
    }

    // Ex command line
    state.handle_key_stroke(key(KeyCode::Esc));
    state.handle_key_stroke(KeyStroke::char(':'));
    type_text(&mut state, "wq");
    for (w, h) in [(80, 24), (30, 10), (16, 8), (1, 1)] {
        let _ = render_to_buffer(&mut state, w, h);
    }
}

#[test]
fn editor_handoff_scopes_context_to_active_hunk_even_when_hunk_is_collapsed() {
    let multi_hunk_patch = concat!(
        "diff --git a/src/auth.rs b/src/auth.rs\n",
        "index 1111111..2222222 100644\n",
        "--- a/src/auth.rs\n",
        "+++ b/src/auth.rs\n",
        "@@ -1,2 +1,3 @@ fn first_hunk()\n",
        " fn first_hunk() {\n",
        "+    let first_only = 1;\n",
        " }\n",
        "@@ -40,2 +41,3 @@ fn second_hunk()\n",
        " fn second_hunk() {\n",
        "+    let second_only = 2;\n",
        " }\n",
    );
    let files = diffvet_core::parse_unified_diff(multi_hunk_patch.as_bytes()).unwrap();
    let diff = diffvet_core::DiffSet::new("working tree", None, files);
    let config = Config::default();
    let report = diffvet_core::RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    let mut state =
        diffvet_tui::AppState::new(diffvet_tui::ReviewSessionInput::new(diff, report, config));

    // Collapse hunk 0 (`Enter` on hunk header at row 0), then open comment + `Ctrl+E`.
    state.handle_key_stroke(key(KeyCode::Enter));
    state.handle_key_stroke(KeyStroke::char('c'));
    state.handle_key_stroke(ctrl('e'));

    let req = state
        .take_pending_editor_handoff()
        .expect("pending handoff request");
    assert!(
        req.context_lines
            .iter()
            .any(|line| line.contains("first_only")),
        "expected collapsed hunk 0 lines in context: {:?}",
        req.context_lines
    );
    assert!(
        req.context_lines
            .iter()
            .all(|line| !line.contains("second_only")),
        "context must not bleed into hunk 1: {:?}",
        req.context_lines
    );
}
