//! Integration tests for local review checkpoints, [`CheckpointDelta`], round-2 resolution
//! tracking, and git worktree compatibility in isolated temporary git repositories.

use std::fs;
use std::path::{Path, PathBuf};

use diffvet_core::{
    CheckpointDelta, CheckpointInput, CheckpointStore, Config, DiffSource, Error, FileStatus,
    ResolutionStatus, ReviewComment, RuleEngine, RuleId, WorkingTree,
};

#[cfg(test)]
mod helpers {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    pub struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        pub fn new(prefix: &str) -> Self {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("diffvet-cp-{prefix}-{}-{id}", std::process::id()));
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

    pub struct TempGitRepo {
        dir: TempDir,
    }

    impl TempGitRepo {
        pub fn init(prefix: &str) -> Self {
            let dir = TempDir::new(prefix);
            let repo = Self { dir };
            repo.git(&["init", "-b", "main"]);
            repo.git(&["config", "user.name", "Diffvet Test"]);
            repo.git(&["config", "user.email", "test@diffvet.local"]);
            repo.git(&["config", "commit.gpgsign", "false"]);
            repo.git(&["config", "core.autocrlf", "false"]);
            repo
        }

        pub fn path(&self) -> &Path {
            self.dir.path()
        }

        pub fn git(&self, args: &[&str]) -> Vec<u8> {
            let output = Command::new("git")
                .arg("-C")
                .arg(self.path())
                .args(args)
                .output()
                .expect("failed to invoke git");
            assert!(
                output.status.success(),
                "git {:?} failed (status {:?}):\nstdout: {}\nstderr: {}",
                args,
                output.status.code(),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
            output.stdout
        }

        pub fn git_str(&self, args: &[&str]) -> String {
            String::from_utf8_lossy(&self.git(args)).into_owned()
        }

        pub fn write_str(&self, rel: &str, content: &str) {
            let full = self.path().join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(full, content).unwrap();
        }

        pub fn remove_file(&self, rel: &str) {
            fs::remove_file(self.path().join(rel)).unwrap();
        }

        pub fn commit_all(&self, message: &str) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-m", message]);
        }
    }
}

use helpers::{TempDir, TempGitRepo};

