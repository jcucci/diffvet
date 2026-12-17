//! Unit, golden/snapshot, persistence, and delivery tests for the AIDLC prompt compiler.

use std::fs;
use std::path::{Path, PathBuf};

use diffvet_core::{
    AidlcConfig, ClipboardProvider, Config, ConfigLoadOptions, DeliveryOptions, DiffScopeSummary,
    Error, GateVerdict, OutputTarget, PromptInput, PromptStore, REPO_CONFIG_FILE_NAME,
    ReviewComment, RuleId, RuleSeverity, compile_prompt, deliver_prompt_with, format_line_anchor,
};

#[cfg(test)]
mod helpers {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    use diffvet_core::{Finding, RuleId, RuleSeverity};

    pub struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        pub fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "diffvet-prompt-test-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        pub fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    pub fn run_git(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    pub fn sample_finding(
        path: &str,
        line_start: u32,
        line_end: u32,
        severity: RuleSeverity,
        rule_id: RuleId,
        title: &str,
        remediation_hint: &str,
    ) -> Finding {
        Finding {
            rule_id: rule_id.into(),
            severity,
            path: PathBuf::from(path),
            line_start,
            line_end,
            title: title.to_owned(),
            explanation: format!("Explanation for {title}"),
            remediation_hint: remediation_hint.to_owned(),
            hunk_id: None,
            analyzer: None,
            category: None,
        }
    }
}

use helpers::{TempDir, run_git, sample_finding};

#[test]
fn golden_request_changes_full_prompt() {
    let input = PromptInput::request_changes("working tree")
        .with_diff_summary(DiffScopeSummary {
            files_changed: 2,
            lines_added: 24,
            lines_removed: 6,
        })
        .with_findings(vec![
            sample_finding(
                "tests/auth_test.rs",
                40,
                42,
                RuleSeverity::Error,
                RuleId::TestSkippedOrDisabled,
                "Test marked as ignored",
                "Remove the skip/ignore marker and fix the underlying test failure.",
            ),
            sample_finding(
                "src/auth.rs",
                24,
                31,
                RuleSeverity::Warn,
                RuleId::ErrSwallowedCatch,
                "Empty catch block swallows errors",
                "Handle, log, or rethrow the error instead of swallowing it silently.",
            ),
            sample_finding(
                "src/auth.rs",
                12,
                12,
                RuleSeverity::Error,
                RuleId::SecEnvOrSecret,
                "Potential API key detected",
                "Default remediation should be overridden.",
            ),
        ])
        .with_remediation_override(
            RuleId::SecEnvOrSecret,
            "Remove hardcoded credentials and load keys from Vault.",
        )
        .with_comments(vec![
            ReviewComment::hunk(
                "src/auth.rs",
                50,
                62,
                None,
                "Split retry backoff logic into a pure helper so it is easy to test.",
            ),
            ReviewComment::overall(
                "Please run the full integration test suite before requesting re-review.",
            ),
            ReviewComment::file(
                "src/auth.rs",
                "Keep token parsing independent of HTTP framework types.",
            ),
            ReviewComment::line_range(
                "src/auth.rs",
                18,
                22,
                "Reject expired tokens before verifying the signature.\nAlso add a unit test covering clock skew.",
            )
            .with_snippet(
                "// Example markdown fence inside snippet: ```rust\nif token.is_expired(now) {\n    return Err(AuthError::Expired);\n}",
            ),
        ]);

    let compiled = compile_prompt(&input, &AidlcConfig::default());
    assert_eq!(compiled.verdict, GateVerdict::RequestChanges);
    assert_eq!(compiled.scope_label, "working tree");
    assert_eq!(compiled.finding_count, 3);
    assert_eq!(compiled.comment_count, 4);
    assert_eq!(
        compiled.markdown,
        include_str!("golden/request_changes_full.md")
    );
}

