//! Ratatui `TestBackend` integration tests for opt-in structural Tree-diff mode (`--structural` / `T`).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use diffvet_core::{
    CheckpointResolution, CommentAnchor, CommentResolution, Config, DiffLayout, DiffLineKind,
    DiffSet, FileDiff, FileStatus, KeyAction, KeyCode, KeyModifiers, KeyStroke, ResolutionStatus,
    ResolutionSummary, ReviewComment, RuleEngine, parse_unified_diff,
};
use diffvet_langs::StructuralFallbackReason;
use diffvet_tui::{AppState, DiffRow, FileStructuralDiff, ReviewSessionInput, ui};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

#[expect(
    clippy::expect_used,
    reason = "Integration test render helper panics on TestBackend failure"
)]
fn render_to_string(state: &mut AppState, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("test terminal should initialize");
    terminal
        .draw(|frame| ui::render(frame, state))
        .expect("render should succeed");
    let buf = terminal.backend().buffer();
    let mut lines = Vec::with_capacity(usize::from(height));
    for y in 0..height {
        let mut line = String::with_capacity(usize::from(width));
        for x in 0..width {
            line.push_str(buf[(x, y)].symbol());
        }
        lines.push(line);
    }
    lines.join("\n")
}

#[expect(
    clippy::expect_used,
    reason = "Integration test fixture helper parses static unified diff patch"
)]
fn make_file_diff(file_path: &str, before: &str, after: &str, unified_diff: &str) -> FileDiff {
    let mut files = parse_unified_diff(unified_diff.as_bytes()).expect("patch should parse");
    assert_eq!(files.len(), 1);
    let mut fd = files.remove(0);
    fd.path = PathBuf::from(file_path);
    fd.set_contents(
        Some(before.as_bytes().to_vec()),
        Some(after.as_bytes().to_vec()),
    );
    fd
}

fn refactored_rust_fixture() -> (String, String, String) {
    let before = concat!(
        "fn compute(items: Vec<i32>) -> Vec<i32> {\n",
        "    items.into_iter().map(|x| x * 2).collect()\n",
        "}\n",
    )
    .to_owned();
    let after = concat!(
        "fn compute(items: Vec<i32>) -> Vec<i32> {\n",
        "    items\n",
        "        .into_iter()\n",
        "        .filter(|x| *x > 0)\n",
        "        .map(|x| x * 2)\n",
        "        .collect()\n",
        "}\n",
    )
    .to_owned();
    let patch = concat!(
        "diff --git a/src/chain.rs b/src/chain.rs\n",
        "index 1111111..2222222 100644\n",
        "--- a/src/chain.rs\n",
        "+++ b/src/chain.rs\n",
        "@@ -1,3 +1,7 @@\n",
        " fn compute(items: Vec<i32>) -> Vec<i32> {\n",
        "-    items.into_iter().map(|x| x * 2).collect()\n",
        "+    items\n",
        "+        .into_iter()\n",
        "+        .filter(|x| *x > 0)\n",
        "+        .map(|x| x * 2)\n",
        "+        .collect()\n",
        " }\n",
    )
    .to_owned();
    (before, after, patch)
}

