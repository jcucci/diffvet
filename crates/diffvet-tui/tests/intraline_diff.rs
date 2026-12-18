//! Ratatui `TestBackend` integration tests for issue #55:
//! - Paired-line intra-line token diffing layered cleanly over Tree-sitter syntax highlighting
//! - Delimiter-aware wrapper/unwrapper emphasis (`foo(x)` -> `bar(foo(x))`, `foo(x)` -> `foo(bar(x))`,
//!   `x` -> `(x)`) keeping unchanged inner expressions on base diff backgrounds
//! - Leading-indentation dimming when paired `-`/`+` lines differ only in leading whitespace
//! - All 5 built-in theme presets (`ansi` bold/underline fallback + `dark`, `light`, `catppuccin`,
//!   `tokyo-night`) and custom `[theme]` `diff_add_emphasis_bg` / `diff_del_emphasis_bg` overrides
//! - `[ui].intraline_diff = false` toggle and unsupported-file word/character fallback
//! - Layering with `/` in-diff search match overlays and UTF-8/wide-char/tab horizontal scrolling

use std::path::Path;

use diffvet_core::{Config, KeyCode, KeyModifiers, KeyStroke, ThemePreset, ThemeToken};
use diffvet_tui::ResolvedTheme;
use ratatui::style::{Color, Modifier};

#[path = "common/cell_search.rs"]
mod cell_search;
mod common;
#[path = "common/patch.rs"]
mod patch;

use common::render_to_buffer;
use helpers::find_in_row;
use patch::state_from_patch;

#[cfg(test)]
mod helpers {
    use ratatui::buffer::Buffer;

    use crate::cell_search::find_substring_cell_pos;
    use crate::common::buffer_to_text;

    /// Finds the first cell position `(x, y)` of `needle` on the first buffer row containing `row_needle`.
    pub fn find_in_row(buf: &Buffer, row_needle: &str, needle: &str) -> (u16, u16) {
        let (_, y) = find_substring_cell_pos(buf, row_needle).unwrap_or_else(|| {
            panic!(
                "missing row containing `{row_needle}`:\n{}",
                buffer_to_text(buf)
            )
        });
        let mut joined = String::new();
        let mut byte_to_col: Vec<(usize, u16)> = Vec::new();
        let mut x = 0u16;
        while x < buf.area.width {
            let sym = buf[(x, y)].symbol();
            byte_to_col.push((joined.len(), x));
            joined.push_str(sym);
            let step = if sym.chars().next().is_some_and(|c| c as u32 > 0x2e7f) {
                2
            } else {
                1
            };
            x = x.saturating_add(step);
        }
        let byte_pos = joined
            .find(needle)
            .unwrap_or_else(|| panic!("missing `{needle}` in row {y} (`{joined}`)"));
        let col = byte_to_col
            .iter()
            .find(|&&(b, _)| b == byte_pos)
            .map(|&(_, col)| col)
            .expect("needle start aligns with cell boundary");
        (col, y)
    }
}

