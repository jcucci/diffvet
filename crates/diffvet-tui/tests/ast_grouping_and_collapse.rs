//! Ratatui `TestBackend` & state-machine integration tests for Issue #54:
//! - Foldable re-indented interior summary row (`⋯ N unchanged re-indented lines (press e to expand)`)
//! - Expanding/collapsing re-indented blocks via `e` and `Enter` into dimmed context lines (`≈`)
//! - Exact 1-based line-anchored commenting (`path:Lstart`) on re-indented and grouped lines
//! - Automatic expansion when a smell finding is anchored inside a re-indented interior block
//! - Grouped orphan-delimiter hunks rendered as a single logical review unit (`[grouped +1]`),
//!   single-keypress approval (`a`), and clean `]h`/`Space` navigation
//! - Remappable raw-diff escape hatch (`R` / `[keybindings].toggle_raw_diff`) reflected in `?` help
//!   and diff title (`[RAW]`), restoring raw uncollapsed unified lines and raw slider boundaries.

use std::path::{Path, PathBuf};

use diffvet_core::{
    CommentAnchor, Config, DiffLine, DiffLineKind, DiffSet, FileDiff, FileStatus, Hunk, HunkId,
    KeyAction, KeyCode, KeyModifiers, KeyStroke, RuleEngine,
};
use diffvet_tui::{AppState, DiffRow, HunkReviewState, ReviewSessionInput};

mod common;
#[path = "common/input.rs"]
mod input;

use common::{buffer_to_text, render_to_buffer};
use input::type_text;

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

fn state_from_versions(path: &str, before: &str, after: &str, config: Config) -> AppState {
    let path_buf = PathBuf::from(path);
    let ops = compute_lcs_ops(before, after);
    let hunks = group_ops_into_hunks(&path_buf, &ops, 3);
    let file = FileDiff::new(path_buf, None, FileStatus::Modified, hunks).with_contents(
        Some(before.as_bytes().to_vec()),
        Some(after.as_bytes().to_vec()),
    );
    let diff = DiffSet::new("test", None, vec![file]);
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    AppState::new(ReviewSessionInput::new(diff, report, config))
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

fn key(code: KeyCode) -> KeyStroke {
    KeyStroke {
        modifiers: KeyModifiers::NONE,
        code,
    }
}

fn ctx_line(old: u32, new: u32, content: &str) -> DiffLine {
    DiffLine {
        kind: DiffLineKind::Context,
        old_line_no: Some(old),
        new_line_no: Some(new),
        content: content.to_owned(),
    }
}

fn add_line(new: u32, content: &str) -> DiffLine {
    DiffLine {
        kind: DiffLineKind::Added,
        old_line_no: None,
        new_line_no: Some(new),
        content: content.to_owned(),
    }
}

#[test]
fn wrapped_block_renders_foldable_summary_expands_on_e_and_toggles_raw_on_capital_r() {
    let before = "\
fn process(order: &Order) {
    validate(order);
    charge(order);
    notify(order);
}
";
    let after = "\
fn process(order: &Order) {
    if order.is_valid() {
        validate(order);
        charge(order);
        notify(order);
    }
}
";
    let mut state = state_from_versions("src/order.rs", before, after, Config::default());

    let collapsed_idx = state
        .diff_view()
        .rows
        .iter()
        .position(|r| {
            matches!(
                r,
                DiffRow::CollapsedReindented {
                    line_count: 3,
                    old_line_span: Some((2, 4)),
                    new_line_span: Some((3, 5)),
                    ..
                }
            )
        })
        .expect("should render foldable CollapsedReindented summary row");

    let text_collapsed = buffer_to_text(&render_to_buffer(&mut state, 120, 24));
    assert!(text_collapsed.contains("⋯ 3 unchanged re-indented lines (press e to expand)"));
    assert!(text_collapsed.contains("if order.is_valid()"));
    assert!(!text_collapsed.contains("-    validate(order);"));

    // Expand via `e` -> dimmed context (`≈`), then collapse back via `e`.
    state.diff_view_mut().jump_to_row(collapsed_idx);
    state.handle_key_stroke(KeyStroke::char('e'));
    let text_expanded = buffer_to_text(&render_to_buffer(&mut state, 120, 24));
    assert!(text_expanded.contains("≈        validate(order);"));
    assert!(text_expanded.contains("≈        charge(order);"));
    assert!(text_expanded.contains("≈        notify(order);"));

    state.handle_key_stroke(KeyStroke::char('e'));
    assert!(
        state
            .diff_view()
            .rows
            .iter()
            .any(|r| matches!(r, DiffRow::CollapsedReindented { line_count: 3, .. }))
    );

    // Toggle raw unified diff (`R`) and back.
    assert!(!state.is_raw_diff_mode());
    state.handle_key_stroke(KeyStroke::char('R'));
    assert!(state.is_raw_diff_mode());
    let text_raw = buffer_to_text(&render_to_buffer(&mut state, 120, 24));
    assert!(text_raw.contains("[RAW]"));
    assert!(text_raw.contains("-    validate(order);"));
    assert!(text_raw.contains("+        validate(order);"));

    state.handle_key_stroke(KeyStroke::char('R'));
    assert!(!state.is_raw_diff_mode());
    assert!(
        state
            .diff_view()
            .rows
            .iter()
            .any(|r| matches!(r, DiffRow::CollapsedReindented { line_count: 3, .. }))
    );
}

