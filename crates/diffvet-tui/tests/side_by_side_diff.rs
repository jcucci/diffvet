//! Integration and Ratatui `TestBackend` tests for toggleable side-by-side split diff display (#57).
//!
//! Covers:
//! - `[ui].diff_layout` (`unified`, `side-by-side`, `auto`) and `[ui].side_by_side_min_width`
//! - Live `S` (`[keybindings].toggle_diff_layout`) toggle, custom remapping, dynamic `?` help,
//!   and footer hints
//! - Paired context and similarity-aligned `-`/`+` line runs across left/right columns with all
//!   four line-number gutter modes (`absolute`, `relative`, `hybrid`, `off`)
//! - Auto-collapsing purely added files, purely removed files, pure-add/delete hunks inside mixed
//!   files, and pure-wrapper collapsed re-indented hunks to a single full-width column
//! - Graceful unified fallback on narrow terminals and dynamic promotion when hiding the sidebar
//! - Full review-flow parity in side-by-side mode: Tree-sitter syntax highlighting, intra-line
//!   token emphasis alignment, `/` search overlays & `n`/`N` navigation, `h`/`l`/`0`/`$`
//!   horizontal scrolling, inline smell triage (`f`/`d`), hunk approval/folding (`a`/`Enter`),
//!   comment anchoring (`c`), context expansion (`e`), wrapped-block re-indent expand/collapse
//!   (`e`/`R`), and Vim navigation (`j`/`k`/`]h`/`[h`/`gg`/`G`).

mod common;

use std::path::Path;

use diffvet_core::{
    CommentAnchor, Config, DiffLayout, DiffSet, KeyAction, KeyCode, KeyModifiers, KeyStroke,
    LineNumberMode, RuleEngine, ThemePreset, ThemeToken, parse_unified_diff,
};
use diffvet_tui::{
    ActiveOverlay, AppState, DiffRow, HunkReviewState, ResolvedTheme, ReviewSessionInput,
    SearchMatchSide, SmellTriageState, SplitLayoutMetrics,
};
use ratatui::buffer::Buffer;
use ratatui::style::Color;

use common::{buffer_to_text, render_to_buffer};

fn key(ch: char) -> KeyStroke {
    KeyStroke::char(ch)
}

fn special(code: KeyCode) -> KeyStroke {
    KeyStroke {
        modifiers: KeyModifiers::NONE,
        code,
    }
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

#[cfg(test)]
fn parse_diff_set(patch: &str) -> DiffSet {
    let files = parse_unified_diff(patch.as_bytes()).expect("parse test patch");
    DiffSet::new("working tree", None, files)
}

fn build_state(patch: &str, config: Config) -> AppState {
    build_state_from_diff(parse_diff_set(patch), config)
}

fn build_state_from_diff(diff: DiffSet, config: Config) -> AppState {
    let engine = RuleEngine::with_all_defaults();
    let report = engine.analyze_report(&diff, &config);
    AppState::new(ReviewSessionInput::new(diff, report, config))
}

#[cfg(test)]
fn config_with_toml(toml_str: &str) -> Config {
    Config::from_toml_str(toml_str, Path::new(".diffvet.toml")).expect("parse test config")
}

fn modified_rust_patch() -> &'static str {
    concat!(
        "diff --git a/src/calc.rs b/src/calc.rs\n",
        "index 1111111..2222222 100644\n",
        "--- a/src/calc.rs\n",
        "+++ b/src/calc.rs\n",
        "@@ -1,4 +1,5 @@\n",
        " pub fn compute(x: i32) -> i32 {\n",
        "-    let old_value = x + 1;\n",
        "-    old_value * 2\n",
        "+    // adjust scale\n",
        "+    let new_value = x + 1;\n",
        "+    new_value * 3\n",
        " }\n",
    )
}

fn cell_bg_for_substring(buf: &Buffer, row_y: u16, needle: &str) -> Option<Color> {
    let area = buf.area;
    if row_y >= area.height {
        return None;
    }
    let mut line = String::new();
    let mut col_of_byte = Vec::new();
    for x in 0..area.width {
        let sym = buf[(x, row_y)].symbol();
        for _ in sym.as_bytes() {
            col_of_byte.push(x);
        }
        line.push_str(sym);
    }
    let start_byte = line.find(needle)?;
    let x = *col_of_byte.get(start_byte)?;
    Some(buf[(x, row_y)].bg)
}

fn find_row_y_containing(buf: &Buffer, needle: &str) -> Option<u16> {
    let text = buffer_to_text(buf);
    text.lines()
        .enumerate()
        .find(|(_, line)| line.contains(needle))
        .map(|(idx, _)| u16::try_from(idx).unwrap_or(0))
}

