//! Ratatui `TestBackend` integration tests for issue #17:
//! - Theme-aware Tree-sitter syntax highlighting across all 5 MVP languages (C#, TypeScript/JS,
//!   Rust, Go, Python)
//! - Legibility on context, added, removed, and selected cursor lines across `ansi`, `dark`,
//!   `light`, `catppuccin`, and `tokyo-night` presets plus `[theme]` syntax token overrides
//! - `[ui].syntax_highlighting = false` toggle and graceful unsupported-file fallback
//! - Aligned dual old/new line-number gutter across hunks, >10,000-line files, all 4 modes
//!   (`absolute`, `relative`, `hybrid`, `off`), and live toggling via `[keybindings].toggle_line_numbers`

use std::path::{Path, PathBuf};

use diffvet_core::{
    Config, DiffLine, DiffLineKind, DiffSet, FileDiff, FileStatus, Hunk, HunkId, KeyCode,
    KeyModifiers, KeyStroke, LineNumberMode, RuleEngine, ThemePreset, ThemeToken,
};
use diffvet_tui::{AppState, ResolvedTheme, ReviewSessionInput};
use ratatui::style::Color;

#[cfg(test)]
mod helpers {
    use diffvet_core::{
        Config, DiffLine, DiffLineKind, DiffSet, FileDiff, FileStatus, Hunk, HunkId, RuleEngine,
        parse_unified_diff,
    };
    use diffvet_tui::{AppState, ReviewSessionInput, ui};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use std::path::PathBuf;

    pub fn render_to_buffer(state: &mut AppState, width: u16, height: u16) -> Buffer {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("create test terminal");
        terminal
            .draw(|frame| ui::render(frame, state))
            .expect("draw frame");
        terminal.backend().buffer().clone()
    }

    pub fn buffer_to_text(buf: &Buffer) -> String {
        let area = buf.area;
        let mut lines = Vec::with_capacity(usize::from(area.height));
        for y in 0..area.height {
            let mut row = String::with_capacity(usize::from(area.width));
            let mut x = 0u16;
            while x < area.width {
                let sym = buf[(x, y)].symbol();
                row.push_str(sym);
                let w = u16::try_from(ratatui::text::Span::raw(sym).width())
                    .unwrap_or(1)
                    .max(1);
                x = x.saturating_add(w);
            }
            lines.push(row);
        }
        lines.join("\n")
    }

    pub fn find_substring_cell_pos(buf: &Buffer, needle: &str) -> Option<(u16, u16)> {
        let area = buf.area;
        for y in 0..area.height {
            let mut row = String::with_capacity(usize::from(area.width));
            let mut col_starts = Vec::with_capacity(usize::from(area.width));
            for x in 0..area.width {
                col_starts.push((row.len(), x));
                row.push_str(buf[(x, y)].symbol());
            }
            if let Some(byte_idx) = row.find(needle) {
                if let Some(&(_, col)) = col_starts.iter().find(|&&(b, _)| b == byte_idx) {
                    return Some((col, y));
                }
            }
        }
        None
    }

    pub fn state_from_patch(patch: &str, config: Config) -> AppState {
        let files = parse_unified_diff(patch.as_bytes()).expect("parse patch");
        let diff = DiffSet::new("working tree", None, files);
        let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
        AppState::new(ReviewSessionInput::new(diff, report, config))
    }

