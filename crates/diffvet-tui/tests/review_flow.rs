//! Comprehensive state-machine and Ratatui `TestBackend` tests for flow-first review mechanics,
//! inline smell triage, fast commenting, Tree-sitter context expansion, Round-2 `--since-last`
//! overlays, and Gate Verdict compilation/dispatch/checkpointing (Issue #13).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use diffvet_core::{
    CheckpointStore, CommentAnchor, Config, DiffLine, DiffLineKind, DiffSet, FileDiff, FileStatus,
    GateVerdict, Hunk, HunkId, KeyCode, KeyStroke, OutputTarget, PromptStore, RuleEngine,
    parse_unified_diff,
};
use diffvet_tui::{
    ActiveOverlay, AppState, DiffRow, HunkReviewState, ReviewOutcome, ReviewSessionInput,
    SmellTriageState, finalize_verdict_with,
};

mod common;
#[path = "common/input.rs"]
mod input;

#[cfg(test)]
mod helpers {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use diffvet_core::{
        CheckpointResolution, ClipboardProvider, CommentResolution, Config, DiffSet, Finding,
        FindingResolution, KeyCode, KeyModifiers, KeyStroke, ResolutionStatus, ResolutionSummary,
        ReviewComment, RuleEngine, RuleId, RuleSeverity, parse_unified_diff,
    };
    use diffvet_tui::{AppState, ReviewSessionInput};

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

    pub fn sample_multi_lane_patch() -> &'static str {
        concat!(
            "diff --git a/Cargo.toml b/Cargo.toml\n",
            "index 1111111..2222222 100644\n",
            "--- a/Cargo.toml\n",
            "+++ b/Cargo.toml\n",
            "@@ -1,4 +1,4 @@\n",
            " [package]\n",
            " name = \"demo\"\n",
            "-version = \"0.1.0\"\n",
            "+version = \"0.2.0\"\n",
            " edition = \"2024\"\n",
            "diff --git a/package.json b/package.json\n",
            "index 1111111..2222222 100644\n",
            "--- a/package.json\n",
            "+++ b/package.json\n",
            "@@ -1,4 +1,4 @@\n",
            " {\n",
            "   \"name\": \"demo\",\n",
            "-  \"version\": \"1.0.0\"\n",
            "+  \"version\": \"1.1.0\"\n",
            " }\n",
            "diff --git a/src/service.rs b/src/service.rs\n",
            "index 3333333..4444444 100644\n",
            "--- a/src/service.rs\n",
            "+++ b/src/service.rs\n",
            "@@ -1,3 +1,4 @@ fn compute()\n",
            " fn compute(x: i32) -> i32 {\n",
            "-    x + 1\n",
            "+    let doubled = x * 2;\n",
            "+    doubled + 1\n",
            " }\n",
            "@@ -20,3 +21,4 @@ fn helper()\n",
            " fn helper(y: i32) -> i32 {\n",
            "-    y\n",
            "+    let adj = y + 3;\n",
            "+    adj\n",
            " }\n",
            "diff --git a/src/auth.rs b/src/auth.rs\n",
            "index 5555555..6666666 100644\n",
            "--- a/src/auth.rs\n",
            "+++ b/src/auth.rs\n",
            "@@ -1,3 +1,4 @@ fn verify()\n",
            " fn verify(token: &str) -> bool {\n",
            "-    !token.is_empty()\n",
            "+    todo!(\"replace with signature check\");\n",
            "+    !token.is_empty()\n",
            " }\n",
            "@@ -12,2 +13,4 @@ fn refresh()\n",
            " fn refresh() {\n",
            "+    let refreshed = true;\n",
            "+    let _ = refreshed;\n",
            " }\n",
        )
    }

    pub fn build_state(config: Config) -> AppState {
        let files = parse_unified_diff(sample_multi_lane_patch().as_bytes()).unwrap();
        let diff = DiffSet::new("working tree", None, files);
        let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
        let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));
        state.set_elapsed_override(Duration::from_secs(102));
        state
    }

    pub fn sample_round2_resolution() -> CheckpointResolution {
        CheckpointResolution {
            checkpoint_id: "cp-042".to_owned(),
            checkpoint_tree_sha: "abcdef123456".to_owned(),
            checkpoint_created_at: "2026-12-15T12:00:00Z".to_owned(),
            checkpoint_branch: Some("feat/issue-13".to_owned()),
            checkpoint_head_sha: Some("1234567890ab".to_owned()),
            findings: vec![
                FindingResolution {
                    finding: Finding {
                        rule_id: RuleId::CodeStubOrSleep.into(),
                        severity: RuleSeverity::Warn,
                        path: PathBuf::from("src/auth.rs"),
                        line_start: 2,
                        line_end: 2,
                        title: "Stub or placeholder added".to_owned(),
                        explanation: "Contains todo!()".to_owned(),
                        remediation_hint: "Implement logic".to_owned(),
                        hunk_id: None,
                        analyzer: None,
                        category: None,
                    },
                    status: ResolutionStatus::Unchanged,
                    current_path: Some(PathBuf::from("src/auth.rs")),
                    current_line_span: Some((2, 2)),
                    detail: "Unchanged since checkpoint".to_owned(),
                },
                FindingResolution {
                    finding: Finding {
                        rule_id: RuleId::LogVerboseDebug.into(),
                        severity: RuleSeverity::Warn,
                        path: PathBuf::from("src/service.rs"),
                        line_start: 2,
                        line_end: 2,
                        title: "Debug logging removed".to_owned(),
                        explanation: "Removed println!".to_owned(),
                        remediation_hint: "Remove debug logs".to_owned(),
                        hunk_id: None,
                        analyzer: None,
                        category: None,
                    },
                    status: ResolutionStatus::Resolved,
                    current_path: Some(PathBuf::from("src/service.rs")),
                    current_line_span: Some((2, 2)),
                    detail: "No longer triggers".to_owned(),
                },
            ],
            comments: vec![CommentResolution {
                comment: ReviewComment::line("src/service.rs", 22, "Double check helper math"),
                status: ResolutionStatus::Modified,
                current_path: Some(PathBuf::from("src/service.rs")),
                current_line_span: Some((22, 22)),
                detail: "Anchored line modified".to_owned(),
            }],
            summary: ResolutionSummary {
                total: 3,
                resolved: 1,
                modified: 1,
                unchanged: 1,
            },
        }
    }

    pub struct TempDir {
        pub path: PathBuf,
    }

    impl TempDir {
        pub fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "diffvet-tui-flow-{label}-{}-{id}",
                std::process::id()
            ));
            if path.exists() {
                fs::remove_dir_all(&path).unwrap();
            }
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    pub fn init_committed_git_repo(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        let run = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .output()
                .expect("spawn git");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init", "-b", "main"]);
        run(&["config", "user.name", "Test Reviewer"]);
        run(&["config", "user.email", "reviewer@example.com"]);
        run(&["config", "commit.gpgsign", "false"]);
        run(&["config", "core.autocrlf", "false"]);
        fs::write(dir.join("README.md"), "hello\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "init"]);
    }

    pub struct MemoryClipboard {
        pub text: Option<String>,
    }

    impl ClipboardProvider for MemoryClipboard {
        fn copy(&mut self, text: &str) -> diffvet_core::Result<()> {
            self.text = Some(text.to_owned());
            Ok(())
        }
    }
}

use common::{buffer_to_text, render_to_buffer};
use helpers::{
    MemoryClipboard, TempDir, build_state, ctrl, init_committed_git_repo, key,
    sample_multi_lane_patch, sample_round2_resolution,
};
use input::type_text;

#[test]
fn inbox_zero_hunk_approval_collapses_and_advances_across_files_from_home_row() {
    let mut state = build_state(Config::default());
    assert_eq!(state.remaining_unreviewed_hunks(), 6);
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/auth.rs")
    );
    assert_eq!(state.diff_view().active_hunk_index(), Some(0));

    // Approve hunk 0 of `src/auth.rs` with `a`: marks Approved, collapses it, advances to hunk 1.
    let auth_hunk0 = state.report().files[0].hunks[0].hunk_id.clone();
    state.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(state.hunk_state(&auth_hunk0), HunkReviewState::Approved);
    assert!(state.is_hunk_collapsed(&auth_hunk0));
    assert_eq!(state.remaining_unreviewed_hunks(), 5);
    assert_eq!(state.diff_view().active_hunk_index(), Some(1));

    let text_after_first = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    assert!(
        text_after_first.contains("Unreviewed: 5/6"),
        "screen:\n{text_after_first}"
    );
    assert!(
        text_after_first.contains("[✓]"),
        "screen:\n{text_after_first}"
    );
    assert!(
        text_after_first.contains("[collapsed"),
        "screen:\n{text_after_first}"
    );

    // Move back to collapsed hunk 0 and toggle fold via `Enter`.
    state.handle_key_stroke(KeyStroke::char('p'));
    state.handle_key_stroke(key(KeyCode::Enter));
    assert!(!state.is_hunk_collapsed(&auth_hunk0));
    state.handle_key_stroke(key(KeyCode::Enter));
    assert!(state.is_hunk_collapsed(&auth_hunk0));

    // Jump to next unreviewed via `Space` and clear the rest from home row.
    state.handle_key_stroke(key(KeyCode::Space));
    assert_eq!(state.diff_view().active_hunk_index(), Some(1));
    state.handle_key_stroke(KeyStroke::char('a')); // clears auth hunk 1 -> advances to service.rs
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/service.rs")
    );
    state.handle_key_stroke(KeyStroke::char('a')); // service hunk 0
    state.handle_key_stroke(KeyStroke::char('a')); // service hunk 1 -> lands on Mechanical
    assert_eq!(state.remaining_unreviewed_hunks(), 2);

    // Single `A` vaporizes the entire Mechanical lane immediately.
    state.handle_key_stroke(KeyStroke::char('A'));
    assert_eq!(state.remaining_unreviewed_hunks(), 0);
    assert!(!state.show_mechanical());
    let done_text = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    assert!(
        done_text.contains("Unreviewed: 0/6"),
        "screen:\n{done_text}"
    );
    assert!(done_text.contains("Gate Verdict"), "screen:\n{done_text}");
}