#[test]
fn toggles_structural_mode_live_and_renders_tree_badge_and_unchanged_reformat_markers() {
    let (before, after, patch) = refactored_rust_fixture();
    let fd = make_file_diff("src/chain.rs", &before, &after, &patch);
    let diff = DiffSet::new("working tree", None, vec![fd]);
    let config = Config::default();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);

    let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));
    state.set_elapsed_override(Duration::from_secs(5));
    assert!(!state.is_structural_diff_mode());

    let standard_screen = render_to_string(&mut state, 120, 28);
    assert!(
        !standard_screen.contains("[TREE]"),
        "standard mode should not show [TREE] badge:\n{standard_screen}"
    );

    // Toggle structural mode live with default `T` binding.
    state.handle_key_stroke(KeyStroke::char('T'));
    assert!(state.is_structural_diff_mode());
    assert!(matches!(
        state.selected_file_structural(),
        Some(FileStructuralDiff::Ready(_))
    ));

    let tree_screen = render_to_string(&mut state, 120, 28);
    assert!(
        tree_screen.contains("[TREE]"),
        "structural mode must show [TREE] title badge:\n{tree_screen}"
    );
    assert!(
        tree_screen.contains("≈"),
        "structurally unchanged reformatted chain lines should render with `≈` marker:\n{tree_screen}"
    );
    assert!(
        tree_screen.contains("+.filter") || tree_screen.contains("+        .filter"),
        "novel `.filter` stage should retain `+` diff marker:\n{tree_screen}"
    );

    // Also verify side-by-side split layout (`S`) works cleanly in structural mode!
    state.handle_key_stroke(KeyStroke::char('S'));
    let split_tree_screen = render_to_string(&mut state, 140, 28);
    assert!(
        split_tree_screen.contains("[TREE]") && split_tree_screen.contains("[SPLIT]"),
        "structural + split mode should show both badges:\n{split_tree_screen}"
    );

    // Toggle structural mode back off cleanly.
    state.handle_key_stroke(KeyStroke::char('T'));
    assert!(!state.is_structural_diff_mode());
}

#[test]
fn startup_structural_mode_and_fallback_notices_render_cleanly() {
    // 1. Unsupported language fallback (.txt).
    let txt_patch = concat!(
        "diff --git a/notes.unknownext b/notes.unknownext\n",
        "index 1111111..2222222 100644\n",
        "--- a/notes.unknownext\n",
        "+++ b/notes.unknownext\n",
        "@@ -1,2 +1,2 @@\n",
        "-old line\n",
        "+new line\n",
        " stay\n",
    );
    let txt_fd = make_file_diff(
        "notes.unknownext",
        "old line\nstay\n",
        "new line\nstay\n",
        txt_patch,
    );

    // 2. Parse-error-limit fallback on broken Rust syntax.
    let broken_before = "fn ((( { { let === ;;; )) }\n";
    let broken_after = "fn ((( { { let === ;;; )) } extra\n";
    let broken_patch = concat!(
        "diff --git a/src/broken.rs b/src/broken.rs\n",
        "index 1111111..2222222 100644\n",
        "--- a/src/broken.rs\n",
        "+++ b/src/broken.rs\n",
        "@@ -1 +1 @@\n",
        "-fn ((( { { let === ;;; )) }\n",
        "+fn ((( { { let === ;;; )) } extra\n",
    );
    let broken_fd = make_file_diff("src/broken.rs", broken_before, broken_after, broken_patch);

    // 3. Graph-limit fallback on dense edit with tight configured limit.
    let mut dense_before = String::new();
    let mut dense_after = String::new();
    for i in 0..30 {
        let _ = writeln!(dense_before, "let a{i} = old_call_{i}(x{i});");
        let _ = writeln!(dense_after, "let b{i} = new_call_{i}(y{i}, z{i});");
    }
    let mut dense_patch = String::from(
        "diff --git a/src/dense.rs b/src/dense.rs\nindex 1111111..2222222 100644\n--- a/src/dense.rs\n+++ b/src/dense.rs\n@@ -1,30 +1,30 @@\n",
    );
    for line in dense_before.lines() {
        dense_patch.push('-');
        dense_patch.push_str(line);
        dense_patch.push('\n');
    }
    for line in dense_after.lines() {
        dense_patch.push('+');
        dense_patch.push_str(line);
        dense_patch.push('\n');
    }
    let dense_fd = make_file_diff("src/dense.rs", &dense_before, &dense_after, &dense_patch);

    let diff = DiffSet::new("working tree", None, vec![txt_fd, broken_fd, dense_fd]);
    let mut config = Config::default();
    config.diff.structural_graph_limit = 10;
    config.diff.structural_parse_error_limit = 0;

    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    let mut state =
        AppState::new(ReviewSessionInput::new(diff, report, config).with_structural_mode(true));
    state.set_elapsed_override(Duration::from_secs(1));

    // Check every file triggers its expected fallback reason and renders the fallback banner.
    let mut seen_unsupported = false;
    let mut seen_parse_err = false;
    let mut seen_graph_limit = false;

    for idx in 0..state.report().files.len() {
        state.select_file_by_analysis_index(idx);
        let screen = render_to_string(&mut state, 120, 24);
        assert!(
            screen.contains("[TREE: fallback]"),
            "expected [TREE: fallback] title badge:\n{screen}"
        );
        assert!(
            screen.contains("Structural diff fallback:"),
            "expected subtle fallback notice banner:\n{screen}"
        );
        match state.selected_file_structural_fallback() {
            Some(StructuralFallbackReason::UnsupportedLanguage) => seen_unsupported = true,
            Some(StructuralFallbackReason::ParseErrorLimitExceeded { .. }) => seen_parse_err = true,
            Some(StructuralFallbackReason::GraphLimitExceeded { .. }) => seen_graph_limit = true,
            other => panic!("unexpected structural fallback state: {other:?}"),
        }
    }

    assert!(seen_unsupported, "expected unsupported language fallback");
    assert!(seen_parse_err, "expected parse_error_limit fallback");
    assert!(seen_graph_limit, "expected graph_limit fallback");
}