#[test]
fn commenting_on_expanded_reindented_line_preserves_exact_line_anchor() {
    let before = "fn process(order: &Order) {\n    validate(order);\n    charge(order);\n    notify(order);\n}\n";
    let after = "fn process(order: &Order) {\n    if order.is_valid() {\n        validate(order);\n        charge(order);\n        notify(order);\n    }\n}\n";
    let mut state = state_from_versions("src/order.rs", before, after, Config::default());

    let collapsed_idx = state
        .diff_view()
        .rows
        .iter()
        .position(|r| matches!(r, DiffRow::CollapsedReindented { .. }))
        .expect("collapsed re-indented row");
    state.diff_view_mut().jump_to_row(collapsed_idx);
    state.handle_key_stroke(KeyStroke::char('e'));

    let charge_row = state
        .diff_view()
        .rows
        .iter()
        .position(|r| {
            matches!(
                r,
                DiffRow::ReindentedLine {
                    new_line_no: Some(4),
                    ..
                }
            )
        })
        .expect("charge(order) row at L4");
    state.diff_view_mut().jump_to_row(charge_row);
    state.handle_key_stroke(KeyStroke::char('c'));
    let composer = state.comment_composer().expect("comment composer open");
    assert_eq!(
        composer.anchor(),
        &CommentAnchor::LineRange {
            path: PathBuf::from("src/order.rs"),
            line_start: 4,
            line_end: 4,
        }
    );
    state.handle_key_stroke(key(KeyCode::Esc));
    state.handle_key_stroke(key(KeyCode::Esc));
}

#[test]
fn grouped_orphan_delimiter_hunks_render_together_and_approve_in_one_keypress() {
    let before = "\
fn run(ok: bool) {
    step_1();
    step_2();
    step_3();
    step_4();
    step_5();
    step_6();
    step_7();
    step_8();
}

fn spacer_one() {}
fn spacer_two() {}
fn spacer_three() {}
fn spacer_four() {}

fn unrelated() {
    old_call();
}
";
    let after = "\
fn run(ok: bool) {
    if ok {
    step_1();
    step_2();
    step_3();
    step_4();
    step_5();
    step_6();
    step_7();
    step_8();
    }
}

fn spacer_one() {}
fn spacer_two() {}
fn spacer_three() {}
fn spacer_four() {}

fn unrelated() {
    new_call();
}
";
    let mut state = state_from_versions("src/run.rs", before, after, Config::default());

    // Raw file has 3 hunks: Hunk 0 (`if ok {`), Hunk 1 (orphan `}`), Hunk 2 (`unrelated()`).
    assert_eq!(state.report().files[0].hunks.len(), 3);
    // In AST-grouped mode, Hunk 1 is grouped inside Hunk 0 -> only 2 top-level HunkHeaders!
    assert_eq!(state.diff_view().hunk_header_rows.len(), 2);
    assert!(state.diff_view().rows.iter().any(|r| matches!(
        r,
        DiffRow::GroupedHunkSeparator {
            primary_hunk_index: 0,
            member_hunk_index: 1,
            ..
        }
    )));

    let rendered = buffer_to_text(&render_to_buffer(&mut state, 120, 30));
    assert!(rendered.contains("[grouped +1]"), "rendered:\n{rendered}");
    assert!(
        rendered.contains("┄ grouped closing hunk"),
        "rendered:\n{rendered}"
    );

    // Pressing `]h` jumps straight from the grouped unit (Hunk 0+1) to Hunk 2!
    type_text(&mut state, "]h");
    assert_eq!(state.diff_view().active_hunk_index(), Some(2));
    type_text(&mut state, "[h");
    assert_eq!(state.diff_view().active_hunk_index(), Some(0));

    // Approving (`a`) Hunk 0 approves BOTH Hunk 0 and its grouped orphan Hunk 1 in ONE keypress,
    // and smoothly advances to Hunk 2!
    let id0 = state.report().files[0].hunks[0].hunk_id.clone();
    let id1 = state.report().files[0].hunks[1].hunk_id.clone();
    let id2 = state.report().files[0].hunks[2].hunk_id.clone();
    state.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(state.hunk_state(&id0), HunkReviewState::Approved);
    assert_eq!(state.hunk_state(&id1), HunkReviewState::Approved);
    assert_eq!(state.hunk_state(&id2), HunkReviewState::Unreviewed);
    assert_eq!(state.diff_view().active_hunk_index(), Some(2));

    // Toggling raw mode (`R`) surfaces all 3 raw top-level hunk headers independently.
    state.handle_key_stroke(KeyStroke::char('R'));
    assert_eq!(state.diff_view().hunk_header_rows.len(), 3);
}