#[test]
fn save_checkpoint_does_not_mutate_head_index_or_working_tree() {
    let repo = TempGitRepo::init("no-mutate");
    repo.write_str(".gitignore", "ignored.log\n");
    repo.write_str("src/staged.rs", "pub fn staged() -> i32 { 1 }\n");
    repo.write_str("src/unstaged.rs", "pub fn unstaged() -> i32 { 1 }\n");
    repo.write_str("src/to_delete.rs", "pub fn gone() {}\n");
    repo.commit_all("initial commit");

    // Stage one edit, leave another edit unstaged, delete a tracked file, add untracked & ignored files.
    repo.write_str("src/staged.rs", "pub fn staged() -> i32 { 2 }\n");
    repo.git(&["add", "src/staged.rs"]);
    repo.write_str("src/unstaged.rs", "pub fn unstaged() -> i32 { todo!() }\n");
    repo.remove_file("src/to_delete.rs");
    repo.write_str("src/untracked.rs", "pub fn fresh() {}\n");
    repo.write_str("ignored.log", "debug noise\n");

    let head_before = repo.git_str(&["rev-parse", "HEAD"]);
    let index_before = fs::read(repo.path().join(".git/index")).unwrap();
    let cached_diff_before = repo.git_str(&["diff", "--cached"]);
    let status_before = repo.git_str(&["status", "--porcelain"]);

    let diff = WorkingTree::new(repo.path()).load().unwrap();
    let findings = RuleEngine::with_all_defaults().analyze(&diff, &Config::default());
    assert!(
        findings
            .iter()
            .any(|f| f.rule_id == RuleId::CodeStubOrSleep)
    );

    let store = CheckpointStore::resolve(repo.path()).unwrap();
    let expected_dir = repo.path().join(".git/diffvet/checkpoints");
    assert_eq!(
        fs::canonicalize(store.dir().parent().unwrap().parent().unwrap()).unwrap(),
        fs::canonicalize(expected_dir.parent().unwrap().parent().unwrap()).unwrap()
    );

    let saved = store
        .save(
            &CheckpointInput::new("working tree")
                .with_findings(findings.clone())
                .with_comments(vec![ReviewComment::line(
                    "src/unstaged.rs",
                    1,
                    "Replace todo!() with real return value",
                )]),
        )
        .unwrap();

    // Git state and tracked working tree must be 100% untouched.
    assert_eq!(repo.git_str(&["rev-parse", "HEAD"]), head_before);
    assert_eq!(
        fs::read(repo.path().join(".git/index")).unwrap(),
        index_before
    );
    assert_eq!(repo.git_str(&["diff", "--cached"]), cached_diff_before);
    assert_eq!(repo.git_str(&["status", "--porcelain"]), status_before);
    assert_eq!(
        fs::read_to_string(repo.path().join("src/unstaged.rs")).unwrap(),
        "pub fn unstaged() -> i32 { todo!() }\n"
    );

    // Checkpoint metadata is persisted under `.git/diffvet/checkpoints/` and round-trips cleanly.
    assert!(store.checkpoint_path(&saved.id).is_file());
    assert_eq!(saved.branch.as_deref(), Some("main"));
    assert_eq!(saved.head_sha.as_deref(), Some(head_before.trim()));
    assert_eq!(saved.kept_findings, findings);
    assert_eq!(saved.comments.len(), 1);
    assert_eq!(store.latest().unwrap(), saved);
    assert_eq!(store.load(&saved.id).unwrap(), saved);
}