#[test]
fn delimiter_aware_wrapper_and_unwrapper_emphasize_only_added_or_removed_wrappers() {
    let patch = concat!(
        "diff --git a/src/wrap.rs b/src/wrap.rs\n",
        "--- a/src/wrap.rs\n",
        "+++ b/src/wrap.rs\n",
        "@@ -1,4 +1,4 @@ fn wrap_examples()\n",
        " fn wrap_examples(x: i32) {\n",
        "-    let a = foo(x);\n",
        "+    let a = bar(foo(x));\n",
        "-    let b = (x);\n",
        "+    let b = x;\n",
        " }\n",
    );
    let cfg =
        Config::from_toml_str("[theme]\npreset = \"dark\"\n", Path::new("dark.toml")).unwrap();
    let theme = ResolvedTheme::from_preset(ThemePreset::Dark);
    let mut state = state_from_patch(patch, cfg);
    let buf = render_to_buffer(&mut state, 110, 24);

    let add_bg = theme.color(ThemeToken::DiffAddBg);
    let add_emph = theme.color(ThemeToken::DiffAddEmphasisBg);
    let del_bg = theme.color(ThemeToken::DiffDelBg);
    let del_emph = theme.color(ThemeToken::DiffDelEmphasisBg);

    // On `+    let a = bar(foo(x));`, `bar(` and outer `)` are emphasized while inner `foo(x)`
    // stays on base `DiffAddBg` with syntax colors intact.
    let (bar_x, add_y) = find_in_row(&buf, "bar(foo(x))", "bar(");
    assert_eq!(
        buf[(bar_x, add_y)].bg,
        add_emph,
        "`bar` should be emphasized"
    );
    assert_eq!(
        buf[(bar_x + 3, add_y)].bg,
        add_emph,
        "wrapper `(` after `bar` should be emphasized"
    );

    let (foo_x, _) = find_in_row(&buf, "bar(foo(x))", "foo(x)");
    for offset in 0..6u16 {
        assert_eq!(
            buf[(foo_x + offset, add_y)].bg,
            add_bg,
            "unchanged inner `foo(x)` cell +{offset} must stay on base DiffAddBg"
        );
    }
    assert_eq!(
        buf[(foo_x + 6, add_y)].bg,
        add_emph,
        "outer wrapper closing `)` should be emphasized"
    );
    assert_eq!(
        buf[(foo_x + 7, add_y)].bg,
        add_bg,
        "trailing `;` should stay on base DiffAddBg"
    );

    // On `-    let b = (x);` -> `+    let b = x;`, only removed `(` and `)` are emphasized while
    // `x` stays on base `DiffDelBg` / `DiffAddBg`.
    let (paren_x, del_y) = find_in_row(&buf, "let b = (x);", "(x)");
    assert_eq!(buf[(paren_x, del_y)].bg, del_emph, "removed `(` emphasized");
    assert_eq!(
        buf[(paren_x + 1, del_y)].bg,
        del_bg,
        "inner `x` unemphasized"
    );
    assert_eq!(
        buf[(paren_x + 2, del_y)].bg,
        del_emph,
        "removed `)` emphasized"
    );

    let (bx, add_b_y) = find_in_row(&buf, "let b = x;", "x;");
    assert_eq!(buf[(bx, add_b_y)].bg, add_bg, "unwrapped `x` unemphasized");
}

#[test]
fn leading_indentation_only_changes_dim_whitespace_shift_without_emphasizing_code() {
    let patch = concat!(
        "diff --git a/src/indent.rs b/src/indent.rs\n",
        "--- a/src/indent.rs\n",
        "+++ b/src/indent.rs\n",
        "@@ -1,3 +1,3 @@ fn demo()\n",
        " fn demo() {\n",
        "-    let stable = compute(42);\n",
        "+        let stable = compute(42);\n",
        " }\n",
    );
    let cfg =
        Config::from_toml_str("[theme]\npreset = \"dark\"\n", Path::new("dark.toml")).unwrap();
    let theme = ResolvedTheme::from_preset(ThemePreset::Dark);
    let mut state = state_from_patch(patch, cfg);
    let buf = render_to_buffer(&mut state, 110, 24);

    let add_bg = theme.color(ThemeToken::DiffAddBg);
    let add_emph = theme.color(ThemeToken::DiffAddEmphasisBg);
    let del_bg = theme.color(ThemeToken::DiffDelBg);
    let del_emph = theme.color(ThemeToken::DiffDelEmphasisBg);

    let (let_x, add_y) = find_in_row(&buf, "+        let stable", "let stable");
    // The 4 shifted indentation spaces immediately preceding `let` are dimmed, never emphasized.
    for offset in 1..=4u16 {
        let ws_cell = &buf[(let_x - offset, add_y)];
        assert!(
            ws_cell.modifier.contains(Modifier::DIM),
            "shifted indent cell at -{offset} should be dimmed",
        );
        assert_ne!(
            ws_cell.bg, add_emph,
            "indent shift must not use emphasis bg"
        );
    }
    // The unchanged body `let stable = compute(42);` stays on base DiffAddBg with syntax colors.
    assert_eq!(
        buf[(let_x, add_y)].fg,
        theme.color(ThemeToken::SyntaxKeyword)
    );
    assert_eq!(buf[(let_x, add_y)].bg, add_bg);

    let (del_let_x, del_y) = find_in_row(&buf, "-    let stable", "let stable");
    assert_eq!(buf[(del_let_x, del_y)].bg, del_bg);
    assert_ne!(buf[(del_let_x, del_y)].bg, del_emph);
}