#[test]
fn bulk_approve_current_file_and_mechanical_lane_updates_progress_immediately() {
    let mut state = build_state(Config::default());
    assert_eq!(state.remaining_unreviewed_hunks(), 6);

    state.handle_key_stroke(KeyStroke::char('A')); // auth.rs (2 hunks)
    assert_eq!(state.remaining_unreviewed_hunks(), 4);
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/service.rs")
    );

    state.handle_key_stroke(KeyStroke::char('A')); // service.rs (2 hunks)
    assert_eq!(state.remaining_unreviewed_hunks(), 2);

    state.handle_key_stroke(KeyStroke::char('A')); // Mechanical lane (2 files)
    assert_eq!(state.remaining_unreviewed_hunks(), 0);
    let summary = state.session_summary();
    assert_eq!(summary.files_reviewed, 4);
    assert_eq!(summary.mechanical_files_collapsed, 2);
    assert_eq!(summary.mechanical_hunks_collapsed, 2);
}

#[test]
fn inline_smell_triage_keep_and_dismiss_update_ui_hunk_state_and_prompt() {
    let mut state = build_state(Config::default());
    let auth_hunk0 = state.report().files[0].hunks[0].hunk_id.clone();

    assert_eq!(state.report().findings.len(), 1);
    assert_eq!(state.smell_state(0), SmellTriageState::Pending);

    // Press `f` -> keeps finding, marks hunk Commented, renders `[KEPT]` + header badge.
    state.handle_key_stroke(KeyStroke::char('f'));
    assert_eq!(state.smell_state(0), SmellTriageState::Kept);
    assert_eq!(state.kept_smell_count(), 1);
    assert_eq!(state.hunk_state(&auth_hunk0), HunkReviewState::Commented);
    assert_eq!(state.remaining_unreviewed_hunks(), 5);

    let kept_screen = buffer_to_text(&render_to_buffer(&mut state, 120, 28));
    assert!(kept_screen.contains("[KEPT]"), "screen:\n{kept_screen}");
    assert!(kept_screen.contains("[✎]"), "screen:\n{kept_screen}");
    assert!(kept_screen.contains("1 kept"), "screen:\n{kept_screen}");

    // Toggle `f` again -> reverts to Pending and hunk returns to Unreviewed.
    state.handle_key_stroke(KeyStroke::char('f'));
    assert_eq!(state.smell_state(0), SmellTriageState::Pending);
    assert_eq!(state.hunk_state(&auth_hunk0), HunkReviewState::Unreviewed);

    // Press `d` -> marks Dismissed, renders faded `[dismissed]` banner, excluded from prompt.
    state.handle_key_stroke(KeyStroke::char('d'));
    assert_eq!(state.smell_state(0), SmellTriageState::Dismissed);
    assert_eq!(state.dismissed_smell_count(), 1);
    assert_eq!(state.kept_findings().len(), 0);

    let dismissed_screen = buffer_to_text(&render_to_buffer(&mut state, 120, 28));
    assert!(
        dismissed_screen.contains("[dismissed]"),
        "screen:\n{dismissed_screen}"
    );

    // Press `d` again -> restores to Pending.
    state.handle_key_stroke(KeyStroke::char('d'));
    assert_eq!(state.smell_state(0), SmellTriageState::Pending);
}

#[test]
fn fast_commenting_anchors_line_hunk_file_and_overall_notes() {
    let mut state = build_state(Config::default());
    let auth_hunk0 = state.report().files[0].hunks[0].hunk_id.clone();

    let added_row = state
        .diff_view()
        .rows
        .iter()
        .position(|r| {
            matches!(
                r,
                DiffRow::DiffLine {
                    kind: DiffLineKind::Added,
                    new_line_no: Some(2),
                    ..
                }
            )
        })
        .expect("added todo line");
    state.diff_view_mut().jump_to_row(added_row);

    // Line-anchored note (`src/auth.rs:L2-L2`).
    state.handle_key_stroke(KeyStroke::char('c'));
    assert_eq!(state.overlay(), ActiveOverlay::Comment);
    assert_eq!(
        state.comment_composer().unwrap().anchor(),
        &CommentAnchor::LineRange {
            path: PathBuf::from("src/auth.rs"),
            line_start: 2,
            line_end: 2,
        }
    );
    let modal_text = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    assert!(modal_text.contains("Add Comment"), "modal:\n{modal_text}");
    assert!(
        modal_text.contains("src/auth.rs:L2-L2"),
        "modal:\n{modal_text}"
    );

    type_text(&mut state, "Replace todo with HMAC verification");
    state.handle_key_stroke(ctrl('s'));
    assert_eq!(state.overlay(), ActiveOverlay::None);
    assert_eq!(state.comments().len(), 1);
    assert_eq!(state.hunk_state(&auth_hunk0), HunkReviewState::Commented);

    let after_line = buffer_to_text(&render_to_buffer(&mut state, 120, 28));
    assert!(after_line.contains("[NOTE]"), "screen:\n{after_line}");
    assert!(
        after_line.contains("Replace todo with HMAC verification"),
        "screen:\n{after_line}"
    );
    assert!(after_line.contains("1 note"), "screen:\n{after_line}");

    // File-level note (`Tab` from Hunk -> File) and Overall note (`Tab` twice -> Overall).
    state.diff_view_mut().jump_to_row(0);
    state.handle_key_stroke(KeyStroke::char('c'));
    state.handle_key_stroke(key(KeyCode::Tab));
    assert_eq!(
        state.comment_composer().unwrap().anchor(),
        &CommentAnchor::File {
            path: PathBuf::from("src/auth.rs"),
        }
    );
    type_text(&mut state, "Add unit tests for expired tokens");
    state.handle_key_stroke(ctrl('s'));

    state.handle_key_stroke(KeyStroke::char('c'));
    state.handle_key_stroke(key(KeyCode::Tab));
    state.handle_key_stroke(key(KeyCode::Tab));
    assert_eq!(
        state.comment_composer().unwrap().anchor(),
        &CommentAnchor::Overall
    );
    type_text(&mut state, "Run full cargo test suite");
    state.handle_key_stroke(ctrl('s'));
    assert_eq!(state.comments().len(), 3);
}

#[test]
fn inline_comments_support_editing_and_deletion() {
    let mut state = build_state(Config::default());

    state.handle_key_stroke(KeyStroke::char('c'));
    state.handle_key_stroke(key(KeyCode::Tab)); // File anchor
    type_text(&mut state, "Initial file note");
    state.handle_key_stroke(ctrl('s'));
    assert_eq!(state.comments().len(), 1);

    let comment_row = state
        .diff_view()
        .rows
        .iter()
        .position(|r| {
            matches!(
                r,
                DiffRow::InlineComment {
                    hunk_index: None,
                    ..
                }
            )
        })
        .expect("file-level inline comment row");
    state.diff_view_mut().jump_to_row(comment_row);

    // Edit existing comment via `c` (opens in Vim Normal mode; `cc` replaces the line).
    state.handle_key_stroke(KeyStroke::char('c'));
    assert!(state.comment_composer().unwrap().editing_id().is_some());
    let edit_modal = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    assert!(edit_modal.contains("Edit Comment"), "modal:\n{edit_modal}");
    state.handle_key_stroke(KeyStroke::char('c'));
    state.handle_key_stroke(KeyStroke::char('c'));
    type_text(&mut state, "Updated file note");
    state.handle_key_stroke(ctrl('s'));
    assert_eq!(state.comments()[0].comment.body, "Updated file note");

    // Delete inline comment directly with `d`.
    state.diff_view_mut().jump_to_row(comment_row);
    state.handle_key_stroke(KeyStroke::char('d'));
    assert_eq!(state.comments().len(), 0);
}

