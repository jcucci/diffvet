//! Ratatui `TestBackend` integration tests for Issue #58 move provenance badges,
//! collapse/expand support, bulk approval, and intra-move delta dimming across both
//! unified and side-by-side layouts.

mod common;

use std::path::{Path, PathBuf};

use diffvet_core::{
    Config, DiffLayout, DiffLine, DiffLineKind, DiffSet, FileDiff, FileStatus, Hunk, HunkId,
    KeyCode, KeyModifiers, KeyStroke, MechanicalReason, ReviewLane, RuleEngine,
};
use diffvet_tui::{AppState, HunkReviewState, ReviewSessionInput};
use ratatui::buffer::Buffer;
use ratatui::style::Modifier;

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

fn to_line_no(idx: usize) -> u32 {
    u32::try_from(idx.saturating_add(1)).unwrap_or(u32::MAX)
}

fn to_count(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

fn compute_lcs_ops(before: &str, after: &str) -> Vec<DiffLine> {
    let old_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after.lines().collect();
    let (m, n) = (old_lines.len(), new_lines.len());

    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if old_lines[i] == new_lines[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut ops = Vec::with_capacity(m + n);
    let (mut i, mut j) = (0usize, 0usize);
    while i < m && j < n {
        if old_lines[i] == new_lines[j] {
            ops.push(DiffLine {
                kind: DiffLineKind::Context,
                old_line_no: Some(to_line_no(i)),
                new_line_no: Some(to_line_no(j)),
                content: old_lines[i].to_owned(),
            });
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            ops.push(DiffLine {
                kind: DiffLineKind::Removed,
                old_line_no: Some(to_line_no(i)),
                new_line_no: None,
                content: old_lines[i].to_owned(),
            });
            i += 1;
        } else {
            ops.push(DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(to_line_no(j)),
                content: new_lines[j].to_owned(),
            });
            j += 1;
        }
    }
    while i < m {
        ops.push(DiffLine {
            kind: DiffLineKind::Removed,
            old_line_no: Some(to_line_no(i)),
            new_line_no: None,
            content: old_lines[i].to_owned(),
        });
        i += 1;
    }
    while j < n {
        ops.push(DiffLine {
            kind: DiffLineKind::Added,
            old_line_no: None,
            new_line_no: Some(to_line_no(j)),
            content: new_lines[j].to_owned(),
        });
        j += 1;
    }
    ops
}

fn group_ops_into_hunks(path: &Path, ops: &[DiffLine], context: usize) -> Vec<Hunk> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (idx, line) in ops.iter().enumerate() {
        if line.kind == DiffLineKind::Context {
            continue;
        }
        let start = idx.saturating_sub(context);
        let end = (idx + context + 1).min(ops.len());
        if let Some(last) = ranges.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        ranges.push((start, end));
    }

    ranges
        .into_iter()
        .map(|(start, end)| {
            let lines = ops[start..end].to_vec();
            let old_count = to_count(
                lines
                    .iter()
                    .filter(|l| l.kind != DiffLineKind::Added)
                    .count(),
            );
            let new_count = to_count(
                lines
                    .iter()
                    .filter(|l| l.kind != DiffLineKind::Removed)
                    .count(),
            );
            let old_start = lines.iter().find_map(|l| l.old_line_no).unwrap_or(0);
            let new_start = lines.iter().find_map(|l| l.new_line_no).unwrap_or(0);
            let id = HunkId::compute(path, old_start, old_count, new_start, new_count, &lines);
            Hunk {
                id,
                header: format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@"),
                section_header: None,
                old_start,
                old_count,
                new_start,
                new_count,
                lines,
            }
        })
        .collect()
}

fn modified_file(path: &str, before: &str, after: &str) -> FileDiff {
    let pb = PathBuf::from(path);
    let ops = compute_lcs_ops(before, after);
    let hunks = group_ops_into_hunks(&pb, &ops, 3);
    FileDiff::new(pb, None, FileStatus::Modified, hunks).with_contents(
        Some(before.as_bytes().to_vec()),
        Some(after.as_bytes().to_vec()),
    )
}

fn find_row_containing(buf: &Buffer, needle: &str) -> Option<u16> {
    let area = buf.area;
    for y in 0..area.height {
        let mut row = String::with_capacity(usize::from(area.width));
        for x in 0..area.width {
            row.push_str(buf[(x, y)].symbol());
        }
        if row.contains(needle) {
            return Some(y);
        }
    }
    None
}