#[test]
fn round1_edit_round2_since_last_produces_only_delta() {
    let repo = TempGitRepo::init("delta-cycle");
    repo.write_str("src/keep.rs", "pub fn keep() -> i32 { 1 }\n");
    repo.write_str("src/fix.rs", "pub fn fix() -> i32 { 1 }\n");
    repo.commit_all("initial");

    // Round 1 edits: tracked edits + 3 untracked files.
    repo.write_str("src/keep.rs", "pub fn keep() -> i32 { 10 }\n");
    repo.write_str("src/fix.rs", "pub fn fix() -> i32 { todo!() }\n");
    repo.write_str("src/untracked_keep.rs", "pub fn uk() -> i32 { 1 }\n");
    repo.write_str("src/untracked_edit.rs", "pub fn ue() -> i32 { 1 }\n");
    repo.write_str("src/untracked_del.rs", "pub fn ud() -> i32 { 1 }\n");

    let store = CheckpointStore::resolve(repo.path()).unwrap();
    let checkpoint = store.save(&CheckpointInput::new("working tree")).unwrap();

    // Immediately after checkpoint, `--since-last` must be empty.
    let empty_delta = CheckpointDelta::latest(repo.path()).load().unwrap();
    assert!(empty_delta.is_empty());
    assert_eq!(
        empty_delta.source_label,
        format!("since checkpoint {}", checkpoint.id)
    );

    // Round 2 edits:
    // - leave src/keep.rs and src/untracked_keep.rs untouched
    // - fix src/fix.rs
    // - edit untracked src/untracked_edit.rs
    // - delete untracked src/untracked_del.rs
    // - add brand new untracked src/brand_new.rs
    // - add and stage src/newly_staged.rs
    repo.write_str("src/fix.rs", "pub fn fix() -> i32 { 42 }\n");
    repo.write_str("src/untracked_edit.rs", "pub fn ue() -> i32 { 2 }\n");
    repo.remove_file("src/untracked_del.rs");
    repo.write_str("src/brand_new.rs", "pub fn brand_new() {}\n");
    repo.write_str("src/newly_staged.rs", "pub fn newly_staged() {}\n");
    repo.git(&["add", "src/newly_staged.rs"]);

    let status_before = repo.git_str(&["status", "--porcelain"]);
    let delta = CheckpointDelta::latest(repo.path()).load().unwrap();
    assert_eq!(repo.git_str(&["status", "--porcelain"]), status_before);

    let paths: Vec<PathBuf> = delta.files.iter().map(|f| f.path.clone()).collect();
    assert_eq!(
        paths,
        vec![
            PathBuf::from("src/brand_new.rs"),
            PathBuf::from("src/fix.rs"),
            PathBuf::from("src/newly_staged.rs"),
            PathBuf::from("src/untracked_del.rs"),
            PathBuf::from("src/untracked_edit.rs"),
        ]
    );

    let fix = delta.find_file(Path::new("src/fix.rs")).unwrap();
    assert_eq!(fix.status, FileStatus::Modified);
    assert_eq!(
        fix.before_content_utf8(),
        Some("pub fn fix() -> i32 { todo!() }\n")
    );
    assert_eq!(
        fix.after_content_utf8(),
        Some("pub fn fix() -> i32 { 42 }\n")
    );

    let untracked_edit = delta.find_file(Path::new("src/untracked_edit.rs")).unwrap();
    assert_eq!(untracked_edit.status, FileStatus::Modified);
    assert_eq!(
        untracked_edit.before_content_utf8(),
        Some("pub fn ue() -> i32 { 1 }\n")
    );
    assert_eq!(
        untracked_edit.after_content_utf8(),
        Some("pub fn ue() -> i32 { 2 }\n")
    );

    let untracked_del = delta.find_file(Path::new("src/untracked_del.rs")).unwrap();
    assert_eq!(untracked_del.status, FileStatus::Deleted);

    let brand_new = delta.find_file(Path::new("src/brand_new.rs")).unwrap();
    assert_eq!(brand_new.status, FileStatus::Added);
    assert!(brand_new.is_untracked);

    let newly_staged = delta.find_file(Path::new("src/newly_staged.rs")).unwrap();
    assert_eq!(newly_staged.status, FileStatus::Added);
    assert!(!newly_staged.is_untracked);
}

