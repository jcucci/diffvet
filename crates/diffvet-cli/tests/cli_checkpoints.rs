//! End-to-end CLI integration tests for `diffvet checkpoint list|clear`,
//! `diffvet check --since-last`, and `diffvet review --since-last`.

use std::fs;

use diffvet_core::{
    CheckpointInput, CheckpointStore, Config, DiffSource, ReviewComment, RuleEngine, WorkingTree,
};
use serde_json::Value;

#[cfg(test)]
mod helpers {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};
    use std::sync::atomic::{AtomicU64, Ordering};

    pub const SYNTHETIC_STRIPE_KEY: &str = concat!("sk_live_", "51AbCdEfGhIjKlMnOpQrStUvWxYz1234");

    pub struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        pub fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "diffvet-cli-cp-{label}-{}-{id}",
                std::process::id()
            ));
            if path.exists() {
                fs::remove_dir_all(&path).unwrap();
            }
            fs::create_dir_all(&path).unwrap();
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

    pub fn init_git_repo(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        run_git(dir, &["init", "-b", "main"]);
        run_git(dir, &["config", "user.name", "Test Reviewer"]);
        run_git(dir, &["config", "user.email", "reviewer@example.com"]);
        run_git(dir, &["config", "commit.gpgsign", "false"]);
        run_git(dir, &["config", "core.autocrlf", "false"]);
    }

    pub fn run_diffvet(cwd: &Path, xdg_home: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_diffvet"))
            .current_dir(cwd)
            .env("XDG_CONFIG_HOME", xdg_home)
            .env("HOME", xdg_home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .expect("spawn diffvet")
    }

    /// Sets up a Round-1 -> checkpoint -> Round-2 repository fixture for `--since-last` CLI tests
    /// and returns the saved checkpoint ID.
    pub fn setup_round2_repo(repo: &Path) -> String {
        use diffvet_core::{
            CheckpointInput, CheckpointStore, Config, DiffSource, ReviewComment, RuleEngine,
            RuleId, WorkingTree,
        };

        init_git_repo(repo);
        fs::create_dir_all(repo.join("src")).unwrap();

        fs::write(
            repo.join("src/secret.rs"),
            "pub fn k() -> &'static str { \"\" }\n",
        )
        .unwrap();
        fs::write(repo.join("src/fix_me.rs"), "pub fn f() -> i32 { 1 }\n").unwrap();
        fs::write(repo.join("src/still_stub.rs"), "pub fn s() -> i32 { 1 }\n").unwrap();
        run_git(repo, &["add", "."]);
        run_git(repo, &["commit", "-m", "initial"]);

        // Round 1 introduces an error (secret) and two warnings (todo!()).
        fs::write(
            repo.join("src/secret.rs"),
            format!("pub fn k() -> &'static str {{ \"{SYNTHETIC_STRIPE_KEY}\" }}\n"),
        )
        .unwrap();
        fs::write(
            repo.join("src/fix_me.rs"),
            "pub fn f() -> i32 {\n    todo!(\"round 1\")\n}\n",
        )
        .unwrap();
        fs::write(
            repo.join("src/still_stub.rs"),
            "pub fn s() -> i32 {\n    todo!(\"round 1 stub\")\n}\n",
        )
        .unwrap();

        let diff_r1 = WorkingTree::new(repo).load().unwrap();
        let findings_r1 = RuleEngine::with_all_defaults().analyze(&diff_r1, &Config::default());
        assert!(
            findings_r1
                .iter()
                .any(|f| f.rule_id == RuleId::SecEnvOrSecret)
        );

        let store = CheckpointStore::resolve(repo).unwrap();
        let cp = store
            .save(
                &CheckpointInput::new("working tree")
                    .with_findings(findings_r1)
                    .with_comments(vec![ReviewComment::line(
                        "src/fix_me.rs",
                        2,
                        "Return computed constant",
                    )]),
            )
            .unwrap();

        // Round 2: fix `src/fix_me.rs`, edit `src/still_stub.rs` (still a todo!()),
        // leave `src/secret.rs` untouched, and add a clean new file `src/helper.rs`.
        fs::write(
            repo.join("src/fix_me.rs"),
            "pub fn f() -> i32 {\n    42\n}\n",
        )
        .unwrap();
        fs::write(
            repo.join("src/still_stub.rs"),
            "pub fn s() -> i32 {\n    todo!(\"round 2 still stub\")\n}\n",
        )
        .unwrap();
        fs::write(
            repo.join("src/helper.rs"),
            "pub fn helper(v: i32) -> i32 { v * 2 }\n",
        )
        .unwrap();

        cp.id
    }
}

use helpers::{TempDir, init_git_repo, run_diffvet, run_git, setup_round2_repo};