    pub fn large_two_hunk_file_state(config: Config) -> AppState {
        let hunk1_lines = vec![
            DiffLine {
                kind: DiffLineKind::Context,
                old_line_no: Some(5),
                new_line_no: Some(5),
                content: "fn alpha() {".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Removed,
                old_line_no: Some(6),
                new_line_no: None,
                content: "    let old_val = 1;".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(6),
                content: "    let new_val = 2;".to_owned(),
            },
        ];
        let hunk2_lines = vec![
            DiffLine {
                kind: DiffLineKind::Context,
                old_line_no: Some(12_345),
                new_line_no: Some(12_345),
                content: "fn omega() {".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(12_346),
                content: "    let big = 12346;".to_owned(),
            },
        ];

        let path = PathBuf::from("src/huge.rs");
        let hunk1 = Hunk {
            id: HunkId::compute(&path, 5, 2, 5, 2, &hunk1_lines),
            header: "@@ -5,2 +5,2 @@ fn alpha".to_owned(),
            section_header: Some("fn alpha".to_owned()),
            old_start: 5,
            old_count: 2,
            new_start: 5,
            new_count: 2,
            lines: hunk1_lines,
        };
        let hunk2 = Hunk {
            id: HunkId::compute(&path, 12_345, 1, 12_345, 2, &hunk2_lines),
            header: "@@ -12345,1 +12345,2 @@ fn omega".to_owned(),
            section_header: Some("fn omega".to_owned()),
            old_start: 12_345,
            old_count: 1,
            new_start: 12_345,
            new_count: 2,
            lines: hunk2_lines,
        };
        let file = FileDiff::new(path, None, FileStatus::Modified, vec![hunk1, hunk2]);
        let diff = DiffSet::new("working tree", None, vec![file]);
        let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
        AppState::new(ReviewSessionInput::new(diff, report, config))
    }

    pub fn multiline_comment_work_file_state(config: Config) -> AppState {
        let before = concat!(
            "/* leading multi-line\n",   // 1
            "   block comment old */\n", // 2
            "fn work() -> i32 {\n",      // 3
            "    let a = 1;\n",          // 4
            "    let b = 2;\n",          // 5
            "    a + b\n",               // 6
            "}\n",                       // 7
        );
        let after = concat!(
            "/* leading multi-line\n",   // 1
            "   block comment new */\n", // 2
            "fn work() -> i32 {\n",      // 3
            "    let a = 1;\n",          // 4
            "    let b = 99;\n",         // 5
            "    a + b\n",               // 6
            "}\n",                       // 7
        );

        let path = PathBuf::from("src/work.rs");
        let hunk1_lines = vec![
            DiffLine {
                kind: DiffLineKind::Removed,
                old_line_no: Some(2),
                new_line_no: None,
                content: "   block comment old */".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(2),
                content: "   block comment new */".to_owned(),
            },
        ];
        let hunk2_lines = vec![
            DiffLine {
                kind: DiffLineKind::Removed,
                old_line_no: Some(5),
                new_line_no: None,
                content: "    let b = 2;".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(5),
                content: "    let b = 99;".to_owned(),
            },
        ];
        let hunk1 = Hunk {
            id: HunkId::compute(&path, 2, 1, 2, 1, &hunk1_lines),
            header: "@@ -2,1 +2,1 @@".to_owned(),
            section_header: None,
            old_start: 2,
            old_count: 1,
            new_start: 2,
            new_count: 1,
            lines: hunk1_lines,
        };
        let hunk2 = Hunk {
            id: HunkId::compute(&path, 5, 1, 5, 1, &hunk2_lines),
            header: "@@ -5,1 +5,1 @@ fn work".to_owned(),
            section_header: Some("fn work".to_owned()),
            old_start: 5,
            old_count: 1,
            new_start: 5,
            new_count: 1,
            lines: hunk2_lines,
        };
        let file = FileDiff::new(path, None, FileStatus::Modified, vec![hunk1, hunk2])
            .with_contents(
                Some(before.as_bytes().to_vec()),
                Some(after.as_bytes().to_vec()),
            );
        let diff = DiffSet::new("working tree", None, vec![file]);
        let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
        AppState::new(ReviewSessionInput::new(diff, report, config))
    }