#[test]
fn resolution_tracks_resolved_modified_and_unchanged_findings_and_comments() {
    let repo = TempGitRepo::init("resolution-status");
    repo.write_str("src/alpha.rs", "pub fn alpha() -> i32 {\n    1\n}\n");
    repo.write_str("src/beta.rs", "pub fn beta() -> i32 {\n    1\n}\n");
    repo.write_str(
        "src/gamma.rs",
        "pub fn one() -> i32 {\n    1\n}\n\npub fn two() -> i32 {\n    2\n}\n",
    );
    repo.write_str(
        "tests/suite.rs",
        "#[test]\nfn it_works() {\n    assert_eq!(1, 1);\n}\n",
    );
    repo.commit_all("initial");

    // Round 1 introduces 4 smells across 4 files.
    repo.write_str(
        "src/alpha.rs",
        "pub fn alpha() -> i32 {\n    todo!(\"implement alpha\")\n}\n",
    );
    repo.write_str(
        "src/beta.rs",
        "pub fn beta() -> i32 {\n    todo!(\"implement beta\")\n}\n",
    );
    repo.write_str(
        "tests/suite.rs",
        "#[test]\n#[ignore]\nfn it_works() {\n    assert_eq!(1, 1);\n}\n",
    );
    repo.write_str(".env", "API_TOKEN=placeholder\n");

    let config = Config::default();
    let engine = RuleEngine::with_all_defaults();
    let round1_diff = WorkingTree::new(repo.path()).load().unwrap();
    let round1_findings = engine.analyze(&round1_diff, &config);

    let find_rule = |path: &str, rule: RuleId| {
        round1_findings
            .iter()
            .find(|f| f.path == Path::new(path) && f.rule_id == rule)
            .expect("expected round-1 finding")
            .clone()
    };
    let kept = vec![
        find_rule("src/alpha.rs", RuleId::CodeStubOrSleep),
        find_rule("src/beta.rs", RuleId::CodeStubOrSleep),
        find_rule("tests/suite.rs", RuleId::TestSkippedOrDisabled),
        find_rule(".env", RuleId::SecEnvOrSecret),
    ];

    let comments = vec![
        ReviewComment::line("src/alpha.rs", 2, "Implement alpha properly"),
        ReviewComment::line("src/gamma.rs", 6, "Keep return value positive"),
        ReviewComment::file(".env", "Remove committed/local env file"),
        ReviewComment::file("tests/suite.rs", "Do not skip tests"),
        ReviewComment::overall("Please address all items"),
    ];

    let store = CheckpointStore::resolve(repo.path()).unwrap();
    store
        .save(
            &CheckpointInput::new("working tree")
                .with_findings(kept)
                .with_comments(comments),
        )
        .unwrap();

    // Round 2 edits:
    // 1. Fix src/alpha.rs -> finding Resolved, line comment Modified.
    repo.write_str("src/alpha.rs", "pub fn alpha() -> i32 {\n    42\n}\n");
    // 2. Edit src/beta.rs line 2, but leave another todo!() -> finding Modified.
    repo.write_str(
        "src/beta.rs",
        "pub fn beta() -> i32 {\n    todo!(\"still pending\")\n}\n",
    );
    // 3. Leave tests/suite.rs untouched -> finding Unchanged, file comment Unchanged.
    // 4. Delete .env -> finding Resolved, file comment Resolved.
    repo.remove_file(".env");
    // 5. Insert 2 header comment lines at top of src/gamma.rs (leaving old line 6 untouched, now line 8).
    repo.write_str(
        "src/gamma.rs",
        "// header 1\n// header 2\npub fn one() -> i32 {\n    1\n}\n\npub fn two() -> i32 {\n    2\n}\n",
    );

    let (_cp, delta, resolution) = CheckpointDelta::latest(repo.path())
        .load_with_resolution(&config)
        .unwrap();

    // Only Round-2 changed files appear in delta.
    assert!(delta.find_file(Path::new("tests/suite.rs")).is_none());
    assert!(delta.find_file(Path::new("src/alpha.rs")).is_some());
    assert!(delta.find_file(Path::new("src/beta.rs")).is_some());
    assert!(delta.find_file(Path::new(".env")).is_some());

    // Finding resolution statuses:
    assert_eq!(resolution.findings.len(), 4);
    assert_eq!(resolution.findings[0].status, ResolutionStatus::Resolved); // src/alpha.rs
    assert_eq!(resolution.findings[1].status, ResolutionStatus::Modified); // src/beta.rs
    assert_eq!(resolution.findings[2].status, ResolutionStatus::Unchanged); // tests/suite.rs
    assert_eq!(resolution.findings[3].status, ResolutionStatus::Resolved); // .env deleted
    assert_eq!(resolution.findings[3].current_path, None);

    // Comment resolution statuses:
    assert_eq!(resolution.comments.len(), 5);
    assert_eq!(resolution.comments[0].status, ResolutionStatus::Modified); // src/alpha.rs:L2
    assert_eq!(resolution.comments[1].status, ResolutionStatus::Unchanged); // src/gamma.rs:L6 -> shifted to L8
    assert_eq!(resolution.comments[1].current_line_span, Some((8, 8)));
    assert_eq!(resolution.comments[2].status, ResolutionStatus::Resolved); // .env file comment
    assert_eq!(resolution.comments[3].status, ResolutionStatus::Unchanged); // tests/suite.rs file comment
    assert_eq!(resolution.comments[4].status, ResolutionStatus::Modified); // overall comment

    assert_eq!(resolution.summary.total, 9);
    assert_eq!(resolution.summary.resolved, 3);
    assert_eq!(resolution.summary.modified, 3);
    assert_eq!(resolution.summary.unchanged, 3);
}

