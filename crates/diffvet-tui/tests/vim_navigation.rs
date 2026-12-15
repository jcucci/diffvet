//! Comprehensive unit & Ratatui `TestBackend` integration tests for Issue #18:
//! - Long-file & multi-hunk Vim motions on 5,500+ line diffs (`10j`, `25k`, `3]h`, `[h`, `]f`,
//!   `[f`, `gg`, `G`, `{count}G`, `Ctrl+d`/`Ctrl+u`, `Ctrl+f`/`Ctrl+b`, `zz`/`zt`/`zb`)
//! - Horizontal scrolling (`h`/`l`, `3l`, `0`, `$`) on long unwrapped lines with pinned gutter
//!   and pane focus switching (`Ctrl+h`/`Ctrl+l` and `Tab`)
//! - Live incremental in-diff search (`/` forward, `\` backward keeping `?` help conflict-free),
//!   smartcase matching, `n`/`N` match navigation with counts & wraparound, auto horizontal scroll
//!   to off-screen matches, and `Esc` cancel/clear
//! - Pending chord/count status bar feedback (`Count: 10…`, `Chord: 3]…`, `Chord: z…`),
//!   deterministic chord/count timeout expiration, and custom `[keybindings]` remapping.

use std::path::Path;
use std::time::{Duration, Instant};

use diffvet_core::{Config, KeyAction, KeyCode, KeyStroke, ThemePreset};
use diffvet_tui::{
    ActiveOverlay, DEFAULT_CHORD_TIMEOUT, FocusPane, HORIZONTAL_SCROLL_STEP, ResolvedTheme,
    SearchDirection,
};

#[path = "common/cell_search.rs"]
mod cell_search;
mod common;
#[path = "common/input.rs"]
mod input;
#[path = "common/patch.rs"]
mod patch;

#[cfg(test)]
mod helpers {
    use std::fmt::Write as _;

    use diffvet_core::{KeyCode, KeyModifiers, KeyStroke};

    pub const LONG_TAIL_MARKER: &str = "END_MARKER_9876543210";

    pub const TWO_FILE_PATCH: &str = concat!(
        "diff --git a/src/a.rs b/src/a.rs\n",
        "--- a/src/a.rs\n",
        "+++ b/src/a.rs\n",
        "@@ -1,2 +1,4 @@\n",
        " fn a() {\n",
        "+    let one = 1;\n",
        "+    let two = 2;\n",
        " }\n",
        "diff --git a/src/b.rs b/src/b.rs\n",
        "--- a/src/b.rs\n",
        "+++ b/src/b.rs\n",
        "@@ -1,2 +1,3 @@\n",
        " fn b() {\n",
        "+    let three = 3;\n",
        " }\n",
    );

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

    pub fn build_large_multi_hunk_patch(hunk_count: usize, lines_per_hunk: usize) -> String {
        let mut patch = String::from(
            "diff --git a/src/massive.rs b/src/massive.rs\n--- a/src/massive.rs\n+++ b/src/massive.rs\n",
        );
        let mut old_line = 1usize;
        let mut new_line = 1usize;
        for h in 0..hunk_count {
            let new_count = lines_per_hunk + 1;
            let _ = writeln!(
                patch,
                "@@ -{old_line},1 +{new_line},{new_count} @@ fn section_{h}()"
            );
            let _ = writeln!(patch, " fn section_{h}() {{");
            for i in 0..lines_per_hunk {
                let global_line = h * lines_per_hunk + i;
                if global_line % 500 == 42 {
                    let _ = writeln!(
                        patch,
                        "+    let needle_marker_{global_line} = compute_value({global_line});"
                    );
                } else {
                    let _ = writeln!(patch, "+    let item_{global_line} = {global_line};");
                }
            }
            old_line += 200;
            new_line += 200 + lines_per_hunk;
        }

        // Add two sibling files so `]f` / `[f` file jumps can be verified alongside long diffs.
        for extra in ["src/second.rs", "src/third.rs"] {
            let _ = writeln!(
                patch,
                "diff --git a/{extra} b/{extra}\n--- a/{extra}\n+++ b/{extra}\n@@ -1,1 +1,2 @@\n fn stub() {{}}\n+fn added_in_extra() {{ let needle_marker_extra = 1; }}"
            );
        }

        patch
    }