    pub fn assert_preset_cursor_row_legibility(
        state: &mut AppState,
        name: &str,
        preset: diffvet_core::ThemePreset,
        theme: &diffvet_tui::ResolvedTheme,
        step: usize,
        token_needle: &str,
        expected_token: diffvet_core::ThemeToken,
    ) {
        while state.diff_view().cursor < step {
            state.handle_key_stroke(diffvet_core::KeyStroke::char('j'));
        }
        let buf = render_to_buffer(state, 110, 24);
        let (tx, ty) = find_substring_cell_pos(&buf, token_needle).unwrap_or_else(|| {
            panic!(
                "preset `{name}` missing `{token_needle}`:\n{}",
                buffer_to_text(&buf)
            )
        });
        let cell = &buf[(tx, ty)];
        assert_eq!(cell.fg, theme.color(expected_token));
        assert!(cell.modifier.contains(ratatui::style::Modifier::BOLD));
        assert_ne!(cell.fg, cell.bg);

        if preset == diffvet_core::ThemePreset::Ansi {
            assert_eq!(cell.bg, ratatui::style::Color::Reset);
            let (op_x, op_y) = find_substring_cell_pos(&buf, "==").expect("operator `==`");
            assert_eq!(buf[(op_x, op_y)].fg, ratatui::style::Color::Cyan);
            assert_eq!(buf[(op_x, op_y)].bg, ratatui::style::Color::Reset);
        } else {
            let expected_bg = match step {
                1 => theme.color(diffvet_core::ThemeToken::SelectionBg),
                2 => theme.color(diffvet_core::ThemeToken::DiffDelBg),
                _ => theme.color(diffvet_core::ThemeToken::DiffAddBg),
            };
            assert_eq!(cell.bg, expected_bg);
        }
    }

    pub struct LangHighlightFixture {
        pub lang: &'static str,
        pub patch: &'static str,
        pub keyword: &'static str,
        pub function: &'static str,
        pub string_lit: &'static str,
        pub comment: &'static str,
        pub number: &'static str,
    }

    pub const MVP_LANGUAGE_FIXTURES: &[LangHighlightFixture] = &[
        LangHighlightFixture {
            lang: "csharp",
            patch: concat!(
                "diff --git a/OrderService.cs b/OrderService.cs\n",
                "--- a/OrderService.cs\n",
                "+++ b/OrderService.cs\n",
                "@@ -1,5 +1,7 @@\n",
                " public class OrderService {\n",
                "     public int Total(int count) {\n",
                "-        return count + 1;\n",
                "+        // compute final\n",
                "+        var label = \"ok\";\n",
                "+        return count + 42;\n",
                "     }\n",
                " }\n",
            ),
            keyword: "public",
            function: "Total",
            string_lit: "\"ok\"",
            comment: "// compute final",
            number: "42",
        },
        LangHighlightFixture {
            lang: "typescript",
            patch: concat!(
                "diff --git a/src/calc.ts b/src/calc.ts\n",
                "--- a/src/calc.ts\n",
                "+++ b/src/calc.ts\n",
                "@@ -1,3 +1,5 @@\n",
                " export function compute(n: number): string {\n",
                "-    return \"old\";\n",
                "+    // updated calc\n",
                "+    const total = n + 99;\n",
                "+    return \"done\";\n",
                " }\n",
            ),
            keyword: "export",
            function: "compute",
            string_lit: "\"done\"",
            comment: "// updated calc",
            number: "99",
        },
        LangHighlightFixture {
            lang: "rust",
            patch: concat!(
                "diff --git a/src/lib.rs b/src/lib.rs\n",
                "--- a/src/lib.rs\n",
                "+++ b/src/lib.rs\n",
                "@@ -1,3 +1,5 @@\n",
                " pub fn verify(count: usize) -> bool {\n",
                "-    count > 0\n",
                "+    // verify threshold\n",
                "+    let tag = \"ok\";\n",
                "+    count > 7\n",
                " }\n",
            ),
            keyword: "pub",
            function: "verify",
            string_lit: "\"ok\"",
            comment: "// verify threshold",
            number: "7",
        },
        LangHighlightFixture {
            lang: "go",
            patch: concat!(
                "diff --git a/calc/sum.go b/calc/sum.go\n",
                "--- a/calc/sum.go\n",
                "+++ b/calc/sum.go\n",
                "@@ -1,4 +1,6 @@\n",
                " package calc\n",
                " func Sum(a int, b int) int {\n",
                "-    return a + b\n",
                "+    // add offset\n",
                "+    msg := \"sum\"\n",
                "+    return a + b + 512\n",
                " }\n",
            ),
            keyword: "func",
            function: "Sum",
            string_lit: "\"sum\"",
            comment: "// add offset",
            number: "512",
        },
        LangHighlightFixture {
            lang: "python",
            patch: concat!(
                "diff --git a/app/calc.py b/app/calc.py\n",
                "--- a/app/calc.py\n",
                "+++ b/app/calc.py\n",
                "@@ -1,2 +1,4 @@\n",
                " def compute(x: int) -> int:\n",
                "-    return x\n",
                "+    # scale result\n",
                "+    label = \"scaled\"\n",
                "+    return x + 12\n",
            ),
            keyword: "def",
            function: "compute",
            string_lit: "\"scaled\"",
            comment: "# scale result",
            number: "12",
        },
    ];
}