#[test]
fn resolution_handles_tier2_ast_and_cross_file_lockfile_fixes() {
    let repo = TempGitRepo::init("tier2-crossfile");
    repo.write_str(
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    repo.write_str("Cargo.lock", "version = 4\n");
    let full_lib = "\
pub fn calc(x: i32) -> i32 {
    x + 1
}

#[cfg(test)]
mod tests {
    use super::calc;

    #[test]
    fn checks_calc() {
        assert_eq!(calc(1), 2);
        assert_eq!(calc(2), 3);
    }
}
";
    repo.write_str("src/lib.rs", full_lib);
    repo.commit_all("initial");

    // Round 1: drop an assertion (Tier 2) and touch Cargo.lock without Cargo.toml (cross-file).
    repo.write_str("Cargo.lock", "version = 4\n# unexpected edit\n");
    repo.write_str(
        "src/lib.rs",
        "\
pub fn calc(x: i32) -> i32 {
    x + 1
}

#[cfg(test)]
mod tests {
    use super::calc;

    #[test]
    fn checks_calc() {
        assert_eq!(calc(1), 2);
    }
}
",
    );

    let config = Config::default();
    let engine = RuleEngine::with_all_defaults();
    let r1_findings = engine.analyze(&WorkingTree::new(repo.path()).load().unwrap(), &config);

    let assertion_drop = r1_findings
        .iter()
        .find(|f| f.rule_id == RuleId::TestAssertionDrop)
        .expect("tier2 assertion drop finding")
        .clone();
    let lockfile_finding = r1_findings
        .iter()
        .find(|f| f.rule_id == RuleId::DepsUnexpectedLockfile)
        .expect("unexpected lockfile finding")
        .clone();

    let store = CheckpointStore::resolve(repo.path()).unwrap();
    store
        .save(
            &CheckpointInput::new("working tree")
                .with_findings(vec![assertion_drop, lockfile_finding]),
        )
        .unwrap();

    // Round 2: restore the dropped assertion AND update Cargo.toml (without touching Cargo.lock).
    repo.write_str(
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.1\"\nedition = \"2024\"\n",
    );
    repo.write_str("src/lib.rs", full_lib);

    let (_cp, _delta, res) = CheckpointDelta::latest(repo.path())
        .load_with_resolution(&config)
        .unwrap();
    assert_eq!(res.findings[0].status, ResolutionStatus::Resolved);
    assert_eq!(res.findings[1].status, ResolutionStatus::Resolved);
}

#[test]
fn resolution_handles_committed_round2_edits_accurately() {
    let repo = TempGitRepo::init("committed-round2");
    repo.write_str("src/stub.rs", "pub fn s() -> i32 { 0 }\n");
    repo.commit_all("initial");

    repo.write_str("src/stub.rs", "pub fn s() -> i32 { todo!(\"r1\") }\n");
    let config = Config::default();
    let engine = RuleEngine::with_all_defaults();
    let findings = engine.analyze(&WorkingTree::new(repo.path()).load().unwrap(), &config);
    let stub_finding = findings
        .iter()
        .find(|f| f.rule_id == RuleId::CodeStubOrSleep)
        .expect("stub finding")
        .clone();

    let store = CheckpointStore::resolve(repo.path()).unwrap();
    let cp_stub = store
        .save(&CheckpointInput::new("working tree").with_findings(vec![stub_finding]))
        .unwrap();

    // Committing without changing working tree must keep finding Unchanged.
    repo.commit_all("commit untouched stub");
    let (_cp, delta_empty, res_unchanged) =
        CheckpointDelta::for_checkpoint(repo.path(), &cp_stub.id)
            .load_with_resolution(&config)
            .unwrap();
    assert!(delta_empty.is_empty());
    assert_eq!(
        res_unchanged.findings[0].status,
        ResolutionStatus::Unchanged
    );

    // Editing to another todo!() and committing must report Modified.
    repo.write_str("src/stub.rs", "pub fn s() -> i32 { todo!(\"r2\") }\n");
    repo.commit_all("commit modified stub");
    let (_cp, _delta, res_modified) = CheckpointDelta::for_checkpoint(repo.path(), &cp_stub.id)
        .load_with_resolution(&config)
        .unwrap();
    assert_eq!(res_modified.findings[0].status, ResolutionStatus::Modified);

    // Replacing todo!() with real code and committing must report Resolved.
    repo.write_str("src/stub.rs", "pub fn s() -> i32 { 7 }\n");
    repo.commit_all("commit resolved stub");
    let (_cp, _delta, res_resolved) = CheckpointDelta::for_checkpoint(repo.path(), &cp_stub.id)
        .load_with_resolution(&config)
        .unwrap();
    assert_eq!(res_resolved.findings[0].status, ResolutionStatus::Resolved);
}

