//! Unit and Ratatui `TestBackend` integration tests for Issue #101:
//! right-pane scroll progress indicators (border-embedded vertical scrollbar and
//! compact bottom-right `All` / `Top` / `NN%` / `Bot` border badge).

mod common;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use diffvet_core::{
    BorderStyle, Config, DiffLayout, DiffSet, FileDiff, KeyCode, KeyModifiers, KeyStroke,
    RuleEngine, ThemePreset, parse_unified_diff,
};
use diffvet_tui::{AppState, DiffRow, FocusPane, ResolvedTheme, ReviewSessionInput};
use ratatui::buffer::Buffer;

use common::{buffer_to_text, render_to_buffer};

fn key(ch: char) -> KeyStroke {
    KeyStroke::char(ch)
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

fn send_keys(state: &mut AppState, seq: &str) {
    for ch in seq.chars() {
        state.handle_key_stroke(key(ch));
    }
}

#[expect(
    clippy::expect_used,
    reason = "Integration test helper parses static TOML config fixture"
)]
fn config_from_toml(toml_str: &str) -> Config {
    Config::from_toml_str(toml_str, Path::new(".diffvet.toml")).expect("parse config")
}

#[expect(
    clippy::expect_used,
    reason = "Integration test helper parses static unified diff fixture"
)]
fn state_from_patch(patch: &str, config: Config) -> AppState {
    let files = parse_unified_diff(patch.as_bytes()).expect("parse patch");
    let diff = DiffSet::new("working tree", None, files);
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    AppState::new(ReviewSessionInput::new(diff, report, config))
}

#[expect(
    clippy::expect_used,
    reason = "Integration test helper parses static unified diff fixture with file contents"
)]
fn make_file_diff(file_path: &str, before: &str, after: &str, unified_diff: &str) -> FileDiff {
    let mut files = parse_unified_diff(unified_diff.as_bytes()).expect("parse patch");
    assert_eq!(files.len(), 1);
    let mut fd = files.remove(0);
    fd.path = PathBuf::from(file_path);
    fd.set_contents(
        Some(before.as_bytes().to_vec()),
        Some(after.as_bytes().to_vec()),
    );
    fd
}

fn state_from_files(files: Vec<FileDiff>, config: Config) -> AppState {
    let diff = DiffSet::new("working tree", None, files);
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    AppState::new(ReviewSessionInput::new(diff, report, config))
}

/// Locates the diff pane's `(top_y, bottom_y, right_x)` border coordinates in `buf`.
///
/// The diff pane is always flush against the right edge of the terminal (`x = buf.area.width - 1`).
#[expect(
    clippy::expect_used,
    reason = "Integration test helper fails fast if the rendered diff pane border is missing"
)]
fn diff_pane_frame(buf: &Buffer, border_style: BorderStyle) -> (u16, u16, u16) {
    let right_x = buf.area.width - 1;
    let (top_right, bottom_right) = match border_style {
        BorderStyle::Plain => ("┐", "┘"),
        BorderStyle::Double => ("╗", "╝"),
        BorderStyle::Thick => ("┓", "┛"),
        BorderStyle::Rounded | _ => ("╮", "╯"),
    };
    let top_y = (0..buf.area.height)
        .find(|&y| buf[(right_x, y)].symbol() == top_right)
        .expect("expected top-right corner on diff pane");
    let bottom_y = (top_y + 1..buf.area.height)
        .find(|&y| buf[(right_x, y)].symbol() == bottom_right)
        .expect("expected bottom-right corner on diff pane");
    (top_y, bottom_y, right_x)
}

/// Returns the y-coordinates of rendered scrollbar thumb cells (`█`) along the diff pane right border.
fn scrollbar_thumb_rows(buf: &Buffer, border_style: BorderStyle) -> Vec<u16> {
    let (top_y, bottom_y, right_x) = diff_pane_frame(buf, border_style);
    ((top_y + 1)..bottom_y)
        .filter(|&y| buf[(right_x, y)].symbol() == "█")
        .collect()
}

fn assert_has_scrollbar(buf: &Buffer, border_style: BorderStyle) {
    assert_ne!(
        scrollbar_thumb_rows(buf, border_style),
        Vec::<u16>::new(),
        "expected visible scrollbar thumb:\n{}",
        buffer_to_text(buf)
    );
}

fn assert_no_scrollbar(buf: &Buffer, border_style: BorderStyle) {
    assert_eq!(
        scrollbar_thumb_rows(buf, border_style),
        Vec::<u16>::new(),
        "expected scrollbar to be omitted:\n{}",
        buffer_to_text(buf)
    );
}