use helpers::{
    MVP_LANGUAGE_FIXTURES, assert_preset_cursor_row_legibility, buffer_to_text,
    find_substring_cell_pos, large_two_hunk_file_state, multiline_comment_work_file_state,
    render_to_buffer, state_from_patch,
};

#[test]
fn highlights_all_five_mvp_languages_inside_diff_hunks() {
    let dark_cfg =
        Config::from_toml_str("[theme]\npreset = \"dark\"\n", Path::new("dark.toml")).unwrap();
    let theme = ResolvedTheme::from_preset(ThemePreset::Dark);

    for fx in MVP_LANGUAGE_FIXTURES {
        let mut state = state_from_patch(fx.patch, dark_cfg.clone());
        let buf = render_to_buffer(&mut state, 120, 28);

        let (kx, ky) = find_substring_cell_pos(&buf, fx.keyword).unwrap_or_else(|| {
            panic!(
                "{}: missing keyword `{}`:\n{}",
                fx.lang,
                fx.keyword,
                buffer_to_text(&buf)
            )
        });
        assert_eq!(
            buf[(kx, ky)].fg,
            theme.color(ThemeToken::SyntaxKeyword),
            "{}: keyword `{}` color mismatch",
            fx.lang,
            fx.keyword
        );

        let (func_x, func_y) = find_substring_cell_pos(&buf, fx.function)
            .unwrap_or_else(|| panic!("{}: missing fn `{}`", fx.lang, fx.function));
        assert_eq!(
            buf[(func_x, func_y)].fg,
            theme.color(ThemeToken::SyntaxFunction),
            "{}: function `{}` color mismatch",
            fx.lang,
            fx.function
        );

        let (sx, sy) = find_substring_cell_pos(&buf, fx.string_lit)
            .unwrap_or_else(|| panic!("{}: missing string `{}`", fx.lang, fx.string_lit));
        assert_eq!(
            buf[(sx, sy)].fg,
            theme.color(ThemeToken::SyntaxString),
            "{}: string `{}` color mismatch",
            fx.lang,
            fx.string_lit
        );
        assert_eq!(
            buf[(sx, sy)].bg,
            theme.color(ThemeToken::DiffAddBg),
            "{}: added string should layer over DiffAddBg",
            fx.lang
        );

        let (cx, cy) = find_substring_cell_pos(&buf, fx.comment)
            .unwrap_or_else(|| panic!("{}: missing comment `{}`", fx.lang, fx.comment));
        assert_eq!(
            buf[(cx, cy)].fg,
            theme.color(ThemeToken::SyntaxComment),
            "{}: comment `{}` color mismatch",
            fx.lang,
            fx.comment
        );

        let (nx, ny) = find_substring_cell_pos(&buf, fx.number)
            .unwrap_or_else(|| panic!("{}: missing number `{}`", fx.lang, fx.number));
        assert_eq!(
            buf[(nx, ny)].fg,
            theme.color(ThemeToken::SyntaxNumber),
            "{}: number `{}` color mismatch",
            fx.lang,
            fx.number
        );
    }
}