#[test]
fn live_toggle_switches_between_unified_and_side_by_side_preserving_cursor() {
    let mut state = build_state(modified_rust_patch(), Config::default());
    assert_eq!(state.diff_layout(), DiffLayout::Unified);
    assert!(!state.is_side_by_side_effective());

    // Move cursor onto `+    let new_value = x + 1;` in unified mode.
    let target_unified_row = state
        .diff_view()
        .rows
        .iter()
        .position(|r| matches!(r, DiffRow::DiffLine { content, .. } if content.contains("new_value = x + 1")))
        .expect("find new_value row in unified view");
    state.diff_view_mut().jump_to_row(target_unified_row);

    let unified_buf = render_to_buffer(&mut state, 140, 24);
    let unified_text = buffer_to_text(&unified_buf);
    assert!(!unified_text.contains("[SPLIT]"));

    // Press `S` to toggle live into side-by-side split diff mode.
    state.handle_key_stroke(key('S'));
    assert_eq!(state.diff_layout(), DiffLayout::SideBySide);
    assert!(state.is_side_by_side_effective());
    assert_eq!(state.status_message(), Some("Diff layout: side-by-side"));

    // Cursor stays anchored to the paired row containing `new_value = x + 1` paired with `old_value = x + 1`.
    let cursor_row = &state.diff_view().rows[state.diff_view().cursor];
    assert!(
        matches!(
            cursor_row,
            DiffRow::SplitLine {
                left: Some(l),
                right: Some(r),
                ..
            } if l.content.contains("old_value = x + 1") && r.content.contains("new_value = x + 1")
        ),
        "unexpected cursor row after toggle: {cursor_row:?}"
    );

    let split_buf = render_to_buffer(&mut state, 140, 24);
    let split_text = buffer_to_text(&split_buf);
    assert!(split_text.contains("[SPLIT]"));

    // Both `old_value = x + 1` and `new_value = x + 1` render on the exact same screen row.
    let paired_line = split_text
        .lines()
        .find(|line| line.contains("old_value = x + 1"))
        .expect("old_value rendered");
    assert!(
        paired_line.contains("new_value = x + 1"),
        "expected paired left/right lines on same row, got: {paired_line:?}"
    );

    // Press `S` again to return cleanly to unified layout, still preserving cursor on `new_value = x + 1`.
    state.handle_key_stroke(key('S'));
    assert_eq!(state.diff_layout(), DiffLayout::Unified);
    assert!(!state.is_side_by_side_effective());
    assert_eq!(state.status_message(), Some("Diff layout: unified"));
    assert!(matches!(
        &state.diff_view().rows[state.diff_view().cursor],
        DiffRow::DiffLine { content, .. } if content.contains("new_value = x + 1")
    ));
}

#[test]
fn auto_layout_switches_at_configured_width_and_narrow_pane_falls_back_gracefully() {
    let cfg = config_with_toml("[ui]\ndiff_layout = \"auto\"\nside_by_side_min_width = 110\n");
    let mut state = build_state(modified_rust_patch(), cfg);
    assert_eq!(state.diff_layout(), DiffLayout::Auto);

    // Below threshold (100 cols) -> unified.
    let narrow_buf = render_to_buffer(&mut state, 100, 24);
    assert!(!state.is_side_by_side_effective());
    assert!(!buffer_to_text(&narrow_buf).contains("[SPLIT]"));

    // At/above threshold (120 cols) -> side-by-side.
    let wide_buf = render_to_buffer(&mut state, 120, 24);
    assert!(state.is_side_by_side_effective());
    assert!(buffer_to_text(&wide_buf).contains("[SPLIT]"));
    assert!(
        state
            .diff_view()
            .rows
            .iter()
            .any(|r| matches!(r, DiffRow::SplitLine { .. }))
    );

    // Resizing back below threshold (95 cols) -> automatically switches back to unified.
    let shrunk_buf = render_to_buffer(&mut state, 95, 24);
    assert!(!state.is_side_by_side_effective());
    assert!(!buffer_to_text(&shrunk_buf).contains("[SPLIT]"));

    // Explicit `side-by-side` on an 80-col terminal with sidebar visible (diff pane inner = 53 < 60)
    // falls back to unified cleanly without truncation glitches or panics.
    let explicit_cfg = config_with_toml("[ui]\ndiff_layout = \"side-by-side\"\n");
    let mut explicit = build_state(modified_rust_patch(), explicit_cfg);
    let fallback_buf = render_to_buffer(&mut explicit, 80, 24);
    assert!(!explicit.is_side_by_side_effective());
    assert!(!buffer_to_text(&fallback_buf).contains("[SPLIT]"));

    // Hiding the sidebar (`s`) expands the diff pane to 78 inner cols (>= 60), activating split mode!
    explicit.handle_key_stroke(key('s'));
    let expanded_buf = render_to_buffer(&mut explicit, 80, 24);
    assert!(explicit.is_side_by_side_effective());
    assert!(buffer_to_text(&expanded_buf).contains("[SPLIT]"));

    // Ultra-narrow terminal (28x10) never panics even in side-by-side mode.
    let tiny_buf = render_to_buffer(&mut explicit, 28, 10);
    assert!(!explicit.is_side_by_side_effective());
    assert_eq!(tiny_buf.area.width, 28);
}