#[test]
fn on_demand_context_expansion_reveals_treesitter_enclosing_function_and_class() {
    let source = concat!(
        "struct OrderService;\n",
        "\n",
        "impl OrderService {\n",
        "    fn validate(&self) -> bool {\n",
        "        true\n",
        "    }\n",
        "\n",
        "    fn total(&self, qty: u32) -> u32 {\n",
        "        let base = qty * 10;\n",
        "        let discounted = base - 1;\n",
        "        let final_total = discounted + 2;\n",
        "        final_total\n",
        "    }\n",
        "}\n",
    );

    let lines = vec![
        DiffLine {
            kind: DiffLineKind::Context,
            old_line_no: Some(10),
            new_line_no: Some(10),
            content: "        let discounted = base - 1;".to_owned(),
        },
        DiffLine {
            kind: DiffLineKind::Added,
            old_line_no: None,
            new_line_no: Some(11),
            content: "        let final_total = discounted + 2;".to_owned(),
        },
    ];
    let hunk = Hunk {
        id: HunkId::compute(Path::new("src/order.rs"), 10, 1, 10, 2, &lines),
        header: "@@ -10,1 +10,2 @@ impl OrderService".to_owned(),
        section_header: Some("impl OrderService".to_owned()),
        old_start: 10,
        old_count: 1,
        new_start: 10,
        new_count: 2,
        lines,
    };
    let file = FileDiff::new(
        PathBuf::from("src/order.rs"),
        None,
        FileStatus::Modified,
        vec![hunk],
    )
    .with_contents(None, Some(source.as_bytes().to_vec()));

    let diff = DiffSet::new("working tree", None, vec![file]);
    let config = Config::default();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));

    let before_text = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    assert!(!before_text.contains("fn total(&self"));

    // 1st `e`: enclosing Rust function `total`.
    state.handle_key_stroke(KeyStroke::char('e'));
    let expanded_fn = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    assert!(
        expanded_fn.contains("fn total(&self, qty: u32)"),
        "screen:\n{expanded_fn}"
    );
    assert!(
        expanded_fn.contains("ctx: fn total"),
        "screen:\n{expanded_fn}"
    );

    // 2nd `e`: enclosing `impl OrderService` block.
    state.handle_key_stroke(KeyStroke::char('e'));
    let expanded_impl = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    assert!(
        expanded_impl.contains("impl OrderService {"),
        "screen:\n{expanded_impl}"
    );
    assert!(
        expanded_impl.contains("fn validate(&self)"),
        "screen:\n{expanded_impl}"
    );

    // 3rd `e`: remaining surrounding lines to file top, 4th `e`: collapse back.
    state.handle_key_stroke(KeyStroke::char('e'));
    let expanded_all = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    assert!(
        expanded_all.contains("struct OrderService;"),
        "screen:\n{expanded_all}"
    );

    state.handle_key_stroke(KeyStroke::char('e'));
    let collapsed = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    assert!(!collapsed.contains("fn total(&self"));
    assert_eq!(state.status_message(), Some("Collapsed expanded context"));
}

#[test]
fn round2_since_last_banner_and_checklist_overlay_jump_to_tracked_file() {
    let files = parse_unified_diff(sample_multi_lane_patch().as_bytes()).unwrap();
    let diff = DiffSet::new("since checkpoint cp-042", None, files);
    let config = Config::default();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);

    let mut state = AppState::new(
        ReviewSessionInput::new(diff, report, config)
            .with_checkpoint_resolution(sample_round2_resolution()),
    );
    state.set_elapsed_override(Duration::from_secs(45));

    // Compact Round-2 banner renders right below header showing resolved vs remaining items.
    let banner_screen = buffer_to_text(&render_to_buffer(&mut state, 100, 30));
    assert!(
        banner_screen.contains("Round-2"),
        "screen:\n{banner_screen}"
    );
    assert!(banner_screen.contains("cp-042"), "screen:\n{banner_screen}");
    assert!(
        banner_screen.contains("✓ 1 resolved"),
        "screen:\n{banner_screen}"
    );
    assert!(
        banner_screen.contains("~ 1 modified"),
        "screen:\n{banner_screen}"
    );
    assert!(
        banner_screen.contains("○ 1 unchanged"),
        "screen:\n{banner_screen}"
    );
    assert!(
        banner_screen.contains("Double check helper math"),
        "screen:\n{banner_screen}"
    );

    // Open full Round-2 checklist overlay with `r`, select item 2 (`src/service.rs`), press `Enter`.
    state.handle_key_stroke(KeyStroke::char('r'));
    assert_eq!(
        state.overlay(),
        ActiveOverlay::Round2Checklist {
            scroll: 0,
            selected: 0
        }
    );
    let overlay_text = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    assert!(
        overlay_text.contains("Round-2 Checklist: cp-042 (1/3 resolved)"),
        "overlay:\n{overlay_text}"
    );
    let _ = render_to_buffer(&mut state, 28, 9);

    state.handle_key_stroke(KeyStroke::char('j'));
    state.handle_key_stroke(KeyStroke::char('j'));
    state.handle_key_stroke(key(KeyCode::Enter));
    assert_eq!(state.overlay(), ActiveOverlay::None);
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/service.rs")
    );
}

#[test]
fn gate_verdict_routes_via_custom_keybinding_and_previews_both_verdicts() {
    let config = Config::from_toml_str(
        r#"
[output]
default_target = "stdout"

[keybindings]
gate_verdict = "space v"
next_unreviewed = "enter"

[aidlc]
approve_prompt = "Ship it: commit and open PR."
"#,
        Path::new("gate.toml"),
    )
    .unwrap();

    let mut state = build_state(config);

    // `G` jumps to bottom of diff conflict-free.
    state.handle_key_stroke(KeyStroke::char('G'));
    assert_eq!(state.overlay(), ActiveOverlay::None);
    assert_eq!(
        state.diff_view().cursor,
        state.diff_view().rows.len().saturating_sub(1)
    );

    // Keep smell (`f`), add comment (`c`), collapse Mechanical lane.
    state.handle_key_stroke(KeyStroke::char('g'));
    state.handle_key_stroke(KeyStroke::char('g'));
    state.handle_key_stroke(KeyStroke::char('f'));
    state.handle_key_stroke(KeyStroke::char('c'));
    type_text(&mut state, "Replace placeholder with signature validation");
    state.handle_key_stroke(ctrl('s'));
    state.approve_mechanical_lane();

    // Open Gate Verdict via custom chord `space v`.
    state.handle_key_stroke(key(KeyCode::Space));
    state.handle_key_stroke(KeyStroke::char('v'));
    assert_eq!(state.overlay(), ActiveOverlay::GateVerdict);

    let rc_screen = buffer_to_text(&render_to_buffer(&mut state, 110, 32));
    assert!(rc_screen.contains("Gate Verdict"), "screen:\n{rc_screen}");
    assert!(
        rc_screen.contains("2 mechanical collapsed · 1 smell kept · 1 note added"),
        "screen:\n{rc_screen}"
    );
    assert!(
        rc_screen.contains("auto-saves local checkpoint"),
        "screen:\n{rc_screen}"
    );
    assert!(
        rc_screen.contains("Confirmed Automated Findings"),
        "screen:\n{rc_screen}"
    );
    assert!(
        rc_screen.contains("Replace placeholder with signature validation"),
        "screen:\n{rc_screen}"
    );

    // Toggle to APPROVE via `Tab`: live preview switches to custom approve prompt.
    state.handle_key_stroke(key(KeyCode::Tab));
    let approve_screen = buffer_to_text(&render_to_buffer(&mut state, 110, 32));
    assert!(
        approve_screen.contains("Ship it: commit and open PR."),
        "screen:\n{approve_screen}"
    );

    // Switch back to REQUEST_CHANGES (`1`) and confirm (`Enter`).
    state.handle_key_stroke(KeyStroke::char('1'));
    state.handle_key_stroke(key(KeyCode::Enter));
    assert!(state.should_quit());
    let ReviewOutcome::Submitted(submission) = state.into_outcome() else {
        panic!("expected Submitted verdict outcome");
    };
    assert_eq!(submission.verdict, GateVerdict::RequestChanges);
    assert_eq!(submission.kept_findings.len(), 1);
    assert_eq!(submission.comments.len(), 1);
}

#[test]
fn gate_verdict_dispatch_persists_prompt_and_autosaves_checkpoint_only_on_request_changes() {
    let tmp = TempDir::new("gate-dispatch");
    let repo = tmp.path.join("repo");
    init_committed_git_repo(&repo);

    let mut config = Config::default();
    config.output.default_target = OutputTarget::Stdout;
    config.aidlc.approve_prompt = "Ship it: commit and open PR.".to_owned();

    // 1. REQUEST_CHANGES saves prompt, writes stdout, and auto-saves a checkpoint.
    let mut rc_state = build_state(config.clone());
    rc_state.handle_key_stroke(KeyStroke::char('f'));
    rc_state.handle_key_stroke(KeyStroke::char('c'));
    type_text(&mut rc_state, "Verify signature");
    rc_state.handle_key_stroke(ctrl('s'));
    rc_state.handle_key_stroke(KeyStroke::char('v'));
    rc_state.handle_key_stroke(key(KeyCode::Enter));
    let ReviewOutcome::Submitted(rc_submission) = rc_state.into_outcome() else {
        panic!("expected REQUEST_CHANGES submission");
    };

    let prompt_store = PromptStore::resolve(&repo);
    let checkpoint_store = CheckpointStore::resolve(&repo).unwrap();
    let mut stdout_buf = Vec::new();
    let mut clipboard = MemoryClipboard { text: None };

    let rc_result = finalize_verdict_with(
        &rc_submission,
        &config,
        &repo,
        &prompt_store,
        Some(&checkpoint_store),
        &mut stdout_buf,
        &mut clipboard,
    )
    .unwrap();
    assert_eq!(
        String::from_utf8(stdout_buf).unwrap(),
        rc_submission.compiled_prompt.markdown
    );
    assert_eq!(prompt_store.load().unwrap(), rc_submission.compiled_prompt);
    let saved_cp = rc_result
        .saved_checkpoint
        .expect("REQUEST_CHANGES must auto-save local checkpoint");
    assert_eq!(saved_cp.kept_findings.len(), 1);
    assert_eq!(saved_cp.comments.len(), 1);
    assert_eq!(checkpoint_store.list().unwrap().len(), 1);

    // 2. APPROVE dispatches to clipboard and does NOT add another checkpoint.
    config.output.default_target = OutputTarget::Clipboard;
    let mut approve_state = build_state(config.clone());
    approve_state.handle_key_stroke(KeyStroke::char('v'));
    assert_eq!(
        approve_state.gate_verdict_state().unwrap().selected,
        GateVerdict::Approve
    );
    approve_state.handle_key_stroke(key(KeyCode::Enter));
    let ReviewOutcome::Submitted(approve_submission) = approve_state.into_outcome() else {
        panic!("expected APPROVE submission");
    };
    let mut stdout_buf2 = Vec::new();
    let approve_result = finalize_verdict_with(
        &approve_submission,
        &config,
        &repo,
        &prompt_store,
        Some(&checkpoint_store),
        &mut stdout_buf2,
        &mut clipboard,
    )
    .unwrap();
    assert!(approve_result.saved_checkpoint.is_none());
    assert_eq!(
        clipboard.text.as_deref(),
        Some("Ship it: commit and open PR.\n")
    );
    assert_eq!(checkpoint_store.list().unwrap().len(), 1);
}