#[test]
fn syntax_colors_remain_legible_on_added_removed_and_selected_lines_across_presets() {
    let patch = concat!(
        "diff --git a/src/auth.rs b/src/auth.rs\n",
        "--- a/src/auth.rs\n",
        "+++ b/src/auth.rs\n",
        "@@ -1,4 +1,4 @@ fn verify()\n",
        " pub fn verify(token: &str) -> bool {\n",
        "-    let old = \"legacy\" == token;\n",
        "+    let fresh = \"valid\" == token;\n",
        "     fresh\n",
        " }\n",
    );

    let presets = [
        ("ansi", ThemePreset::Ansi),
        ("dark", ThemePreset::Dark),
        ("light", ThemePreset::Light),
        ("catppuccin", ThemePreset::Catppuccin),
        ("tokyo-night", ThemePreset::TokyoNight),
    ];

    for (name, preset) in presets {
        let cfg = Config::from_toml_str(
            &format!("[theme]\npreset = \"{name}\"\n"),
            Path::new("preset.toml"),
        )
        .unwrap();
        let theme = ResolvedTheme::from_preset(preset);
        let mut state = state_from_patch(patch, cfg);

        for (step, token_needle, expected_token) in [
            (1usize, "pub", ThemeToken::SyntaxKeyword),
            (2usize, "\"legacy\"", ThemeToken::SyntaxString),
            (3usize, "\"valid\"", ThemeToken::SyntaxString),
        ] {
            assert_preset_cursor_row_legibility(
                &mut state,
                name,
                preset,
                &theme,
                step,
                token_needle,
                expected_token,
            );
        }
    }
}