#[test]
fn smell_finding_inside_reindented_block_auto_expands_so_findings_are_never_hidden() {
    // When a smell finding (e.g., from an analyzer or custom rule) is anchored to a line inside
    // a re-indented interior block, that block MUST auto-expand so the finding is never hidden!
    let before = "\
fn process(ok: bool) {
    step_one();
    dangerous_call();
    step_two();
}
";
    let after = "\
fn process(ok: bool) {
    if ok {
        step_one();
        dangerous_call();
        step_two();
    }
}
";
    let path_buf = PathBuf::from("src/smell.rs");
    let ops = compute_lcs_ops(before, after);
    let hunks = group_ops_into_hunks(&path_buf, &ops, 3);
    let hunk_id = hunks[0].id.clone();
    let file = FileDiff::new(path_buf.clone(), None, FileStatus::Modified, hunks).with_contents(
        Some(before.as_bytes().to_vec()),
        Some(after.as_bytes().to_vec()),
    );
    let diff = DiffSet::new("test", None, vec![file]);
    let config = Config::default();
    let mut report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    assert_eq!(report.files[0].hunks[0].reindented_blocks.len(), 1);

    // Attach a finding anchored directly to line 4 (`dangerous_call()`, inside the re-indented block).
    let finding_idx = report.findings.len();
    report.findings.push(diffvet_core::Finding {
        rule_id: diffvet_core::RuleId::CodeStubOrSleep.into(),
        severity: diffvet_core::RuleSeverity::Warn,
        path: path_buf,
        line_start: 4,
        line_end: 4,
        title: "Suspicious call inside wrapped block".to_owned(),
        explanation: "Anchored directly to re-indented interior line 4".to_owned(),
        remediation_hint: "Verify behavior".to_owned(),
        hunk_id: Some(hunk_id),
        analyzer: None,
        category: None,
    });
    report.files[0].finding_indices.push(finding_idx);
    report.files[0].hunks[0].finding_indices.push(finding_idx);

    let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));
    assert!(
        state
            .diff_view()
            .rows
            .iter()
            .any(|r| matches!(r, DiffRow::InlineFinding { .. })),
        "smell finding must remain visible inside the diff view"
    );
    assert!(
        !state
            .diff_view()
            .rows
            .iter()
            .any(|r| matches!(r, DiffRow::CollapsedReindented { .. })),
        "re-indented block containing an inline smell finding must auto-expand"
    );
    let rendered = buffer_to_text(&render_to_buffer(&mut state, 120, 24));
    assert!(rendered.contains("Suspicious call inside wrapped block"));
}