#[test]
fn handles_file_and_hook_dispatch_and_renders_all_modals_cleanly_on_tiny_terminals() {
    let mut state = build_state(Config::default());

    state.handle_key_stroke(KeyStroke::char('c'));
    assert_eq!(state.overlay(), ActiveOverlay::Comment);
    for (w, h) in [(40, 12), (20, 8), (10, 4), (1, 1)] {
        let _ = render_to_buffer(&mut state, w, h);
    }
    state.handle_key_stroke(key(KeyCode::Esc)); // Insert -> Normal
    state.handle_key_stroke(key(KeyCode::Esc)); // Double-Esc cancels composer

    state.handle_key_stroke(KeyStroke::char('v'));
    assert_eq!(state.overlay(), ActiveOverlay::GateVerdict);
    for (w, h) in [(60, 16), (30, 10), (15, 6), (1, 1)] {
        let _ = render_to_buffer(&mut state, w, h);
    }
    state.handle_key_stroke(key(KeyCode::Enter));
    let ReviewOutcome::Submitted(submission) = state.into_outcome() else {
        panic!("expected Submitted outcome");
    };

    let tmp = TempDir::new("hook-dispatch");
    let prompt_store = PromptStore::new(tmp.path.join("store"));
    let hook_out = tmp.path.join("hook-captured.md");
    let mut cfg = Config::default();
    cfg.output.default_target = OutputTarget::File(PathBuf::from("exported/prompt.md"));
    #[cfg(unix)]
    {
        cfg.aidlc.command_hook = Some(vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            format!("cat > '{}'", hook_out.display()),
        ]);
    }

    let mut stdout = Vec::new();
    let mut clipboard = MemoryClipboard { text: None };
    let res = finalize_verdict_with(
        &submission,
        &cfg,
        &tmp.path,
        &prompt_store,
        None,
        &mut stdout,
        &mut clipboard,
    )
    .unwrap();

    let exported = res.delivery.written_file.expect("written file path");
    assert_eq!(
        fs::read_to_string(&exported).unwrap(),
        submission.compiled_prompt.markdown
    );
    #[cfg(unix)]
    {
        assert!(res.delivery.hook_executed);
        assert_eq!(
            fs::read_to_string(&hook_out).unwrap(),
            submission.compiled_prompt.markdown
        );
    }
}

#[test]
fn regression_keeping_smell_unfolds_collapsed_hunk_and_bulk_approve_preserves_commented() {
    let mut state = build_state(Config::default());
    let auth_hunk0 = state.report().files[0].hunks[0].hunk_id.clone();
    let auth_hunk1 = state.report().files[0].hunks[1].hunk_id.clone();

    // Approve & collapse hunk 0 of `src/auth.rs`, then step back to collapsed hunk 0.
    state.handle_key_stroke(KeyStroke::char('a'));
    assert!(state.is_hunk_collapsed(&auth_hunk0));
    state.handle_key_stroke(KeyStroke::char('p'));
    assert_eq!(state.diff_view().active_hunk_index(), Some(0));

    // Pressing `f` on the collapsed hunk immediately unfolds it in diff_view and shows `[KEPT]`.
    state.handle_key_stroke(KeyStroke::char('f'));
    assert!(!state.is_hunk_collapsed(&auth_hunk0));
    assert_eq!(state.hunk_state(&auth_hunk0), HunkReviewState::Commented);
    let screen = buffer_to_text(&render_to_buffer(&mut state, 110, 28));
    assert!(screen.contains("[KEPT]"), "screen:\n{screen}");
    assert!(!screen.contains("[collapsed"), "screen:\n{screen}");

    // Bulk-approving `src/auth.rs` with `A` approves hunk 1 while preserving hunk 0 as Commented.
    state.handle_key_stroke(KeyStroke::char('A'));
    assert_eq!(state.hunk_state(&auth_hunk0), HunkReviewState::Commented);
    assert!(!state.is_hunk_collapsed(&auth_hunk0));
    assert_eq!(state.hunk_state(&auth_hunk1), HunkReviewState::Approved);
    assert!(state.is_hunk_collapsed(&auth_hunk1));
}

#[test]
fn regression_comment_modal_scrolls_long_lines_and_expanded_context_comments_mark_hunk() {
    let source = concat!(
        "fn calc(x: i32) -> i32 {\n",
        "    let a = x + 1;\n",
        "    let b = a * 2;\n",
        "    b\n",
        "}\n",
    );
    let lines = vec![DiffLine {
        kind: DiffLineKind::Added,
        old_line_no: None,
        new_line_no: Some(3),
        content: "    let b = a * 2;".to_owned(),
    }];
    let hunk = Hunk {
        id: HunkId::compute(Path::new("src/calc.rs"), 3, 0, 3, 1, &lines),
        header: "@@ -2,0 +3,1 @@ fn calc".to_owned(),
        section_header: Some("fn calc".to_owned()),
        old_start: 2,
        old_count: 0,
        new_start: 3,
        new_count: 1,
        lines,
    };
    let hunk_id = hunk.id.clone();
    let file = FileDiff::new(
        PathBuf::from("src/calc.rs"),
        None,
        FileStatus::Modified,
        vec![hunk],
    )
    .with_contents(None, Some(source.as_bytes().to_vec()));
    let diff = DiffSet::new("working tree", None, vec![file]);
    let config = Config::default();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));

    // Expand enclosing function and position cursor on ExpandedContext line 1 (`fn calc`).
    state.handle_key_stroke(KeyStroke::char('e'));
    let expanded_row = state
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
        .expect("expanded line 1");
    state.diff_view_mut().jump_to_row(expanded_row);

    // Open composer, type a long 80-char comment on an 80-col terminal; cursor & tail stay visible.
    state.handle_key_stroke(KeyStroke::char('c'));
    let long_comment =
        "This is a deliberately long review comment verifying horizontal scrolling_TAIL_VISIBLE";
    type_text(&mut state, long_comment);
    let modal = buffer_to_text(&render_to_buffer(&mut state, 80, 24));
    assert!(modal.contains("TAIL_VISIBLE"), "modal:\n{modal}");
    assert!(modal.contains('▎'), "cursor hidden in modal:\n{modal}");

    // Submitting marks the enclosing hunk as `Commented` even though line 1 was expanded context.
    state.handle_key_stroke(ctrl('s'));
    assert_eq!(state.hunk_state(&hunk_id), HunkReviewState::Commented);
}

#[test]
fn regression_round2_jump_unfolds_collapsed_hunk_and_sanitizes_output_and_status() {
    let files = parse_unified_diff(sample_multi_lane_patch().as_bytes()).unwrap();
    let diff = DiffSet::new("since checkpoint cp-042", None, files);
    let mut config = Config::default();
    config.output.default_target = OutputTarget::File(PathBuf::from("out/\x1b[31mSAFE\x1b[0m.md"));
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);

    let mut state = AppState::new(
        ReviewSessionInput::new(diff, report, config)
            .with_checkpoint_resolution(sample_round2_resolution()),
    );

    // Approve & collapse all hunks of `src/service.rs`.
    let service_idx = state
        .report()
        .files
        .iter()
        .position(|f| f.path == Path::new("src/service.rs"))
        .unwrap();
    state.select_file_by_analysis_index(service_idx);
    state.approve_current_file();
    let service_hunk1 = state.report().files[service_idx].hunks[1].hunk_id.clone();
    assert!(state.is_hunk_collapsed(&service_hunk1));

    // Jump via Round-2 checklist to item 2 (`src/service.rs:L22`): must unfold hunk 1 & land on L22!
    state.handle_key_stroke(KeyStroke::char('r'));
    state.handle_key_stroke(KeyStroke::char('j'));
    state.handle_key_stroke(KeyStroke::char('j'));
    state.handle_key_stroke(key(KeyCode::Enter));
    assert!(!state.is_hunk_collapsed(&service_hunk1));
    assert!(matches!(
        state.diff_view().rows.get(state.diff_view().cursor),
        Some(DiffRow::DiffLine {
            new_line_no: Some(22),
            ..
        })
    ));

    // Gate Verdict sanitizes untrusted control escapes in output path and renders cleanly.
    state.handle_key_stroke(KeyStroke::char('v'));
    let gv_text = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    assert!(!gv_text.contains('\x1b'), "ESC leaked:\n{gv_text}");
    assert!(gv_text.contains("SAFE"), "screen:\n{gv_text}");
}

