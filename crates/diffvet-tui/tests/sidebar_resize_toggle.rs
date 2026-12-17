//! Unit & Ratatui `TestBackend` integration tests for Issue #44:
//! - Toggling the file sidebar pane off/on (`s` / `KeyAction::ToggleSidebar`), expanding the
//!   diff pane to full terminal width when hidden and restoring previous width when shown
//! - Growing and shrinking the file sidebar (`>` / `<`, including numeric counts like `5>` / `3<`)
//!   with crisp min/max clamping across terminal widths (including 80x24 and narrow terminals)
//! - Clean focus transitions when hiding a focused sidebar, and auto-showing when focusing
//!   the sidebar via `Ctrl+h` (`FocusSidebar`) or `Tab`
//! - Optional `[ui].show_sidebar` & `[ui].sidebar_width` startup defaults
//! - Custom `[keybindings]` remapping reflected live in dispatch and the `?` help overlay.

use std::path::Path;

use diffvet_core::{Config, KeyAction, KeyCode, KeyModifiers, KeyStroke};
use diffvet_tui::{
    ActiveOverlay, FocusPane, SIDEBAR_MIN_DIFF_WIDTH, SIDEBAR_MIN_SPLIT_WIDTH, SIDEBAR_MIN_WIDTH,
    SIDEBAR_RESIZE_STEP, compute_sidebar_width, default_sidebar_width, sidebar_pane_gap,
    sidebar_width_bounds,
};

mod common;
#[path = "common/input.rs"]
mod input;
#[path = "common/patch.rs"]
mod patch;

use common::{buffer_to_text, render_to_buffer};
use input::type_text as type_keys;
use patch::state_from_patch;

const DEEP_PATH: &str = "crates/diffvet-core/src/rules/tier2/test_assertion_drop.rs";
const WIDE_MARKER: &str = "WIDE_DIFF_TAIL_TOKEN";

fn wide_and_deep_patch() -> String {
    let long_code = format!(
        "    let payload = \"{}\"; // {WIDE_MARKER}",
        "abcdefghij".repeat(4)
    );
    format!(
        concat!(
            "diff --git a/{deep} b/{deep}\n",
            "--- a/{deep}\n",
            "+++ b/{deep}\n",
            "@@ -1,2 +1,3 @@\n",
            " fn check() {{\n",
            "+{long_code}\n",
            " }}\n",
            "diff --git a/src/short.rs b/src/short.rs\n",
            "--- a/src/short.rs\n",
            "+++ b/src/short.rs\n",
            "@@ -1,1 +1,2 @@\n",
            " fn a() {{}}\n",
            "+fn b() {{}}\n",
        ),
        deep = DEEP_PATH,
        long_code = long_code
    )
}

fn ctrl(ch: char) -> KeyStroke {
    KeyStroke {
        modifiers: KeyModifiers {
            ctrl: true,
            alt: false,
            shift: false,
        },
        code: KeyCode::Char(ch),
    }
}

fn alt(ch: char) -> KeyStroke {
    KeyStroke {
        modifiers: KeyModifiers {
            ctrl: false,
            alt: true,
            shift: false,
        },
        code: KeyCode::Char(ch),
    }
}

fn key(code: KeyCode) -> KeyStroke {
    KeyStroke {
        modifiers: KeyModifiers::NONE,
        code,
    }
}

#[test]
fn sidebar_width_bounds_and_clamping_preserve_safe_diff_width_across_terminal_sizes() {
    // Below split threshold (< 46 cols), side-by-side split is disabled.
    for narrow in [0, 1, 20, 40, SIDEBAR_MIN_SPLIT_WIDTH - 1] {
        assert_eq!(sidebar_width_bounds(narrow), None);
        assert_eq!(default_sidebar_width(narrow), 0);
        assert_eq!(compute_sidebar_width(narrow, true, Some(30)), 0);
    }

    // Standard and edge split widths always reserve >= SIDEBAR_MIN_DIFF_WIDTH for the diff pane.
    for total in [46, 50, 60, 80, 84, 85, 100, 120, 200] {
        let (min_w, max_w) = sidebar_width_bounds(total).expect("split bounds");
        let gap = sidebar_pane_gap(total);
        assert!(min_w >= SIDEBAR_MIN_WIDTH);
        assert!(min_w <= max_w);
        assert!(
            total - gap - max_w >= SIDEBAR_MIN_DIFF_WIDTH,
            "total={total}, gap={gap}, max_w={max_w}"
        );

        let def_w = default_sidebar_width(total);
        assert!(def_w >= min_w && def_w <= max_w);

        // Hidden sidebar always yields 0 width regardless of preferred width.
        assert_eq!(compute_sidebar_width(total, false, Some(30)), 0);
        assert_eq!(compute_sidebar_width(total, false, None), 0);

        // Preferred width clamps cleanly to [min_w, max_w].
        assert_eq!(compute_sidebar_width(total, true, Some(1)), min_w);
        assert_eq!(compute_sidebar_width(total, true, Some(999)), max_w);
    }

    // Exact backwards-compatible defaults at 80w and 120w.
    assert_eq!(default_sidebar_width(80), 24);
    assert_eq!(default_sidebar_width(120), 36);
}