#[test]
fn respects_syntax_highlighting_false_custom_syntax_overrides_and_unsupported_fallback() {
    let rust_patch = concat!(
        "diff --git a/src/demo.rs b/src/demo.rs\n",
        "--- a/src/demo.rs\n",
        "+++ b/src/demo.rs\n",
        "@@ -1,2 +1,3 @@\n",
        " fn demo() {\n",
        "+    let msg = \"hello\";\n",
        " }\n",
    );

    // 1. `[ui].syntax_highlighting = false` disables syntax coloring completely.
    let disabled_cfg = Config::from_toml_str(
        "[ui]\nsyntax_highlighting = false\n[theme]\npreset = \"dark\"\n",
        Path::new("disabled.toml"),
    )
    .unwrap();
    let dark_theme = ResolvedTheme::from_preset(ThemePreset::Dark);
    let mut disabled_state = state_from_patch(rust_patch, disabled_cfg);
    let disabled_buf = render_to_buffer(&mut disabled_state, 100, 24);
    let (lx, ly) = find_substring_cell_pos(&disabled_buf, "let msg").expect("let msg");
    assert_eq!(
        disabled_buf[(lx, ly)].fg,
        dark_theme.color(ThemeToken::DiffAddFg),
        "when syntax_highlighting = false, added keywords should use plain DiffAddFg"
    );
    assert!(disabled_state.selected_file_highlights().is_none());

    // 2. Custom `[theme]` syntax token overrides flow through to rendered syntax cells.
    let override_cfg = Config::from_toml_str(
        r##"
[theme]
preset = "dark"
syntax_keyword = "#ff00aa"
syntax_string = 214
"##,
        Path::new("override.toml"),
    )
    .unwrap();
    let mut override_state = state_from_patch(rust_patch, override_cfg);
    let override_buf = render_to_buffer(&mut override_state, 100, 24);
    let (kx, ky) = find_substring_cell_pos(&override_buf, "let msg").expect("let");
    assert_eq!(override_buf[(kx, ky)].fg, Color::Rgb(0xff, 0x00, 0xaa));
    let (sx, sy) = find_substring_cell_pos(&override_buf, "\"hello\"").expect("string");
    assert_eq!(override_buf[(sx, sy)].fg, Color::Indexed(214));

    // 3. Unsupported file type falls back cleanly to plain diff styling with zero errors.
    let txt_patch = concat!(
        "diff --git a/docs/notes.unknown b/docs/notes.unknown\n",
        "--- a/docs/notes.unknown\n",
        "+++ b/docs/notes.unknown\n",
        "@@ -1,2 +1,3 @@\n",
        " plain context\n",
        "+let not_code = \"plain\";\n",
        " end\n",
    );
    let dark_cfg =
        Config::from_toml_str("[theme]\npreset = \"dark\"\n", Path::new("dark.toml")).unwrap();
    let mut txt_state = state_from_patch(txt_patch, dark_cfg);
    assert!(
        !txt_state
            .selected_file_highlights()
            .is_some_and(diffvet_tui::FileHighlights::is_active)
    );
    let txt_buf = render_to_buffer(&mut txt_state, 100, 24);
    let (ux, uy) = find_substring_cell_pos(&txt_buf, "let not_code").expect("plain added line");
    assert_eq!(
        txt_buf[(ux, uy)].fg,
        dark_theme.color(ThemeToken::DiffAddFg),
        "unsupported file types should fall back to plain DiffAddFg"
    );
}

#[test]
fn dual_line_number_gutter_aligns_across_hunks_large_files_and_all_four_modes() {
    let mut state = large_two_hunk_file_state(Config::default()); // Default mode is `Hybrid`.

    // Move cursor to row 1 (`fn alpha()`, old=5, new=5).
    state.handle_key_stroke(KeyStroke::char('j'));
    assert_eq!(state.line_number_mode(), LineNumberMode::Hybrid);

    // 1. Hybrid mode: cursor row shows dual absolute `    5│    5│`, other rows show relative
    //    offsets aligned to the exact same `│` columns across both hunks.
    let hybrid_buf = render_to_buffer(&mut state, 110, 24);
    let hybrid_text = buffer_to_text(&hybrid_buf);
    assert!(
        hybrid_text.contains("▸    5│    5│ fn alpha() {"),
        "hybrid cursor row:\n{hybrid_text}"
    );
    assert!(
        hybrid_text.contains("      │    1│-    let old_val = 1;"),
        "hybrid relative row 1:\n{hybrid_text}"
    );
    assert!(
        hybrid_text.contains("      │    2│+    let new_val = 2;"),
        "hybrid relative row 2:\n{hybrid_text}"
    );
    assert_eq!(
        find_substring_cell_pos(&hybrid_buf, "fn alpha()")
            .unwrap()
            .0,
        find_substring_cell_pos(&hybrid_buf, "fn omega()")
            .unwrap()
            .0,
        "code start column must align across small and >10k hunks in hybrid mode"
    );

    // 2. Press `#` live -> cycles `Hybrid` -> `Absolute`.
    state.handle_key_stroke(KeyStroke::char('#'));
    assert_eq!(state.line_number_mode(), LineNumberMode::Absolute);
    assert_eq!(state.status_message(), Some("Line numbers: absolute"));
    let abs_buf = render_to_buffer(&mut state, 110, 24);
    let abs_text = buffer_to_text(&abs_buf);
    assert!(abs_text.contains("▸    5│    5│ fn alpha() {"));
    assert!(abs_text.contains("     6│     │-    let old_val = 1;"));
    assert!(abs_text.contains("      │    6│+    let new_val = 2;"));
    assert!(abs_text.contains(" 12345│12345│ fn omega() {"));
    assert!(abs_text.contains("      │12346│+    let big = 12346;"));
    assert_eq!(
        find_substring_cell_pos(&abs_buf, "fn alpha()").unwrap().0,
        find_substring_cell_pos(&abs_buf, "fn omega()").unwrap().0,
        "code start column must align across small and >10k hunks in absolute mode"
    );

    // 3. Press `#` live -> cycles `Absolute` -> `Relative`.
    state.handle_key_stroke(KeyStroke::char('#'));
    assert_eq!(state.line_number_mode(), LineNumberMode::Relative);
    assert_eq!(state.status_message(), Some("Line numbers: relative"));
    let rel_buf = render_to_buffer(&mut state, 110, 24);
    let rel_text = buffer_to_text(&rel_buf);
    assert!(rel_text.contains("▸ 0│ fn alpha() {"));
    assert!(rel_text.contains("  1│-    let old_val = 1;"));
    assert_eq!(
        find_substring_cell_pos(&rel_buf, "fn alpha()").unwrap().0,
        find_substring_cell_pos(&rel_buf, "fn omega()").unwrap().0,
        "code start column must align across hunks in relative mode"
    );

    // 4. Press `#` live -> cycles `Relative` -> `Off`, then wraps back to `Hybrid`.
    state.handle_key_stroke(KeyStroke::char('#'));
    assert_eq!(state.line_number_mode(), LineNumberMode::Off);
    assert_eq!(state.status_message(), Some("Line numbers: off"));
    let off_text = buffer_to_text(&render_to_buffer(&mut state, 110, 24));
    assert!(off_text.contains("▸ fn alpha() {"));
    assert!(off_text.contains(" -    let old_val = 1;"));
    assert!(!off_text.contains("12345│"));

    state.handle_key_stroke(KeyStroke::char('#'));
    assert_eq!(state.line_number_mode(), LineNumberMode::Hybrid);
    assert_eq!(state.status_message(), Some("Line numbers: hybrid"));
}