fn refactored_smell_fixture() -> FileDiff {
    let before = concat!(
        "fn compute(items: Vec<i32>) -> Vec<i32> {\n",
        "    items.into_iter().map(|x| x * 2).collect()\n",
        "}\n",
    );
    let after = concat!(
        "fn compute(items: Vec<i32>) -> Vec<i32> {\n",
        "    items\n",
        "        .into_iter()\n",
        "        .filter(|x| *x > 0)\n",
        "        .map(|x| {\n",
        "            todo!(\"handle overflow\");\n",
        "            x * 2\n",
        "        })\n",
        "        .collect()\n",
        "}\n",
    );
    let patch = concat!(
        "diff --git a/src/smell.rs b/src/smell.rs\n",
        "index 1111111..2222222 100644\n",
        "--- a/src/smell.rs\n",
        "+++ b/src/smell.rs\n",
        "@@ -1,3 +1,10 @@\n",
        " fn compute(items: Vec<i32>) -> Vec<i32> {\n",
        "-    items.into_iter().map(|x| x * 2).collect()\n",
        "+    items\n",
        "+        .into_iter()\n",
        "+        .filter(|x| *x > 0)\n",
        "+        .map(|x| {\n",
        "+            todo!(\"handle overflow\");\n",
        "+            x * 2\n",
        "+        })\n",
        "+        .collect()\n",
        " }\n",
    );
    make_file_diff("src/smell.rs", before, after, patch)
}

#[test]
fn structural_mode_preserves_exact_line_anchors_smell_triage_and_gate_verdict() {
    let fd = refactored_smell_fixture();
    let diff = DiffSet::new("working tree", None, vec![fd]);
    let mut config = Config::default();
    config.ui.diff_layout = DiffLayout::SideBySide;
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    assert!(
        !report.findings.is_empty(),
        "expected `code.stub-or-sleep` smell on line 6 `todo!`"
    );

    let mut state =
        AppState::new(ReviewSessionInput::new(diff, report, config).with_structural_mode(true));
    state.set_elapsed_override(Duration::from_secs(3));
    let _ = render_to_string(&mut state, 140, 28);

    // Move cursor to the row corresponding to after-line 4 (`.filter(|x| *x > 0)`).
    let line4_row = state
        .diff_view()
        .rows
        .iter()
        .position(|row| match row {
            DiffRow::DiffLine { new_line_no, .. } => *new_line_no == Some(4),
            DiffRow::SplitLine { right, .. } => {
                right.as_ref().is_some_and(|c| c.line_no == Some(4))
            }
            _ => false,
        })
        .expect("after-line 4 must exist in structural diff rows");
    state.diff_view_mut().jump_to_row(line4_row);

    // Add a line-anchored comment via `c`, type note, save with `Ctrl+S`.
    state.handle_key_stroke(KeyStroke::char('c'));
    for ch in "Check zero filter boundary".chars() {
        state.handle_key_stroke(KeyStroke::char(ch));
    }
    state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers {
            ctrl: true,
            alt: false,
            shift: false,
        },
        code: KeyCode::Char('s'),
    });

    assert_eq!(state.comments().len(), 1);
    assert_eq!(
        state.comments()[0].comment.anchor,
        CommentAnchor::LineRange {
            path: PathBuf::from("src/smell.rs"),
            line_start: 4,
            line_end: 4,
        }
    );

    // Keep/flag the inline smell (`f`) on the `todo!` finding row (line 6).
    let finding_row = state
        .diff_view()
        .rows
        .iter()
        .position(|row| matches!(row, DiffRow::InlineFinding { .. }))
        .expect("inline finding row must be rendered in structural mode");
    state.diff_view_mut().jump_to_row(finding_row);
    state.handle_key_stroke(KeyStroke::char('f'));
    assert_eq!(state.kept_smell_count(), 1);

    // Open Gate Verdict (`v`) and verify the compiled prompt has exact `src/smell.rs:L4` and `L6` coordinates!
    state.handle_key_stroke(KeyStroke::char('v'));
    let preview = state
        .gate_verdict_state()
        .expect("gate verdict should be open")
        .active_prompt()
        .markdown
        .clone();
    assert!(
        preview.contains("src/smell.rs:L4") && preview.contains("Check zero filter boundary"),
        "compiled prompt must include exact structural line comment coordinate:\n{preview}"
    );
    assert!(
        preview.contains("src/smell.rs:L6") && preview.contains("code.stub-or-sleep"),
        "compiled prompt must include kept smell at exact line 6:\n{preview}"
    );
}