/// Returns the rendered text of the diff pane's bottom border row.
fn diff_pane_bottom_border_row(buf: &Buffer, border_style: BorderStyle) -> String {
    let (_, bottom_y, _) = diff_pane_frame(buf, border_style);
    let mut row = String::with_capacity(usize::from(buf.area.width));
    for x in 0..buf.area.width {
        row.push_str(buf[(x, bottom_y)].symbol());
    }
    row
}

fn build_multi_hunk_rust_file(hunk_count: usize, added_per_hunk: usize) -> FileDiff {
    let mut before = String::new();
    let mut after = String::new();
    let mut patch = String::from(
        "diff --git a/src/service.rs b/src/service.rs\n--- a/src/service.rs\n+++ b/src/service.rs\n",
    );
    let mut old_line = 1usize;
    let mut new_line = 1usize;

    for h in 0..hunk_count {
        let fn_header = format!("fn handler_{h}(input: i32) -> i32 {{\n");
        before.push_str(&fn_header);
        after.push_str(&fn_header);

        let new_count = added_per_hunk + 2;
        let _ = writeln!(
            patch,
            "@@ -{old_line},2 +{new_line},{new_count} @@ fn handler_{h}(input: i32) -> i32"
        );
        let _ = writeln!(patch, " fn handler_{h}(input: i32) -> i32 {{");

        for i in 0..added_per_hunk {
            let line = if h == hunk_count / 2 && i == 2 {
                format!("    let target_needle = input + {i};\n")
            } else {
                format!("    let step_{h}_{i} = input + {i};\n")
            };
            after.push_str(&line);
            let _ = write!(patch, "+{line}");
        }

        before.push_str("    input\n}\n\n");
        after.push_str("    input\n}\n\n");
        let _ = writeln!(patch, "     input");

        // Add spacing lines between hunks so hunk headers stay separate.
        for pad in 0..4 {
            let pad_line = format!("// separator_{h}_{pad}\n");
            before.push_str(&pad_line);
            after.push_str(&pad_line);
        }

        old_line += 7;
        new_line += 7 + added_per_hunk;
    }

    make_file_diff("src/service.rs", &before, &after, &patch)
}

#[test]
fn non_overflowing_diff_renders_all_badge_and_omits_scrollbar_without_costing_code_width() {
    let long_tail = "TAIL_VISIBLE_AT_RIGHT_EDGE";
    let patch = format!(
        concat!(
            "diff --git a/src/short.rs b/src/short.rs\n",
            "--- a/src/short.rs\n",
            "+++ b/src/short.rs\n",
            "@@ -1,2 +1,3 @@\n",
            " fn short() {{\n",
            "+    let x = 1; // {long_tail}\n",
            " }}\n",
        ),
        long_tail = long_tail
    );
    let mut state = state_from_patch(&patch, Config::default());
    let buf = render_to_buffer(&mut state, 100, 24);

    let bottom = diff_pane_bottom_border_row(&buf, BorderStyle::Rounded);
    assert!(
        bottom.ends_with(" All ╯"),
        "expected ` All ` badge flush before bottom-right corner, got:\n{bottom}"
    );
    assert!(
        scrollbar_thumb_rows(&buf, BorderStyle::Rounded).is_empty(),
        "non-overflowing diff must omit right-border scrollbar:\n{}",
        buffer_to_text(&buf)
    );
    assert!(
        buffer_to_text(&buf).contains(long_tail),
        "code content should remain unaffected by border-only indicator"
    );
}