#[test]
fn worktree_checkpoints_are_isolated_under_worktree_git_dir() {
    let main_repo = TempGitRepo::init("worktree-main");
    main_repo.write_str("src/app.rs", "pub fn app() -> i32 { 1 }\n");
    main_repo.commit_all("initial");

    let wt_parent = TempDir::new("worktree-linked");
    let wt_path = wt_parent.path().join("feature-wt");
    let wt_str = wt_path.to_str().unwrap();
    main_repo.git(&["worktree", "add", "-b", "feat/wt", wt_str]);

    // Save a checkpoint in main repo and a separate checkpoint in the linked worktree (from subdir).
    main_repo.write_str("src/app.rs", "pub fn app() -> i32 { 2 }\n");
    let main_store = CheckpointStore::resolve(main_repo.path()).unwrap();
    let main_cp = main_store
        .save(&CheckpointInput::new("working tree"))
        .unwrap();

    fs::write(
        wt_path.join("src/app.rs"),
        "pub fn app() -> i32 { todo!() }\n",
    )
    .unwrap();
    let wt_subdir = wt_path.join("src");
    let wt_store = CheckpointStore::resolve(&wt_subdir).unwrap();
    assert_ne!(
        fs::canonicalize(main_store.dir().parent().unwrap().parent().unwrap()).unwrap(),
        fs::canonicalize(wt_store.dir().parent().unwrap().parent().unwrap()).unwrap()
    );
    // Worktree checkpoints live under `<main>/.git/worktrees/<name>/diffvet/checkpoints`, not inside wt_path.
    assert!(!wt_store.dir().starts_with(&wt_path));

    let wt_diff = WorkingTree::new(&wt_subdir).load().unwrap();
    let wt_findings = RuleEngine::with_all_defaults().analyze(&wt_diff, &Config::default());
    let wt_cp = wt_store
        .save(&CheckpointInput::new("working tree").with_findings(wt_findings))
        .unwrap();
    assert_eq!(wt_cp.branch.as_deref(), Some("feat/wt"));

    // Stores are completely isolated.
    assert_eq!(main_store.list().unwrap().len(), 1);
    assert_eq!(main_store.latest().unwrap().id, main_cp.id);
    assert_eq!(wt_store.list().unwrap().len(), 1);
    assert_eq!(wt_store.latest().unwrap().id, wt_cp.id);

    // Fix inside the worktree and run CheckpointDelta from the nested subdir.
    fs::write(wt_path.join("src/app.rs"), "pub fn app() -> i32 { 99 }\n").unwrap();
    let (_cp, wt_delta, wt_res) = CheckpointDelta::latest(&wt_subdir)
        .load_with_resolution(&Config::default())
        .unwrap();
    assert_eq!(wt_delta.file_count(), 1);
    assert_eq!(wt_res.findings.len(), 1);
    assert_eq!(wt_res.findings[0].status, ResolutionStatus::Resolved);

    // Clearing worktree checkpoints must not remove main repo's checkpoints.
    assert_eq!(wt_store.clear().unwrap(), 1);
    assert_eq!(wt_store.list().unwrap().len(), 0);
    assert_eq!(main_store.list().unwrap().len(), 1);
}

