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

const DEEP_PATH: &str = "crates/diffvet-core/src/rules/tier2/err_swallowed_catch.rs";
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

    // At 120x24, default sidebar width is 36 cols (34 inner cols): the collapsed directory header
    // middle-elides cleanly (`crates/…/src/rules/tier2/`) while the file row gets full width for
    // `<progress> <status> <filename> <badge>` and the pinned footer displays the complete path.
    let initial_text = buffer_to_text(&render_to_buffer(&mut state, 120, 24));
    assert_eq!(state.effective_sidebar_width(120), 36);
    assert!(
        initial_text.contains("  crates/…/src/rules/tier2/"),
        "default 36-col sidebar should middle-elide overlong directory header:\n{initial_text}"
    );
    assert!(
        initial_text.contains("    ○ M err_swallowed_catch.rs  1h"),
        "default 36-col sidebar should render full filename and badge on tree file row:\n{initial_text}"
    );
    // Even without widening, the full path wraps cleanly in the sidebar footer.
    assert!(
        initial_text.contains("crates/diffvet-core/src/rules/")
            && initial_text.contains("tier2/err_swallowed_catch.rs"),
        "pinned sidebar footer should show full selected path without widening:\n{initial_text}"
    );

    // `>` widens by 1 step (2 cols -> 38); `15>` widens by 15 steps (+30 cols -> 68),
    // expanding the directory header to show the complete un-elided path.
    type_keys(&mut state, ">");
    assert_eq!(state.sidebar_width(), Some(38));
    type_keys(&mut state, "15>");
    assert_eq!(state.sidebar_width(), Some(68));

    let wide_sidebar_text = buffer_to_text(&render_to_buffer(&mut state, 120, 24));
    assert!(
        wide_sidebar_text.contains("  crates/diffvet-core/src/rules/tier2/"),
        "widened 68-col sidebar should render full un-elided directory header:\n{wide_sidebar_text}"
    );
    assert!(
        wide_sidebar_text.contains("    ○ M err_swallowed_catch.rs"),
        "widened 68-col sidebar should keep indented file row beneath header:\n{wide_sidebar_text}"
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

const DUPLICATE_FILENAMES_PATCH: &str = concat!(
    "diff --git a/README.md b/README.md\n",
    "--- a/README.md\n",
    "+++ b/README.md\n",
    "@@ -1,1 +1,2 @@\n",
    " # Title\n",
    "+Body\n",
    "diff --git a/crates/diffvet-core/src/diff/mod.rs b/crates/diffvet-core/src/diff/mod.rs\n",
    "--- a/crates/diffvet-core/src/diff/mod.rs\n",
    "+++ b/crates/diffvet-core/src/diff/mod.rs\n",
    "@@ -1,1 +1,2 @@\n",
    " pub mod model;\n",
    "+pub mod git;\n",
    "diff --git a/crates/diffvet-core/src/rules/mod.rs b/crates/diffvet-core/src/rules/mod.rs\n",
    "--- a/crates/diffvet-core/src/rules/mod.rs\n",
    "+++ b/crates/diffvet-core/src/rules/mod.rs\n",
    "@@ -1,1 +1,2 @@\n",
    " pub mod tier1;\n",
    "+pub mod tier2;\n",
    "diff --git a/packages/payments-service/src/handlers/index.ts b/packages/payments-service/src/handlers/index.ts\n",
    "--- a/packages/payments-service/src/handlers/index.ts\n",
    "+++ b/packages/payments-service/src/handlers/index.ts\n",
    "@@ -1,1 +1,2 @@\n",
    " export const a = 1;\n",
    "+export const b = 2;\n",
    "diff --git a/packages/billing-service/src/handlers/index.ts b/packages/billing-service/src/handlers/index.ts\n",
    "--- a/packages/billing-service/src/handlers/index.ts\n",
    "+++ b/packages/billing-service/src/handlers/index.ts\n",
    "@@ -1,1 +1,2 @@\n",
    " export const x = 1;\n",
    "+export const y = 2;\n",
);

fn assert_tree_directory_and_selected_file_styles(
    buf: &ratatui::buffer::Buffer,
    preset: diffvet_core::ThemePreset,
    dir_label: &str,
    fname: &str,
) {
    use ratatui::style::Modifier;

    let mut found_dir = false;
    let mut found_selected = false;

    for y in 0..buf.area.height {
        let mut col_starts = Vec::with_capacity(30);
        let mut row_str = String::new();
        for x in 0..30_u16 {
            col_starts.push((row_str.len(), x));
            row_str.push_str(buf[(x, y)].symbol());
        }

        if let Some(dir_byte) = row_str.find(dir_label) {
            if let Some(dir_x) = col_starts
                .iter()
                .find_map(|&(off, x)| (off == dir_byte).then_some(x))
            {
                assert!(
                    !buf[(dir_x, y)].modifier.contains(Modifier::BOLD),
                    "preset={preset:?} directory header should stay muted/non-bold on row: {row_str}"
                );
                found_dir = true;
            }
        }

        if row_str.contains('○') {
            if let Some(fname_byte) = row_str.find(fname) {
                if let Some(fname_x) = col_starts
                    .iter()
                    .find_map(|&(off, x)| (off == fname_byte).then_some(x))
                {
                    if buf[(fname_x, y)].modifier.contains(Modifier::BOLD) {
                        found_selected = true;
                    }
                }
            }
        }
    }

    assert!(
        found_dir,
        "preset={preset:?} failed to locate muted directory header `{dir_label}`:\n{}",
        buffer_to_text(buf)
    );
    assert!(
        found_selected,
        "preset={preset:?} failed to locate bold selected file row `{fname}`:\n{}",
        buffer_to_text(buf)
    );
}

#[test]
fn sidebar_tree_disambiguates_duplicates_and_preserves_theme_hierarchy() {
    use diffvet_core::ThemePreset;

    for preset in [
        ThemePreset::Ansi,
        ThemePreset::Dark,
        ThemePreset::Light,
        ThemePreset::Catppuccin,
        ThemePreset::TokyoNight,
    ] {
        let mut cfg = Config::default();
        cfg.theme.preset = preset;
        let mut state = state_from_patch(DUPLICATE_FILENAMES_PATCH, cfg);
        let initial_buf = render_to_buffer(&mut state, 100, 24);
        let screen = buffer_to_text(&initial_buf);

        assert!(
            screen.contains("│  ○ M README.md"),
            "preset={preset:?} missing root-level README.md directly under group header:\n{screen}"
        );
        assert!(
            screen.contains("  crates/diffvet-core/src/")
                && screen.contains("    diff/")
                && screen.contains("    rules/")
                && screen.contains("      ○ M mod.rs"),
            "preset={preset:?} missing compact tree disambiguation for mod.rs:\n{screen}"
        );
        assert!(
            screen.contains("  packages/")
                && screen.contains("billing-service/")
                && screen.contains("payments-service/")
                && screen.contains("      ○ M index.ts"),
            "preset={preset:?} missing compact tree disambiguation for index.ts:\n{screen}"
        );

        // Selecting the next file skips directory headers directly onto `crates/diffvet-core/src/diff/mod.rs`.
        state.handle_key_stroke(ctrl('h'));
        type_keys(&mut state, "j");
        assert_eq!(
            state.selected_file_analysis().expect("selected file").path,
            Path::new("crates/diffvet-core/src/diff/mod.rs"),
            "preset={preset:?} expected second file to be nested diff/mod.rs"
        );
        let selected_buf = render_to_buffer(&mut state, 100, 24);
        assert_tree_directory_and_selected_file_styles(&selected_buf, preset, "diff/", "mod.rs");
    }
}

#[test]
fn sidebar_scrolling_keeps_selected_file_visible_above_pinned_path_footer() {
    use std::fmt::Write as _;

    let mut many_patch = String::new();
    for idx in 0..18 {
        let p = format!("crates/module-{idx:02}/src/service_{idx:02}.rs");
        let _ = write!(
            many_patch,
            "diff --git a/{p} b/{p}\n--- a/{p}\n+++ b/{p}\n@@ -1,1 +1,2 @@\n fn a() {{}}\n+fn b() {{}}\n"
        );
    }
    let mut state = state_from_patch(&many_patch, Config::default());
    // Render once at 100x20 so viewport height accounts for the pinned footer, then jump to bottom.
    let _ = render_to_buffer(&mut state, 100, 20);
    state.handle_key_stroke(ctrl('h'));
    type_keys(&mut state, "G");
    let bottom_text = buffer_to_text(&render_to_buffer(&mut state, 100, 20));
    assert!(
        bottom_text.contains("service_17.rs"),
        "selected final file should stay visible above pinned footer:\n{bottom_text}"
    );
    assert!(
        bottom_text.contains("crates/module-17/src/"),
        "pinned footer should display full path of final selected file:\n{bottom_text}"
    );

    // Stepping upward with `k` scrolls `sidebar_scroll` so the immediate parent directory header
    // stays visible above the selected file, never leaving the file orphaned at the top edge.
    for expected_idx in (0..17).rev() {
        type_keys(&mut state, "k");
        let screen = buffer_to_text(&render_to_buffer(&mut state, 100, 20));
        let expected_file = format!("service_{expected_idx:02}.rs");
        let expected_dir = format!("module-{expected_idx:02}/src/");
        assert!(
            screen.contains(&expected_file),
            "step to {expected_file} lost file visibility:\n{screen}"
        );
        assert!(
            screen.contains(&expected_dir),
            "upward scroll to {expected_file} should keep parent dir `{expected_dir}` visible:\n{screen}"
        );
    }
}

const BRANCHING_TREE_PATCH: &str = concat!(
    "diff --git a/crates/diffvet-core/src/analysis/lanes.rs b/crates/diffvet-core/src/analysis/lanes.rs\n",
    "--- a/crates/diffvet-core/src/analysis/lanes.rs\n",
    "+++ b/crates/diffvet-core/src/analysis/lanes.rs\n",
    "@@ -1,1 +1,2 @@\n",
    " fn a() {}\n",
    "+fn b() {}\n",
    "diff --git a/crates/diffvet-core/src/analysis/tests_group.rs b/crates/diffvet-core/src/analysis/tests_group.rs\n",
    "new file mode 100644\n",
    "--- /dev/null\n",
    "+++ b/crates/diffvet-core/src/analysis/tests_group.rs\n",
    "@@ -0,0 +1,2 @@\n",
    "+pub fn group() {}\n",
    "+pub fn count() {}\n",
    "diff --git a/crates/diffvet-tui/src/state.rs b/crates/diffvet-tui/src/state.rs\n",
    "--- a/crates/diffvet-tui/src/state.rs\n",
    "+++ b/crates/diffvet-tui/src/state.rs\n",
    "@@ -1,1 +1,2 @@\n",
    " fn s1() {}\n",
    "+fn s2() {}\n",
    "diff --git a/crates/diffvet-tui/src/ui/sidebar.rs b/crates/diffvet-tui/src/ui/sidebar.rs\n",
    "--- a/crates/diffvet-tui/src/ui/sidebar.rs\n",
    "+++ b/crates/diffvet-tui/src/ui/sidebar.rs\n",
    "@@ -1,1 +1,2 @@\n",
    " fn r1() {}\n",
    "+fn r2() {}\n",
    "diff --git a/crates/diffvet-tui/src/ui/diff_pane.rs b/crates/diffvet-tui/src/ui/diff_pane.rs\n",
    "--- a/crates/diffvet-tui/src/ui/diff_pane.rs\n",
    "+++ b/crates/diffvet-tui/src/ui/diff_pane.rs\n",
    "@@ -1,1 +1,2 @@\n",
    " fn d1() {}\n",
    "+fn d2() {}\n",
    "diff --git a/crates/diffvet-tui/src/ui/header.rs b/crates/diffvet-tui/src/ui/header.rs\n",
    "--- a/crates/diffvet-tui/src/ui/header.rs\n",
    "+++ b/crates/diffvet-tui/src/ui/header.rs\n",
    "@@ -1,1 +1,2 @@\n",
    " fn h1() {}\n",
    "+fn h2() {}\n",
);

#[test]
fn sidebar_tree_renders_branching_hierarchy_and_skips_directory_headers_on_navigation() {
    let mut state = state_from_patch(BRANCHING_TREE_PATCH, Config::default());
    let screen = buffer_to_text(&render_to_buffer(&mut state, 120, 28));

    assert!(screen.contains("▼ Core Logic (6)"), "screen:\n{screen}");
    assert!(screen.contains("│  crates/"), "screen:\n{screen}");
    assert!(
        screen.contains("│    diffvet-core/src/analysis/"),
        "screen:\n{screen}"
    );
    assert!(screen.contains("│      ○ M lanes.rs"), "screen:\n{screen}");
    assert!(
        screen.contains("│      ○ A tests_group.rs"),
        "screen:\n{screen}"
    );
    assert!(
        screen.contains("│    diffvet-tui/src/"),
        "screen:\n{screen}"
    );
    assert!(screen.contains("│      ○ M state.rs"), "screen:\n{screen}");
    assert!(screen.contains("│      ui/"), "screen:\n{screen}");
    assert!(
        screen.contains("│        ○ M diff_pane.rs"),
        "screen:\n{screen}"
    );
    assert!(
        screen.contains("│        ○ M header.rs"),
        "screen:\n{screen}"
    );
    assert!(
        screen.contains("│        ○ M sidebar.rs"),
        "screen:\n{screen}"
    );

    // Every navigation motion (`j`/`k`, `]f`/`[f`, `gg`/`G`) jumps directly file-to-file.
    let expected_order = [
        "crates/diffvet-core/src/analysis/lanes.rs",
        "crates/diffvet-core/src/analysis/tests_group.rs",
        "crates/diffvet-tui/src/state.rs",
        "crates/diffvet-tui/src/ui/diff_pane.rs",
        "crates/diffvet-tui/src/ui/header.rs",
        "crates/diffvet-tui/src/ui/sidebar.rs",
    ];
    state.handle_key_stroke(ctrl('h'));
    for (idx, expected) in expected_order.iter().enumerate() {
        assert_eq!(
            state.selected_file_analysis().expect("selected").path,
            Path::new(expected),
            "forward j step {idx}"
        );
        if idx + 1 < expected_order.len() {
            type_keys(&mut state, "j");
        }
    }

    type_keys(&mut state, "gg");
    assert_eq!(
        state.selected_file_analysis().expect("selected").path,
        Path::new(expected_order[0])
    );
    type_keys(&mut state, "G");
    assert_eq!(
        state.selected_file_analysis().expect("selected").path,
        Path::new(expected_order[5])
    );
    type_keys(&mut state, "[f");
    assert_eq!(
        state.selected_file_analysis().expect("selected").path,
        Path::new(expected_order[4])
    );
    type_keys(&mut state, "]f");
    assert_eq!(
        state.selected_file_analysis().expect("selected").path,
        Path::new(expected_order[5])
    );
}

const FLAGGED_ORDER_PATCH: &str = concat!(
    "diff --git a/Cargo.toml b/Cargo.toml\n",
    "--- a/Cargo.toml\n",
    "+++ b/Cargo.toml\n",
    "@@ -1,1 +1,2 @@\n",
    " [package]\n",
    "+name = \"demo\"\n",
    "diff --git a/crates/alpha/src/warn_item.rs b/crates/alpha/src/warn_item.rs\n",
    "--- a/crates/alpha/src/warn_item.rs\n",
    "+++ b/crates/alpha/src/warn_item.rs\n",
    "@@ -1,1 +1,2 @@\n",
    " fn a() {}\n",
    "+fn b() {}\n",
    "diff --git a/crates/zeta/src/critical_a.rs b/crates/zeta/src/critical_a.rs\n",
    "--- a/crates/zeta/src/critical_a.rs\n",
    "+++ b/crates/zeta/src/critical_a.rs\n",
    "@@ -1,1 +1,2 @@\n",
    " fn s() {}\n",
    "+fn t() {}\n",
    "diff --git a/crates/zeta/src/critical_b.rs b/crates/zeta/src/critical_b.rs\n",
    "--- a/crates/zeta/src/critical_b.rs\n",
    "+++ b/crates/zeta/src/critical_b.rs\n",
    "@@ -1,1 +1,2 @@\n",
    " fn s2() {}\n",
    "+fn t2() {}\n",
    "diff --git a/crates/zeta/src/note.rs b/crates/zeta/src/note.rs\n",
    "--- a/crates/zeta/src/note.rs\n",
    "+++ b/crates/zeta/src/note.rs\n",
    "@@ -1,1 +1,2 @@\n",
    " fn n() {}\n",
    "+fn m() {}\n",
);

#[test]
fn sidebar_flagged_group_preserves_severity_order_with_contiguous_dir_headers() {
    use std::path::PathBuf;

    use diffvet_core::{
        DiffSet, Finding, FindingRuleId, HeuristicRegistry, RuleSeverity,
        build_analysis_report_with_analyzers, parse_unified_diff,
    };
    use diffvet_tui::{AppState, ReviewSessionInput};

    let files = parse_unified_diff(FLAGGED_ORDER_PATCH.as_bytes()).expect("parse patch");
    let finding = |file_idx: usize, sev: RuleSeverity, title: &str| Finding {
        rule_id: FindingRuleId::External("custom.flagged-order".to_owned()),
        severity: sev,
        path: files[file_idx].path.clone(),
        line_start: 2,
        line_end: 2,
        title: title.to_owned(),
        explanation: title.to_owned(),
        remediation_hint: "Inspect finding.".to_owned(),
        hunk_id: Some(files[file_idx].hunks[0].id.clone()),
        analyzer: Some("test".to_owned()),
        category: None,
    };
    let findings = vec![
        finding(0, RuleSeverity::Error, "Root error"),
        finding(1, RuleSeverity::Warn, "Alpha warning"),
        finding(2, RuleSeverity::Error, "Zeta critical A"),
        finding(3, RuleSeverity::Error, "Zeta critical B"),
        finding(4, RuleSeverity::Info, "Zeta info"),
    ];

    let diff = DiffSet::new("working tree", None, files);
    let config = Config::default();
    let report = build_analysis_report_with_analyzers(
        &diff,
        &config,
        findings,
        None,
        &HeuristicRegistry::with_builtin_defaults(),
        Vec::new(),
        Vec::new(),
    );
    let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));
    let screen = buffer_to_text(&render_to_buffer(&mut state, 120, 26));

    let visible_paths: Vec<PathBuf> = state
        .visible_file_indices()
        .into_iter()
        .map(|i| state.report().files[i].path.clone())
        .collect();
    assert_eq!(
        visible_paths,
        vec![
            PathBuf::from("Cargo.toml"),
            PathBuf::from("crates/zeta/src/critical_a.rs"),
            PathBuf::from("crates/zeta/src/critical_b.rs"),
            PathBuf::from("crates/alpha/src/warn_item.rs"),
            PathBuf::from("crates/zeta/src/note.rs"),
        ]
    );

    let root_pos = screen.find("│  ○ M Cargo.toml").expect("root Flagged file");
    let first_zeta_pos = screen.find("  crates/zeta/src/").expect("first zeta dir");
    let alpha_pos = screen.find("  crates/alpha/src/").expect("alpha dir");
    let last_zeta_pos = screen.rfind("  crates/zeta/src/").expect("second zeta dir");
    assert!(
        root_pos < first_zeta_pos && first_zeta_pos < alpha_pos && alpha_pos < last_zeta_pos,
        "Flagged must preserve Error -> Warn -> Info order with contiguous directory runs:\n{screen}"
    );
    assert_eq!(
        screen.matches("  crates/zeta/src/").count(),
        2,
        "contiguous Errors share one header and trailing Info re-emits header:\n{screen}"
    );
}