#[test]
fn overflowing_diff_tracks_all_scroll_motions_with_badge_and_proportional_thumb() {
    let file = build_multi_hunk_rust_file(6, 12);
    let mut state = state_from_files(vec![file], Config::default());
    state.handle_key_stroke(ctrl('l')); // focus Diff pane
    assert_eq!(state.focus(), FocusPane::Diff);

    let width = 100;
    let height = 24;

    // 1. Top of overflowing diff -> ` Top ` + thumb anchored at top of right border.
    let buf_top = render_to_buffer(&mut state, width, height);
    let (top_y, bottom_y, _) = diff_pane_frame(&buf_top, BorderStyle::Rounded);
    let bottom_top = diff_pane_bottom_border_row(&buf_top, BorderStyle::Rounded);
    assert!(
        bottom_top.ends_with(" Top ╯"),
        "expected ` Top ` at scroll 0, got:\n{bottom_top}"
    );
    let thumbs_top = scrollbar_thumb_rows(&buf_top, BorderStyle::Rounded);
    assert!(
        !thumbs_top.is_empty(),
        "overflowing diff must render scrollbar thumb"
    );
    assert_eq!(
        thumbs_top[0],
        top_y + 1,
        "at Top, scrollbar thumb must start at the first border cell below the top-right corner"
    );

    // 2. Half-page (`Ctrl+d`) and full-page (`Ctrl+f`) move into `NN%` with thumb shifting down.
    state.handle_key_stroke(ctrl('d'));
    let buf_half = render_to_buffer(&mut state, width, height);
    let bottom_half = diff_pane_bottom_border_row(&buf_half, BorderStyle::Rounded);
    assert!(
        bottom_half.ends_with("% ╯"),
        "expected intermediate percentage after Ctrl+d, got:\n{bottom_half}"
    );

    state.handle_key_stroke(ctrl('f'));
    let buf_page = render_to_buffer(&mut state, width, height);
    let thumbs_page = scrollbar_thumb_rows(&buf_page, BorderStyle::Rounded);
    assert!(
        thumbs_page[0] > thumbs_top[0],
        "thumb must shift downward after Ctrl+d + Ctrl+f ({thumbs_top:?} -> {thumbs_page:?})"
    );

    // 3. `Ctrl+u` and `Ctrl+b` scroll back upward.
    state.handle_key_stroke(ctrl('u'));
    let buf_up = render_to_buffer(&mut state, width, height);
    let thumbs_up = scrollbar_thumb_rows(&buf_up, BorderStyle::Rounded);
    assert!(
        thumbs_up[0] <= thumbs_page[0],
        "Ctrl+u must move thumb upward ({thumbs_page:?} -> {thumbs_up:?})"
    );
    state.handle_key_stroke(ctrl('b'));
    let _ = render_to_buffer(&mut state, width, height);

    // 4. `G` jumps to bottom -> ` Bot ` + thumb anchored flush at bottom border.
    state.handle_key_stroke(key('G'));
    let buf_bot = render_to_buffer(&mut state, width, height);
    let bottom_bot = diff_pane_bottom_border_row(&buf_bot, BorderStyle::Rounded);
    assert!(
        bottom_bot.ends_with(" Bot ╯"),
        "expected ` Bot ` after G, got:\n{bottom_bot}"
    );
    let thumbs_bot = scrollbar_thumb_rows(&buf_bot, BorderStyle::Rounded);
    assert_eq!(
        *thumbs_bot.last().expect("non-empty thumb"),
        bottom_y - 1,
        "at Bot, scrollbar thumb must sit flush above bottom-right corner"
    );

    // 5. `gg` returns to top -> ` Top `.
    send_keys(&mut state, "gg");
    let buf_gg = render_to_buffer(&mut state, width, height);
    assert!(
        diff_pane_bottom_border_row(&buf_gg, BorderStyle::Rounded).ends_with(" Top ╯"),
        "expected ` Top ` after gg"
    );
}

#[test]
fn overflowing_diff_tracks_hunk_symbol_line_and_search_motions() {
    let file = build_multi_hunk_rust_file(6, 12);
    let mut state = state_from_files(vec![file], Config::default());
    state.handle_key_stroke(ctrl('l'));
    let width = 100;
    let height = 24;

    let buf_top = render_to_buffer(&mut state, width, height);
    let (top_y, _, _) = diff_pane_frame(&buf_top, BorderStyle::Rounded);

    // Hunk navigation (`]h` / `[h`), line motions (`j` / `k`), and symbol jumps (`]m` / `[m`).
    send_keys(&mut state, "3]h");
    let buf_hunk = render_to_buffer(&mut state, width, height);
    let bottom_hunk = diff_pane_bottom_border_row(&buf_hunk, BorderStyle::Rounded);
    assert!(
        bottom_hunk.ends_with("% ╯") || bottom_hunk.ends_with(" Bot ╯"),
        "expected updated scroll progress after 3]h, got:\n{bottom_hunk}"
    );

    send_keys(&mut state, "2[h");
    let _ = render_to_buffer(&mut state, width, height);
    send_keys(&mut state, "10j");
    let buf_j = render_to_buffer(&mut state, width, height);
    assert_has_scrollbar(&buf_j, BorderStyle::Rounded);
    send_keys(&mut state, "10k");
    let _ = render_to_buffer(&mut state, width, height);

    send_keys(&mut state, "]m]m");
    let buf_sym = render_to_buffer(&mut state, width, height);
    let thumbs_sym = scrollbar_thumb_rows(&buf_sym, BorderStyle::Rounded);
    assert!(
        thumbs_sym[0] > top_y + 1,
        "symbol jump `]m]m` should advance scrollbar thumb"
    );
    send_keys(&mut state, "[m[m");
    let _ = render_to_buffer(&mut state, width, height);

    // Search jump (`/target_needle<Enter>`) updates scroll badge & thumb cleanly.
    send_keys(&mut state, "/target_needle");
    state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers::NONE,
        code: KeyCode::Enter,
    });
    let buf_search = render_to_buffer(&mut state, width, height);
    let bottom_search = diff_pane_bottom_border_row(&buf_search, BorderStyle::Rounded);
    assert!(
        bottom_search.ends_with("% ╯") || bottom_search.ends_with(" Bot ╯"),
        "search jump to mid-file match must update scroll badge, got:\n{bottom_search}"
    );
}