#[test]
fn pure_add_and_pure_delete_files_and_hunks_auto_collapse_to_single_column() {
    let patch = concat!(
        "diff --git a/src/new_file.rs b/src/new_file.rs\n",
        "new file mode 100644\n",
        "index 0000000..1111111\n",
        "--- /dev/null\n",
        "+++ b/src/new_file.rs\n",
        "@@ -0,0 +1,3 @@\n",
        "+pub fn fresh() -> i32 {\n",
        "+    42\n",
        "+}\n",
        "diff --git a/src/deleted_file.rs b/src/deleted_file.rs\n",
        "deleted file mode 100644\n",
        "index 1111111..0000000\n",
        "--- a/src/deleted_file.rs\n",
        "+++ /dev/null\n",
        "@@ -1,3 +0,0 @@\n",
        "-pub fn obsolete() -> i32 {\n",
        "-    0\n",
        "-}\n",
        "diff --git a/src/mixed.rs b/src/mixed.rs\n",
        "index 1111111..2222222 100644\n",
        "--- a/src/mixed.rs\n",
        "+++ b/src/mixed.rs\n",
        "@@ -1,2 +1,4 @@\n",
        " fn first() {\n",
        "+    let added_only = 1;\n",
        "+    let added_two = 2;\n",
        " }\n",
        "@@ -20,3 +22,3 @@\n",
        " fn second() {\n",
        "-    let before = 10;\n",
        "+    let after = 20;\n",
        " }\n",
    );

    let cfg = config_with_toml("[ui]\ndiff_layout = \"side-by-side\"\n");
    let mut state = build_state(patch, cfg);
    let _ = render_to_buffer(&mut state, 140, 30);

    // Check every file in the report:
    for (idx, file) in state.report().files.clone().iter().enumerate() {
        state.select_file_by_analysis_index(idx);
        let buf = render_to_buffer(&mut state, 140, 30);
        let text = buffer_to_text(&buf);
        let name = file.path.to_string_lossy();

        if name.contains("new_file.rs") || name.contains("deleted_file.rs") {
            assert!(
                !state.diff_view().has_split_rows(),
                "pure add/delete file `{name}` should auto-collapse to single column"
            );
            assert!(
                state
                    .diff_view()
                    .rows
                    .iter()
                    .all(|r| !matches!(r, DiffRow::SplitLine { .. })),
                "pure add/delete file `{name}` must not emit SplitLine rows"
            );
        } else if name.contains("mixed.rs") {
            // Hunk 0 is purely added -> auto-collapsed (single column).
            // Hunk 1 has both `-` and `+` -> split into 2 columns!
            assert!(!state.diff_view().is_hunk_split(0));
            assert!(state.diff_view().is_hunk_split(1));

            let mixed_line = text
                .lines()
                .find(|l| l.contains("let before = 10;"))
                .expect("hunk 1 left rendered");
            assert!(
                mixed_line.contains("let after = 20;"),
                "hunk 1 should render side-by-side: {mixed_line:?}"
            );
        }
    }
}