    pub fn wide_line_patch() -> String {
        let long_line = format!(
            "    let super_long_configuration_payload = \"{}\"; // {LONG_TAIL_MARKER}",
            "segment_".repeat(14)
        );
        format!(
            concat!(
                "diff --git a/src/a_wide.rs b/src/a_wide.rs\n",
                "--- a/src/a_wide.rs\n",
                "+++ b/src/a_wide.rs\n",
                "@@ -1,2 +1,3 @@\n",
                " fn wide() {{\n",
                "+{long_line}\n",
                " }}\n",
                "diff --git a/src/other.rs b/src/other.rs\n",
                "--- a/src/other.rs\n",
                "+++ b/src/other.rs\n",
                "@@ -1,1 +1,2 @@\n",
                " fn other() {{}}\n",
                "+fn second() {{}}\n",
            ),
            long_line = long_line
        )
    }

    pub fn search_demo_patch() -> String {
        let long_match_line = format!(
            "    let padding = \"{}\"; let target_far_right = \"Token\";",
            "x".repeat(95)
        );
        format!(
            concat!(
                "diff --git a/src/search_demo.rs b/src/search_demo.rs\n",
                "--- a/src/search_demo.rs\n",
                "+++ b/src/search_demo.rs\n",
                "@@ -1,4 +1,5 @@ fn check_token()\n",
                " fn check_token(token: &str) -> bool {{\n",
                "-    let old = token.is_empty();\n",
                "+    let first_token = token.trim();\n",
                "+{long_match_line}\n",
                "     !first_token.is_empty()\n",
                " }}\n",
            ),
            long_match_line = long_match_line
        )
    }
}

use cell_search::find_substring_cell_pos;
use common::{buffer_to_text, render_to_buffer};
use helpers::{
    LONG_TAIL_MARKER, TWO_FILE_PATCH, build_large_multi_hunk_patch, ctrl, key, search_demo_patch,
    wide_line_patch,
};
use input::type_text as type_keys;
use patch::state_from_patch;

#[test]
fn vim_counts_hunk_file_and_page_motions_work_on_5500_line_diff() {
    let patch = build_large_multi_hunk_patch(11, 500);
    let mut state = state_from_patch(&patch, Config::default());
    assert!(state.diff_view().rows.len() > 5_500);
    let _ = render_to_buffer(&mut state, 100, 24);

    // Count prefixes `10j`, `35j`, `25k`, `3]h`, and `2[h`.
    type_keys(&mut state, "10j");
    assert_eq!(state.diff_view().cursor, 10);
    type_keys(&mut state, "35j");
    assert_eq!(state.diff_view().cursor, 45);
    type_keys(&mut state, "25k");
    assert_eq!(state.diff_view().cursor, 20);
    type_keys(&mut state, "3]h");
    assert_eq!(state.diff_view().active_hunk_index(), Some(3));
    type_keys(&mut state, "2[h");
    assert_eq!(state.diff_view().active_hunk_index(), Some(1));

    // Half-page (`Ctrl+d`/`Ctrl+u`) and full-page (`Ctrl+f`/`Ctrl+b`) paging.
    let before_page = state.diff_view().cursor;
    let half = state.diff_view().half_page_step();
    let full = state.diff_view().full_page_step();
    state.handle_key_stroke(ctrl('d'));
    assert_eq!(state.diff_view().cursor, before_page + half);
    state.handle_key_stroke(ctrl('u'));
    assert_eq!(state.diff_view().cursor, before_page);
    state.handle_key_stroke(ctrl('f'));
    assert_eq!(state.diff_view().cursor, before_page + full);
    state.handle_key_stroke(ctrl('b'));
    assert_eq!(state.diff_view().cursor, before_page);

    // `]f` / `[f` navigate across files with count prefixes (`2]f` jumps 2 files ahead).
    type_keys(&mut state, "2]f");
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/third.rs")
    );
    type_keys(&mut state, "[f");
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/second.rs")
    );
    type_keys(&mut state, "[f");
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/massive.rs")
    );
}