#[test]
fn hunk_fold_and_approval_recalculate_overflow_scrollbar_and_badge() {
    let file = build_multi_hunk_rust_file(2, 12);
    let mut state = state_from_files(vec![file], Config::default());
    state.handle_key_stroke(ctrl('l'));

    // Initially overflowing at height 24 (inner diff height ~16 rows, ~30 diff rows).
    let buf_open = render_to_buffer(&mut state, 100, 24);
    assert!(
        diff_pane_bottom_border_row(&buf_open, BorderStyle::Rounded).ends_with(" Top ╯"),
        "initial multi-hunk diff should overflow at Top"
    );
    assert_has_scrollbar(&buf_open, BorderStyle::Rounded);

    // Fold hunk 0 with `Enter`, jump to hunk 1 and approve/fold with `a` -> only 2 header rows remain.
    state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers::NONE,
        code: KeyCode::Enter,
    });
    send_keys(&mut state, "]h");
    state.handle_key_stroke(key('a'));

    let buf_folded = render_to_buffer(&mut state, 100, 24);
    let bottom_folded = diff_pane_bottom_border_row(&buf_folded, BorderStyle::Rounded);
    assert!(
        bottom_folded.ends_with(" All ╯"),
        "folding all hunks should fit viewport and display ` All `, got:\n{bottom_folded}"
    );
    assert!(
        scrollbar_thumb_rows(&buf_folded, BorderStyle::Rounded).is_empty(),
        "folding all hunks must hide the scrollbar"
    );

    // Unfold both hunks (`gg` + `Enter`, then `]h` + `Enter`) -> overflows again.
    send_keys(&mut state, "gg");
    state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers::NONE,
        code: KeyCode::Enter,
    });
    send_keys(&mut state, "]h");
    state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers::NONE,
        code: KeyCode::Enter,
    });
    let buf_reopened = render_to_buffer(&mut state, 100, 24);
    assert!(
        !scrollbar_thumb_rows(&buf_reopened, BorderStyle::Rounded).is_empty(),
        "unfolding hunks must restore the scrollbar"
    );
}

#[test]
fn context_expansion_inline_comments_and_terminal_resize_update_scroll_indicators() {
    // Build a file whose diff initially fits in a 24-row terminal, with plenty of surrounding
    // context available for `e` expansion.
    let mut before = String::from("fn compute(v: i32) -> i32 {\n");
    let mut after = String::from("fn compute(v: i32) -> i32 {\n");
    for i in 1..=25 {
        let line = format!("    let v{i} = v + {i};\n");
        before.push_str(&line);
        after.push_str(&line);
    }
    before.push_str("    v25\n}\n");
    after.push_str("    v25 * 2\n}\n");
    let patch = concat!(
        "diff --git a/src/expand.rs b/src/expand.rs\n",
        "--- a/src/expand.rs\n",
        "+++ b/src/expand.rs\n",
        "@@ -26,2 +26,2 @@ fn compute(v: i32) -> i32\n",
        "-    v25\n",
        "+    v25 * 2\n",
        " }\n",
    );
    let fd = make_file_diff("src/expand.rs", &before, &after, patch);
    let mut state = state_from_files(vec![fd], Config::default());
    state.handle_key_stroke(ctrl('l'));

    // Initially only 4 rows -> fits easily in 24-row terminal (` All `, no scrollbar).
    let buf_fit = render_to_buffer(&mut state, 100, 24);
    assert!(diff_pane_bottom_border_row(&buf_fit, BorderStyle::Rounded).ends_with(" All ╯"));
    assert_no_scrollbar(&buf_fit, BorderStyle::Rounded);

    // Expand enclosing function context (`e`) -> now >25 rows -> overflows!
    state.handle_key_stroke(key('e'));
    let buf_expanded = render_to_buffer(&mut state, 100, 24);
    assert!(
        !diff_pane_bottom_border_row(&buf_expanded, BorderStyle::Rounded).ends_with(" All ╯"),
        "expanded context must transition out of ` All `"
    );
    assert_has_scrollbar(&buf_expanded, BorderStyle::Rounded);

    // Add an inline comment (`c` -> type text -> `Ctrl+s`) -> total rows increase, indicators stay valid.
    let rows_before_comment = state.diff_view().rows.len();
    state.handle_key_stroke(key('c'));
    send_keys(&mut state, "check overflow math");
    state.handle_key_stroke(ctrl('s'));
    assert!(
        state.diff_view().rows.len() > rows_before_comment,
        "saving inline comment should insert an inline comment row"
    );
    let buf_commented = render_to_buffer(&mut state, 100, 24);
    assert_has_scrollbar(&buf_commented, BorderStyle::Rounded);

    // Terminal resize: growing height so all rows fit transitions back to ` All ` with no scrollbar.
    let buf_tall = render_to_buffer(&mut state, 100, 60);
    assert!(
        diff_pane_bottom_border_row(&buf_tall, BorderStyle::Rounded).ends_with(" All ╯"),
        "resizing terminal tall enough to fit all rows must switch badge to ` All `"
    );
    assert_no_scrollbar(&buf_tall, BorderStyle::Rounded);

    // Shrinking back down restores overflow and scrollbar immediately on that frame.
    let buf_short = render_to_buffer(&mut state, 100, 16);
    assert!(
        !diff_pane_bottom_border_row(&buf_short, BorderStyle::Rounded).ends_with(" All ╯"),
        "shrinking terminal must immediately re-enable overflow indicator"
    );
    assert_has_scrollbar(&buf_short, BorderStyle::Rounded);
}