#[test]
fn all_four_line_number_modes_render_cleanly_in_side_by_side_layout() {
    let cfg =
        config_with_toml("[ui]\ndiff_layout = \"side-by-side\"\nline_numbers = \"absolute\"\n");
    let mut state = build_state(modified_rust_patch(), cfg);

    // Move cursor to the paired row (`old_value` / `new_value`, old line 2, new line 3).
    let paired_idx = state
        .diff_view()
        .rows
        .iter()
        .position(|r| matches!(
            r,
            DiffRow::SplitLine {
                left: Some(l),
                right: Some(r),
                ..
            } if l.content.contains("old_value = x + 1") && r.content.contains("new_value = x + 1")
        ))
        .expect("paired row");
    state.diff_view_mut().jump_to_row(paired_idx);

    // 1. Absolute: shows old line `2` on left and new line `3` on right.
    let abs_text = buffer_to_text(&render_to_buffer(&mut state, 140, 24));
    let abs_line = abs_text
        .lines()
        .find(|l| l.contains("old_value = x + 1"))
        .expect("abs paired line");
    assert!(
        abs_line.contains("2│-"),
        "left absolute gutter: {abs_line:?}"
    );
    assert!(
        abs_line.contains("3│+"),
        "right absolute gutter: {abs_line:?}"
    );

    // 2. Relative (`#`): cursor row shows `0│-` and `0│+`.
    state.handle_key_stroke(key('#'));
    assert_eq!(state.line_number_mode(), LineNumberMode::Relative);
    let rel_text = buffer_to_text(&render_to_buffer(&mut state, 140, 24));
    let rel_line = rel_text
        .lines()
        .find(|l| l.contains("old_value = x + 1"))
        .expect("rel paired line");
    assert!(
        rel_line.contains("0│-"),
        "left relative gutter: {rel_line:?}"
    );
    assert!(
        rel_line.contains("0│+"),
        "right relative gutter: {rel_line:?}"
    );

    // 3. Off (`#`): hides both gutters cleanly (`-` and `+` directly adjacent to cursor/center divider).
    state.handle_key_stroke(key('#'));
    assert_eq!(state.line_number_mode(), LineNumberMode::Off);
    let off_text = buffer_to_text(&render_to_buffer(&mut state, 140, 24));
    let off_line = off_text
        .lines()
        .find(|l| l.contains("old_value = x + 1"))
        .expect("off paired line");
    assert!(off_line.contains("▸-"), "left off gutter: {off_line:?}");
    assert!(off_line.contains("│+"), "right off gutter: {off_line:?}");

    // 4. Hybrid (`#`): cursor row shows absolute `2│-` and `3│+`, while adjacent row shows relative `1│`.
    state.handle_key_stroke(key('#'));
    assert_eq!(state.line_number_mode(), LineNumberMode::Hybrid);
    let hyb_text = buffer_to_text(&render_to_buffer(&mut state, 140, 24));
    let hyb_cursor = hyb_text
        .lines()
        .find(|l| l.contains("old_value = x + 1"))
        .expect("hybrid cursor line");
    assert!(
        hyb_cursor.contains("2│-"),
        "hybrid cursor left: {hyb_cursor:?}"
    );
    assert!(
        hyb_cursor.contains("3│+"),
        "hybrid cursor right: {hyb_cursor:?}"
    );
    let neighbor_line = hyb_text
        .lines()
        .find(|l| l.contains("old_value * 2"))
        .expect("hybrid neighbor line");
    assert!(
        neighbor_line.contains("1│-"),
        "hybrid neighbor left rel: {neighbor_line:?}"
    );
    assert!(
        neighbor_line.contains("1│+"),
        "hybrid neighbor right rel: {neighbor_line:?}"
    );

    // Verify public `SplitLayoutMetrics::for_file` helper matches.
    let m = SplitLayoutMetrics::for_file(100, LineNumberMode::Hybrid, 120, 125, 50)
        .expect("valid split metrics");
    assert_eq!(
        1 + m.left_gutter_width
            + 1
            + m.left_content_width
            + 1
            + m.right_gutter_width
            + 1
            + m.right_content_width,
        100
    );
}

#[test]
fn syntax_intraline_search_and_horizontal_scroll_work_in_side_by_side_mode() {
    let long_patch = concat!(
        "diff --git a/src/service.rs b/src/service.rs\n",
        "index 1111111..2222222 100644\n",
        "--- a/src/service.rs\n",
        "+++ b/src/service.rs\n",
        "@@ -1,3 +1,3 @@\n",
        " pub fn process_items() {\n",
        "-    let legacy_token = format!(\"very_long_shared_prefix_for_horizontal_scroll_test_OLD_MARKER\");\n",
        "+    let modern_token = format!(\"very_long_shared_prefix_for_horizontal_scroll_test_NEW_MARKER\");\n",
        " }\n",
    );

    let cfg =
        config_with_toml("[ui]\ndiff_layout = \"side-by-side\"\n[theme]\npreset = \"dark\"\n");
    let mut state = build_state(long_patch, cfg);
    let theme = ResolvedTheme::from_preset(ThemePreset::Dark);

    // Move cursor to context row 1 so the paired row isn't cursor-bolded when checking styles.
    let buf = render_to_buffer(&mut state, 140, 24);
    let paired_y = find_row_y_containing(&buf, "legacy_token").expect("paired line rendered");

    // 1. Tree-sitter syntax highlighting + intra-line emphasis on left (`legacy_token`) and right (`modern_token`).
    assert_eq!(
        cell_bg_for_substring(&buf, paired_y, "legacy_token"),
        Some(theme.color(ThemeToken::DiffDelEmphasisBg))
    );
    assert_eq!(
        cell_bg_for_substring(&buf, paired_y, "modern_token"),
        Some(theme.color(ThemeToken::DiffAddEmphasisBg))
    );

    // 2. `/` search finds left-only, right-only, and symmetric context matches accurately, and auto-scrolls horizontally!
    state.handle_key_stroke(key('/'));
    for ch in "NEW_MARKER".chars() {
        state.handle_key_stroke(key(ch));
    }
    state.handle_key_stroke(special(KeyCode::Enter));
    assert!(state.search().is_active());
    assert_eq!(state.search().matches().len(), 1);
    assert_eq!(state.search().matches()[0].side, SearchMatchSide::Right);
    assert!(
        state.diff_view().horizontal_scroll > 0,
        "searching right-side offscreen token should auto-scroll horizontally"
    );

    let search_buf = render_to_buffer(&mut state, 140, 24);
    let search_y =
        find_row_y_containing(&search_buf, "NEW_MARKER").expect("NEW_MARKER scrolled into view");
    assert_eq!(
        cell_bg_for_substring(&search_buf, search_y, "NEW_MARKER"),
        Some(theme.color(ThemeToken::Accent))
    );

    // Search a token present on both left (`legacy_token`) and right (`modern_token`) -> 2 matches (`Left` then `Right`).
    state.handle_key_stroke(key('/'));
    for ch in "token".chars() {
        state.handle_key_stroke(key(ch));
    }
    state.handle_key_stroke(special(KeyCode::Enter));
    assert_eq!(state.search().matches().len(), 2);
    assert_eq!(state.search().matches()[0].side, SearchMatchSide::Left);
    assert_eq!(state.search().matches()[1].side, SearchMatchSide::Right);
    // `n` advances from left match to right match on the same paired row.
    state.handle_key_stroke(key('n'));
    assert_eq!(state.search().active_match_index(), Some(1));

    // Clear search (`Esc`), reset horizontal scroll (`0`), then scroll right (`l`) and end (`$`).
    state.handle_key_stroke(special(KeyCode::Esc));
    assert!(!state.search().has_highlights());
    state.handle_key_stroke(key('0'));
    assert_eq!(state.diff_view().horizontal_scroll, 0);
    state.handle_key_stroke(key('l'));
    assert!(state.diff_view().horizontal_scroll > 0);
    state.handle_key_stroke(key('$'));
    assert_eq!(
        state.diff_view().horizontal_scroll,
        state.diff_view().max_horizontal_scroll()
    );
}