#[test]
fn regression_narrow_terminal_round2_banner_verdict_g_scroll_and_commented_mechanical_visibility() {
    let files = parse_unified_diff(sample_multi_lane_patch().as_bytes()).unwrap();
    let diff = DiffSet::new("since checkpoint", None, files);
    let config = Config::default();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);

    let mut res = sample_round2_resolution();
    res.checkpoint_id = "20261215T120000Z-abcdef1".to_owned();

    let mut state = AppState::new(
        ReviewSessionInput::new(diff, report, config).with_checkpoint_resolution(res),
    );

    // 1. 80-col Round-2 banner truncates long checkpoint ID so all counters & `r checklist` fit.
    let narrow = buffer_to_text(&render_to_buffer(&mut state, 80, 24));
    assert!(narrow.contains("✓ 1 resolved"), "screen:\n{narrow}");
    assert!(narrow.contains("~ 1 modified"), "screen:\n{narrow}");
    assert!(narrow.contains("○ 1 unchanged"), "screen:\n{narrow}");
    assert!(narrow.contains("r checklist"), "screen:\n{narrow}");

    // 2. Commenting on a mechanical file keeps Mechanical visible on `approve_mechanical_lane`.
    let mech_idx = state
        .report()
        .files
        .iter()
        .position(|f| f.lane == diffvet_core::ReviewLane::Mechanical)
        .unwrap();
    state.select_file_by_analysis_index(mech_idx);
    state.handle_key_stroke(KeyStroke::char('c'));
    type_text(&mut state, "Check lockfile bump");
    state.handle_key_stroke(ctrl('s'));
    state.approve_mechanical_lane();
    assert!(state.show_mechanical());

    // 3. Gate Verdict preview supports `G` (bottom) and `g` (top).
    state.handle_key_stroke(KeyStroke::char('v'));
    state.handle_key_stroke(KeyStroke::char('G'));
    let _ = render_to_buffer(&mut state, 80, 14);
    assert!(state.gate_verdict_state().unwrap().preview_scroll > 0);
    state.handle_key_stroke(KeyStroke::char('g'));
    assert_eq!(state.gate_verdict_state().unwrap().preview_scroll, 0);
}

fn mixed_lane_hunks_patch() -> &'static str {
    concat!(
        "diff --git a/src/pipeline.rs b/src/pipeline.rs\n",
        "index 1111111..2222222 100644\n",
        "--- a/src/pipeline.rs\n",
        "+++ b/src/pipeline.rs\n",
        "@@ -1,3 +1,4 @@ fn step_zero()\n",
        " fn step_zero(v: i32) -> i32 {\n",
        "-    v\n",
        "+    let s0 = v + 10;\n",
        "+    s0\n",
        " }\n",
        "@@ -20,3 +21,4 @@ fn step_one()\n",
        " fn step_one(v: i32) -> i32 {\n",
        "-    v\n",
        "+    let s1 = v + 20;\n",
        "+    s1\n",
        " }\n",
        "@@ -40,3 +42,4 @@ fn step_two()\n",
        " fn step_two(v: i32) -> i32 {\n",
        "-    v\n",
        "+    let s2 = v + 30;\n",
        "+    s2\n",
        " }\n",
        "@@ -60,3 +63,4 @@ fn step_three_flagged()\n",
        " fn step_three_flagged(v: i32) -> i32 {\n",
        "-    v\n",
        "+    todo!(\"implement retry backoff\");\n",
        "+    v\n",
        " }\n",
        "@@ -80,3 +84,4 @@ fn step_four()\n",
        " fn step_four(v: i32) -> i32 {\n",
        "-    v\n",
        "+    let s4 = v + 40;\n",
        "+    s4\n",
        " }\n",
    )
}

#[test]
fn regression_approve_hunk_advances_sequentially_in_mixed_lane_file_without_skipping() {
    let files = parse_unified_diff(mixed_lane_hunks_patch().as_bytes()).unwrap();
    let diff = DiffSet::new("working tree", None, files);
    let config = Config::default();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);

    // Confirm mixed hunk lanes (`CoreLogic` before and after a `Flagged` hunk) in a single file.
    let file_lanes: Vec<_> = report.files[0].hunks.iter().map(|h| h.lane).collect();
    assert_eq!(
        file_lanes,
        vec![
            diffvet_core::ReviewLane::CoreLogic,
            diffvet_core::ReviewLane::CoreLogic,
            diffvet_core::ReviewLane::CoreLogic,
            diffvet_core::ReviewLane::Flagged,
            diffvet_core::ReviewLane::CoreLogic,
        ]
    );

    let mut state = AppState::new(ReviewSessionInput::new(
        diff.clone(),
        report.clone(),
        config.clone(),
    ));
    assert_eq!(state.remaining_unreviewed_hunks(), 5);
    assert_eq!(state.diff_view().active_hunk_index(), Some(0));

    // Pressing `a` repeatedly must advance strictly 0 -> 1 -> 2 -> 3 -> 4 (never jumping straight to 3).
    for expected_approved in 0..4usize {
        let hunk_id = state.report().files[0].hunks[expected_approved]
            .hunk_id
            .clone();
        state.handle_key_stroke(KeyStroke::char('a'));

        assert_eq!(state.hunk_state(&hunk_id), HunkReviewState::Approved);
        assert!(state.is_hunk_collapsed(&hunk_id));
        assert_eq!(
            state.diff_view().active_hunk_index(),
            Some(expected_approved + 1),
            "after approving hunk {expected_approved}, expected sequential advance to hunk {}",
            expected_approved + 1
        );
        assert_eq!(
            state.remaining_unreviewed_hunks(),
            5 - (expected_approved + 1)
        );

        let screen = buffer_to_text(&render_to_buffer(&mut state, 110, 28));
        assert!(
            screen.contains(&format!("Unreviewed: {}/5", 5 - (expected_approved + 1))),
            "screen after approving hunk {expected_approved}:\n{screen}"
        );
        assert!(screen.contains("[✓]"), "screen:\n{screen}");
    }

    // Approve final hunk 4 -> all 5 reviewed.
    state.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(state.remaining_unreviewed_hunks(), 0);
    let final_screen = buffer_to_text(&render_to_buffer(&mut state, 110, 28));
    assert!(
        final_screen.contains("Unreviewed: 0/5"),
        "screen:\n{final_screen}"
    );
    assert!(
        final_screen.contains("Gate Verdict"),
        "screen:\n{final_screen}"
    );

    // `Space` (`NextUnreviewed`) and counted `2 Space` must follow the exact same sequential order.
    let mut nav_state = AppState::new(ReviewSessionInput::new(diff, report, config));
    assert_eq!(nav_state.diff_view().active_hunk_index(), Some(0));
    for expected in [1, 2, 3, 4, 0] {
        nav_state.handle_key_stroke(key(KeyCode::Space));
        assert_eq!(
            nav_state.diff_view().active_hunk_index(),
            Some(expected),
            "Space should advance sequentially in mixed-lane file"
        );
    }
    nav_state.handle_key_stroke(KeyStroke::char('2'));
    nav_state.handle_key_stroke(key(KeyCode::Space));
    assert_eq!(nav_state.diff_view().active_hunk_index(), Some(2));
}

#[test]
fn regression_approve_hunk_handles_skipped_approved_commented_inline_rows_and_collapsed_hunks() {
    let files = parse_unified_diff(mixed_lane_hunks_patch().as_bytes()).unwrap();
    let diff = DiffSet::new("working tree", None, files);
    let config = Config::default();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));

    let hunks: Vec<HunkId> = state.report().files[0]
        .hunks
        .iter()
        .map(|h| h.hunk_id.clone())
        .collect();

    // Pre-approve hunk 1, keep smell on flagged hunk 3 (Commented), and fold unreviewed hunk 2.
    state.set_hunk_state(hunks[1].clone(), HunkReviewState::Approved);
    state.handle_key_stroke(KeyStroke::char('n')); // hunk 1
    state.handle_key_stroke(KeyStroke::char('n')); // hunk 2
    state.handle_key_stroke(key(KeyCode::Enter)); // collapse unreviewed hunk 2
    assert!(state.is_hunk_collapsed(&hunks[2]));
    state.handle_key_stroke(KeyStroke::char('n')); // hunk 3 (Flagged)
    state.handle_key_stroke(KeyStroke::char('f')); // keep smell -> hunk 3 becomes Commented
    assert_eq!(state.hunk_state(&hunks[3]), HunkReviewState::Commented);

    // Jump back to hunk 0 and press `a`: skips already-approved hunk 1 and lands on collapsed hunk 2.
    state.handle_key_stroke(KeyStroke::char('g'));
    state.handle_key_stroke(KeyStroke::char('g'));
    assert_eq!(state.diff_view().active_hunk_index(), Some(0));
    state.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(state.diff_view().active_hunk_index(), Some(2));

    // Pressing `a` on collapsed unreviewed hunk 2 skips Commented hunk 3 and lands on hunk 4.
    state.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(state.diff_view().active_hunk_index(), Some(4));

    // Negative check: approving from an `InlineFinding` row inside an earlier Flagged hunk
    // still advances sequentially to the immediately following CoreLogic hunk, not another Flagged hunk.
    let two_flagged_patch = concat!(
        "diff --git a/src/two_flags.rs b/src/two_flags.rs\n",
        "--- a/src/two_flags.rs\n",
        "+++ b/src/two_flags.rs\n",
        "@@ -1,2 +1,3 @@ fn f0()\n",
        " fn f0() {\n",
        "+    todo!(\"first flag\");\n",
        " }\n",
        "@@ -20,3 +21,3 @@ fn f1_core()\n",
        " fn f1_core(x: i32) -> i32 {\n",
        "-    x\n",
        "+    x + 1\n",
        " }\n",
        "@@ -40,2 +41,3 @@ fn f2_flagged()\n",
        " fn f2_flagged() {\n",
        "+    todo!(\"second flag\");\n",
        " }\n",
    );
    let tf_files = parse_unified_diff(two_flagged_patch.as_bytes()).unwrap();
    let tf_diff = DiffSet::new("working tree", None, tf_files);
    let tf_report = RuleEngine::with_all_defaults().analyze_report(&tf_diff, &Config::default());
    let mut tf_state = AppState::new(ReviewSessionInput::new(
        tf_diff,
        tf_report,
        Config::default(),
    ));

    let finding_row = tf_state
        .diff_view()
        .rows
        .iter()
        .position(|r| {
            matches!(
                r,
                DiffRow::InlineFinding {
                    hunk_index: Some(0),
                    ..
                }
            )
        })
        .expect("inline finding in hunk 0");
    tf_state.diff_view_mut().jump_to_row(finding_row);
    tf_state.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(
        tf_state.diff_view().active_hunk_index(),
        Some(1),
        "approving from InlineFinding row in Flagged hunk 0 must land on CoreLogic hunk 1, not jump to Flagged hunk 2"
    );
}