#[test]
fn remapped_toggle_line_numbers_keybinding_works_live_and_updates_help_overlay() {
    let cfg = Config::from_toml_str(
        r#"
[ui]
line_numbers = "absolute"

[keybindings]
toggle_line_numbers = "g n"
"#,
        Path::new("keys.toml"),
    )
    .unwrap();
    let patch = concat!(
        "diff --git a/src/a.rs b/src/a.rs\n",
        "--- a/src/a.rs\n",
        "+++ b/src/a.rs\n",
        "@@ -1,1 +1,1 @@\n",
        "-let x = 1;\n",
        "+let x = 2;\n",
    );
    let mut state = state_from_patch(patch, cfg);
    assert_eq!(state.line_number_mode(), LineNumberMode::Absolute);

    // Old default `#` is no longer bound; new two-key chord `g n` toggles line numbers.
    state.handle_key_stroke(KeyStroke::char('#'));
    assert_eq!(state.line_number_mode(), LineNumberMode::Absolute);

    state.handle_key_stroke(KeyStroke::char('g'));
    assert!(state.dispatcher().has_pending());
    state.handle_key_stroke(KeyStroke::char('n'));
    assert_eq!(state.line_number_mode(), LineNumberMode::Relative);

    // `?` Help overlay displays the remapped chord for `Cycle line-number gutter mode`.
    state.handle_key_stroke(KeyStroke::char('?'));
    state.handle_key_stroke(KeyStroke::char('G'));
    let help_text = buffer_to_text(&render_to_buffer(&mut state, 100, 34));
    assert!(
        help_text.contains("Cycle line-number gutter mode"),
        "help overlay should list toggle_line_numbers:\n{help_text}"
    );
    assert!(
        help_text.contains("gn"),
        "help overlay should show remapped binding `gn`:\n{help_text}"
    );
    state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers::NONE,
        code: KeyCode::Esc,
    });
}