const VALS_PATCH: &str = concat!(
    "diff --git a/src/vals.rs b/src/vals.rs\n",
    "--- a/src/vals.rs\n",
    "+++ b/src/vals.rs\n",
    "@@ -1,3 +1,3 @@\n",
    " fn vals() {\n",
    "-    let count = 10;\n",
    "+    let count = 99;\n",
    " }\n",
);

#[test]
fn respects_intraline_diff_false_and_custom_emphasis_overrides() {
    // 1. `[ui].intraline_diff = false` disables intra-line emphasis completely.
    let disabled_cfg = Config::from_toml_str(
        "[ui]\nintraline_diff = false\n[theme]\npreset = \"dark\"\n",
        Path::new("disabled.toml"),
    )
    .unwrap();
    let dark = ResolvedTheme::from_preset(ThemePreset::Dark);
    let mut disabled_state = state_from_patch(VALS_PATCH, disabled_cfg);
    assert!(disabled_state.selected_file_intraline().is_none());
    let disabled_buf = render_to_buffer(&mut disabled_state, 100, 24);
    let (n_x, n_y) = find_in_row(&disabled_buf, "count = 99;", "99");
    assert_eq!(
        disabled_buf[(n_x, n_y)].bg,
        dark.color(ThemeToken::DiffAddBg)
    );

    // 2. Explicit `[theme]` overrides (`diff_add_emphasis_bg`, `diff_del_emphasis_bg`) work on `ansi`.
    let override_cfg = Config::from_toml_str(
        r##"
[theme]
preset = "ansi"
diff_add_emphasis_bg = "#1b4d3e"
diff_del_emphasis_bg = 52
"##,
        Path::new("override.toml"),
    )
    .unwrap();
    let mut override_state = state_from_patch(VALS_PATCH, override_cfg);
    let override_buf = render_to_buffer(&mut override_state, 100, 24);
    let (ox, oy) = find_in_row(&override_buf, "count = 10;", "10");
    let (nx, ny) = find_in_row(&override_buf, "count = 99;", "99");
    assert_eq!(override_buf[(ox, oy)].bg, Color::Indexed(52));
    assert_eq!(override_buf[(nx, ny)].bg, Color::Rgb(0x1b, 0x4d, 0x3e));
}

#[test]
fn renders_intraline_emphasis_across_all_five_presets() {
    for (name, preset) in [
        ("ansi", ThemePreset::Ansi),
        ("dark", ThemePreset::Dark),
        ("light", ThemePreset::Light),
        ("catppuccin", ThemePreset::Catppuccin),
        ("tokyo-night", ThemePreset::TokyoNight),
    ] {
        let cfg = Config::from_toml_str(
            &format!("[theme]\npreset = \"{name}\"\n"),
            Path::new("preset.toml"),
        )
        .unwrap();
        let theme = ResolvedTheme::from_preset(preset);
        let mut state = state_from_patch(VALS_PATCH, cfg);
        let buf = render_to_buffer(&mut state, 100, 24);

        let (old_x, old_y) = find_in_row(&buf, "count = 10;", "10");
        let (new_x, new_y) = find_in_row(&buf, "count = 99;", "99");
        assert_eq!(
            buf[(old_x, old_y)].fg,
            theme.color(ThemeToken::SyntaxNumber)
        );
        assert_eq!(
            buf[(new_x, new_y)].fg,
            theme.color(ThemeToken::SyntaxNumber)
        );

        if preset == ThemePreset::Ansi {
            assert_eq!(buf[(old_x, old_y)].bg, Color::Reset);
            assert_eq!(buf[(new_x, new_y)].bg, Color::Reset);
            assert!(
                buf[(old_x, old_y)]
                    .modifier
                    .contains(Modifier::BOLD | Modifier::UNDERLINED)
            );
            assert!(
                buf[(new_x, new_y)]
                    .modifier
                    .contains(Modifier::BOLD | Modifier::UNDERLINED)
            );
        } else {
            assert_eq!(
                buf[(old_x, old_y)].bg,
                theme.color(ThemeToken::DiffDelEmphasisBg)
            );
            assert_eq!(
                buf[(new_x, new_y)].bg,
                theme.color(ThemeToken::DiffAddEmphasisBg)
            );
            assert_ne!(buf[(old_x, old_y)].fg, buf[(old_x, old_y)].bg);
            assert_ne!(buf[(new_x, new_y)].fg, buf[(new_x, new_y)].bg);
        }
    }
}