#[test]
fn golden_request_changes_custom_templates_without_findings() {
    let config = AidlcConfig {
        request_changes_header: "Team review gate requested follow-ups:".to_owned(),
        request_changes_footer: "Re-run `cargo test` and report what changed.".to_owned(),
        ..AidlcConfig::default()
    };
    let input = PromptInput::request_changes("origin/main...HEAD").with_comments(vec![
        ReviewComment::line(
            "src/billing.rs",
            7,
            "Use checked integer arithmetic when totaling cents.",
        ),
    ]);

    let compiled = compile_prompt(&input, &config);
    assert_eq!(compiled.finding_count, 0);
    assert_eq!(compiled.comment_count, 1);
    assert_eq!(
        compiled.markdown,
        include_str!("golden/request_changes_custom_templates.md")
    );
}

#[test]
fn golden_approve_prompt_honors_layered_config() {
    let dir = TempDir::new("approve-layered");
    let user_cfg = dir.path().join("user-config.toml");
    let repo_dir = dir.path().join("repo");
    fs::create_dir_all(repo_dir.join(".git")).unwrap();

    fs::write(
        &user_cfg,
        "[aidlc]\napprove_prompt = \"User default approve prompt.\"\n",
    )
    .unwrap();
    fs::write(
        repo_dir.join(REPO_CONFIG_FILE_NAME),
        "[aidlc]\napprove_prompt = \"Approved by human reviewer. Stage changes, write a conventional commit, and open a PR.\"\n",
    )
    .unwrap();

    let mut options = ConfigLoadOptions::for_dir(&repo_dir);
    options.user_config_path = Some(user_cfg);
    let loaded = Config::load_with_options(&options).unwrap();

    // Even if findings/comments are attached, APPROVE emits only the configured approve prompt.
    let input = PromptInput::approve("working tree")
        .with_findings(vec![sample_finding(
            "src/lib.rs",
            1,
            1,
            RuleSeverity::Warn,
            RuleId::CodeStubOrSleep,
            "TODO marker",
            "Resolve TODO.",
        )])
        .with_comments(vec![ReviewComment::overall("Ignored on approve")]);

    let compiled = compile_prompt(&input, &loaded.config.aidlc);
    assert_eq!(compiled.verdict, GateVerdict::Approve);
    assert_eq!(compiled.finding_count, 0);
    assert_eq!(compiled.comment_count, 0);
    assert_eq!(compiled.markdown, include_str!("golden/approve_layered.md"));
}

#[test]
fn request_changes_is_deterministic_deduplicated_and_normalizes_anchors() {
    let f1 = sample_finding(
        "src\\sub\\worker.rs",
        20,
        15, // inverted on purpose
        RuleSeverity::Warn,
        RuleId::ErrSwallowedCatch,
        "  Swallowed   error  ",
        "Log or rethrow.",
    );
    // Duplicate of f1 with higher severity and forward slashes: should collapse and keep Error.
    let f1_dup = sample_finding(
        "src/sub/worker.rs",
        15,
        20,
        RuleSeverity::Error,
        RuleId::ErrSwallowedCatch,
        "Swallowed error",
        "Log or rethrow.",
    );
    let f2 = sample_finding(
        "src/a.rs",
        0,
        0, // zero line normalizes to L1-L1
        RuleSeverity::Info,
        RuleId::CodeComplexitySpike,
        "Complex function",
        "Extract helper.",
    );

    let c1 = ReviewComment::line_range("src/sub/worker.rs", 10, 12, "Check timeout bounds.");
    let c1_hunk_dup = ReviewComment::hunk(
        "src\\sub\\worker.rs",
        12,
        10,
        None,
        "  Check timeout bounds.  ",
    );
    let c_empty = ReviewComment::overall("   \n\t  ");
    let c_overall = ReviewComment::overall("Keep diff focused.");
    let c_overall_dup = ReviewComment::overall("  Keep diff focused.\r\n");

    let input_a = PromptInput::request_changes("staged")
        .with_findings(vec![f1.clone(), f2.clone(), f1_dup.clone()])
        .with_comments(vec![
            c1.clone(),
            c_empty.clone(),
            c_overall.clone(),
            c1_hunk_dup.clone(),
            c_overall_dup.clone(),
        ]);

    let input_b = PromptInput::request_changes("staged")
        .with_findings(vec![f1_dup, f2, f1])
        .with_comments(vec![c_overall_dup, c1_hunk_dup, c_empty, c_overall, c1]);

    let compiled_a = compile_prompt(&input_a, &AidlcConfig::default());
    let compiled_b = compile_prompt(&input_b, &AidlcConfig::default());

    assert_eq!(compiled_a, compiled_b);
    assert_eq!(compiled_a.finding_count, 2);
    assert_eq!(compiled_a.comment_count, 2);
    assert!(compiled_a.markdown.contains("`src/a.rs:L1-L1`"));
    assert!(
        compiled_a
            .markdown
            .contains("`src/sub/worker.rs:L15-L20` **[error]**")
    );
    assert!(compiled_a.markdown.contains("`src/sub/worker.rs:L10-L12`"));
    assert!(!compiled_a.markdown.contains('\\'));
    assert_eq!(
        format_line_anchor(Path::new("a\\b.rs"), 9, 4),
        "a/b.rs:L4-L9"
    );
}