#[test]
fn unborn_repo_detached_head_ordering_and_error_paths() {
    // 1. Non-git directory returns NotAGitRepository.
    let non_git = TempDir::new("non-git");
    assert!(matches!(
        CheckpointStore::resolve(non_git.path()),
        Err(Error::NotAGitRepository { .. })
    ));

    // 2. Unborn repo (no commits yet) can save and diff checkpoints.
    let repo = TempGitRepo::init("unborn");
    repo.write_str("hello.txt", "v1\n");
    let store = CheckpointStore::resolve(repo.path()).unwrap();
    assert!(matches!(
        store.latest(),
        Err(Error::NoSavedCheckpoint { .. })
    ));

    let cp1 = store.save(&CheckpointInput::new("working tree")).unwrap();
    assert_eq!(cp1.branch.as_deref(), Some("main"));
    assert_eq!(cp1.head_sha, None);

    repo.write_str("hello.txt", "v2\n");
    let delta1 = CheckpointDelta::latest(repo.path()).load().unwrap();
    assert_eq!(delta1.file_count(), 1);
    assert_eq!(delta1.files[0].before_content_utf8(), Some("v1\n"));
    assert_eq!(delta1.files[0].after_content_utf8(), Some("v2\n"));

    // 3. Multiple rapid checkpoints sort strictly newest-first; detached HEAD has branch=None.
    repo.commit_all("first commit");
    repo.git(&["checkout", "--detach", "HEAD"]);
    let cp2 = store.save(&CheckpointInput::new("working tree")).unwrap();
    let cp3 = store.save(&CheckpointInput::new("working tree")).unwrap();
    assert_eq!(cp2.branch, None);
    assert!(cp2.head_sha.is_some());

    let listed = store.list().unwrap();
    assert_eq!(listed.len(), 3);
    assert_eq!(listed[0].id, cp3.id);
    assert_eq!(listed[1].id, cp2.id);
    assert_eq!(listed[2].id, cp1.id);
    assert!(cp3.created_at_unix_ms > cp2.created_at_unix_ms);

    // 4. Path-traversal and unknown checkpoint IDs return CheckpointNotFound.
    assert!(matches!(
        store.load("../escape"),
        Err(Error::CheckpointNotFound { .. })
    ));
    assert!(matches!(
        store.load("does-not-exist"),
        Err(Error::CheckpointNotFound { .. })
    ));

    // 5. Missing/pruned tree object returns CheckpointTreeMissing.
    let mut bad_cp = cp3.clone();
    bad_cp.id = "corrupted-tree".to_owned();
    bad_cp.tree_sha = "0000000000000000000000000000000000000000".to_owned();
    fs::write(
        store.checkpoint_path(&bad_cp.id),
        serde_json::to_string_pretty(&bad_cp).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        CheckpointDelta::for_checkpoint(repo.path(), &bad_cp.id).load(),
        Err(Error::CheckpointTreeMissing { .. })
    ));

    // 6. Clear removes all saved checkpoints cleanly.
    assert_eq!(store.clear().unwrap(), 4);
    assert_eq!(store.clear().unwrap(), 0);
    assert_eq!(store.list().unwrap().len(), 0);
}

#[test]
fn review_regressions_committed_tier2_adjacent_insert_force_staged_and_corrupt_history() {
    let repo = TempGitRepo::init("review-regressions");
    repo.write_str(".gitignore", "ignored.txt\n");
    let full_test = "\
pub fn add(a: i32, b: i32) -> i32 {
    a + b
}

#[cfg(test)]
mod tests {
    use super::add;