#[test]
fn checkpoint_list_and_clear_cli_lifecycle_and_non_git_error() {
    let tmp = TempDir::new("list-clear");
    let repo = tmp.path().join("repo");
    let xdg = tmp.path().join("xdg");
    let non_git = tmp.path().join("non-git");
    fs::create_dir_all(&xdg).unwrap();
    fs::create_dir_all(&non_git).unwrap();
    init_git_repo(&repo);

    fs::write(repo.join("README.md"), "# demo\n").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "initial"]);

    // Empty state.
    let list_empty = run_diffvet(&repo, &xdg, &["checkpoint", "list"]);
    assert_eq!(list_empty.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&list_empty.stdout),
        "No saved checkpoints.\n"
    );

    let clear_empty = run_diffvet(&repo, &xdg, &["checkpoint", "clear"]);
    assert_eq!(clear_empty.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&clear_empty.stdout),
        "No saved checkpoints to clear.\n"
    );

    // Save two checkpoints and list them.
    let store = CheckpointStore::resolve(&repo).unwrap();
    let cp1 = store
        .save(
            &CheckpointInput::new("working tree")
                .with_comments(vec![ReviewComment::overall("First pass")]),
        )
        .unwrap();
    let cp2 = store.save(&CheckpointInput::new("working tree")).unwrap();

    let list_two = run_diffvet(&repo, &xdg, &["checkpoint", "list"]);
    assert_eq!(list_two.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&list_two.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 3, "stdout:\n{stdout}");
    assert_eq!(lines[0], "Saved checkpoints (2):");
    assert!(
        lines[1].contains(&format!("  {}  [latest]", cp2.id)),
        "newest checkpoint should appear first:\n{stdout}"
    );
    assert!(
        lines[2].contains(&format!("  {}  ", cp1.id)) && !lines[2].contains("[latest]"),
        "older checkpoint should appear second:\n{stdout}"
    );
    assert!(lines[1].contains("branch=main"), "stdout:\n{stdout}");
    assert!(lines[2].contains("1 comment"), "stdout:\n{stdout}");

    // Clear all saved checkpoints.
    let clear_two = run_diffvet(&repo, &xdg, &["checkpoint", "clear"]);
    assert_eq!(clear_two.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&clear_two.stdout),
        "Cleared 2 saved checkpoints.\n"
    );

    let list_after = run_diffvet(&repo, &xdg, &["checkpoint", "list"]);
    assert_eq!(list_after.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&list_after.stdout),
        "No saved checkpoints.\n"
    );

    // Outside git repo -> exit code 2.
    let err_out = run_diffvet(&non_git, &xdg, &["checkpoint", "list"]);
    assert_eq!(err_out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&err_out.stderr).contains("not a git repository"),
        "stderr: {}",
        String::from_utf8_lossy(&err_out.stderr)
    );
}