fn review_flow_task_diff() -> DiffSet {
    let before = concat!(
        "fn helper_a() {}\n",
        "\n",
        "pub fn run_task() {\n",
        "    let delay = 1;\n",
        "    process(delay);\n",
        "}\n",
        "\n",
        "fn helper_b() {}\n",
    );
    let after = concat!(
        "fn helper_a() {}\n",
        "\n",
        "pub fn run_task() {\n",
        "    std::thread::sleep(std::time::Duration::from_secs(1));\n",
        "    process(2);\n",
        "}\n",
        "\n",
        "fn helper_b() {}\n",
    );
    let patch = concat!(
        "diff --git a/src/task.rs b/src/task.rs\n",
        "index 1111111..2222222 100644\n",
        "--- a/src/task.rs\n",
        "+++ b/src/task.rs\n",
        "@@ -3,4 +3,4 @@ pub fn run_task() {\n",
        " pub fn run_task() {\n",
        "-    let delay = 1;\n",
        "-    process(delay);\n",
        "+    std::thread::sleep(std::time::Duration::from_secs(1));\n",
        "+    process(2);\n",
        " }\n",
    );

    let mut diff = parse_diff_set(patch);
    diff.files[0].set_contents(
        Some(before.as_bytes().to_vec()),
        Some(after.as_bytes().to_vec()),
    );
    diff
}

#[test]
fn review_flow_smell_triage_comments_approval_folding_and_context_expansion_work_in_split_mode() {
    let diff = review_flow_task_diff();
    let cfg =
        config_with_toml("[ui]\ndiff_layout = \"side-by-side\"\neditor_mode = \"standard\"\n");
    let mut state = build_state_from_diff(diff, cfg);
    let _ = render_to_buffer(&mut state, 140, 28);
    assert!(state.is_side_by_side_effective());
    assert!(state.diff_view().is_hunk_split(0));

    // 1. Inline smell finding (`code.stub-or-sleep`) appears beneath the paired row and triages via `f` / `d`.
    let finding_row = state
        .diff_view()
        .rows
        .iter()
        .position(|r| matches!(r, DiffRow::InlineFinding { .. }))
        .expect("expected inline smell finding");
    // Move onto the paired SplitLine immediately above the finding and press `f` to keep it.
    state.diff_view_mut().jump_to_row(finding_row - 1);
    assert!(matches!(
        state.diff_view().rows[state.diff_view().cursor],
        DiffRow::SplitLine { .. }
    ));
    state.handle_key_stroke(key('f'));
    assert_eq!(state.smell_state(0), SmellTriageState::Kept);
    state.handle_key_stroke(key('d'));
    assert_eq!(state.smell_state(0), SmellTriageState::Dismissed);

    // 2. Comment anchoring (`c`) on a paired SplitLine anchors cleanly to the new-file line number.
    state.handle_key_stroke(key('c'));
    assert_eq!(state.overlay(), ActiveOverlay::Comment);
    for ch in "Avoid sleep".chars() {
        state.handle_key_stroke(key(ch));
    }
    state.handle_key_stroke(ctrl('s'));
    assert_eq!(state.overlay(), ActiveOverlay::None);
    assert_eq!(state.comments().len(), 1);
    assert!(matches!(
        &state.comments()[0].comment.anchor,
        CommentAnchor::LineRange {
            line_start: 4,
            line_end: 4,
            ..
        }
    ));

    // 3. On-demand context expansion (`e`) expands surrounding lines and renders symmetrically in split columns.
    state.handle_key_stroke(key('e'));
    assert!(
        state
            .diff_view()
            .rows
            .iter()
            .any(|r| matches!(r, DiffRow::ExpandedContext { .. }))
    );
    let expanded_text = buffer_to_text(&render_to_buffer(&mut state, 140, 28));
    let ctx_line = expanded_text
        .lines()
        .find(|l| l.contains("fn helper_a()"))
        .expect("expanded context rendered");
    assert!(
        ctx_line.matches("fn helper_a()").count() == 2,
        "expanded context in split hunk should render symmetrically on both columns: {ctx_line:?}"
    );

    // 4. Hunk folding (`Enter` on header) and approval (`a`).
    state.handle_key_stroke(key('g'));
    state.handle_key_stroke(key('g'));
    assert!(matches!(
        state.diff_view().rows[state.diff_view().cursor],
        DiffRow::HunkHeader { .. }
    ));
    state.handle_key_stroke(special(KeyCode::Enter));
    let hunk_id = state.report().files[0].hunks[0].hunk_id.clone();
    assert!(state.is_hunk_collapsed(&hunk_id));
    state.handle_key_stroke(special(KeyCode::Enter));
    assert!(!state.is_hunk_collapsed(&hunk_id));

    state.handle_key_stroke(key('a'));
    assert_eq!(state.hunk_state(&hunk_id), HunkReviewState::Approved);
    assert!(state.is_hunk_collapsed(&hunk_id));
}