#[test]
fn custom_toggle_raw_diff_and_expand_context_keybindings_work_and_update_help_and_summary() {
    let config = Config::from_toml_str(
        "[keybindings]\ntoggle_raw_diff = \"ctrl+r\"\nexpand_context = \"x\"\n",
        Path::new(".diffvet.toml"),
    )
    .unwrap();
    let before = "fn f(ok: bool) {\n    a();\n    b();\n    c();\n}\n";
    let after =
        "fn f(ok: bool) {\n    if ok {\n        a();\n        b();\n        c();\n    }\n}\n";
    let mut state = state_from_versions("src/custom.rs", before, after, config);

    // Summary row reflects custom `expand_context` key (`press x to expand`).
    let rendered = buffer_to_text(&render_to_buffer(&mut state, 120, 24));
    assert!(
        rendered.contains("⋯ 3 unchanged re-indented lines (press x to expand)"),
        "rendered:\n{rendered}"
    );

    // Old default `R` no longer toggles raw diff; remapped `ctrl+r` does.
    state.handle_key_stroke(KeyStroke::char('R'));
    assert!(!state.is_raw_diff_mode());
    state.handle_key_stroke(ctrl('r'));
    assert!(state.is_raw_diff_mode());

    // `?` Help Overlay dynamically lists `toggle_raw_diff` with its remapped `ctrl+r` binding.
    let help_groups = state.keymap().help_groups();
    assert!(
        help_groups.iter().flat_map(|g| &g.entries).any(|entry| {
            entry.action == Some(KeyAction::ToggleRawDiff) && entry.binding == "ctrl+r"
        }),
        "help overlay must display remapped ToggleRawDiff binding"
    );
    state.handle_key_stroke(KeyStroke::char('?'));
    // Scroll to the bottom of the Help Overlay (`G`) so the "View & Session" group is visible.
    state.handle_key_stroke(KeyStroke::char('G'));
    let help_text = buffer_to_text(&render_to_buffer(&mut state, 120, 40));
    assert!(
        help_text.contains("ctrl+r") && help_text.contains("raw uncollapsed"),
        "help overlay:\n{help_text}"
    );
}

#[test]
fn python_semantic_indentation_bug_stays_visible_as_red_green_diff_in_tui() {
    let before = "\
def process(items):
    for item in items:
        validate(item)
    save_all(items)
";
    let after = "\
def process(items):
    for item in items:
        validate(item)
        save_all(items)
";
    let mut state = state_from_versions("worker.py", before, after, Config::default());

    assert!(
        !state.diff_view().rows.iter().any(|r| matches!(
            r,
            DiffRow::CollapsedReindented { .. } | DiffRow::ReindentedLine { .. }
        )),
        "Semantic Python indentation shift must never collapse or dim"
    );

    let rendered = buffer_to_text(&render_to_buffer(&mut state, 120, 24));
    assert!(rendered.contains("-    save_all(items)"));
    assert!(rendered.contains("+        save_all(items)"));
}

#[test]
fn slider_aligned_diff_renders_clean_ast_boundaries_and_raw_mode_shows_original_lines() {
    let before = "fn first() {\n    a();\n}\n\nfn third() {\n    c();\n}\n";
    let after =
        "fn first() {\n    a();\n}\n\nfn second() {\n    b();\n}\n\nfn third() {\n    c();\n}\n";

    // Misaligned Myers-style hunk where `+}` sits at the top of the insertion.
    let lines = vec![
        ctx_line(1, 1, "fn first() {"),
        ctx_line(2, 2, "    a();"),
        add_line(3, "}"),
        add_line(4, ""),
        add_line(5, "fn second() {"),
        add_line(6, "    b();"),
        ctx_line(3, 7, "}"),
    ];
    let path_buf = PathBuf::from("src/slider.rs");
    let hunk_id = HunkId::compute(&path_buf, 1, 3, 1, 7, &lines);
    let hunk = Hunk {
        id: hunk_id,
        header: "@@ -1,3 +1,7 @@".to_owned(),
        section_header: None,
        old_start: 1,
        old_count: 3,
        new_start: 1,
        new_count: 7,
        lines,
    };
    let file = FileDiff::new(path_buf, None, FileStatus::Modified, vec![hunk]).with_contents(
        Some(before.as_bytes().to_vec()),
        Some(after.as_bytes().to_vec()),
    );
    let diff = DiffSet::new("slider-tui", None, vec![file]);
    let config = Config::default();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));

    let collect_diff_lines = |s: &AppState| -> Vec<(DiffLineKind, Option<u32>, String)> {
        s.diff_view()
            .rows
            .iter()
            .filter_map(|row| match row {
                DiffRow::DiffLine {
                    kind,
                    new_line_no,
                    content,
                    ..
                } => Some((*kind, *new_line_no, content.clone())),
                _ => None,
            })
            .collect()
    };

    // Structured mode: slider aligns closing `}` of `first()` as Context at L3 and `}` of `second()` as Added at L7.
    let structured = collect_diff_lines(&state);
    assert_eq!(
        structured[2],
        (DiffLineKind::Context, Some(3), "}".to_owned())
    );
    assert_eq!(
        structured[6],
        (DiffLineKind::Added, Some(7), "}".to_owned())
    );

    // Raw mode (`R`): restores exact raw unshifted unified diff lines.
    state.handle_key_stroke(KeyStroke::char('R'));
    let raw = collect_diff_lines(&state);
    assert_eq!(raw[2], (DiffLineKind::Added, Some(3), "}".to_owned()));
    assert_eq!(raw[6], (DiffLineKind::Context, Some(7), "}".to_owned()));
}