#[test]
fn custom_toggle_structural_diff_keybinding_surfaces_in_help_overlay() {
    let toml_cfg = r#"
[diff]
structural_graph_limit = 150000
structural_parse_error_limit = 2
structural_max_file_bytes = 524288

[keybindings]
toggle_structural_diff = "ctrl+t"
"#;
    let config = Config::from_toml_str(toml_cfg, Path::new(".diffvet.toml"))
        .expect("custom structural config should parse cleanly");
    assert_eq!(config.diff.structural_graph_limit, 150_000);
    assert_eq!(config.diff.structural_parse_error_limit, 2);
    assert_eq!(config.diff.structural_max_file_bytes, 524_288);
    assert_eq!(
        config
            .keybindings
            .get(KeyAction::ToggleStructuralDiff)
            .to_string(),
        "ctrl+t"
    );

    let (before, after, patch) = refactored_rust_fixture();
    let fd = make_file_diff("src/chain.rs", &before, &after, &patch);
    let diff = DiffSet::new("working tree", None, vec![fd]);
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));

    // Help groups must expose the remapped binding.
    let help_groups = state.keymap().help_groups();
    assert!(
        help_groups.iter().flat_map(|g| &g.entries).any(|e| {
            e.action == Some(KeyAction::ToggleStructuralDiff) && e.binding == "ctrl+t"
        }),
        "help overlay must display remapped toggle_structural_diff binding"
    );

    // Pressing `ctrl+t` toggles structural mode on!
    state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers {
            ctrl: true,
            alt: false,
            shift: false,
        },
        code: KeyCode::Char('t'),
    });
    assert!(state.is_structural_diff_mode());
}

#[test]
fn binary_and_patch_only_files_fall_back_gracefully_in_structural_mode() {
    let binary_fd = FileDiff::new(
        PathBuf::from("assets/logo.png"),
        None,
        FileStatus::Binary,
        Vec::new(),
    );
    let patch_only_patch = concat!(
        "diff --git a/src/patch_only.rs b/src/patch_only.rs\n",
        "index 1111111..2222222 100644\n",
        "--- a/src/patch_only.rs\n",
        "+++ b/src/patch_only.rs\n",
        "@@ -1 +1 @@\n",
        "-fn a() {}\n",
        "+fn b() {}\n",
    );
    let mut parsed = parse_unified_diff(patch_only_patch.as_bytes()).unwrap();
    let patch_only_fd = parsed.remove(0);

    let diff = DiffSet::new("stdin patch", None, vec![binary_fd, patch_only_fd]);
    let config = Config::default();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    let mut state =
        AppState::new(ReviewSessionInput::new(diff, report, config).with_structural_mode(true));

    for idx in 0..state.report().files.len() {
        state.select_file_by_analysis_index(idx);
        let screen = render_to_string(&mut state, 100, 20);
        assert!(
            screen.contains("[TREE: fallback]"),
            "expected fallback badge for file {idx}:\n{screen}"
        );
    }
}