#[test]
fn wrapped_block_reindented_collapse_and_raw_escape_hatch_work_in_side_by_side_mode() {
    let before = concat!(
        "fn work(ok: bool) {\n",
        "    let a = 1;\n",
        "    let b = 2;\n",
        "    let c = 3;\n",
        "    let d = a + b + c;\n",
        "}\n",
    );
    let after = concat!(
        "fn work(ok: bool) {\n",
        "    if ok {\n",
        "        let a = 1;\n",
        "        let b = 2;\n",
        "        let c = 3;\n",
        "        let d = a + b + c;\n",
        "    }\n",
        "}\n",
    );
    let patch = concat!(
        "diff --git a/src/wrap.rs b/src/wrap.rs\n",
        "index 1111111..2222222 100644\n",
        "--- a/src/wrap.rs\n",
        "+++ b/src/wrap.rs\n",
        "@@ -1,6 +1,8 @@\n",
        " fn work(ok: bool) {\n",
        "-    let a = 1;\n",
        "-    let b = 2;\n",
        "-    let c = 3;\n",
        "-    let d = a + b + c;\n",
        "+    if ok {\n",
        "+        let a = 1;\n",
        "+        let b = 2;\n",
        "+        let c = 3;\n",
        "+        let d = a + b + c;\n",
        "+    }\n",
        " }\n",
    );

    let mut diff = parse_diff_set(patch);
    diff.files[0].set_contents(
        Some(before.as_bytes().to_vec()),
        Some(after.as_bytes().to_vec()),
    );

    let cfg = config_with_toml("[ui]\ndiff_layout = \"side-by-side\"\n");
    let mut state = build_state_from_diff(diff, cfg);
    let collapsed_text = buffer_to_text(&render_to_buffer(&mut state, 140, 26));

    // Collapsed re-indented block summary row renders cleanly and pure-wrapper hunk auto-collapses to single column.
    assert!(
        state
            .diff_view()
            .rows
            .iter()
            .any(|r| matches!(r, DiffRow::CollapsedReindented { line_count: 4, .. }))
    );
    assert!(collapsed_text.contains("4 unchanged re-indented lines"));

    // Expanding the collapsed re-indented block (`e`) shows dimmed `ReindentedLine` rows.
    let collapsed_idx = state
        .diff_view()
        .rows
        .iter()
        .position(|r| matches!(r, DiffRow::CollapsedReindented { .. }))
        .expect("collapsed row");
    state.diff_view_mut().jump_to_row(collapsed_idx);
    state.handle_key_stroke(key('e'));
    assert!(
        state
            .diff_view()
            .rows
            .iter()
            .any(|r| matches!(r, DiffRow::ReindentedLine { .. }))
    );

    // Pressing `R` (raw diff mode) while in side-by-side pairs all raw `-` and `+` lines across columns!
    state.handle_key_stroke(key('R'));
    assert!(state.is_raw_diff_mode());
    assert!(state.diff_view().is_hunk_split(0));
    let raw_split_text = buffer_to_text(&render_to_buffer(&mut state, 140, 26));
    assert!(raw_split_text.contains("[RAW]"));
    assert!(raw_split_text.contains("[SPLIT]"));
    let paired_a = raw_split_text
        .lines()
        .find(|l| l.contains("-    let a = 1;"))
        .expect("raw left re-indented line");
    assert!(
        paired_a.contains("+        let a = 1;"),
        "raw split mode should pair old and re-indented lines side-by-side: {paired_a:?}"
    );
}