#[test]
fn reindented_block_expansion_and_raw_mode_update_scroll_indicators() {
    // Wrap 14 unchanged body lines inside an `if enabled { ... }` block so AST grouping
    // collapses the re-indented interior into a single `CollapsedReindented` row.
    let mut before = String::from("fn run(enabled: bool) {\n");
    let mut after = String::from("fn run(enabled: bool) {\n    if enabled {\n");
    let mut patch = String::from(
        "diff --git a/src/wrap.rs b/src/wrap.rs\n--- a/src/wrap.rs\n+++ b/src/wrap.rs\n@@ -1,16 +1,18 @@\n fn run(enabled: bool) {\n+    if enabled {\n",
    );
    for i in 0..14 {
        let old_l = format!("    step({i});\n");
        let new_l = format!("        step({i});\n");
        before.push_str(&old_l);
        after.push_str(&new_l);
        let _ = write!(patch, "-{old_l}");
    }
    for i in 0..14 {
        let new_l = format!("        step({i});\n");
        let _ = write!(patch, "+{new_l}");
    }
    before.push_str("}\n");
    after.push_str("    }\n}\n");
    patch.push_str("+    }\n }\n");

    let fd = make_file_diff("src/wrap.rs", &before, &after, &patch);
    let mut state = state_from_files(vec![fd], Config::default());
    state.handle_key_stroke(ctrl('l'));

    // With collapsed re-indented lines, the whole hunk fits cleanly inside height 24 (` All `).
    let collapsed_row_idx = state
        .diff_view()
        .rows
        .iter()
        .position(|r| matches!(r, DiffRow::CollapsedReindented { .. }))
        .expect("expected CollapsedReindented row");
    let buf_collapsed = render_to_buffer(&mut state, 100, 24);
    assert!(
        diff_pane_bottom_border_row(&buf_collapsed, BorderStyle::Rounded).ends_with(" All ╯"),
        "collapsed re-indented diff should fit viewport:\n{}",
        buffer_to_text(&buf_collapsed)
    );
    assert_no_scrollbar(&buf_collapsed, BorderStyle::Rounded);

    // Move cursor to the collapsed re-indented row and expand (`e`) -> rows exceed viewport height!
    for _ in 0..collapsed_row_idx {
        state.handle_key_stroke(key('j'));
    }
    state.handle_key_stroke(key('e'));
    let buf_expanded = render_to_buffer(&mut state, 100, 20);
    assert!(
        !diff_pane_bottom_border_row(&buf_expanded, BorderStyle::Rounded).ends_with(" All ╯"),
        "expanding re-indented block must trigger overflowing badge:\n{}",
        buffer_to_text(&buf_expanded)
    );
    assert_has_scrollbar(&buf_expanded, BorderStyle::Rounded);

    // Toggle raw diff mode (`R`) -> raw unified diff also overflows and renders scrollbar + badge.
    state.handle_key_stroke(key('R'));
    assert!(state.is_raw_diff_mode());
    let buf_raw = render_to_buffer(&mut state, 100, 20);
    assert!(buffer_to_text(&buf_raw).contains("[RAW]"));
    assert_has_scrollbar(&buf_raw, BorderStyle::Rounded);
}