#[test]
fn unsupported_files_use_word_and_character_fallback_without_syntax_highlights() {
    let patch = concat!(
        "diff --git a/docs/notes.unknown b/docs/notes.unknown\n",
        "--- a/docs/notes.unknown\n",
        "+++ b/docs/notes.unknown\n",
        "@@ -1,3 +1,3 @@\n",
        " header\n",
        "-preferred color scheme\n",
        "+preferred colour scheme\n",
        " footer\n",
    );
    let cfg =
        Config::from_toml_str("[theme]\npreset = \"dark\"\n", Path::new("dark.toml")).unwrap();
    let theme = ResolvedTheme::from_preset(ThemePreset::Dark);
    let mut state = state_from_patch(patch, cfg);
    let buf = render_to_buffer(&mut state, 100, 24);

    let (col_x, add_y) = find_in_row(&buf, "preferred colour scheme", "colour");
    // Character-level fallback emphasizes only the inserted `u` inside `colour`.
    assert_eq!(buf[(col_x, add_y)].bg, theme.color(ThemeToken::DiffAddBg));
    assert_eq!(
        buf[(col_x + 4, add_y)].symbol(),
        "u",
        "expected cell at +4 to be `u`"
    );
    assert_eq!(
        buf[(col_x + 4, add_y)].bg,
        theme.color(ThemeToken::DiffAddEmphasisBg)
    );
    assert_eq!(
        buf[(col_x + 5, add_y)].bg,
        theme.color(ThemeToken::DiffAddBg)
    );
}

#[test]
fn layers_search_matches_above_intraline_emphasis_and_scrolls_wide_utf8_cleanly() {
    let patch = concat!(
        "diff --git a/src/utf8.rs b/src/utf8.rs\n",
        "--- a/src/utf8.rs\n",
        "+++ b/src/utf8.rs\n",
        "@@ -1,3 +1,3 @@\n",
        " fn greet() {\n",
        "-\tlet label = \"日本語_old_marker\";\n",
        "+\tlet label = \"日本語_fresh_marker\";\n",
        " }\n",
    );
    let cfg =
        Config::from_toml_str("[theme]\npreset = \"dark\"\n", Path::new("dark.toml")).unwrap();
    let theme = ResolvedTheme::from_preset(ThemePreset::Dark);
    let mut state = state_from_patch(patch, cfg);

    // Search for `fresh` via `/` and commit with Enter.
    state.handle_key_stroke(KeyStroke::char('/'));
    for ch in "fresh".chars() {
        state.handle_key_stroke(KeyStroke::char(ch));
    }
    state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers::NONE,
        code: KeyCode::Enter,
    });

    let buf = render_to_buffer(&mut state, 120, 24);
    let (fresh_x, add_y) = find_in_row(&buf, "_fresh_marker", "fresh");
    assert_eq!(
        buf[(fresh_x, add_y)].bg,
        theme.search_current_match_style().bg.unwrap(),
        "active `/` search match must layer cleanly above intra-line emphasis"
    );

    // The non-matching part of the same emphasized string (`"日本語_`) still carries DiffAddEmphasisBg.
    let (jp_x, _) = find_in_row(&buf, "_fresh_marker", "\"日");
    assert_eq!(
        buf[(jp_x, add_y)].bg,
        theme.color(ThemeToken::DiffAddEmphasisBg)
    );
    assert_eq!(
        buf[(jp_x + 1, add_y)].bg,
        theme.color(ThemeToken::DiffAddEmphasisBg)
    );

    // Horizontal scrolling (`l` repeatedly) across the leading tab and wide CJK glyphs renders
    // cleanly without panicking and keeps the search match highlighted.
    for _ in 0..4 {
        state.handle_key_stroke(KeyStroke::char('l'));
    }
    let scrolled_buf = render_to_buffer(&mut state, 90, 24);
    let (sf_x, sf_y) = find_in_row(&scrolled_buf, "fresh_marker", "fresh");
    assert_eq!(
        scrolled_buf[(sf_x, sf_y)].bg,
        theme.search_current_match_style().bg.unwrap()
    );
}