#[test]
fn remapped_toggle_diff_layout_updates_dispatch_help_and_footer_hints() {
    let cfg = config_with_toml("[keybindings]\ntoggle_diff_layout = \"ctrl+w\"\n");
    let mut state = build_state(modified_rust_patch(), cfg);

    // Old default `S` no longer toggles diff layout.
    state.handle_key_stroke(key('S'));
    assert_eq!(state.diff_layout(), DiffLayout::Unified);

    // Custom `ctrl+w` toggles live.
    state.handle_key_stroke(ctrl('w'));
    assert_eq!(state.diff_layout(), DiffLayout::SideBySide);
    assert!(state.is_side_by_side_effective());

    // Reflected dynamically in `?` help groups and footer hints.
    let help_entries: Vec<_> = state
        .keymap()
        .help_groups()
        .into_iter()
        .flat_map(|g| g.entries)
        .collect();
    assert!(
        help_entries
            .iter()
            .any(|e| e.action == Some(KeyAction::ToggleDiffLayout) && e.binding == "ctrl+w")
    );
    let hints = state.keymap().footer_hints(false);
    assert!(
        hints
            .iter()
            .any(|h| h.keys == "ctrl+w" && h.label == "split")
    );

    // Rendered wide footer shows the custom binding dynamically.
    let wide_text = buffer_to_text(&render_to_buffer(&mut state, 180, 24));
    assert!(wide_text.contains("ctrl+w split"));
}

#[test]
fn vim_navigation_auto_toggle_unicode_alignment_and_symmetric_context_search_work_in_split_mode() {
    let patch = concat!(
        "diff --git a/src/multi.rs b/src/multi.rs\n",
        "index 1111111..2222222 100644\n",
        "--- a/src/multi.rs\n",
        "+++ b/src/multi.rs\n",
        "@@ -1,3 +1,3 @@\n",
        " fn shared_context_marker() {\n",
        "-\tlet label = \"日本語_old\";\n",
        "+\tlet label = \"日本語_new\";\n",
        " }\n",
        "@@ -20,3 +20,3 @@\n",
        " fn second_hunk() {\n",
        "-    let x = 1;\n",
        "+    let x = 2;\n",
        " }\n",
    );

    let cfg = config_with_toml(
        "[ui]\ndiff_layout = \"auto\"\nside_by_side_min_width = 120\n[theme]\npreset = \"dark\"\n",
    );
    let mut state = build_state(patch, cfg);
    let theme = ResolvedTheme::from_preset(ThemePreset::Dark);

    // Wide terminal (140 cols) activates `auto` -> side-by-side.
    let buf = render_to_buffer(&mut state, 140, 26);
    assert!(state.is_side_by_side_effective());

    // Pressing `S` while `auto` is effectively split switches explicitly to unified; pressing `S`
    // again switches explicitly to side-by-side.
    state.handle_key_stroke(key('S'));
    assert_eq!(state.diff_layout(), DiffLayout::Unified);
    assert!(!state.is_side_by_side_effective());
    state.handle_key_stroke(key('S'));
    assert_eq!(state.diff_layout(), DiffLayout::SideBySide);
    assert!(state.is_side_by_side_effective());

    // Symmetric context search (`/shared_context_marker`) records a single `Both` match and
    // highlights it cleanly on the rendered context row without duplicating match steps.
    state.handle_key_stroke(key('/'));
    for ch in "shared_context_marker".chars() {
        state.handle_key_stroke(key(ch));
    }
    state.handle_key_stroke(special(KeyCode::Enter));
    assert_eq!(state.search().matches().len(), 1);
    assert_eq!(state.search().matches()[0].side, SearchMatchSide::Both);
    let search_buf = render_to_buffer(&mut state, 140, 26);
    let ctx_y = find_row_y_containing(&search_buf, "shared_context_marker").expect("context row");
    assert_eq!(
        cell_bg_for_substring(&search_buf, ctx_y, "shared_context_marker"),
        Some(theme.color(ThemeToken::Accent))
    );
    state.handle_key_stroke(special(KeyCode::Esc));

    // Wide CJK + tab row renders both sides aligned cleanly on the same row.
    let text = buffer_to_text(&buf);
    let cjk_row = text
        .lines()
        .find(|l| l.contains("日本語_old"))
        .expect("CJK left line");
    assert!(
        cjk_row.contains("日本語_new"),
        "expected paired CJK line on same row: {cjk_row:?}"
    );

    // Vim hunk & file navigation (`]h`, `[h`, `j`, `k`, `G`, `gg`).
    state.handle_key_stroke(key('g'));
    state.handle_key_stroke(key('g'));
    assert_eq!(state.diff_view().cursor, 0);
    assert_eq!(state.diff_view().active_hunk_index(), Some(0));

    state.handle_key_stroke(key(']'));
    state.handle_key_stroke(key('h'));
    assert_eq!(state.diff_view().active_hunk_index(), Some(1));

    state.handle_key_stroke(key('['));
    state.handle_key_stroke(key('h'));
    assert_eq!(state.diff_view().active_hunk_index(), Some(0));

    state.handle_key_stroke(key('j'));
    assert_eq!(state.diff_view().cursor, 1);
    state.handle_key_stroke(key('k'));
    assert_eq!(state.diff_view().cursor, 0);

    state.handle_key_stroke(key('G'));
    assert_eq!(
        state.diff_view().cursor,
        state.diff_view().rows.len().saturating_sub(1)
    );
}