#[test]
fn prompt_store_persists_loads_clears_and_resolves_git_repo_worktree_and_standalone() {
    let dir = TempDir::new("store");

    // 1. Standalone directory outside git falls back to `<dir>/.diffvet`.
    let standalone = dir.path().join("standalone");
    fs::create_dir_all(&standalone).unwrap();
    let standalone_store = PromptStore::resolve(&standalone);
    assert_eq!(standalone_store.dir(), standalone.join(".diffvet"));
    assert!(matches!(
        standalone_store.load().unwrap_err(),
        Error::NoSavedPrompt { .. }
    ));

    let prompt = compile_prompt(
        &PromptInput::approve("working tree"),
        &AidlcConfig::default(),
    );
    standalone_store.save(&prompt).unwrap();
    assert!(standalone_store.json_path().is_file());
    assert!(standalone_store.markdown_path().is_file());
    assert_eq!(standalone_store.load().unwrap(), prompt);

    // Removing json falls back cleanly to raw `last-prompt.md`.
    fs::remove_file(standalone_store.json_path()).unwrap();
    let md_only = standalone_store.load().unwrap();
    assert_eq!(md_only.markdown, prompt.markdown);

    // Corrupt json surfaces structured PromptStorage error.
    fs::write(standalone_store.json_path(), "{ not valid json").unwrap();
    assert!(matches!(
        standalone_store.load().unwrap_err(),
        Error::PromptStorage { .. }
    ));

    assert!(standalone_store.clear().unwrap());
    assert!(!standalone_store.clear().unwrap());

    // 2. Real git repo and git worktree resolve into their respective git dirs.
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    run_git(&repo, &["init", "-b", "main"]);
    run_git(&repo, &["config", "user.name", "Test"]);
    run_git(&repo, &["config", "user.email", "test@example.com"]);
    fs::write(repo.join("README.md"), "hello\n").unwrap();
    run_git(&repo, &["add", "README.md"]);
    run_git(&repo, &["commit", "-m", "initial"]);

    let repo_store = PromptStore::resolve(&repo);
    assert_eq!(
        fs::canonicalize(repo_store.dir().parent().unwrap()).unwrap(),
        fs::canonicalize(repo.join(".git")).unwrap()
    );
    repo_store.save(&prompt).unwrap();
    assert_eq!(repo_store.load().unwrap(), prompt);

    // Create a linked git worktree where `.git` is a file (`gitdir: ...`).
    let worktree = dir.path().join("wt");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "feat-wt",
            worktree.to_str().unwrap(),
        ],
    );
    let wt_store = PromptStore::resolve(&worktree);
    assert_ne!(wt_store.dir(), repo_store.dir());
    let wt_prompt = compile_prompt(
        &PromptInput::request_changes("staged")
            .with_comments(vec![ReviewComment::overall("Worktree note")]),
        &AidlcConfig::default(),
    );
    wt_store.save(&wt_prompt).unwrap();
    assert_eq!(wt_store.load().unwrap(), wt_prompt);
    assert_eq!(repo_store.load().unwrap(), prompt);
}

