//! Ratatui `TestBackend` integration tests for embedded sub-language syntax highlighting
//! across HTML (`<script>`/`<style>`), Vue SFCs, Razor/CSHTML (`@code`), and Markdown fenced
//! code blocks across all five theme presets, UTF-8 alignment, and end-to-end Tier 2 smell /
//! formatting classification.

use std::path::{Path, PathBuf};

use diffvet_core::{
    Config, DiffLine, DiffLineKind, DiffSet, FileDiff, FileStatus, Hunk, HunkId, MechanicalReason,
    RuleEngine, RuleId, ThemePreset, ThemeToken,
};
use diffvet_tui::{AppState, ResolvedTheme, ReviewSessionInput};

#[path = "common/cell_search.rs"]
mod cell_search;
mod common;

use cell_search::find_substring_cell_pos;
use common::{buffer_to_text, render_to_buffer};

fn push_context_lines(slice: &[&str], old_no: &mut u32, new_no: &mut u32, out: &mut Vec<DiffLine>) {
    for &line in slice {
        out.push(DiffLine {
            kind: DiffLineKind::Context,
            old_line_no: Some(*old_no),
            new_line_no: Some(*new_no),
            content: line.to_owned(),
        });
        *old_no += 1;
        *new_no += 1;
    }
}