fn cross_file_sidebar_order_patch() -> &'static str {
    concat!(
        "diff --git a/Cargo.toml b/Cargo.toml\n",
        "--- a/Cargo.toml\n",
        "+++ b/Cargo.toml\n",
        "@@ -1,4 +1,4 @@\n",
        " [package]\n",
        " name = \"demo\"\n",
        "-version = \"0.1.0\"\n",
        "+version = \"0.2.0\"\n",
        " edition = \"2024\"\n",
        "diff --git a/src/alpha.rs b/src/alpha.rs\n",
        "--- a/src/alpha.rs\n",
        "+++ b/src/alpha.rs\n",
        "@@ -1,3 +1,3 @@ fn a0()\n",
        " fn a0(x: i32) -> i32 {\n",
        "-    x\n",
        "+    x + 1\n",
        " }\n",
        "@@ -20,3 +20,3 @@ fn a1()\n",
        " fn a1(x: i32) -> i32 {\n",
        "-    x\n",
        "+    x + 2\n",
        " }\n",
        "diff --git a/src/beta.rs b/src/beta.rs\n",
        "--- a/src/beta.rs\n",
        "+++ b/src/beta.rs\n",
        "@@ -1,3 +1,3 @@ fn b0()\n",
        " fn b0(y: i32) -> i32 {\n",
        "-    y\n",
        "+    y + 1\n",
        " }\n",
        "diff --git a/src/auth.rs b/src/auth.rs\n",
        "--- a/src/auth.rs\n",
        "+++ b/src/auth.rs\n",
        "@@ -1,2 +1,4 @@ fn auth0()\n",
        " fn auth0() {\n",
        "+    let ok = true;\n",
        "+    let _ = ok;\n",
        " }\n",
        "@@ -20,2 +22,3 @@ fn auth1()\n",
        " fn auth1() {\n",
        "+    todo!(\"flag auth hunk 1\");\n",
        " }\n",
    )
}

#[test]
fn regression_cross_file_advancement_follows_sidebar_order_and_wraps_only_at_end() {
    let files = parse_unified_diff(cross_file_sidebar_order_patch().as_bytes()).unwrap();
    let diff = DiffSet::new("working tree", None, files);
    let config = Config::default();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));

    let sidebar_paths: Vec<PathBuf> = state
        .visible_file_indices()
        .into_iter()
        .map(|idx| state.report().files[idx].path.clone())
        .collect();
    assert_eq!(
        sidebar_paths,
        vec![
            PathBuf::from("src/auth.rs"),
            PathBuf::from("src/alpha.rs"),
            PathBuf::from("src/beta.rs"),
            PathBuf::from("Cargo.toml"),
        ]
    );

    // Manually jump to `src/alpha.rs` (pos 1), leaving `src/auth.rs` (pos 0) unreviewed.
    let alpha_idx = state.visible_file_indices()[1];
    state.select_file_by_analysis_index(alpha_idx);

    // Approve both hunks of `src/alpha.rs`: finishing hunk 1 must advance forward to `src/beta.rs`
    // (next file in sidebar order), NOT wrap backward to `src/auth.rs`.
    state.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/alpha.rs")
    );
    assert_eq!(state.diff_view().active_hunk_index(), Some(1));

    state.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/beta.rs"),
        "finishing last unreviewed hunk in src/alpha.rs must advance to next sidebar file src/beta.rs"
    );
    assert_eq!(state.diff_view().active_hunk_index(), Some(0));

    let beta_screen = buffer_to_text(&render_to_buffer(&mut state, 110, 28));
    assert!(
        beta_screen.contains("src/beta.rs"),
        "screen:\n{beta_screen}"
    );

    // Bulk-approving `src/beta.rs` with `A` also advances forward to `Cargo.toml` (not `src/auth.rs`).
    state.handle_key_stroke(KeyStroke::char('A'));
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("Cargo.toml")
    );

    // Finishing the final visible file (`Cargo.toml`) wraps cleanly around to `src/auth.rs` hunk 0.
    state.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/auth.rs")
    );
    assert_eq!(state.diff_view().active_hunk_index(), Some(0));

    // And inside `src/auth.rs` (CoreLogic hunk 0 + Flagged hunk 1), `a` advances 0 -> 1 cleanly.
    state.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/auth.rs")
    );
    assert_eq!(state.diff_view().active_hunk_index(), Some(1));
}

#[test]
fn regression_hidden_mechanical_lane_is_never_entered_by_approve_advance() {
    let mut mech_hidden = build_state(Config::default());
    mech_hidden.handle_key_stroke(KeyStroke::char('m'));
    assert!(!mech_hidden.show_mechanical());
    // Clear auth.rs (2 hunks) and service.rs (2 hunks).
    for _ in 0..4 {
        mech_hidden.handle_key_stroke(KeyStroke::char('a'));
    }
    assert_eq!(mech_hidden.remaining_unreviewed_hunks(), 2);
    assert_ne!(
        mech_hidden.selected_file_analysis().unwrap().lane,
        diffvet_core::ReviewLane::Mechanical
    );
    assert!(
        mech_hidden
            .status_message()
            .is_some_and(|msg| msg.contains("mechanical hidden")),
        "expected hidden mechanical status message, got {:?}",
        mech_hidden.status_message()
    );
}

const WORKER_BEFORE: &str = concat!(
    "use std::fmt;\n",
    "use std::collections::HashMap;\n",
    "\n",
    "fn pad_a() -> i32 { 1 }\n",
    "fn pad_b() -> i32 { 2 }\n",
    "fn pad_c() -> i32 { 3 }\n",
    "fn pad_d() -> i32 { 4 }\n",
    "fn pad_e() -> i32 { 5 }\n",
    "\n",
    "fn compute_one(x: i32) -> i32 {\n",
    "    x + 1\n",
    "}\n",
    "\n",
    "fn pad_f() -> i32 { 6 }\n",
    "fn pad_g() -> i32 { 7 }\n",
    "fn pad_h() -> i32 { 8 }\n",
    "fn pad_i() -> i32 { 9 }\n",
    "fn pad_j() -> i32 { 10 }\n",
    "\n",
    "fn format_only(a: i32, b: i32) -> i32 {\n",
    "    a+b\n",
    "}\n",
    "\n",
    "fn pad_k() -> i32 { 11 }\n",
    "fn pad_l() -> i32 { 12 }\n",
    "fn pad_m() -> i32 { 13 }\n",
    "fn pad_n() -> i32 { 14 }\n",
    "fn pad_o() -> i32 { 15 }\n",
    "\n",
    "fn flagged_step(v: i32) -> i32 {\n",
    "    v\n",
    "}\n",
    "\n",
    "fn pad_p() -> i32 { 16 }\n",
    "fn pad_q() -> i32 { 17 }\n",
    "fn pad_r() -> i32 { 18 }\n",
    "fn pad_s() -> i32 { 19 }\n",
    "fn pad_t() -> i32 { 20 }\n",
    "\n",
    "fn final_step(v: i32) -> i32 {\n",
    "    v\n",
    "}\n",
);

const WORKER_AFTER: &str = concat!(
    "use std::collections::HashMap;\n",
    "use std::fmt;\n",
    "\n",
    "fn pad_a() -> i32 { 1 }\n",
    "fn pad_b() -> i32 { 2 }\n",
    "fn pad_c() -> i32 { 3 }\n",
    "fn pad_d() -> i32 { 4 }\n",
    "fn pad_e() -> i32 { 5 }\n",
    "\n",
    "fn compute_one(x: i32) -> i32 {\n",
    "    let out = x + 10;\n",
    "    out\n",
    "}\n",
    "\n",
    "fn pad_f() -> i32 { 6 }\n",
    "fn pad_g() -> i32 { 7 }\n",
    "fn pad_h() -> i32 { 8 }\n",
    "fn pad_i() -> i32 { 9 }\n",
    "fn pad_j() -> i32 { 10 }\n",
    "\n",
    "fn format_only(a: i32, b: i32) -> i32 {\n",
    "    a + b\n",
    "}\n",
    "\n",
    "fn pad_k() -> i32 { 11 }\n",
    "fn pad_l() -> i32 { 12 }\n",
    "fn pad_m() -> i32 { 13 }\n",
    "fn pad_n() -> i32 { 14 }\n",
    "fn pad_o() -> i32 { 15 }\n",
    "\n",
    "fn flagged_step(v: i32) -> i32 {\n",
    "    todo!(\"implement step\");\n",
    "    v\n",
    "}\n",
    "\n",
    "fn pad_p() -> i32 { 16 }\n",
    "fn pad_q() -> i32 { 17 }\n",
    "fn pad_r() -> i32 { 18 }\n",
    "fn pad_s() -> i32 { 19 }\n",
    "fn pad_t() -> i32 { 20 }\n",
    "\n",
    "fn final_step(v: i32) -> i32 {\n",
    "    let res = v * 2;\n",
    "    res\n",
    "}\n",
);