#[derive(Default)]
struct MockClipboard {
    copied: Option<String>,
    fail_with: Option<String>,
}

impl ClipboardProvider for MockClipboard {
    fn copy(&mut self, text: &str) -> diffvet_core::Result<()> {
        if let Some(msg) = &self.fail_with {
            return Err(Error::DeliveryFailed {
                target: "clipboard".to_owned(),
                message: msg.clone(),
            });
        }
        self.copied = Some(text.to_owned());
        Ok(())
    }
}

#[test]
fn delivers_prompts_to_stdout_clipboard_file_and_none() {
    let dir = TempDir::new("delivery");
    let prompt = compile_prompt(
        &PromptInput::request_changes("working tree").with_comments(vec![ReviewComment::line(
            "src/lib.rs",
            3,
            "Add doc comment.",
        )]),
        &AidlcConfig::default(),
    );
    let options = DeliveryOptions::for_dir(dir.path());

    // 1. stdout
    let mut stdout_buf = Vec::new();
    let mut clip = MockClipboard::default();
    let report = deliver_prompt_with(
        &prompt,
        &OutputTarget::Stdout,
        None,
        &options,
        &mut stdout_buf,
        &mut clip,
    )
    .unwrap();
    assert_eq!(report.target, OutputTarget::Stdout);
    assert_eq!(report.written_file, None);
    assert!(!report.hook_executed);
    assert_eq!(String::from_utf8(stdout_buf).unwrap(), prompt.markdown);
    assert!(clip.copied.is_none());

    // 2. clipboard (success + error propagation)
    let mut stdout_buf = Vec::new();
    let report = deliver_prompt_with(
        &prompt,
        &OutputTarget::Clipboard,
        None,
        &options,
        &mut stdout_buf,
        &mut clip,
    )
    .unwrap();
    assert_eq!(report.target, OutputTarget::Clipboard);
    assert_eq!(clip.copied.as_deref(), Some(prompt.markdown.as_str()));

    let mut failing_clip = MockClipboard {
        copied: None,
        fail_with: Some("no display server".to_owned()),
    };
    let clip_err = deliver_prompt_with(
        &prompt,
        &OutputTarget::Clipboard,
        None,
        &options,
        &mut stdout_buf,
        &mut failing_clip,
    )
    .unwrap_err();
    assert!(matches!(clip_err, Error::DeliveryFailed { ref target, .. } if target == "clipboard"));

    // 3. file:<path> creates nested parent directories relative to base_dir
    let rel_target = OutputTarget::File(PathBuf::from("nested/out/last-prompt.md"));
    let report = deliver_prompt_with(
        &prompt,
        &rel_target,
        None,
        &options,
        &mut stdout_buf,
        &mut clip,
    )
    .unwrap();
    let expected_file = dir.path().join("nested/out/last-prompt.md");
    assert_eq!(
        report.written_file.as_deref(),
        Some(expected_file.as_path())
    );
    assert_eq!(fs::read_to_string(&expected_file).unwrap(), prompt.markdown);

    // 4. none target does not write to stdout or clipboard
    let mut stdout_buf = Vec::new();
    let mut fresh_clip = MockClipboard::default();
    let report = deliver_prompt_with(
        &prompt,
        &OutputTarget::None,
        None,
        &options,
        &mut stdout_buf,
        &mut fresh_clip,
    )
    .unwrap();
    assert_eq!(report.target, OutputTarget::None);
    assert_eq!(stdout_buf, b"");
    assert!(fresh_clip.copied.is_none());
}