fn build_single_function_rust_file() -> FileDiff {
    let mut before = String::from("fn exact_fit(x: i32) -> i32 {\n");
    let mut after = String::from("fn exact_fit(x: i32) -> i32 {\n");
    let mut patch = String::from(
        "diff --git a/src/exact.rs b/src/exact.rs\n--- a/src/exact.rs\n+++ b/src/exact.rs\n@@ -1,14 +1,14 @@\n fn exact_fit(x: i32) -> i32 {\n",
    );
    for i in 1..=12 {
        let old_l = format!("    let v{i} = x + {i};\n");
        let new_l = format!("    let v{i} = x + {};\n", i * 10);
        before.push_str(&old_l);
        after.push_str(&new_l);
        if i == 12 {
            let _ = write!(patch, "-{old_l}+{new_l}");
        } else {
            let _ = write!(patch, " {old_l}");
        }
    }
    before.push_str("    v12\n}\n");
    after.push_str("    v12\n}\n");
    patch.push_str("     v12\n }\n");
    make_file_diff("src/exact.rs", &before, &after, &patch)
}

#[test]
fn sticky_breadcrumb_visibility_change_recalculates_viewport_and_scroll_indicators() {
    let fd_on = build_single_function_rust_file();
    let fd_off = fd_on.clone();

    let cfg_on = config_from_toml("[ui]\nsticky_breadcrumb = true\n");
    let cfg_off = config_from_toml("[ui]\nsticky_breadcrumb = false\n");

    let mut state_on = state_from_files(vec![fd_on], cfg_on);
    let mut state_off = state_from_files(vec![fd_off], cfg_off);
    state_on.handle_key_stroke(ctrl('l'));
    state_off.handle_key_stroke(ctrl('l'));

    // Total terminal overhead: header (2) + spacing (1) + footer (2) + spacing (1) + borders (2) = 8.
    let total_rows = state_on.diff_view().rows.len();
    let height = u16::try_from(total_rows + 8).expect("fits u16");

    // At height = total_rows + 8, inner_height == total_rows, so without breadcrumb all rows fit (` All `).
    let buf_no_crumb = render_to_buffer(&mut state_off, 100, height);
    assert!(
        diff_pane_bottom_border_row(&buf_no_crumb, BorderStyle::Rounded).ends_with(" All ╯"),
        "expected ` All ` when inner_height == total_rows without breadcrumb"
    );
    assert_no_scrollbar(&buf_no_crumb, BorderStyle::Rounded);

    // Render shorter and jump to bottom (`G`) so `fn exact_fit` scrolls off the top of the
    // viewport and sticky breadcrumb activates on `state_on` (`rows_height = inner_height - 1`)
    // while `state_off` keeps full `inner_height`.
    let tighter_h = height - 4;
    let _ = render_to_buffer(&mut state_on, 100, tighter_h);
    let _ = render_to_buffer(&mut state_off, 100, tighter_h);
    state_on.handle_key_stroke(key('G'));
    state_off.handle_key_stroke(key('G'));
    let buf_on = render_to_buffer(&mut state_on, 100, tighter_h);
    let buf_off = render_to_buffer(&mut state_off, 100, tighter_h);

    assert!(
        buffer_to_text(&buf_on).contains("↳ "),
        "expected sticky breadcrumb to activate on state_on:\n{}",
        buffer_to_text(&buf_on)
    );
    assert!(
        !buffer_to_text(&buf_off).contains("↳ "),
        "breadcrumb should stay disabled on state_off"
    );
    assert_eq!(
        state_on.diff_view().viewport_height + 1,
        state_off.diff_view().viewport_height,
        "sticky breadcrumb must deduct 1 row from diff viewport_height"
    );
    assert!(diff_pane_bottom_border_row(&buf_on, BorderStyle::Rounded).ends_with(" Bot ╯"));
    assert!(diff_pane_bottom_border_row(&buf_off, BorderStyle::Rounded).ends_with(" Bot ╯"));
    assert_has_scrollbar(&buf_on, BorderStyle::Rounded);
    assert_has_scrollbar(&buf_off, BorderStyle::Rounded);

    // Resize back to `height` (`inner_height == total_rows`) -> sticky breadcrumb hides on that
    // same frame and the pane switches back to ` All ` with no scrollbar.
    let buf_regrown = render_to_buffer(&mut state_on, 100, height);
    assert!(!buffer_to_text(&buf_regrown).contains("↳ "));
    assert!(diff_pane_bottom_border_row(&buf_regrown, BorderStyle::Rounded).ends_with(" All ╯"));
    assert_no_scrollbar(&buf_regrown, BorderStyle::Rounded);
}