#[test]
fn round2_since_last_checkpoint_jump_lands_on_exact_line_in_structural_mode() {
    let (before, after, patch) = refactored_rust_fixture();
    let fd = make_file_diff("src/chain.rs", &before, &after, &patch);
    let diff = DiffSet::new("since checkpoint cp-72", None, vec![fd]);
    let mut config = Config::default();
    config.ui.diff_layout = DiffLayout::SideBySide;
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);

    let resolution = CheckpointResolution {
        checkpoint_id: "cp-72".to_owned(),
        checkpoint_tree_sha: "abcdef1234567890".to_owned(),
        checkpoint_created_at: "2026-12-18T12:00:00Z".to_owned(),
        checkpoint_branch: Some("feat/issue-72".to_owned()),
        checkpoint_head_sha: Some("1234567890abcdef".to_owned()),
        findings: Vec::new(),
        comments: vec![CommentResolution {
            comment: ReviewComment {
                anchor: CommentAnchor::LineRange {
                    path: PathBuf::from("src/chain.rs"),
                    line_start: 4,
                    line_end: 4,
                },
                body: "Verify filter predicate".to_owned(),
                snippet: None,
            },
            status: ResolutionStatus::Modified,
            current_path: Some(PathBuf::from("src/chain.rs")),
            current_line_span: Some((4, 4)),
            detail: "line modified since checkpoint".to_owned(),
        }],
        summary: ResolutionSummary {
            total: 1,
            resolved: 0,
            modified: 1,
            unchanged: 0,
        },
    };

    let mut state = AppState::new(
        ReviewSessionInput::new(diff, report, config)
            .with_checkpoint_resolution(resolution)
            .with_structural_mode(true),
    );
    state.set_elapsed_override(Duration::from_secs(2));
    let screen = render_to_string(&mut state, 140, 28);
    assert!(screen.contains("[TREE]"), "screen:\n{screen}");
    assert!(screen.contains("Round-2"), "screen:\n{screen}");

    // Open Round-2 checklist (`r`) and press `Enter` to jump to the tracked line 4.
    state.handle_key_stroke(KeyStroke::char('r'));
    state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers::NONE,
        code: KeyCode::Enter,
    });

    let landed = &state.diff_view().rows[state.diff_view().cursor];
    let has_line_4 = match landed {
        DiffRow::DiffLine { new_line_no, .. } => *new_line_no == Some(4),
        DiffRow::SplitLine { right, .. } => right.as_ref().is_some_and(|c| c.line_no == Some(4)),
        _ => false,
    };
    assert!(
        has_line_4,
        "expected Round-2 jump in structural mode to land on exact after-line 4, landed on {landed:?}"
    );
}

#[test]
fn blank_lines_in_added_file_do_not_render_as_structurally_unchanged() {
    let after = "fn first() {}\n\nfn second() {}\n";
    let patch = concat!(
        "diff --git a/src/added.rs b/src/added.rs\n",
        "new file mode 100644\n",
        "index 0000000..1111111\n",
        "--- /dev/null\n",
        "+++ b/src/added.rs\n",
        "@@ -0,0 +1,3 @@\n",
        "+fn first() {}\n",
        "+\n",
        "+fn second() {}\n",
    );
    let fd = make_file_diff("src/added.rs", "", after, patch);
    let diff = DiffSet::new("working tree", None, vec![fd]);
    let config = Config::default();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    let mut state =
        AppState::new(ReviewSessionInput::new(diff, report, config).with_structural_mode(true));
    state.set_elapsed_override(Duration::from_secs(1));

    let screen = render_to_string(&mut state, 120, 20);
    assert!(
        screen.contains("[TREE]"),
        "expected [TREE] badge:\n{screen}"
    );
    let FileStructuralDiff::Ready(view) = state
        .selected_file_structural()
        .expect("structural view should be ready")
    else {
        panic!("expected Ready structural view for valid added Rust file");
    };
    assert!(
        !view.is_line_structurally_unchanged(DiffLineKind::Added, None, Some(2)),
        "blank added line 2 must not be reported as structurally unchanged"
    );
    assert!(
        !screen.contains('≈'),
        "added file with blank lines must not render any `≈` unchanged markers:\n{screen}"
    );
}