#[test]
fn toggle_sidebar_expands_diff_to_full_width_and_restores_previous_width() {
    let mut state = state_from_patch(&wide_and_deep_patch(), Config::default());

    // Initial 100x24 layout shows sidebar (`30` cols) + diff pane (`68` cols).
    let initial_buf = render_to_buffer(&mut state, 100, 24);
    let initial_text = buffer_to_text(&initial_buf);
    let initial_diff_width = state.diff_view().viewport_content_width;
    assert!(state.show_sidebar());
    assert!(
        initial_text.contains("Files (2)"),
        "screen:\n{initial_text}"
    );
    assert!(
        !initial_text.contains(WIDE_MARKER),
        "wide tail should be clipped while sidebar occupies 30 cols:\n{initial_text}"
    );

    // Widen sidebar by 3 steps (+6 cols -> 36 cols) before toggling off.
    type_keys(&mut state, "3>");
    assert_eq!(state.sidebar_width(), Some(30 + SIDEBAR_RESIZE_STEP * 3));

    // Toggle sidebar off (`s`) -> diff expands to full 100 cols and reveals wide tail!
    type_keys(&mut state, "s");
    assert!(!state.show_sidebar());
    assert_eq!(state.focus(), FocusPane::Diff);

    let hidden_buf = render_to_buffer(&mut state, 100, 24);
    let hidden_text = buffer_to_text(&hidden_buf);
    assert!(
        !hidden_text.contains("Files (2)"),
        "sidebar should be hidden:\n{hidden_text}"
    );
    assert!(
        state.diff_view().viewport_content_width > initial_diff_width + 20,
        "expected diff viewport width to grow substantially: before={initial_diff_width}, after={}",
        state.diff_view().viewport_content_width
    );
    assert!(
        hidden_text.contains(WIDE_MARKER),
        "full-width diff pane should reveal wide line tail:\n{hidden_text}"
    );

    // Resizing while hidden is a safe no-op that preserves saved width and reports a hint.
    type_keys(&mut state, "5>");
    assert!(!state.show_sidebar());
    assert_eq!(state.sidebar_width(), Some(30 + SIDEBAR_RESIZE_STEP * 3));
    assert!(
        state
            .status_message()
            .is_some_and(|msg| msg.contains("Sidebar hidden"))
    );

    // Toggle sidebar back on (`s`) -> restores the exact previously resized width (36 cols).
    type_keys(&mut state, "s");
    assert!(state.show_sidebar());
    assert_eq!(state.sidebar_width(), Some(30 + SIDEBAR_RESIZE_STEP * 3));
    assert_eq!(state.effective_sidebar_width(100), 36);

    let restored_text = buffer_to_text(&render_to_buffer(&mut state, 100, 24));
    assert!(
        restored_text.contains("Files (2)"),
        "restored sidebar missing:\n{restored_text}"
    );
}