    #[test]
    fn checks_add() {
        assert_eq!(add(1, 2), 3);
        assert_eq!(add(2, 3), 5);
    }
}
";
    repo.write_str("src/lib.rs", full_test);
    repo.write_str("src/stub.rs", "pub fn f() -> i32 {\n    1\n}\n");
    repo.commit_all("initial");

    // Round 1: drop an assertion (Tier 2) and add a single-line todo!().
    repo.write_str(
        "src/lib.rs",
        "\
pub fn add(a: i32, b: i32) -> i32 {
    a + b
}

#[cfg(test)]
mod tests {
    use super::add;

    #[test]
    fn checks_add() {
        assert_eq!(add(1, 2), 3);
    }
}
",
    );
    repo.write_str("src/stub.rs", "pub fn f() -> i32 {\n    todo!()\n}\n");

    let config = Config::default();
    let engine = RuleEngine::with_all_defaults();
    let r1_findings = engine.analyze(&WorkingTree::new(repo.path()).load().unwrap(), &config);
    let assertion_drop = r1_findings
        .iter()
        .find(|f| f.rule_id == RuleId::TestAssertionDrop)
        .expect("tier2 assertion drop")
        .clone();
    let stub = r1_findings
        .iter()
        .find(|f| f.rule_id == RuleId::CodeStubOrSleep)
        .expect("stub finding")
        .clone();

    let store = CheckpointStore::resolve(repo.path()).unwrap();
    // Corrupt historical checkpoint JSON must NOT prevent saving a fresh checkpoint.
    fs::create_dir_all(store.dir()).unwrap();
    fs::write(store.dir().join("corrupt-old.json"), "{ invalid json").unwrap();

    let cp = store
        .save(&CheckpointInput::new("working tree").with_findings(vec![assertion_drop, stub]))
        .unwrap();

    // Remove the corrupt file so subsequent `list`/`latest` calls remain clean.
    fs::remove_file(store.dir().join("corrupt-old.json")).unwrap();

    // Round 2:
    // 1. Touch `checks_add` WITHOUT restoring the 2nd assertion and commit it -> MUST be Modified.
    // 2. Insert an unrelated line right above untouched `todo!()` -> MUST stay Unchanged.
    // 3. Force-stage a gitignored file -> MUST appear in CheckpointDelta.
    repo.write_str(
        "src/lib.rs",
        "\
pub fn add(a: i32, b: i32) -> i32 {
    a + b
}

#[cfg(test)]
mod tests {
    use super::add;

    #[test]
    fn checks_add() {
        // still missing second assertion
        assert_eq!(add(1, 2), 3);
    }
}
",
    );
    repo.write_str(
        "src/stub.rs",
        "pub fn f() -> i32 {\n    let _x = 1;\n    todo!()\n}\n",
    );
    repo.write_str("ignored.txt", "force staged\n");
    repo.git(&["add", "-f", "ignored.txt"]);
    repo.git(&["add", "src/lib.rs"]);
    repo.git(&["commit", "-m", "touch test without restoring assertion"]);

    let (_cp, delta, res) = CheckpointDelta::for_checkpoint(repo.path(), &cp.id)
        .load_with_resolution(&config)
        .unwrap();
    assert!(delta.find_file(Path::new("ignored.txt")).is_some());
    assert_eq!(res.findings[0].status, ResolutionStatus::Modified);
    assert_eq!(res.findings[1].status, ResolutionStatus::Unchanged);

    // Restoring the 2nd assertion and committing resolves the Tier-2 finding.
    repo.write_str("src/lib.rs", full_test);
    repo.commit_all("restore assertion");
    let (_cp, _delta, res_fixed) = CheckpointDelta::for_checkpoint(repo.path(), &cp.id)
        .load_with_resolution(&config)
        .unwrap();
    assert_eq!(res_fixed.findings[0].status, ResolutionStatus::Resolved);
}