#[test]
fn viewport_alignment_zz_zt_zb_and_large_file_search_stay_fast() {
    let patch = build_large_multi_hunk_patch(11, 500);
    let mut state = state_from_patch(&patch, Config::default());
    let start = Instant::now();
    let _ = render_to_buffer(&mut state, 100, 24);
    let vh = state.diff_view().viewport_height;

    // `1500G` jumps directly to 1-based row 1500 (index 1499).
    type_keys(&mut state, "1500G");
    assert_eq!(state.diff_view().cursor, 1499);

    // `zz` / `zt` / `zb` align viewport and remain intact across subsequent renders.
    type_keys(&mut state, "zz");
    let expected_center = 1499usize.saturating_sub(vh / 2);
    assert_eq!(state.diff_view().scroll_offset, expected_center);
    let _ = render_to_buffer(&mut state, 100, 24);
    assert_eq!(state.diff_view().scroll_offset, expected_center);

    type_keys(&mut state, "zt");
    assert_eq!(state.diff_view().scroll_offset, 1499);
    let _ = render_to_buffer(&mut state, 100, 24);
    assert_eq!(state.diff_view().scroll_offset, 1499);

    type_keys(&mut state, "zb");
    let expected_bottom = 1499usize.saturating_add(1).saturating_sub(vh);
    assert_eq!(state.diff_view().scroll_offset, expected_bottom);
    let _ = render_to_buffer(&mut state, 100, 24);
    assert_eq!(state.diff_view().scroll_offset, expected_bottom);

    // `G` / `gg` jump bottom & top; `/` search finds all 11 markers across 5,500+ rows cleanly.
    type_keys(&mut state, "G");
    assert_eq!(
        state.diff_view().cursor,
        state.diff_view().rows.len().saturating_sub(1)
    );
    type_keys(&mut state, "gg");
    assert_eq!(state.diff_view().cursor, 0);
    assert_eq!(state.diff_view().scroll_offset, 0);

    type_keys(&mut state, "/needle_marker_");
    state.handle_key_stroke(key(KeyCode::Enter));
    assert_eq!(state.search().matches().len(), 11);
    let _ = render_to_buffer(&mut state, 100, 24);
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn horizontal_scrolling_and_pane_focus_switching_work_cleanly_on_long_unwrapped_lines() {
    let mut state = state_from_patch(&wide_line_patch(), Config::default());
    type_keys(&mut state, "2j");

    let initial_text = buffer_to_text(&render_to_buffer(&mut state, 90, 22));
    assert!(!initial_text.contains(LONG_TAIL_MARKER));
    assert!(!initial_text.contains("Col +"));

    // `l` scrolls right by `HORIZONTAL_SCROLL_STEP`; `3l` scrolls right by `3 * step`.
    type_keys(&mut state, "l");
    assert_eq!(state.diff_view().horizontal_scroll, HORIZONTAL_SCROLL_STEP);
    type_keys(&mut state, "3l");
    assert_eq!(
        state.diff_view().horizontal_scroll,
        HORIZONTAL_SCROLL_STEP * 4
    );

    let scrolled_text = buffer_to_text(&render_to_buffer(&mut state, 90, 22));
    assert!(scrolled_text.contains(&format!("Col +{}", HORIZONTAL_SCROLL_STEP * 4)));
    assert!(
        scrolled_text.contains("▸   │  2│+"),
        "gutter must remain pinned during horizontal scroll:\n{scrolled_text}"
    );

    // `$` jumps to end of long line; `h` steps left; `0` resets to column 0.
    type_keys(&mut state, "$");
    let end_text = buffer_to_text(&render_to_buffer(&mut state, 90, 22));
    assert!(end_text.contains(LONG_TAIL_MARKER));

    let at_end = state.diff_view().horizontal_scroll;
    type_keys(&mut state, "h");
    assert_eq!(
        state.diff_view().horizontal_scroll,
        at_end.saturating_sub(HORIZONTAL_SCROLL_STEP)
    );
    type_keys(&mut state, "0");
    assert_eq!(state.diff_view().horizontal_scroll, 0);

    // `Ctrl+h` focuses Sidebar, `Ctrl+l` focuses Diff, and `Tab` toggles cleanly.
    state.handle_key_stroke(ctrl('h'));
    assert_eq!(state.focus(), FocusPane::Sidebar);
    state.handle_key_stroke(ctrl('l'));
    assert_eq!(state.focus(), FocusPane::Diff);
    state.handle_key_stroke(key(KeyCode::Tab));
    assert_eq!(state.focus(), FocusPane::Sidebar);
    state.handle_key_stroke(key(KeyCode::Tab));
    assert_eq!(state.focus(), FocusPane::Diff);
}

#[test]
fn incremental_search_highlights_legibly_across_all_theme_presets() {
    let patch = search_demo_patch();

    for (preset_name, preset) in [
        ("ansi", ThemePreset::Ansi),
        ("dark", ThemePreset::Dark),
        ("light", ThemePreset::Light),
        ("catppuccin", ThemePreset::Catppuccin),
        ("tokyo-night", ThemePreset::TokyoNight),
    ] {
        let cfg = Config::from_toml_str(
            &format!("[theme]\npreset = \"{preset_name}\"\n"),
            Path::new("preset.toml"),
        )
        .unwrap();
        let theme = ResolvedTheme::from_preset(preset);
        let mut state = state_from_patch(&patch, cfg);

        // `?` still opens Help Overlay conflict-free!
        type_keys(&mut state, "?");
        assert!(matches!(state.overlay(), ActiveOverlay::Help { .. }));
        state.handle_key_stroke(key(KeyCode::Esc));
        assert_eq!(state.overlay(), ActiveOverlay::None);

        // Press `/` to start incremental forward search; status bar enters SEARCH mode.
        type_keys(&mut state, "/token");
        assert!(state.search().is_editing());
        assert_eq!(state.search().direction(), SearchDirection::Forward);
        assert!(state.search().matches().len() >= 6);

        let live_text = buffer_to_text(&render_to_buffer(&mut state, 100, 24));
        assert!(live_text.contains("SEARCH"), "live search:\n{live_text}");
        assert!(live_text.contains("/token"), "live search:\n{live_text}");

        // Confirm with `Enter` -> highlights remain active, status bar shows match counter.
        state.handle_key_stroke(key(KeyCode::Enter));
        assert!(state.search().is_active());
        let committed_buf = render_to_buffer(&mut state, 100, 24);
        assert!(buffer_to_text(&committed_buf).contains("/token [1/"));

        let current_style = theme.search_current_match_style();
        let match_style = theme.search_match_style();
        assert_ne!(current_style.fg, current_style.bg);
        assert_ne!(match_style.fg, match_style.bg);
        assert_ne!(current_style.bg, match_style.bg);

        let (mx, my) = find_substring_cell_pos(&committed_buf, "token")
            .expect("matched `token` visible in diff pane");
        let cell = &committed_buf[(mx, my)];
        assert!(Some(cell.bg) == current_style.bg || Some(cell.bg) == match_style.bg);
        assert_ne!(cell.fg, cell.bg);
    }
}

#[test]
fn smartcase_backward_search_offscreen_scroll_and_esc_clear_work_cleanly() {
    let mut state = state_from_patch(&search_demo_patch(), Config::default());
    let _ = render_to_buffer(&mut state, 90, 24);

    // Smartcase: `"Token"` matches ONLY uppercase `"Token"` and auto-scrolls horizontally.
    type_keys(&mut state, "/Token");
    state.handle_key_stroke(key(KeyCode::Enter));
    assert_eq!(state.search().matches().len(), 1);
    assert!(state.diff_view().horizontal_scroll > 0);
    let scrolled_buf = render_to_buffer(&mut state, 90, 24);
    assert!(buffer_to_text(&scrolled_buf).contains("\"Token\""));

    // 1st `Esc` cancels pending count without clearing search; 2nd `Esc` clears search.
    type_keys(&mut state, "5");
    assert_eq!(state.dispatcher().pending_count(), Some(5));
    state.handle_key_stroke(key(KeyCode::Esc));
    assert!(!state.dispatcher().has_pending());
    assert!(state.search().is_active());

    state.handle_key_stroke(key(KeyCode::Esc));
    assert!(!state.search().is_active());
    assert!(!state.search().has_highlights());

    // Backward search `\` finds matches backwards and `Esc` while editing restores original cursor.
    type_keys(&mut state, "G");
    let bottom_row = state.diff_view().cursor;
    type_keys(&mut state, "\\token");
    assert!(state.search().is_editing());
    assert_eq!(state.search().direction(), SearchDirection::Backward);
    let prompt_text = buffer_to_text(&render_to_buffer(&mut state, 90, 24));
    assert!(prompt_text.contains("?token"));
    state.handle_key_stroke(key(KeyCode::Esc));
    assert!(!state.search().is_editing());
    assert_eq!(state.diff_view().cursor, bottom_row);
}

#[test]
fn pending_count_and_chord_status_feedback_expires_after_timeout() {
    let mut state = state_from_patch(TWO_FILE_PATCH, Config::default());
    let t0 = Instant::now();

    state.handle_key_stroke_at(KeyStroke::char('1'), t0);
    state.handle_key_stroke_at(KeyStroke::char('2'), t0 + Duration::from_millis(50));
    let count_text = buffer_to_text(&render_to_buffer(&mut state, 100, 24));
    assert!(count_text.contains("Count: 12…"));

    // Timeout clears stale count cleanly.
    assert!(state.tick_pending_timeout_at(t0 + DEFAULT_CHORD_TIMEOUT + Duration::from_millis(100)));
    assert!(!state.dispatcher().has_pending());
    let after_timeout = buffer_to_text(&render_to_buffer(&mut state, 100, 24));
    assert!(!after_timeout.contains("Count:"));

    // Combined count + multi-key chord (`3]`) displays `Chord: 3]…`.
    state.handle_key_stroke_at(KeyStroke::char('3'), t0);
    state.handle_key_stroke_at(KeyStroke::char(']'), t0 + Duration::from_millis(20));
    let chord_text = buffer_to_text(&render_to_buffer(&mut state, 100, 24));
    assert!(chord_text.contains("Chord: 3]…"));
    state.handle_key_stroke_at(key(KeyCode::Esc), t0 + Duration::from_millis(40));
    assert!(!state.dispatcher().has_pending());

    // `z` prefix displays `Chord: z…` until completed with `z`/`t`/`b`.
    state.handle_key_stroke_at(KeyStroke::char('z'), t0);
    let z_text = buffer_to_text(&render_to_buffer(&mut state, 100, 24));
    assert!(z_text.contains("Chord: z…"));
    state.handle_key_stroke_at(KeyStroke::char('z'), t0 + Duration::from_millis(20));
    assert!(!state.dispatcher().has_pending());
}

#[test]
fn custom_vim_navigation_keybindings_remap_dispatch_and_help_overlay() {
    let custom_cfg = Config::from_toml_str(
        r#"
[keybindings]
help = "f1"
search_backward = "?"
next_file = "g f"
prev_file = "g F"
center_view = "ctrl+z"
"#,
        Path::new("vim-custom.toml"),
    )
    .unwrap();
    let mut custom = state_from_patch(TWO_FILE_PATCH, custom_cfg);

    // `?` now opens backward search instead of Help!
    type_keys(&mut custom, "?two");
    assert!(custom.search().is_editing());
    assert_eq!(custom.search().direction(), SearchDirection::Backward);
    custom.handle_key_stroke(key(KeyCode::Enter));
    assert_eq!(custom.search().matches().len(), 1);

    // Remapped `g f` jumps to `src/b.rs`.
    type_keys(&mut custom, "gf");
    assert_eq!(
        custom.selected_file_analysis().unwrap().path,
        Path::new("src/b.rs")
    );

    // Help overlay (`f1`) reflects all remapped navigation bindings accurately.
    custom.handle_key_stroke(key(KeyCode::F(1)));
    assert!(matches!(custom.overlay(), ActiveOverlay::Help { .. }));
    let entries: Vec<_> = custom
        .keymap()
        .help_groups()
        .into_iter()
        .flat_map(|g| g.entries)
        .collect();
    assert!(
        entries
            .iter()
            .any(|e| e.action == Some(KeyAction::SearchBackward) && e.binding == "?")
    );
    assert!(
        entries
            .iter()
            .any(|e| e.action == Some(KeyAction::NextFile) && e.binding == "gf")
    );
    assert!(
        entries
            .iter()
            .any(|e| e.action == Some(KeyAction::CenterView) && e.binding == "ctrl+z")
    );
}

#[test]
fn regression_huge_counts_search_cursor_rendering_and_scroll_restoration() {
    let mut state = state_from_patch(&search_demo_patch(), Config::default());
    let _ = render_to_buffer(&mut state, 90, 24);

    // 1. Huge counts on `]h`, `[h`, and `Space` (`NextUnreviewed`) finish in O(1)/bounded time.
    let t0 = Instant::now();
    type_keys(&mut state, "99999]h");
    type_keys(&mut state, "99999[h");
    type_keys(&mut state, "99999 ");
    assert!(t0.elapsed() < Duration::from_millis(250));

    // 2. Live incremental search dropping to 0 matches restores cursor, scroll, and hscroll.
    type_keys(&mut state, "gg");
    type_keys(&mut state, "/Token");
    assert!(state.diff_view().horizontal_scroll > 0);
    type_keys(&mut state, "z");
    assert_eq!(state.search().matches().len(), 0);
    assert_eq!(state.diff_view().cursor, 0);
    assert_eq!(state.diff_view().scroll_offset, 0);
    assert_eq!(state.diff_view().horizontal_scroll, 0);

    // 3. Moving edit cursor with `Left` renders `▎` at the exact edit_cursor position.
    state.handle_key_stroke(key(KeyCode::Left));
    state.handle_key_stroke(key(KeyCode::Left));
    let bar_text = buffer_to_text(&render_to_buffer(&mut state, 90, 24));
    assert!(bar_text.contains("/Toke▎nz"));
    state.handle_key_stroke(key(KeyCode::Esc));

    // 4. Jumping from a horizontally-scrolled match back to a left-side match resets hscroll to 0.
    type_keys(&mut state, "/token");
    state.handle_key_stroke(key(KeyCode::Enter));
    let mut saw_scrolled = false;
    for _ in 0..state.search().matches().len() {
        type_keys(&mut state, "n");
        if state.diff_view().horizontal_scroll > 0 {
            saw_scrolled = true;
            break;
        }
    }
    assert!(saw_scrolled);
    type_keys(&mut state, "n");
    assert_eq!(state.diff_view().horizontal_scroll, 0);
}