#[test]
fn highlights_multiline_comments_from_full_file_content_and_expanded_context() {
    let cfg = Config::from_toml_str("[theme]\npreset = \"dark\"\n", Path::new("d.toml")).unwrap();
    let theme = ResolvedTheme::from_preset(ThemePreset::Dark);
    let mut state = multiline_comment_work_file_state(cfg);

    // Line 2 (`   block comment new */`) starts inside the block comment opened on line 1 (outside
    // the hunk) and must still be highlighted as `SyntaxComment` thanks to full-file parsing.
    let buf = render_to_buffer(&mut state, 100, 24);
    let (cx, cy) = find_substring_cell_pos(&buf, "block comment new").expect("block comment line");
    assert_eq!(buf[(cx, cy)].fg, theme.color(ThemeToken::SyntaxComment));

    // Jump to hunk 2 (`fn work`) and press `e` to expand enclosing function (reveals `fn work()`).
    state.handle_key_stroke(KeyStroke::char(']'));
    state.handle_key_stroke(KeyStroke::char('h'));
    state.handle_key_stroke(KeyStroke::char('e'));
    let exp_buf = render_to_buffer(&mut state, 100, 24);
    let (fx, fy) = find_substring_cell_pos(&exp_buf, "fn work()").expect("expanded fn work");
    assert_eq!(exp_buf[(fx, fy)].fg, theme.color(ThemeToken::SyntaxKeyword));
}

#[test]
fn renamed_file_from_supported_to_unsupported_extension_highlights_removed_lines() {
    let before = "pub fn legacy() -> i32 {\n    42\n}\n";
    let after = "plain documentation note\n";
    let lines = vec![
        DiffLine {
            kind: DiffLineKind::Removed,
            old_line_no: Some(1),
            new_line_no: None,
            content: "pub fn legacy() -> i32 {".to_owned(),
        },
        DiffLine {
            kind: DiffLineKind::Added,
            old_line_no: None,
            new_line_no: Some(1),
            content: "plain documentation note".to_owned(),
        },
    ];
    let path = PathBuf::from("docs/notes.unknown");
    let hunk = Hunk {
        id: HunkId::compute(&path, 1, 1, 1, 1, &lines),
        header: "@@ -1,1 +1,1 @@".to_owned(),
        section_header: None,
        old_start: 1,
        old_count: 1,
        new_start: 1,
        new_count: 1,
        lines,
    };
    let file = FileDiff::new(
        path,
        Some(PathBuf::from("src/legacy.rs")),
        FileStatus::Renamed,
        vec![hunk],
    )
    .with_contents(
        Some(before.as_bytes().to_vec()),
        Some(after.as_bytes().to_vec()),
    );
    let diff = DiffSet::new("working tree", None, vec![file]);
    let cfg = Config::from_toml_str("[theme]\npreset = \"dark\"\n", Path::new("d.toml")).unwrap();
    let theme = ResolvedTheme::from_preset(ThemePreset::Dark);
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &cfg);
    let mut state = AppState::new(ReviewSessionInput::new(diff, report, cfg));

    let buf = render_to_buffer(&mut state, 100, 24);
    let (px, py) = find_substring_cell_pos(&buf, "pub fn legacy").expect("removed rust line");
    assert_eq!(buf[(px, py)].fg, theme.color(ThemeToken::SyntaxKeyword));
    assert_eq!(buf[(px, py)].bg, theme.color(ThemeToken::DiffDelBg));

    let (nx, ny) = find_substring_cell_pos(&buf, "plain documentation").expect("added plain line");
    assert_eq!(buf[(nx, ny)].fg, theme.color(ThemeToken::DiffAddFg));
    assert_eq!(buf[(nx, ny)].bg, theme.color(ThemeToken::DiffAddBg));
}