#[test]
fn unified_split_and_structural_modes_have_full_scroll_indicator_parity() {
    let file = build_multi_hunk_rust_file(4, 10);
    let mut cfg = Config::default();
    cfg.ui.diff_layout = DiffLayout::SideBySide;
    cfg.ui.side_by_side_min_width = 80;

    let mut state = state_from_files(vec![file], cfg);
    state.handle_key_stroke(ctrl('l'));

    // 1. Side-by-side (`[SPLIT]`) mode: Top -> Bot -> Top.
    let buf_split_top = render_to_buffer(&mut state, 140, 22);
    assert!(buffer_to_text(&buf_split_top).contains("[SPLIT]"));
    assert!(diff_pane_bottom_border_row(&buf_split_top, BorderStyle::Rounded).ends_with(" Top ╯"));
    let split_top_thumbs = scrollbar_thumb_rows(&buf_split_top, BorderStyle::Rounded);
    assert_ne!(split_top_thumbs, Vec::<u16>::new());

    state.handle_key_stroke(key('G'));
    let buf_split_bot = render_to_buffer(&mut state, 140, 22);
    assert!(diff_pane_bottom_border_row(&buf_split_bot, BorderStyle::Rounded).ends_with(" Bot ╯"));
    let split_bot_thumbs = scrollbar_thumb_rows(&buf_split_bot, BorderStyle::Rounded);
    assert!(split_bot_thumbs[0] > split_top_thumbs[0]);

    // 2. Structural (`[TREE]`) mode combined with `[SPLIT]` and unified:
    send_keys(&mut state, "gg");
    state.handle_key_stroke(key('T'));
    assert!(state.is_structural_diff_mode());

    let buf_tree_split = render_to_buffer(&mut state, 140, 22);
    let tree_split_text = buffer_to_text(&buf_tree_split);
    assert!(tree_split_text.contains("[TREE]"));
    assert!(tree_split_text.contains("[SPLIT]"));
    assert!(diff_pane_bottom_border_row(&buf_tree_split, BorderStyle::Rounded).ends_with(" Top ╯"));
    let tree_top_thumbs = scrollbar_thumb_rows(&buf_tree_split, BorderStyle::Rounded);
    assert_ne!(tree_top_thumbs, Vec::<u16>::new());

    state.handle_key_stroke(ctrl('d'));
    let buf_tree_mid = render_to_buffer(&mut state, 140, 22);
    assert!(
        diff_pane_bottom_border_row(&buf_tree_mid, BorderStyle::Rounded).ends_with("% ╯"),
        "expected percentage badge in [TREE] mode after Ctrl+d"
    );

    // Switch to unified `[TREE]` (`S`) and jump to bottom (`G`).
    state.handle_key_stroke(key('S'));
    state.handle_key_stroke(key('G'));
    let buf_tree_bot = render_to_buffer(&mut state, 140, 22);
    let tree_bot_text = buffer_to_text(&buf_tree_bot);
    assert!(tree_bot_text.contains("[TREE]"));
    assert!(!tree_bot_text.contains("[SPLIT]"));
    assert!(diff_pane_bottom_border_row(&buf_tree_bot, BorderStyle::Rounded).ends_with(" Bot ╯"));
    let (_, bottom_y, _) = diff_pane_frame(&buf_tree_bot, BorderStyle::Rounded);
    assert_eq!(
        *scrollbar_thumb_rows(&buf_tree_bot, BorderStyle::Rounded)
            .last()
            .expect("thumb at bottom"),
        bottom_y - 1
    );
}

#[test]
fn structural_fallback_mode_accounts_for_banner_height_in_scroll_indicators() {
    let mut txt_patch = String::from(
        "diff --git a/notes.txt b/notes.txt\n--- a/notes.txt\n+++ b/notes.txt\n@@ -1,1 +1,21 @@\n header\n",
    );
    let mut txt_after = String::from("header\n");
    for i in 1..=20 {
        let _ = writeln!(txt_patch, "+note line {i}");
        let _ = writeln!(txt_after, "note line {i}");
    }
    let txt_file = make_file_diff("notes.txt", "header\n", &txt_after, &txt_patch);
    let mut fallback_state = state_from_files(vec![txt_file], Config::default());
    fallback_state.handle_key_stroke(key('T'));
    fallback_state.handle_key_stroke(ctrl('l'));

    let buf_fb_top = render_to_buffer(&mut fallback_state, 110, 22);
    assert!(buffer_to_text(&buf_fb_top).contains("[TREE: fallback]"));
    assert!(diff_pane_bottom_border_row(&buf_fb_top, BorderStyle::Rounded).ends_with(" Top ╯"));
    assert_has_scrollbar(&buf_fb_top, BorderStyle::Rounded);

    fallback_state.handle_key_stroke(key('G'));
    let buf_fb_bot = render_to_buffer(&mut fallback_state, 110, 22);
    assert!(diff_pane_bottom_border_row(&buf_fb_bot, BorderStyle::Rounded).ends_with(" Bot ╯"));
}