#[test]
fn grow_and_shrink_sidebar_with_counts_clamping_and_terminal_resize_recovery() {
    let mut state = state_from_patch(&wide_and_deep_patch(), Config::default());

    // At 120x24, default sidebar width is 36 cols; deep path is left-truncated (`…`) in the sidebar.
    let initial_text = buffer_to_text(&render_to_buffer(&mut state, 120, 24));
    assert_eq!(state.effective_sidebar_width(120), 36);
    assert!(
        initial_text.contains("…ier2/test_assertion_drop.rs"),
        "deep path should be left-truncated in default 36-col sidebar:\n{initial_text}"
    );
    assert!(
        !initial_text.contains(&format!("○ {DEEP_PATH}")),
        "sidebar should not yet fit full deep path at 36 cols:\n{initial_text}"
    );

    // `>` widens by 1 step (2 cols -> 38); `15>` widens by 15 steps (+30 cols -> 68),
    // revealing the complete deep file path cleanly in the sidebar.
    type_keys(&mut state, ">");
    assert_eq!(state.sidebar_width(), Some(38));
    type_keys(&mut state, "15>");
    assert_eq!(state.sidebar_width(), Some(68));

    let wide_sidebar_text = buffer_to_text(&render_to_buffer(&mut state, 120, 24));
    assert!(
        wide_sidebar_text.contains(&format!("○ {DEEP_PATH}")),
        "widened 68-col sidebar should render complete deep path:\n{wide_sidebar_text}"
    );

    // Temporarily shrinking terminal to 60x24 clamps rendered width safely to 35 cols;
    // pressing `>` while already at the clamped max preserves the saved 68-col preference
    // when the terminal returns to 120x24.
    let narrow_buf = render_to_buffer(&mut state, 60, 24);
    assert_eq!(
        state.effective_sidebar_width(60),
        60 - 1 - SIDEBAR_MIN_DIFF_WIDTH
    );
    assert!(buffer_to_text(&narrow_buf).contains("Files (2)"));
    type_keys(&mut state, ">");
    assert!(
        state
            .status_message()
            .is_some_and(|msg| msg.contains("(max)"))
    );
    assert_eq!(state.sidebar_width(), Some(68));

    let _ = render_to_buffer(&mut state, 120, 24);
    assert_eq!(state.effective_sidebar_width(120), 68);

    // Test max/min clamping at 80x24: bounds are `16..=55`.
    // Coming from `Some(68)`, `effective_sidebar_width(80)` is already clamped to `55`, so
    // `999>` is a no-op at max (preserving `Some(68)`), and a single `<` immediately drops to `53`.
    let _ = render_to_buffer(&mut state, 80, 24);
    type_keys(&mut state, "999>");
    assert_eq!(state.effective_sidebar_width(80), 55);
    assert_eq!(state.sidebar_width(), Some(68));
    assert!(
        state
            .status_message()
            .is_some_and(|msg| msg.contains("(max)"))
    );
    type_keys(&mut state, "<");
    assert_eq!(state.sidebar_width(), Some(53));

    type_keys(&mut state, "999<");
    assert_eq!(state.sidebar_width(), Some(SIDEBAR_MIN_WIDTH));
    assert!(
        state
            .status_message()
            .is_some_and(|msg| msg.contains("(min)"))
    );
    // Growing from below max with a huge count clamps stored width to `max_width` (`55`),
    // and single `>` from min immediately steps up (`16 -> 18`).
    type_keys(&mut state, ">");
    assert_eq!(
        state.sidebar_width(),
        Some(SIDEBAR_MIN_WIDTH + SIDEBAR_RESIZE_STEP)
    );
    type_keys(&mut state, "999>");
    assert_eq!(state.sidebar_width(), Some(55));

    // Tiny and ultra-narrow terminals never panic and report a clean message on resize.
    for (w, h) in [(46, 24), (45, 24), (40, 20), (20, 10), (1, 1)] {
        let _ = render_to_buffer(&mut state, w, h);
    }
    let _ = render_to_buffer(&mut state, 40, 20);
    type_keys(&mut state, ">");
    assert!(
        state
            .status_message()
            .is_some_and(|msg| msg.contains("too narrow"))
    );
}