#[test]
fn raw_diff_mode_takes_precedence_over_structural_mode_and_t_exits_raw() {
    let (before, after, patch) = refactored_rust_fixture();
    let fd = make_file_diff("src/chain.rs", &before, &after, &patch);
    let diff = DiffSet::new("working tree", None, vec![fd]);
    let config = Config::default();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);

    let mut state =
        AppState::new(ReviewSessionInput::new(diff, report, config).with_structural_mode(true));
    state.set_elapsed_override(Duration::from_secs(1));

    let tree_screen = render_to_string(&mut state, 120, 24);
    assert!(tree_screen.contains("[TREE]"), "screen:\n{tree_screen}");
    assert!(tree_screen.contains('≈'), "screen:\n{tree_screen}");

    // Pressing `R` switches to raw unified diff, suppressing `[TREE]` and `≈`.
    state.handle_key_stroke(KeyStroke::char('R'));
    assert!(state.is_raw_diff_mode());
    let raw_screen = render_to_string(&mut state, 120, 24);
    assert!(raw_screen.contains("[RAW]"), "screen:\n{raw_screen}");
    assert!(
        !raw_screen.contains("[TREE]") && !raw_screen.contains('≈'),
        "raw mode must take precedence over structural rendering:\n{raw_screen}"
    );

    // Pressing `R` again restores structural `[TREE]` mode.
    state.handle_key_stroke(KeyStroke::char('R'));
    assert!(!state.is_raw_diff_mode());
    let restored_screen = render_to_string(&mut state, 120, 24);
    assert!(
        restored_screen.contains("[TREE]"),
        "expected [TREE] restored after exiting raw mode:\n{restored_screen}"
    );

    // Turning off structural mode, entering raw mode (`R`), then pressing `T` exits raw into `[TREE]`.
    state.handle_key_stroke(KeyStroke::char('T'));
    assert!(!state.is_structural_diff_mode());
    state.handle_key_stroke(KeyStroke::char('R'));
    assert!(state.is_raw_diff_mode());
    state.handle_key_stroke(KeyStroke::char('T'));
    assert!(state.is_structural_diff_mode());
    assert!(!state.is_raw_diff_mode());
    let exited_raw_screen = render_to_string(&mut state, 120, 24);
    assert!(
        exited_raw_screen.contains("[TREE]") && !exited_raw_screen.contains("[RAW]"),
        "toggling `T` on from raw mode must activate structural view immediately:\n{exited_raw_screen}"
    );
}

#[test]
fn cross_extension_rename_parses_both_sides_in_structural_tui() {
    let before = "export function add(a, b) {\n  return a + b;\n}\n";
    let after = "export function add(a: number, b: number): number {\n  return a + b;\n}\n";
    let patch = concat!(
        "diff --git a/src/math.js b/src/math.ts\n",
        "similarity index 80%\n",
        "rename from src/math.js\n",
        "rename to src/math.ts\n",
        "--- a/src/math.js\n",
        "+++ b/src/math.ts\n",
        "@@ -1,3 +1,3 @@\n",
        "-export function add(a, b) {\n",
        "+export function add(a: number, b: number): number {\n",
        "   return a + b;\n",
        " }\n",
    );
    let mut fd = make_file_diff("src/math.ts", before, after, patch);
    fd.old_path = Some(PathBuf::from("src/math.js"));
    fd.status = FileStatus::Renamed;

    let diff = DiffSet::new("working tree", None, vec![fd]);
    let config = Config::default();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    let mut state =
        AppState::new(ReviewSessionInput::new(diff, report, config).with_structural_mode(true));
    state.set_elapsed_override(Duration::from_secs(1));

    let screen = render_to_string(&mut state, 120, 20);
    assert!(
        screen.contains("[TREE]") && !screen.contains("[TREE: fallback]"),
        "expected cross-extension JS -> TS rename to succeed in structural mode:\n{screen}"
    );
}