const WORKER_PATCH: &str = concat!(
    "diff --git a/src/worker.rs b/src/worker.rs\n",
    "index 1111111..2222222 100644\n",
    "--- a/src/worker.rs\n",
    "+++ b/src/worker.rs\n",
    "@@ -1,3 +1,3 @@\n",
    "-use std::fmt;\n",
    " use std::collections::HashMap;\n",
    "+use std::fmt;\n",
    " \n",
    "@@ -10,3 +10,4 @@ fn compute_one()\n",
    " fn compute_one(x: i32) -> i32 {\n",
    "-    x + 1\n",
    "+    let out = x + 10;\n",
    "+    out\n",
    " }\n",
    "@@ -20,3 +21,3 @@ fn format_only()\n",
    " fn format_only(a: i32, b: i32) -> i32 {\n",
    "-    a+b\n",
    "+    a + b\n",
    " }\n",
    "@@ -30,3 +31,4 @@ fn flagged_step()\n",
    " fn flagged_step(v: i32) -> i32 {\n",
    "-    v\n",
    "+    todo!(\"implement step\");\n",
    "+    v\n",
    " }\n",
    "@@ -40,3 +42,4 @@ fn final_step()\n",
    " fn final_step(v: i32) -> i32 {\n",
    "-    v\n",
    "+    let res = v * 2;\n",
    "+    res\n",
    " }\n",
    "diff --git a/src/next.rs b/src/next.rs\n",
    "index 3333333..4444444 100644\n",
    "--- a/src/next.rs\n",
    "+++ b/src/next.rs\n",
    "@@ -1,3 +1,3 @@ fn next_fn()\n",
    " fn next_fn(v: i32) -> i32 {\n",
    "-    v\n",
    "+    v + 1\n",
    " }\n",
    "diff --git a/Cargo.toml b/Cargo.toml\n",
    "index 5555555..6666666 100644\n",
    "--- a/Cargo.toml\n",
    "+++ b/Cargo.toml\n",
    "@@ -1,4 +1,4 @@\n",
    " [package]\n",
    " name = \"demo\"\n",
    "-version = \"0.1.0\"\n",
    "+version = \"0.2.0\"\n",
    " edition = \"2024\"\n",
);

const IDENTICAL_HUNKS_SOURCE: &str = concat!(
    "fn helper_top() -> i32 {\n",
    "    let v = 1;\n",
    "    v + 1\n",
    "}\n",
    "fn pad1() {}\n",
    "fn pad2() {}\n",
    "fn pad3() {}\n",
    "fn pad4() {}\n",
    "fn helper_mid() -> i32 {\n",
    "    let v = 1;\n",
    "    v + 1\n",
    "}\n",
    "fn pad5() {}\n",
    "fn pad6() {}\n",
    "fn pad7() {}\n",
    "fn pad8() {}\n",
    "fn helper_collapsed() -> i32 {\n",
    "    let v = 1;\n",
    "    v + 1\n",
    "}\n",
    "fn pad9() {}\n",
    "fn pad10() {}\n",
    "fn pad11() {}\n",
    "fn pad12() {}\n",
    "fn helper_tail() -> i32 {\n",
    "    todo!(\"finish tail\");\n",
    "    1\n",
    "}\n",
);

const IDENTICAL_HUNKS_PATCH: &str = concat!(
    "diff --git a/src/same.rs b/src/same.rs\n",
    "--- a/src/same.rs\n",
    "+++ b/src/same.rs\n",
    "@@ -1,4 +1,4 @@ fn helper_top()\n",
    " fn helper_top() -> i32 {\n",
    "     let v = 1;\n",
    "-    v\n",
    "+    v + 1\n",
    " }\n",
    "@@ -9,4 +9,4 @@ fn helper_mid()\n",
    " fn helper_mid() -> i32 {\n",
    "     let v = 1;\n",
    "-    v\n",
    "+    v + 1\n",
    " }\n",
    "@@ -17,4 +17,4 @@ fn helper_collapsed()\n",
    " fn helper_collapsed() -> i32 {\n",
    "     let v = 1;\n",
    "-    v\n",
    "+    v + 1\n",
    " }\n",
    "@@ -25,3 +25,4 @@ fn helper_tail()\n",
    " fn helper_tail() -> i32 {\n",
    "+    todo!(\"finish tail\");\n",
    "     1\n",
    " }\n",
    "diff --git a/src/second.rs b/src/second.rs\n",
    "--- a/src/second.rs\n",
    "+++ b/src/second.rs\n",
    "@@ -1,3 +1,3 @@ fn second()\n",
    " fn second(x: i32) -> i32 {\n",
    "-    x\n",
    "+    x + 1\n",
    " }\n",
);

#[test]
fn regression_issue_48_mixed_mechanical_hunks_advance_sequentially_with_show_mechanical_toggled() {
    let mut files = parse_unified_diff(WORKER_PATCH.as_bytes()).unwrap();
    files[0].set_contents(
        Some(WORKER_BEFORE.as_bytes().to_vec()),
        Some(WORKER_AFTER.as_bytes().to_vec()),
    );
    let diff = DiffSet::new("working tree", None, files);
    let config = Config::default();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);

    let worker_idx = report
        .files
        .iter()
        .position(|f| f.path == Path::new("src/worker.rs"))
        .unwrap();
    let lanes: Vec<_> = report.files[worker_idx]
        .hunks
        .iter()
        .map(|h| h.lane)
        .collect();
    // Confirm Tree-sitter AST analysis classifies hunks 0 (import-only) and 2 (formatting-only)
    // as Mechanical inside a Flagged file.
    assert_eq!(
        lanes,
        vec![
            diffvet_core::ReviewLane::Mechanical,
            diffvet_core::ReviewLane::CoreLogic,
            diffvet_core::ReviewLane::Mechanical,
            diffvet_core::ReviewLane::Flagged,
            diffvet_core::ReviewLane::CoreLogic,
        ]
    );

    // 1. `show_mechanical = true`: advances 0 -> 1 -> 2 -> 3 -> 4 -> next.rs -> Cargo.toml.
    let mut shown = AppState::new(ReviewSessionInput::new(
        diff.clone(),
        report.clone(),
        config.clone(),
    ));
    for expected in 0..4usize {
        shown.handle_key_stroke(KeyStroke::char('a'));
        assert_eq!(
            shown.selected_file_analysis().unwrap().path,
            Path::new("src/worker.rs")
        );
        assert_eq!(shown.diff_view().active_hunk_index(), Some(expected + 1));
    }
    shown.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(
        shown.file_progress(&shown.report().files[worker_idx]),
        (5, 5)
    );
    assert_eq!(
        shown.selected_file_analysis().unwrap().path,
        Path::new("src/next.rs")
    );
    shown.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(
        shown.selected_file_analysis().unwrap().path,
        Path::new("Cargo.toml")
    );
    shown.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(shown.remaining_unreviewed_hunks(), 0);

    // 2. `show_mechanical = false` (`m`): hides `Cargo.toml` in sidebar while keeping
    // `src/worker.rs` and all 5 rendered hunks visible and sequentially approved with zero skips.
    let mut hidden = AppState::new(ReviewSessionInput::new(diff, report, config));
    hidden.handle_key_stroke(KeyStroke::char('m'));
    assert!(!hidden.show_mechanical());
    assert_eq!(hidden.diff_view().hunk_header_rows.len(), 5);
    assert_eq!(hidden.diff_view().active_hunk_index(), Some(0));

    for expected in 0..4usize {
        let hunk_id = hidden.report().files[worker_idx].hunks[expected]
            .hunk_id
            .clone();
        hidden.handle_key_stroke(KeyStroke::char('a'));
        assert_eq!(hidden.hunk_state(&hunk_id), HunkReviewState::Approved);
        assert!(hidden.is_hunk_collapsed(&hunk_id));
        assert_eq!(
            hidden.selected_file_analysis().unwrap().path,
            Path::new("src/worker.rs")
        );
        assert_eq!(hidden.diff_view().active_hunk_index(), Some(expected + 1));
    }

    hidden.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(
        hidden.file_progress(&hidden.report().files[worker_idx]),
        (5, 5)
    );
    assert_eq!(
        hidden.selected_file_analysis().unwrap().path,
        Path::new("src/next.rs")
    );
    let screen = buffer_to_text(&render_to_buffer(&mut hidden, 110, 28));
    assert!(screen.contains("✓"), "screen:\n{screen}");
    assert!(screen.contains("Unreviewed: 2/7"), "screen:\n{screen}");

    hidden.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(hidden.remaining_unreviewed_hunks(), 1);
    assert_ne!(
        hidden.selected_file_analysis().unwrap().lane,
        diffvet_core::ReviewLane::Mechanical
    );
    assert!(
        hidden
            .status_message()
            .is_some_and(|msg| msg.contains("1 mechanical hidden")),
        "unexpected status: {:?}",
        hidden.status_message()
    );
}