#[test]
fn delivers_prompts_to_command_hook_and_surfaces_failures() {
    let dir = TempDir::new("delivery-hook");
    let prompt = compile_prompt(
        &PromptInput::request_changes("working tree").with_comments(vec![ReviewComment::line(
            "src/lib.rs",
            3,
            "Add doc comment.",
        )]),
        &AidlcConfig::default(),
    );
    let options = DeliveryOptions::for_dir(dir.path());
    let mut stdout_buf = Vec::new();
    let mut fresh_clip = MockClipboard::default();

    // Command hook (Unix shell verification + missing/failing hook errors)
    #[cfg(unix)]
    {
        let hook = vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "cat > hook_stdin.md && printf '%s|%s' \"$DIFFVET_VERDICT\" \"$DIFFVET_SCOPE\" > hook_env.txt".to_owned(),
        ];
        let report = deliver_prompt_with(
            &prompt,
            &OutputTarget::None,
            Some(&hook),
            &options,
            &mut stdout_buf,
            &mut fresh_clip,
        )
        .unwrap();
        assert!(report.hook_executed);
        assert_eq!(
            fs::read_to_string(dir.path().join("hook_stdin.md")).unwrap(),
            prompt.markdown
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("hook_env.txt")).unwrap(),
            "REQUEST_CHANGES|working tree"
        );

        // `run_hook = false` skips the hook cleanly.
        let mut no_hook_opts = options.clone();
        no_hook_opts.run_hook = false;
        let failing_hook = vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "echo hook-boom >&2; exit 7".to_owned(),
        ];
        let skipped = deliver_prompt_with(
            &prompt,
            &OutputTarget::None,
            Some(&failing_hook),
            &no_hook_opts,
            &mut stdout_buf,
            &mut fresh_clip,
        )
        .unwrap();
        assert!(!skipped.hook_executed);

        // Enabled failing hook returns structured CommandHookFailed with exit code + stderr.
        let err = deliver_prompt_with(
            &prompt,
            &OutputTarget::None,
            Some(&failing_hook),
            &options,
            &mut stdout_buf,
            &mut fresh_clip,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            Error::CommandHookFailed {
                exit_code: Some(7),
                ref stderr,
                ..
            } if stderr.contains("hook-boom")
        ));
    }

    let missing_hook = vec!["diffvet-nonexistent-hook-binary-xyz".to_owned()];
    let missing_err = deliver_prompt_with(
        &prompt,
        &OutputTarget::None,
        Some(&missing_hook),
        &options,
        &mut stdout_buf,
        &mut fresh_clip,
    )
    .unwrap_err();
    assert!(matches!(missing_err, Error::CommandHookFailed { .. }));
}

#[test]
fn approve_prompt_falls_back_to_default_when_programmatically_blank() {
    let config = AidlcConfig {
        approve_prompt: "   \n  ".to_owned(),
        ..AidlcConfig::default()
    };
    let compiled = compile_prompt(&PromptInput::approve("working tree"), &config);
    assert_eq!(
        compiled.markdown,
        format!("{}\n", diffvet_core::config::aidlc::DEFAULT_APPROVE_PROMPT)
    );
}

#[test]
fn prompt_store_rejects_untrusted_gitdir_pointer_outside_valid_git_repo() {
    let dir = TempDir::new("untrusted-gitdir");
    let victim_dir = dir.path().join("victim");
    let untrusted_repo = dir.path().join("untrusted");
    fs::create_dir_all(&victim_dir).unwrap();
    fs::create_dir_all(&untrusted_repo).unwrap();
    fs::write(
        untrusted_repo.join(".git"),
        format!("gitdir: {}\n", victim_dir.display()),
    )
    .unwrap();

    let store = PromptStore::resolve(&untrusted_repo);
    assert_eq!(store.dir(), untrusted_repo.join(".diffvet"));
    assert!(!victim_dir.join("diffvet").exists());
}

struct BrokenPipeWriter;

impl std::io::Write for BrokenPipeWriter {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "broken pipe",
        ))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn stdout_delivery_ignores_broken_pipe() {
    let dir = TempDir::new("broken-pipe");
    let prompt = compile_prompt(
        &PromptInput::approve("working tree"),
        &AidlcConfig::default(),
    );
    let options = DeliveryOptions::for_dir(dir.path());
    let mut writer = BrokenPipeWriter;
    let mut clip = MockClipboard::default();

    let report = deliver_prompt_with(
        &prompt,
        &OutputTarget::Stdout,
        None,
        &options,
        &mut writer,
        &mut clip,
    )
    .unwrap();
    assert_eq!(report.target, OutputTarget::Stdout);
}