#[test]
fn styling_is_legible_and_focus_aware_across_all_five_presets_and_border_styles() {
    let presets = [
        (ThemePreset::Ansi, "ansi"),
        (ThemePreset::Dark, "dark"),
        (ThemePreset::Light, "light"),
        (ThemePreset::Catppuccin, "catppuccin"),
        (ThemePreset::TokyoNight, "tokyo-night"),
    ];

    for (preset, preset_name) in presets {
        let cfg = config_from_toml(&format!("[theme]\npreset = \"{preset_name}\"\n"));
        let theme = ResolvedTheme::from_preset(preset);
        let file = build_multi_hunk_rust_file(4, 10);
        let mut state = state_from_files(vec![file], cfg);

        // Focused diff pane uses `scrollbar_thumb_style(true)` / `scroll_badge_style(true)`.
        state.handle_key_stroke(ctrl('l'));
        let buf_focused = render_to_buffer(&mut state, 100, 24);
        let (_, bottom_y, right_x) = diff_pane_frame(&buf_focused, BorderStyle::Rounded);
        let thumbs_focused = scrollbar_thumb_rows(&buf_focused, BorderStyle::Rounded);
        assert!(!thumbs_focused.is_empty(), "preset {preset_name}");
        let thumb_cell = &buf_focused[(right_x, thumbs_focused[0])];
        assert_eq!(
            Some(thumb_cell.fg),
            theme.scrollbar_thumb_style(true).fg,
            "focused thumb fg mismatch on preset {preset_name}"
        );
        // Check badge cell (`T` of ` Top `) color matches `scroll_badge_style(true)`.
        let badge_x = right_x - 4;
        assert_eq!(buf_focused[(badge_x, bottom_y)].symbol(), "T");
        assert_eq!(
            Some(buf_focused[(badge_x, bottom_y)].fg),
            theme.scroll_badge_style(true).fg,
            "focused badge fg mismatch on preset {preset_name}"
        );

        // Unfocused diff pane (focus back on Sidebar) switches to unfocused style.
        state.handle_key_stroke(ctrl('h'));
        assert_eq!(state.focus(), FocusPane::Sidebar);
        let buf_unfocused = render_to_buffer(&mut state, 100, 24);
        let thumb_unfocused = &buf_unfocused[(right_x, thumbs_focused[0])];
        assert_eq!(
            Some(thumb_unfocused.fg),
            theme.scrollbar_thumb_style(false).fg,
            "unfocused thumb fg mismatch on preset {preset_name}"
        );
        assert_eq!(
            Some(buf_unfocused[(badge_x, bottom_y)].fg),
            theme.scroll_badge_style(false).fg,
            "unfocused badge fg mismatch on preset {preset_name}"
        );
        assert_ne!(
            thumb_cell.fg, thumb_unfocused.fg,
            "focused and unfocused scrollbar thumb should be visually distinct on {preset_name}"
        );
    }

    // Verify all 4 border styles preserve their corner glyphs with scrollbar + badge active.
    for (style_enum, style_name) in [
        (BorderStyle::Rounded, "rounded"),
        (BorderStyle::Plain, "plain"),
        (BorderStyle::Double, "double"),
        (BorderStyle::Thick, "thick"),
    ] {
        let cfg = config_from_toml(&format!("[ui]\nborder_style = \"{style_name}\"\n"));
        let file = build_multi_hunk_rust_file(4, 10);
        let mut state = state_from_files(vec![file], cfg);
        let buf = render_to_buffer(&mut state, 100, 24);
        let thumbs = scrollbar_thumb_rows(&buf, style_enum);
        assert!(!thumbs.is_empty(), "border style {style_name}");
        assert!(
            diff_pane_bottom_border_row(&buf, style_enum).contains(" Top "),
            "border style {style_name} should show Top badge"
        );
    }
}

#[test]
fn empty_diff_and_tiny_viewports_render_safely_without_panicking() {
    // Clean working tree (no files): no scroll badge, no scrollbar.
    let mut empty_state = state_from_files(Vec::new(), Config::default());
    let buf_empty = render_to_buffer(&mut empty_state, 90, 24);
    let bottom_empty = diff_pane_bottom_border_row(&buf_empty, BorderStyle::Rounded);
    assert!(!bottom_empty.contains(" All "));
    assert!(!bottom_empty.contains(" Top "));
    assert_no_scrollbar(&buf_empty, BorderStyle::Rounded);

    // Ultra-tiny viewports must never panic even with overflowing content.
    let file = build_multi_hunk_rust_file(3, 10);
    let mut state = state_from_files(vec![file], Config::default());
    state.handle_key_stroke(ctrl('l'));
    for (w, h) in [(1, 1), (4, 4), (10, 8), (24, 9)] {
        let _ = render_to_buffer(&mut state, w, h);
    }
}