#[test]
fn check_since_last_outputs_delta_and_resolution_across_formats_and_fail_on() {
    let tmp = TempDir::new("check-since-last");
    let repo = tmp.path().join("repo");
    let xdg = tmp.path().join("xdg");
    fs::create_dir_all(&xdg).unwrap();
    let cp_id = setup_round2_repo(&repo);

    // 1. JSON output includes ONLY Round-2 delta files & findings + accurate checkpoint_resolution.
    let json_out = run_diffvet(&repo, &xdg, &["check", "--since-last", "--format", "json"]);
    assert_eq!(
        json_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&json_out.stdout).expect("valid JSON");
    assert_eq!(
        parsed["source_label"].as_str(),
        Some(format!("since checkpoint {cp_id}").as_str())
    );

    let file_paths: Vec<&str> = parsed["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert!(!file_paths.contains(&"src/secret.rs"));
    assert!(file_paths.contains(&"src/fix_me.rs"));
    assert!(file_paths.contains(&"src/still_stub.rs"));
    assert!(file_paths.contains(&"src/helper.rs"));

    // Only Round-2's `src/still_stub.rs` finding is in the delta findings list.
    let delta_findings = parsed["findings"].as_array().unwrap();
    assert_eq!(delta_findings.len(), 1);
    assert_eq!(
        delta_findings[0]["path"].as_str(),
        Some("src/still_stub.rs")
    );
    assert_eq!(
        delta_findings[0]["rule_id"].as_str(),
        Some("code.stub-or-sleep")
    );

    let res = &parsed["checkpoint_resolution"];
    assert_eq!(res["checkpoint_id"].as_str(), Some(cp_id.as_str()));
    assert_eq!(res["summary"]["total"].as_u64(), Some(4));
    assert_eq!(res["summary"]["resolved"].as_u64(), Some(1));
    assert_eq!(res["summary"]["modified"].as_u64(), Some(2));
    assert_eq!(res["summary"]["unchanged"].as_u64(), Some(1));

    // 2. Human output includes delta header and resolution checklist.
    let human_out = run_diffvet(&repo, &xdg, &["check", "--since-last", "--format", "human"]);
    assert_eq!(human_out.status.code(), Some(0));
    let human = String::from_utf8_lossy(&human_out.stdout);
    assert!(human.contains("Checkpoint Resolution"), "human:\n{human}");
    assert!(human.contains("[RESOLVED ]"), "human:\n{human}");
    assert!(human.contains("[MODIFIED ]"), "human:\n{human}");
    assert!(human.contains("[UNCHANGED]"), "human:\n{human}");

    // 3. Markdown output includes Checkpoint Resolution section.
    let md_out = run_diffvet(
        &repo,
        &xdg,
        &["check", "--since-last", "--format", "markdown"],
    );
    assert_eq!(md_out.status.code(), Some(0));
    let md = String::from_utf8_lossy(&md_out.stdout);
    assert!(md.contains("## Checkpoint Resolution"), "md:\n{md}");
    assert!(md.contains("### Previously Flagged Findings"), "md:\n{md}");
    assert!(md.contains("### Previous Reviewer Comments"), "md:\n{md}");

    // 4. `--fail-on` evaluates against the Round-2 delta findings only:
    //    `warn` fails (exit 1) due to `src/still_stub.rs`, while `error` passes (exit 0) because
    //    `src/secret.rs` was not reintroduced in the Round-2 delta.
    let fail_warn = run_diffvet(&repo, &xdg, &["check", "--since-last", "--fail-on", "warn"]);
    assert_eq!(fail_warn.status.code(), Some(1));
    let pass_error = run_diffvet(
        &repo,
        &xdg,
        &["check", "--since-last", "--fail-on", "error"],
    );
    assert_eq!(pass_error.status.code(), Some(0));
}

#[test]
fn since_last_errors_without_checkpoint_and_works_in_git_worktree() {
    let tmp = TempDir::new("since-last-errors-wt");
    let main_repo = tmp.path().join("main");
    let wt_repo = tmp.path().join("wt");
    let xdg = tmp.path().join("xdg");
    fs::create_dir_all(&xdg).unwrap();
    init_git_repo(&main_repo);

    fs::write(main_repo.join("lib.rs"), "pub fn v() -> i32 { 1 }\n").unwrap();
    run_git(&main_repo, &["add", "."]);
    run_git(&main_repo, &["commit", "-m", "initial"]);

    // Without a checkpoint, both `check --since-last` and `review --since-last` exit 2.
    let check_err = run_diffvet(&main_repo, &xdg, &["check", "--since-last"]);
    assert_eq!(check_err.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&check_err.stderr).contains("no saved review checkpoint"),
        "stderr: {}",
        String::from_utf8_lossy(&check_err.stderr)
    );

    let review_err = run_diffvet(&main_repo, &xdg, &["review", "--since-last"]);
    assert_eq!(review_err.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&review_err.stderr).contains("no saved review checkpoint"),
        "stderr: {}",
        String::from_utf8_lossy(&review_err.stderr)
    );

    // Linked git worktree supports full checkpoint CLI lifecycle independently.
    run_git(
        &main_repo,
        &[
            "worktree",
            "add",
            "-b",
            "feat/round2",
            wt_repo.to_str().unwrap(),
        ],
    );
    fs::write(wt_repo.join("lib.rs"), "pub fn v() -> i32 { todo!() }\n").unwrap();
    let wt_store = CheckpointStore::resolve(&wt_repo).unwrap();
    let wt_findings = RuleEngine::with_all_defaults().analyze(
        &WorkingTree::new(&wt_repo).load().unwrap(),
        &Config::default(),
    );
    wt_store
        .save(&CheckpointInput::new("working tree").with_findings(wt_findings))
        .unwrap();

    // Main repo still has no checkpoints.
    let main_list = run_diffvet(&main_repo, &xdg, &["checkpoint", "list"]);
    assert_eq!(
        String::from_utf8_lossy(&main_list.stdout),
        "No saved checkpoints.\n"
    );

    // Worktree lists its checkpoint, checks resolved delta after fix, and clears cleanly.
    let wt_list = run_diffvet(&wt_repo, &xdg, &["checkpoint", "list"]);
    assert_eq!(wt_list.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&wt_list.stdout).contains("branch=feat/round2"));

    fs::write(wt_repo.join("lib.rs"), "pub fn v() -> i32 { 10 }\n").unwrap();
    let wt_check = run_diffvet(
        &wt_repo,
        &xdg,
        &["check", "--since-last", "--format", "json"],
    );
    assert_eq!(wt_check.status.code(), Some(0));
    let wt_json: Value = serde_json::from_slice(&wt_check.stdout).unwrap();
    assert_eq!(
        wt_json["checkpoint_resolution"]["findings"][0]["status"].as_str(),
        Some("resolved")
    );

    let wt_clear = run_diffvet(&wt_repo, &xdg, &["checkpoint", "clear"]);
    assert_eq!(wt_clear.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&wt_clear.stdout),
        "Cleared 1 saved checkpoint.\n"
    );
}