fn row_has_dim_text(buf: &Buffer, y: u16, needle: &str) -> bool {
    let area = buf.area;
    let mut row = String::with_capacity(usize::from(area.width));
    let mut x_offsets = Vec::with_capacity(usize::from(area.width));
    for x in 0..area.width {
        let sym = buf[(x, y)].symbol();
        for _ in 0..sym.len() {
            x_offsets.push(x);
        }
        row.push_str(sym);
    }
    let Some(byte_pos) = row.find(needle) else {
        return false;
    };
    let start_x = x_offsets[byte_pos];
    buf[(start_x, y)].modifier.contains(Modifier::DIM)
}

fn build_exact_and_modified_move_state(layout: DiffLayout) -> AppState {
    let old_before = "\
fn keep_old() -> usize {
    1
}

fn compute_tax(subtotal: f64, rate: f64, discount: f64) -> f64 {
    let net = (subtotal - discount).max(0.0);
    let clamped = rate.clamp(0.0, 1.0);
    let tax = net * clamped;
    (tax * 100.0).round() / 100.0
}

fn process_orders(amounts: &[f64], fee_rate: f64, cap: f64) -> f64 {
    let mut total = 0.0;
    for amount in amounts {
        if *amount > 0.0 {
            let fee = (*amount * fee_rate).min(cap);
            total += *amount - fee;
        }
    }
    let rounded = (total * 100.0).round() / 100.0;
    rounded.max(0.0)
}
";
    let old_after = "fn keep_old() -> usize {\n    1\n}\n";

    let exact_before = "fn keep_exact() -> usize {\n    2\n}\n";
    let exact_after = "\
fn keep_exact() -> usize {
    2
}

fn compute_tax(subtotal: f64, rate: f64, discount: f64) -> f64 {
    let net = (subtotal - discount).max(0.0);
    let clamped = rate.clamp(0.0, 1.0);
    let tax = net * clamped;
    (tax * 100.0).round() / 100.0
}
";

    let mod_before = "fn keep_mod() -> usize {\n    3\n}\n";
    let mod_after = "\
fn keep_mod() -> usize {
    3
}

fn process_orders(amounts: &[f64], fee_rate: f64, cap: f64) -> f64 {
    let mut total = 0.0;
    for amount in amounts {
        if *amount > 0.0 {
            let fee = (*amount * fee_rate).min(cap * 2.0);
            total += *amount - fee;
        }
    }
    let rounded = (total * 100.0).ceil() / 100.0;
    rounded.max(0.0)
}
";

    let diff = DiffSet::new(
        "working tree",
        None,
        vec![
            modified_file("src/old.rs", old_before, old_after),
            modified_file("src/exact.rs", exact_before, exact_after),
            modified_file("src/modified.rs", mod_before, mod_after),
        ],
    );

    let mut config = Config::default();
    config.ui.diff_layout = layout;
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    AppState::new(ReviewSessionInput::new(diff, report, config))
}

#[test]
fn renders_move_provenance_badges_with_collapse_expand_in_unified_and_side_by_side() {
    let mut state = build_exact_and_modified_move_state(DiffLayout::Unified);
    // Focus diff pane and inspect the selected CoreLogic file (`src/modified.rs`).
    state.handle_key_stroke(special(KeyCode::Tab));

    // Hide sidebar so wide badges fit cleanly on 140x30.
    state.handle_key_stroke(key('s'));

    let unified_buf = render_to_buffer(&mut state, 140, 30);
    let unified_text = buffer_to_text(&unified_buf);
    assert!(
        unified_text.contains("[Moved from src/old.rs:L12-L22 (2 lines edited)]"),
        "expected modified move badge in unified hunk header:\n{unified_text}"
    );

    // Unchanged moved line is dimmed while edited delta line stays full intensity.
    let unchanged_y =
        find_row_containing(&unified_buf, "let mut total = 0.0;").expect("unchanged moved line");
    let edited_y =
        find_row_containing(&unified_buf, ".min(cap * 2.0);").expect("edited delta line");
    assert!(
        row_has_dim_text(&unified_buf, unchanged_y, "let mut total = 0.0;"),
        "unchanged line inside modified move should be dimmed"
    );
    assert!(
        !row_has_dim_text(&unified_buf, edited_y, ".min(cap * 2.0);"),
        "edited delta line inside modified move should NOT be dimmed"
    );

    // Collapse the hunk with `Enter`: body hides, badge remains visible with `[collapsed · ...]`.
    state.handle_key_stroke(special(KeyCode::Enter));
    let collapsed_buf = render_to_buffer(&mut state, 140, 30);
    let collapsed_text = buffer_to_text(&collapsed_buf);
    assert!(collapsed_text.contains("[Moved from src/old.rs:L12-L22 (2 lines edited)]"));
    assert!(collapsed_text.contains("[collapsed"));
    assert!(!collapsed_text.contains(".min(cap * 2.0);"));

    // Toggle to side-by-side (`S`) while collapsed, then expand (`Enter`) in side-by-side!
    state.handle_key_stroke(key('S'));
    let split_collapsed_buf = render_to_buffer(&mut state, 140, 30);
    let split_collapsed_text = buffer_to_text(&split_collapsed_buf);
    assert!(split_collapsed_text.contains("[SPLIT]"));
    assert!(split_collapsed_text.contains("[Moved from src/old.rs:L12-L22 (2 lines edited)]"));
    assert!(split_collapsed_text.contains("[collapsed"));

    state.handle_key_stroke(special(KeyCode::Enter));
    let split_expanded_buf = render_to_buffer(&mut state, 140, 30);
    let split_expanded_text = buffer_to_text(&split_expanded_buf);
    assert!(split_expanded_text.contains("[Moved from src/old.rs:L12-L22 (2 lines edited)]"));
    assert!(split_expanded_text.contains(".min(cap * 2.0);"));

    // Raw diff toggle (`R`) hides move badge and restores full intensity on all lines.
    state.handle_key_stroke(key('R'));
    let raw_buf = render_to_buffer(&mut state, 140, 30);
    let raw_text = buffer_to_text(&raw_buf);
    assert!(raw_text.contains("[RAW]"));
    assert!(!raw_text.contains("Moved from src/old.rs"));
    let raw_unchanged_y =
        find_row_containing(&raw_buf, "let mut total = 0.0;").expect("raw unchanged line");
    assert!(!row_has_dim_text(
        &raw_buf,
        raw_unchanged_y,
        "let mut total = 0.0;"
    ));
}