#[test]
fn sidebar_deep_tree_adapts_safely_at_80x24_and_minimum_sidebar_width() {
    let patch = concat!(
        "diff --git a/a/root.rs b/a/root.rs\n",
        "--- a/a/root.rs\n",
        "+++ b/a/root.rs\n",
        "@@ -1,1 +1,2 @@\n",
        " fn a() {}\n",
        "+fn b() {}\n",
        "diff --git a/a/b/one.rs b/a/b/one.rs\n",
        "--- a/a/b/one.rs\n",
        "+++ b/a/b/one.rs\n",
        "@@ -1,1 +1,2 @@\n",
        " fn a() {}\n",
        "+fn b() {}\n",
        "diff --git a/a/b/c/two.rs b/a/b/c/two.rs\n",
        "--- a/a/b/c/two.rs\n",
        "+++ b/a/b/c/two.rs\n",
        "@@ -1,1 +1,2 @@\n",
        " fn a() {}\n",
        "+fn b() {}\n",
        "diff --git a/a/b/c/d/three.rs b/a/b/c/d/three.rs\n",
        "--- a/a/b/c/d/three.rs\n",
        "+++ b/a/b/c/d/three.rs\n",
        "@@ -1,1 +1,2 @@\n",
        " fn a() {}\n",
        "+fn b() {}\n",
        "diff --git a/a/b/c/d/e/f/deepest_file.rs b/a/b/c/d/e/f/deepest_file.rs\n",
        "--- a/a/b/c/d/e/f/deepest_file.rs\n",
        "+++ b/a/b/c/d/e/f/deepest_file.rs\n",
        "@@ -1,1 +1,2 @@\n",
        " fn a() {}\n",
        "+fn b() {}\n",
    );

    let mut state = state_from_patch(patch, Config::default());

    // At 80x24 (sidebar outer = 24 < 28, inner = 22), compact 1-space indentation keeps even the
    // deepest nested filename and hunk badge readable without crushing.
    let screen_80 = buffer_to_text(&render_to_buffer(&mut state, 80, 24));
    assert!(
        screen_80.contains("│ a/"),
        "80x24 sidebar (< 28 cols) should use 1-space base indent:\n{screen_80}"
    );
    assert!(
        screen_80.contains("deepest_f…") || screen_80.contains("deepest_file.rs"),
        "deepest filename should stay legible at 80x24:\n{screen_80}"
    );
    assert!(
        screen_80.contains("1h"),
        "hunk badges should remain visible at 80x24:\n{screen_80}"
    );

    // Shrink all the way to minimum width (`16` outer / `14` inner) and verify zero panics,
    // capped indentation keeping filenames + badges legible, and lossless pinned footer.
    type_keys(&mut state, "99<");
    assert_eq!(state.sidebar_width(), Some(SIDEBAR_MIN_WIDTH));
    let screen_min = buffer_to_text(&render_to_buffer(&mut state, 80, 24));
    assert!(
        screen_min.contains("○ M root… 1h")
            && screen_min.contains("○ M deep… 1h")
            && screen_min.contains("a/root.rs"),
        "minimum-width sidebar should keep filenames, badges, and footer readable:\n{screen_min}"
    );
}