fn eof_tail_diff() -> DiffSet {
    let before = concat!(
        "fn header() {}\n",
        "fn tail() {\n",
        "    let a = 1;\n",
        "    let b = 2;\n",
        "    let c = 3;\n",
        "    let d = 4;\n",
        "    let e = 5;\n",
        "    let f = 6;\n",
        "    let g = 7;\n",
        "    let h = 8;\n",
    );
    let after = concat!(
        "fn header() {}\n",
        "fn tail() {\n",
        "    let a = 10;\n",
        "    let b = 20;\n",
        "    let c = 30;\n",
        "    let d = 40;\n",
        "    let e = 50;\n",
        "    let f = 60;\n",
        "    let g = 70;\n",
    );
    let patch = concat!(
        "diff --git a/src/eof.rs b/src/eof.rs\n",
        "index 1111111..2222222 100644\n",
        "--- a/src/eof.rs\n",
        "+++ b/src/eof.rs\n",
        "@@ -2,9 +2,8 @@\n",
        " fn tail() {\n",
        "-    let a = 1;\n",
        "-    let b = 2;\n",
        "-    let c = 3;\n",
        "-    let d = 4;\n",
        "-    let e = 5;\n",
        "-    let f = 6;\n",
        "-    let g = 7;\n",
        "-    let h = 8;\n",
        "+    let a = 10;\n",
        "+    let b = 20;\n",
        "+    let c = 30;\n",
        "+    let d = 40;\n",
        "+    let e = 50;\n",
        "+    let f = 60;\n",
        "+    let g = 70;\n",
    );

    let mut diff = parse_diff_set(patch);
    diff.files[0].set_contents(
        Some(before.as_bytes().to_vec()),
        Some(after.as_bytes().to_vec()),
    );
    diff
}

#[test]
fn eof_hunk_trailing_annotations_stay_at_end_and_editor_handoff_respects_context_cap() {
    let diff = eof_tail_diff();
    let cfg =
        config_with_toml("[ui]\ndiff_layout = \"side-by-side\"\neditor_mode = \"standard\"\n");
    let mut state = build_state_from_diff(diff, cfg);
    let _ = render_to_buffer(&mut state, 140, 26);

    // Expand context (`e`), comment on line 1 (`fn header() {}` outside the hunk -> stored as
    // `hunk_comments.trailing`), then collapse expanded context (`e`).
    state.handle_key_stroke(key('e'));
    let exp_row = state
        .diff_view()
        .rows
        .iter()
        .position(|r| {
            matches!(
                r,
                DiffRow::ExpandedContext {
                    new_line_no: Some(1),
                    ..
                }
            )
        })
        .expect("expanded context row for line 1");
    state.diff_view_mut().jump_to_row(exp_row);
    state.handle_key_stroke(key('c'));
    for ch in "trailing note".chars() {
        state.handle_key_stroke(key(ch));
    }
    state.handle_key_stroke(ctrl('s'));

    // The trailing comment must sit AFTER the final unmatched `(Some("let h = 8;"), None)` row,
    // never absorbed mid-run onto `(Some("let g = 7;"), Some("let g = 70;"))`.
    let rows = &state.diff_view().rows;
    let last_split_idx = rows
        .iter()
        .rposition(|r| matches!(r, DiffRow::SplitLine { .. }))
        .expect("final split row");
    let comment_idx = rows
        .iter()
        .position(|r| matches!(r, DiffRow::InlineComment { .. }))
        .expect("trailing inline comment");
    assert!(
        comment_idx > last_split_idx,
        "trailing comment at {comment_idx} must appear after final split row at {last_split_idx}"
    );

    // Open composer on a paired SplitLine and request `$EDITOR` handoff (`Ctrl+E`): context lines
    // must remain capped at <= 12 lines even though each SplitLine expands to `-` and `+`.
    let paired_row = rows
        .iter()
        .position(|r| {
            matches!(
                r,
                DiffRow::SplitLine {
                    left: Some(_),
                    right: Some(_),
                    ..
                }
            )
        })
        .expect("paired row");
    state.diff_view_mut().jump_to_row(paired_row);
    state.handle_key_stroke(key('c'));
    state.handle_key_stroke(ctrl('e'));
    let req = state
        .take_pending_editor_handoff()
        .expect("pending editor handoff");
    assert!(
        req.context_lines.len() <= 12,
        "expected <= 12 context lines, got {}",
        req.context_lines.len()
    );
}