#[test]
fn exact_moved_code_hunk_renders_unchanged_badge_and_bulk_approves_with_capital_a() {
    let mut state = build_exact_and_modified_move_state(DiffLayout::Unified);
    let exact_file = state
        .report()
        .file_by_path(Path::new("src/exact.rs"))
        .expect("src/exact.rs in report")
        .clone();
    assert_eq!(exact_file.lane, ReviewLane::Mechanical);
    assert_eq!(
        exact_file.mechanical_reason,
        Some(MechanicalReason::MovedCode)
    );
    let exact_hunk_id = exact_file.hunks[0].hunk_id.clone();

    // Expand Mechanical lane in sidebar (`m`), navigate to `src/exact.rs`, and render badge.
    state.handle_key_stroke(key('m'));
    let exact_analysis_idx = state
        .report()
        .files
        .iter()
        .position(|f| f.path == Path::new("src/exact.rs"))
        .expect("exact.rs index");
    state.select_file_by_analysis_index(exact_analysis_idx);

    // Hide sidebar to render full badge on 140x30.
    state.handle_key_stroke(key('s'));
    let buf = render_to_buffer(&mut state, 140, 30);
    let text = buffer_to_text(&buf);
    assert!(
        text.contains("[Moved from src/old.rs:L5-L10 (unchanged)]"),
        "expected exact move badge in hunk header:\n{text}"
    );
    assert!(
        !text.contains("[moved code]"),
        "should not duplicate `[moved code]` when explicit move badge is shown:\n{text}"
    );

    // Toggle to side-by-side (`S`) and confirm exact badge persists.
    state.handle_key_stroke(key('S'));
    let split_buf = render_to_buffer(&mut state, 140, 30);
    let split_text = buffer_to_text(&split_buf);
    assert!(split_text.contains("[Moved from src/old.rs:L5-L10 (unchanged)]"));

    // Press `A` to bulk-approve all Mechanical hunks (including `MovedCode`).
    assert_eq!(
        state.hunk_state(&exact_hunk_id),
        HunkReviewState::Unreviewed
    );
    state.handle_key_stroke(key('A'));
    assert_eq!(state.hunk_state(&exact_hunk_id), HunkReviewState::Approved);
}

#[test]
fn narrow_terminal_preserves_collapsed_indicator_before_move_badge() {
    let mut state = build_exact_and_modified_move_state(DiffLayout::Unified);
    // Focus starts in Diff on row 0 (HunkHeader): a single `Enter` collapses the hunk.
    state.handle_key_stroke(special(KeyCode::Enter));
    let narrow_buf = render_to_buffer(&mut state, 80, 24);
    let narrow_text = buffer_to_text(&narrow_buf);
    assert!(
        narrow_text.contains("[collapsed"),
        "collapsed badge must not be crowded out by long move provenance path on 80-col terminal:\n{narrow_text}"
    );
}