#[test]
fn regression_issue_48_out_of_order_approval_context_expansion_and_identical_hunks_never_abandon_file()
 {
    let mut files = parse_unified_diff(IDENTICAL_HUNKS_PATCH.as_bytes()).unwrap();
    files[0].set_contents(None, Some(IDENTICAL_HUNKS_SOURCE.as_bytes().to_vec()));
    // Identical-body hunks at distinct line numbers must have distinct HunkIds.
    assert_ne!(files[0].hunks[0].id, files[0].hunks[1].id);
    assert_ne!(files[0].hunks[1].id, files[0].hunks[2].id);

    let diff = DiffSet::new("working tree", None, files);
    let config = Config::default();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));

    let same_idx = state
        .report()
        .files
        .iter()
        .position(|f| f.path == Path::new("src/same.rs"))
        .unwrap();
    assert_eq!(state.selected_file_index(), Some(same_idx));

    // Expand context (`e`) on hunk 0, add an inline comment on hunk 1, and fold unreviewed hunk 2.
    state.handle_key_stroke(KeyStroke::char('e'));
    state.handle_key_stroke(KeyStroke::char('n')); // hunk 1
    assert_eq!(state.diff_view().active_hunk_index(), Some(1));
    state.handle_key_stroke(KeyStroke::char('c'));
    type_text(&mut state, "Check helper_mid");
    state.handle_key_stroke(ctrl('s'));

    state.handle_key_stroke(KeyStroke::char('n')); // hunk 2
    assert_eq!(state.diff_view().active_hunk_index(), Some(2));
    state.handle_key_stroke(key(KeyCode::Enter)); // fold unreviewed hunk 2

    // Jump to last hunk (hunk 3) and approve it with `a`: must wrap back to hunk 0 in
    // `src/same.rs` rather than jumping early to `src/second.rs`.
    state.handle_key_stroke(KeyStroke::char('n')); // hunk 3
    assert_eq!(state.diff_view().active_hunk_index(), Some(3));
    state.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/same.rs")
    );
    assert_eq!(state.diff_view().active_hunk_index(), Some(0));

    // Move onto an ExpandedContext row inside hunk 0 and approve: skips commented hunk 1 -> hunk 2.
    let exp_row = state
        .diff_view()
        .rows
        .iter()
        .position(|r| matches!(r, DiffRow::ExpandedContext { hunk_index: 0, .. }))
        .expect("hunk 0 should have expanded context rows");
    state.diff_view_mut().jump_to_row(exp_row);
    assert_eq!(state.diff_view().active_hunk_index(), Some(0));
    state.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/same.rs")
    );
    assert_eq!(state.diff_view().active_hunk_index(), Some(2));

    // Approving folded hunk 2 completes all 4 hunks of `src/same.rs` and advances to `src/second.rs`.
    state.handle_key_stroke(KeyStroke::char('a'));
    assert_eq!(state.file_progress(&state.report().files[same_idx]), (4, 4));
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/second.rs")
    );
    assert_eq!(state.diff_view().active_hunk_index(), Some(0));

    let screen = buffer_to_text(&render_to_buffer(&mut state, 110, 28));
    assert!(screen.contains("Unreviewed: 1/5"), "screen:\n{screen}");
    assert!(screen.contains("src/second.rs"), "screen:\n{screen}");
}

#[test]
fn regression_issue_48_key_repeat_does_not_skip_hunks_on_approve_while_scrolling_repeats() {
    use crossterm::event::{
        KeyCode as CrosstermKeyCode, KeyEvent, KeyEventKind, KeyModifiers as CrosstermModifiers,
    };

    let files = parse_unified_diff(mixed_lane_hunks_patch().as_bytes()).unwrap();
    let diff = DiffSet::new("working tree", None, files);
    let config = Config::default();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));

    let h0 = state.report().files[0].hunks[0].hunk_id.clone();
    let h1 = state.report().files[0].hunks[1].hunk_id.clone();

    // Simulated brief key hold on `a`: Press -> Repeat -> Repeat -> Release.
    state.handle_key_event(KeyEvent::new_with_kind(
        CrosstermKeyCode::Char('a'),
        CrosstermModifiers::NONE,
        KeyEventKind::Press,
    ));
    for _ in 0..3 {
        state.handle_key_event(KeyEvent::new_with_kind(
            CrosstermKeyCode::Char('a'),
            CrosstermModifiers::NONE,
            KeyEventKind::Repeat,
        ));
    }
    state.handle_key_event(KeyEvent::new_with_kind(
        CrosstermKeyCode::Char('a'),
        CrosstermModifiers::NONE,
        KeyEventKind::Release,
    ));

    // Only hunk 0 is approved; hunk 1 stays active and unreviewed in both state and rendered UI.
    assert_eq!(state.hunk_state(&h0), HunkReviewState::Approved);
    assert_eq!(state.hunk_state(&h1), HunkReviewState::Unreviewed);
    assert_eq!(state.diff_view().active_hunk_index(), Some(1));
    assert_eq!(state.remaining_unreviewed_hunks(), 4);

    let screen = buffer_to_text(&render_to_buffer(&mut state, 110, 28));
    assert!(screen.contains("Unreviewed: 4/5"), "screen:\n{screen}");
    assert!(screen.contains("step_one"), "screen:\n{screen}");

    // Key repeat on `j` still scrolls smoothly down the hunk.
    let before_cursor = state.diff_view().cursor;
    state.handle_key_event(KeyEvent::new_with_kind(
        CrosstermKeyCode::Char('j'),
        CrosstermModifiers::NONE,
        KeyEventKind::Repeat,
    ));
    assert_eq!(state.diff_view().cursor, before_cursor + 1);
}

#[test]
fn deep_analyzer_findings_and_warnings_surface_in_tui_and_gate_prompt() {
    let patch = concat!(
        "diff --git a/src/OrderService.cs b/src/OrderService.cs\n",
        "--- a/src/OrderService.cs\n",
        "+++ b/src/OrderService.cs\n",
        "@@ -1,3 +1,5 @@\n",
        " public class OrderService {\n",
        "-    public string Create(string id) => id;\n",
        "+    public int Create(int id) {\n",
        "+        return id;\n",
        "+    }\n",
        " }\n",
    );
    let files = parse_unified_diff(patch.as_bytes()).unwrap();
    let hunk_id = files[0].hunks[0].id.clone();
    let diff = DiffSet::new("working tree", None, files);
    let config = Config::default();

    let findings = vec![diffvet_core::Finding {
        rule_id: diffvet_core::FindingRuleId::External("roslyn.api-breaking-change".to_owned()),
        severity: diffvet_core::RuleSeverity::Error,
        path: PathBuf::from("src/OrderService.cs"),
        line_start: 2,
        line_end: 2,
        title: "Breaking public API change on OrderService.Create".to_owned(),
        explanation: "Parameter type changed from string to int.".to_owned(),
        remediation_hint: "Preserve overload or update callers.".to_owned(),
        hunk_id: Some(hunk_id),
        analyzer: Some("roslyn".to_owned()),
        category: Some(diffvet_core::RuleCategory::Contract),
    }];
    let diagnostics = vec![diffvet_core::AnalyzerDiagnostic {
        analyzer: "mypy".to_owned(),
        level: diffvet_core::AnalyzerDiagnosticLevel::Warn,
        kind: diffvet_core::AnalyzerDiagnosticKind::Timeout,
        message: "analyzer `mypy` timed out after 5000ms".to_owned(),
    }];

    let report = diffvet_core::build_analysis_report_with_analyzers(
        &diff,
        &config,
        findings,
        None,
        &diffvet_core::HeuristicRegistry::with_builtin_defaults(),
        Vec::new(),
        diagnostics,
    );

    let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));
    let initial_screen = buffer_to_text(&render_to_buffer(&mut state, 120, 28));
    assert!(
        initial_screen.contains("roslyn.api-breaking-change"),
        "expected external rule inline in diff pane:\n{initial_screen}"
    );
    assert!(
        initial_screen.contains("Warning: analyzer `mypy` timed out"),
        "expected non-fatal analyzer warning in status bar:\n{initial_screen}"
    );

    // Move to the inline finding, keep it with `f`, open verdict with `v`, and check compiled prompt.
    let finding_row = state
        .diff_view()
        .rows
        .iter()
        .position(|r| matches!(r, diffvet_tui::DiffRow::InlineFinding { .. }))
        .expect("inline sidecar finding row");
    for _ in 0..finding_row {
        state.handle_key_stroke(KeyStroke::char('j'));
    }
    state.handle_key_stroke(KeyStroke::char('f'));
    assert_eq!(state.smell_state(0), SmellTriageState::Kept);

    state.handle_key_stroke(KeyStroke::char('v'));
    let verdict = state.gate_verdict_state().expect("verdict screen open");
    assert!(
        verdict
            .request_changes_prompt
            .markdown
            .contains("roslyn.api-breaking-change"),
        "prompt:\n{}",
        verdict.request_changes_prompt.markdown
    );
    assert!(
        verdict
            .request_changes_prompt
            .markdown
            .contains("Preserve overload or update callers."),
        "prompt:\n{}",
        verdict.request_changes_prompt.markdown
    );
}