#[test]
fn focus_transitions_cleanly_on_hide_show_focus_sidebar_and_tab() {
    let mut state = state_from_patch(&wide_and_deep_patch(), Config::default());
    let _ = render_to_buffer(&mut state, 80, 24);

    // Focus sidebar (`Ctrl+h`), then hide it (`s`) -> focus moves automatically to Diff.
    state.handle_key_stroke(ctrl('h'));
    assert_eq!(state.focus(), FocusPane::Sidebar);
    type_keys(&mut state, "2>");
    let saved_width = state.sidebar_width();
    assert_eq!(saved_width, Some(28));

    type_keys(&mut state, "s");
    assert!(!state.show_sidebar());
    assert_eq!(state.focus(), FocusPane::Diff);

    // `FocusSidebar` (`Ctrl+h`) while hidden auto-shows the sidebar, restores width, and focuses it.
    state.handle_key_stroke(ctrl('h'));
    assert!(state.show_sidebar());
    assert_eq!(state.focus(), FocusPane::Sidebar);
    assert_eq!(state.sidebar_width(), saved_width);

    // Hide again, then press `Tab` -> auto-shows and focuses the sidebar (no stuck hidden focus).
    type_keys(&mut state, "s");
    assert!(!state.show_sidebar());
    assert_eq!(state.focus(), FocusPane::Diff);

    state.handle_key_stroke(key(KeyCode::Tab));
    assert!(state.show_sidebar());
    assert_eq!(state.focus(), FocusPane::Sidebar);
    assert_eq!(state.sidebar_width(), saved_width);

    // On ultra-narrow terminal (40x20), `s` toggles cleanly between full-width Sidebar and Diff.
    let narrow_sidebar_text = buffer_to_text(&render_to_buffer(&mut state, 40, 20));
    assert!(narrow_sidebar_text.contains("Files (2)"));

    type_keys(&mut state, "s");
    assert!(!state.show_sidebar());
    assert_eq!(state.focus(), FocusPane::Diff);
    let narrow_diff_text = buffer_to_text(&render_to_buffer(&mut state, 40, 20));
    assert!(!narrow_diff_text.contains("Files (2)"));
    assert!(
        narrow_diff_text.contains("@@ -1,2 +1,3 @@"),
        "expected diff hunk header in 40x20 full-width diff:\n{narrow_diff_text}"
    );
    assert!(
        narrow_diff_text.contains("fn check()"),
        "expected diff code line in 40x20 full-width diff:\n{narrow_diff_text}"
    );

    // Pressing `s` again on 40x20 immediately shows and focuses the sidebar again.
    type_keys(&mut state, "s");
    assert!(state.show_sidebar());
    assert_eq!(state.focus(), FocusPane::Sidebar);
    let narrow_restored_sidebar = buffer_to_text(&render_to_buffer(&mut state, 40, 20));
    assert!(
        narrow_restored_sidebar.contains("Files (2)"),
        "expected sidebar to reappear immediately on 40x20:\n{narrow_restored_sidebar}"
    );
}

#[test]
fn honors_ui_config_defaults_and_custom_keybindings_in_dispatch_and_help_overlay() {
    let custom_cfg = Config::from_toml_str(
        r#"
[ui]
show_sidebar = false
sidebar_width = 42

[keybindings]
toggle_sidebar = "ctrl+t"
sidebar_grow = "alt+l"
sidebar_shrink = "alt+h"
"#,
        Path::new("sidebar-custom.toml"),
    )
    .unwrap();

    let mut state = state_from_patch(&wide_and_deep_patch(), custom_cfg);
    assert!(!state.show_sidebar());
    assert_eq!(state.focus(), FocusPane::Diff);
    assert_eq!(state.sidebar_width(), Some(42));

    // Starts with sidebar hidden at full 120w width.
    let start_text = buffer_to_text(&render_to_buffer(&mut state, 120, 24));
    assert!(!start_text.contains("Files (2)"));
    assert!(start_text.contains(WIDE_MARKER));

    // Old default `s` is no longer bound to ToggleSidebar.
    type_keys(&mut state, "s");
    assert!(!state.show_sidebar());

    // Custom `ctrl+t` shows sidebar at configured `42` cols.
    state.handle_key_stroke(ctrl('t'));
    assert!(state.show_sidebar());
    assert_eq!(state.effective_sidebar_width(120), 42);

    // Custom `alt+l` grows and `alt+h` shrinks (including with numeric count prefixes).
    state.handle_key_stroke(alt('l'));
    assert_eq!(state.sidebar_width(), Some(44));
    type_keys(&mut state, "3");
    state.handle_key_stroke(alt('h'));
    assert_eq!(state.sidebar_width(), Some(38));

    // `?` help overlay renders all custom sidebar bindings cleanly.
    let help_entries: Vec<_> = state
        .keymap()
        .help_groups()
        .into_iter()
        .flat_map(|g| g.entries)
        .collect();
    assert!(
        help_entries
            .iter()
            .any(|e| e.action == Some(KeyAction::ToggleSidebar) && e.binding == "ctrl+t")
    );
    assert!(
        help_entries
            .iter()
            .any(|e| e.action == Some(KeyAction::SidebarGrow) && e.binding == "alt+l")
    );
    assert!(
        help_entries
            .iter()
            .any(|e| e.action == Some(KeyAction::SidebarShrink) && e.binding == "alt+h")
    );

    type_keys(&mut state, "?");
    assert!(matches!(state.overlay(), ActiveOverlay::Help { .. }));
    // Scroll down in help overlay to reach the "View & Session" section.
    type_keys(&mut state, "G");
    let help_text = buffer_to_text(&render_to_buffer(&mut state, 100, 32));
    assert!(help_text.contains("ctrl+t"), "help:\n{help_text}");
    assert!(help_text.contains("alt+l"), "help:\n{help_text}");
    assert!(help_text.contains("alt+h"), "help:\n{help_text}");
    assert!(
        help_text.contains("Toggle file sidebar visibility"),
        "help:\n{help_text}"
    );
}