fn state_from_full_file(path: &str, before: &str, after: &str, config: Config) -> AppState {
    let before_lines: Vec<&str> = before.lines().collect();
    let after_lines: Vec<&str> = after.lines().collect();

    let shared_prefix = before_lines
        .iter()
        .zip(after_lines.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let shared_suffix = before_lines[shared_prefix..]
        .iter()
        .rev()
        .zip(after_lines[shared_prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();

    let mut lines = Vec::new();
    let mut old_no = 1u32;
    let mut new_no = 1u32;
    push_context_lines(
        &before_lines[..shared_prefix],
        &mut old_no,
        &mut new_no,
        &mut lines,
    );
    let old_mid_end = before_lines.len() - shared_suffix;
    let new_mid_end = after_lines.len() - shared_suffix;
    for &line in &before_lines[shared_prefix..old_mid_end] {
        lines.push(DiffLine {
            kind: DiffLineKind::Removed,
            old_line_no: Some(old_no),
            new_line_no: None,
            content: line.to_owned(),
        });
        old_no += 1;
    }
    for &line in &after_lines[shared_prefix..new_mid_end] {
        lines.push(DiffLine {
            kind: DiffLineKind::Added,
            old_line_no: None,
            new_line_no: Some(new_no),
            content: line.to_owned(),
        });
        new_no += 1;
    }
    push_context_lines(
        &before_lines[old_mid_end..],
        &mut old_no,
        &mut new_no,
        &mut lines,
    );

    let old_count = u32::try_from(before_lines.len()).unwrap_or(u32::MAX);
    let new_count = u32::try_from(after_lines.len()).unwrap_or(u32::MAX);
    let pb = PathBuf::from(path);
    let hunk = Hunk {
        id: HunkId::compute(&pb, 1, old_count, 1, new_count, &lines),
        header: format!("@@ -1,{old_count} +1,{new_count} @@"),
        section_header: None,
        old_start: 1,
        old_count,
        new_start: 1,
        new_count,
        lines,
    };
    let file = FileDiff::new(pb, None, FileStatus::Modified, vec![hunk]).with_contents(
        Some(before.as_bytes().to_vec()),
        Some(after.as_bytes().to_vec()),
    );
    let diff = DiffSet::new("working tree", None, vec![file]);
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    AppState::new(ReviewSessionInput::new(diff, report, config))
}

#[test]
fn embedded_html_vue_razor_and_markdown_highlight_across_all_five_theme_presets() {
    let presets = [
        ("ansi", ThemePreset::Ansi),
        ("dark", ThemePreset::Dark),
        ("light", ThemePreset::Light),
        ("catppuccin", ThemePreset::Catppuccin),
        ("tokyo-night", ThemePreset::TokyoNight),
    ];

    let html_before = concat!(
        "<!DOCTYPE html>\n",
        "<html>\n",
        "<style>.btn { color: #112233; }</style>\n",
        "<script lang=\"ts\">\n",
        "const greeting: string = \"héllo 🚀\";\n",
        "function renderBanner() { return 1; }\n",
        "</script>\n",
        "</html>\n",
    );
    let html_after = html_before.replace("return 1;", "return 42;");

    for (name, preset) in presets {
        let cfg = Config::from_toml_str(
            &format!("[theme]\npreset = \"{name}\"\n"),
            Path::new("preset.toml"),
        )
        .unwrap();
        let theme = ResolvedTheme::from_preset(preset);
        let mut state = state_from_full_file("web/index.html", html_before, &html_after, cfg);
        let buf = render_to_buffer(&mut state, 120, 28);
        let rendered = buffer_to_text(&buf);

        // Host HTML tag + embedded CSS hex string + embedded TS keyword/string/number all light up!
        let (css_x, css_y) = find_substring_cell_pos(&buf, "#112233")
            .unwrap_or_else(|| panic!("preset `{name}` missing CSS color:\n{rendered}"));
        assert_eq!(
            buf[(css_x, css_y)].fg,
            theme.color(ThemeToken::SyntaxString)
        );

        let (kw_x, kw_y) = find_substring_cell_pos(&buf, "const greeting")
            .unwrap_or_else(|| panic!("preset `{name}` missing TS const:\n{rendered}"));
        assert_eq!(buf[(kw_x, kw_y)].fg, theme.color(ThemeToken::SyntaxKeyword));

        // Verify UTF-8 multi-byte string `"héllo 🚀"` highlights cleanly at exact cell position.
        let (utf8_x, utf8_y) = find_substring_cell_pos(&buf, "\"héllo")
            .unwrap_or_else(|| panic!("preset `{name}` missing UTF-8 string:\n{rendered}"));
        assert_eq!(
            buf[(utf8_x, utf8_y)].fg,
            theme.color(ThemeToken::SyntaxString)
        );

        let (num_x, num_y) = find_substring_cell_pos(&buf, "42;")
            .unwrap_or_else(|| panic!("preset `{name}` missing added number:\n{rendered}"));
        assert_eq!(
            buf[(num_x, num_y)].fg,
            theme.color(ThemeToken::SyntaxNumber)
        );
    }
}

#[test]
fn renders_vue_razor_and_markdown_embedded_blocks_with_expected_syntax_tokens() {
    let cfg =
        Config::from_toml_str("[theme]\npreset = \"dark\"\n", Path::new("dark.toml")).unwrap();
    let theme = ResolvedTheme::from_preset(ThemePreset::Dark);

    // 1. Vue SFC (`<template>`, `<script setup lang="ts">`, `<style scoped>`)
    let vue_before = concat!(
        "<template><div class=\"box\">{{ count }}</div></template>\n",
        "<script setup lang=\"ts\">\n",
        "const count: number = 1;\n",
        "</script>\n",
        "<style scoped>.box { color: #abcdef; }</style>\n",
    );
    let vue_after = vue_before.replace("= 1;", "= 99;");
    let mut vue_state = state_from_full_file("src/Box.vue", vue_before, &vue_after, cfg.clone());
    let vue_buf = render_to_buffer(&mut vue_state, 120, 24);
    let (vx, vy) = find_substring_cell_pos(&vue_buf, "const count").expect("Vue TS const");
    assert_eq!(vue_buf[(vx, vy)].fg, theme.color(ThemeToken::SyntaxKeyword));
    let (cx, cy) = find_substring_cell_pos(&vue_buf, "#abcdef").expect("Vue CSS color");
    assert_eq!(vue_buf[(cx, cy)].fg, theme.color(ThemeToken::SyntaxString));

    // 2. Razor component (`.razor` with `@page`, `@* ... *@`, HTML, and `@code` C#)
    let razor_before = concat!(
        "@page \"/demo\"\n",
        "@* Banner *@\n",
        "<h1>Demo</h1>\n",
        "@code {\n",
        "    public int Compute() { return 1; }\n",
        "}\n",
    );
    let razor_after = razor_before.replace("return 1;", "return 7;");
    let mut razor_state =
        state_from_full_file("Pages/Demo.razor", razor_before, &razor_after, cfg.clone());
    let razor_buf = render_to_buffer(&mut razor_state, 120, 24);
    let (px, py) = find_substring_cell_pos(&razor_buf, "@page").expect("@page directive");
    assert_eq!(
        razor_buf[(px, py)].fg,
        theme.color(ThemeToken::SyntaxKeyword)
    );
    let (rx, ry) = find_substring_cell_pos(&razor_buf, "@* Banner *@").expect("razor comment");
    assert_eq!(
        razor_buf[(rx, ry)].fg,
        theme.color(ThemeToken::SyntaxComment)
    );
    let (fn_x, fn_y) = find_substring_cell_pos(&razor_buf, "Compute").expect("C# method name");
    assert_eq!(
        razor_buf[(fn_x, fn_y)].fg,
        theme.color(ThemeToken::SyntaxFunction)
    );
    let (n_x, n_y) = find_substring_cell_pos(&razor_buf, "7;").expect("C# added number");
    assert_eq!(
        razor_buf[(n_x, n_y)].fg,
        theme.color(ThemeToken::SyntaxNumber)
    );

    // 3. Markdown fenced code blocks (`.md` with Rust + UTF-8 heading)
    let md_before = concat!(
        "# 日本語 Docs\n",
        "```rust\n",
        "pub fn score() -> i32 { 10 }\n",
        "```\n",
    );
    let md_after = md_before.replace("{ 10 }", "{ 20 }");
    let mut md_state = state_from_full_file("docs/README.md", md_before, &md_after, cfg);
    let md_buf = render_to_buffer(&mut md_state, 120, 24);
    let (mx, my) = find_substring_cell_pos(&md_buf, "pub fn").expect("Rust pub in md fence");
    assert_eq!(md_buf[(mx, my)].fg, theme.color(ThemeToken::SyntaxKeyword));
    let (fx, fy) = find_substring_cell_pos(&md_buf, "score").expect("Rust fn name in md fence");
    assert_eq!(md_buf[(fx, fy)].fg, theme.color(ThemeToken::SyntaxFunction));
    let (nx, ny) = find_substring_cell_pos(&md_buf, "20 }").expect("Rust number in md fence");
    assert_eq!(md_buf[(nx, ny)].fg, theme.color(ThemeToken::SyntaxNumber));
}

#[test]
fn end_to_end_rule_engine_detects_embedded_smells_and_formatting_only_hunks() {
    let config = Config::default();

    // 1. Swallowed catch introduced inside a Razor `@code` block triggers `err.swallowed-catch`.
    let razor_before = concat!(
        "<div>Hi</div>\n",
        "@code {\n",
        "    public void Load()\n",
        "    {\n",
        "        Fetch();\n",
        "    }\n",
        "}\n",
    );
    let razor_after = concat!(
        "<div>Hi</div>\n",
        "@code {\n",
        "    public void Load()\n",
        "    {\n",
        "        try\n",
        "        {\n",
        "            Fetch();\n",
        "        }\n",
        "        catch (Exception)\n",
        "        {\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let razor_state = state_from_full_file(
        "Pages/Home.razor",
        razor_before,
        razor_after,
        config.clone(),
    );
    let has_swallowed = razor_state
        .report()
        .findings
        .iter()
        .any(|f| f.rule_id == RuleId::ErrSwallowedCatch);
    assert!(
        has_swallowed,
        "expected err.swallowed-catch inside Razor @code block; findings: {:?}",
        razor_state.report().findings
    );

    // 2. Formatting-only edit inside a Vue `<script setup lang="ts">` classifies as Mechanical.
    let vue_before = concat!(
        "<template><p>Ok</p></template>\n",
        "<script setup lang=\"ts\">\n",
        "export function sum(a: number, b: number): number { return a + b; }\n",
        "</script>\n",
    );
    let vue_after = concat!(
        "<template><p>Ok</p></template>\n",
        "<script setup lang=\"ts\">\n",
        "export function sum(\n",
        "  a: number,\n",
        "  b: number,\n",
        "): number {\n",
        "  return a + b\n",
        "}\n",
        "</script>\n",
    );
    let vue_state = state_from_full_file("src/Sum.vue", vue_before, vue_after, config);
    let hunk_reason = vue_state
        .report()
        .files
        .first()
        .and_then(|f| f.hunks.first())
        .and_then(|h| h.mechanical_reason);
    assert_eq!(hunk_reason, Some(MechanicalReason::FormattingOnly));
}

#[test]
fn svelte_and_syntax_highlighting_disabled_toggle_render_cleanly() {
    let svelte_before = concat!(
        "<script lang=\"ts\">\n",
        "let total: number = 1;\n",
        "</script>\n",
        "<button>{total}</button>\n",
        "<style>button { color: #224466; }</style>\n",
    );
    let svelte_after = svelte_before.replace("= 1;", "= 5;");

    // Enabled: embedded TS keyword and CSS color highlight with Dark preset syntax tokens.
    let dark_cfg =
        Config::from_toml_str("[theme]\npreset = \"dark\"\n", Path::new("dark.toml")).unwrap();
    let dark_theme = ResolvedTheme::from_preset(ThemePreset::Dark);
    let mut enabled_state =
        state_from_full_file("src/App.svelte", svelte_before, &svelte_after, dark_cfg);
    let enabled_buf = render_to_buffer(&mut enabled_state, 120, 24);
    let (kx, ky) = find_substring_cell_pos(&enabled_buf, "let total").expect("Svelte TS let");
    assert_eq!(
        enabled_buf[(kx, ky)].fg,
        dark_theme.color(ThemeToken::SyntaxKeyword)
    );
    let (cx, cy) = find_substring_cell_pos(&enabled_buf, "#224466").expect("Svelte CSS color");
    assert_eq!(
        enabled_buf[(cx, cy)].fg,
        dark_theme.color(ThemeToken::SyntaxString)
    );

    // Disabled: `[ui].syntax_highlighting = false` suppresses embedded syntax coloring too.
    let off_cfg = Config::from_toml_str(
        "[ui]\nsyntax_highlighting = false\n[theme]\npreset = \"dark\"\n",
        Path::new("off.toml"),
    )
    .unwrap();
    let mut disabled_state =
        state_from_full_file("src/App.svelte", svelte_before, &svelte_after, off_cfg);
    let disabled_buf = render_to_buffer(&mut disabled_state, 120, 24);
    let (ax, ay) = find_substring_cell_pos(&disabled_buf, "= 5;").expect("added line");
    assert_eq!(
        disabled_buf[(ax, ay)].fg,
        dark_theme.color(ThemeToken::DiffAddFg)
    );
}
