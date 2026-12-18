//! Regression fixture and integration tests for histogram diff algorithm,
//! `--indent-heuristic`, `[diff]` TOML configuration layering, `HunkId` determinism,
//! and algorithm consistency across all git-backed [`DiffSource`]s and `--since-last` checkpoints.

use std::fs;
use std::path::Path;

use diffvet_core::{
    CheckpointDelta, CheckpointInput, CheckpointStore, CommitRange, Config, ConfigError,
    ConfigLoadOptions, DiffAlgorithm, DiffLineKind, DiffSource, Error, REPO_CONFIG_FILE_NAME,
    ResolutionStatus, ReviewComment, RuleEngine, Staged, WorkingTree,
};

#[cfg(test)]
mod helpers {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    use diffvet_core::{DiffLine, DiffLineKind, DiffSet, Hunk};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    pub struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        pub fn new(prefix: &str) -> Self {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("diffvet-alg-{prefix}-{}-{id}", std::process::id()));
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

        pub fn write_str(&self, rel: &str, content: &str) {
            let full = self.path().join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(full, content).unwrap();
        }

        pub fn commit_all(&self, message: &str) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-m", message]);
        }
    }

    pub fn lines_of_kind(lines: &[DiffLine], kind: DiffLineKind) -> Vec<&str> {
        lines
            .iter()
            .filter(|line| line.kind == kind)
            .map(|line| line.content.as_str())
            .collect()
    }

    pub fn first_hunk<'a>(diff: &'a DiffSet, path: &str) -> &'a Hunk {
        &diff.find_file(Path::new(path)).unwrap().hunks[0]
    }
}

use helpers::{TempDir, TempGitRepo, first_hunk, lines_of_kind};

const REPEATED_BRACES_BEFORE: &str = "\
fn legacy_dispatch(req: &Request) -> Status {
    if req.is_valid() {
        if req.has_auth() {
            if req.is_admin() {
                return Status::Ok;
            }
        }
    }
    Status::Denied
}

fn format_audit_id(id: u64) -> String {
    format!(\"audit-{id:08x}\")
}
";

const REPEATED_BRACES_AFTER: &str = "\
fn format_audit_id(id: u64) -> String {
    format!(\"audit-{id:08x}\")
}

fn modern_dispatch(req: &Request) -> Status {
    if req.is_authenticated() {
        if req.has_scope(\"write\") {
            if req.is_active() {
                return Status::Accepted;
            }
        }
    }
    Status::Forbidden
}
";

const WRAPPED_FN_BEFORE: &str = "\
fn handle_payload(p: &Payload) -> Result<()> {
    if p.kind == Kind::A {
        if p.ready {
            if p.verified {
                emit_a(p)?;
            }
        }
    }
    Ok(())
}

fn build_header(id: u64) -> Header {
    Header::new(id)
}
";

const WRAPPED_FN_AFTER: &str = "\
fn build_header(id: u64) -> Header {
    Header::new(id)
}

fn handle_payload(p: &Payload) -> Result<()> {
    with_audit_span(\"handle_payload\", || {
        if p.kind == Kind::A {
            if p.ready {
                if p.verified {
                    emit_a(p)?;
                }
            }
        }
        Ok(())
    })
}
";

const ADJACENT_METHODS_BEFORE: &str = "\
impl AccountService {
    pub fn debit(&mut self, amount: u64) -> Result<()> {
        if amount == 0 {
            return Err(Error::ZeroAmount);
        }
        if self.balance < amount {
            return Err(Error::InsufficientFunds);
        }
        self.balance -= amount;
        Ok(())
    }

    pub fn balance(&self) -> u64 {
        self.balance
    }
}
";

const ADJACENT_METHODS_AFTER: &str = "\
impl AccountService {
    pub fn balance(&self) -> u64 {
        self.balance
    }

    pub fn credit(&mut self, amount: u64) -> Result<()> {
        if amount == 0 {
            return Err(Error::ZeroAmount);
        }
        if self.frozen {
            return Err(Error::AccountFrozen);
        }
        self.balance += amount;
        Ok(())
    }

    pub fn freeze(&mut self) {
        self.frozen = true;
    }
}
";

const INDENT_HEURISTIC_BEFORE: &str = "\
impl Service {
    #[inline]
    pub fn first(&self) {
        one();
    }
}
";

const INDENT_HEURISTIC_AFTER: &str = "\
impl Service {
    #[inline]
    pub fn zero(&self) {
        zero();
    }

    #[inline]
    pub fn first(&self) {
        one();
    }
}
";

#[test]
fn repeated_closing_braces_histogram_aligns_cleanly_where_myers_misaligns() {
    let repo = TempGitRepo::init("repeated-braces");
    repo.write_str("src/dispatch.rs", REPEATED_BRACES_BEFORE);
    repo.commit_all("initial");
    repo.write_str("src/dispatch.rs", REPEATED_BRACES_AFTER);

    let histogram = WorkingTree::new(repo.path()).load().unwrap();
    let myers = WorkingTree::new(repo.path())
        .with_algorithm(DiffAlgorithm::Myers)
        .load()
        .unwrap();

    let hist_file = histogram.find_file(Path::new("src/dispatch.rs")).unwrap();
    let myers_file = myers.find_file(Path::new("src/dispatch.rs")).unwrap();
    assert_eq!(hist_file.hunks.len(), 1);
    assert_eq!(myers_file.hunks.len(), 1);

    let hist_lines = &hist_file.hunks[0].lines;
    let myers_lines = &myers_file.hunks[0].lines;

    // Histogram anchors on `format_audit_id` (context) instead of matching closing braces.
    let hist_context = lines_of_kind(hist_lines, DiffLineKind::Context);
    assert!(hist_context.contains(&"fn format_audit_id(id: u64) -> String {"));
    assert!(hist_context.contains(&"    format!(\"audit-{id:08x}\")"));
    assert!(
        !lines_of_kind(hist_lines, DiffLineKind::Removed)
            .contains(&"fn format_audit_id(id: u64) -> String {")
    );
    assert!(
        !lines_of_kind(hist_lines, DiffLineKind::Added)
            .contains(&"fn format_audit_id(id: u64) -> String {")
    );

    // Myers greedily matches the nested closing braces as context and churns `format_audit_id`.
    let myers_context = lines_of_kind(myers_lines, DiffLineKind::Context);
    assert!(myers_context.contains(&"            }"));
    assert!(myers_context.contains(&"        }"));
    assert!(
        lines_of_kind(myers_lines, DiffLineKind::Removed)
            .contains(&"fn format_audit_id(id: u64) -> String {")
    );
    assert!(
        lines_of_kind(myers_lines, DiffLineKind::Added)
            .contains(&"fn format_audit_id(id: u64) -> String {")
    );

    // HunkIds differ when hunks differ, and stay deterministic on repeated loads.
    assert_ne!(hist_file.hunks[0].id, myers_file.hunks[0].id);
    let histogram_repeat = WorkingTree::new(repo.path()).load().unwrap();
    assert_eq!(histogram, histogram_repeat);
}

#[test]
fn wrapped_function_histogram_avoids_misaligned_closing_braces() {
    let repo = TempGitRepo::init("wrapped-fn");
    repo.write_str("src/payload.rs", WRAPPED_FN_BEFORE);
    repo.commit_all("initial");
    repo.write_str("src/payload.rs", WRAPPED_FN_AFTER);

    let histogram = WorkingTree::new(repo.path()).load().unwrap();
    let myers = WorkingTree::new(repo.path())
        .with_algorithm(DiffAlgorithm::Myers)
        .load()
        .unwrap();

    let hist_lines = &histogram
        .find_file(Path::new("src/payload.rs"))
        .unwrap()
        .hunks[0]
        .lines;
    let myers_lines = &myers.find_file(Path::new("src/payload.rs")).unwrap().hunks[0].lines;

    // Histogram keeps `build_header` intact as context and emits the old/wrapped `handle_payload`
    // as clean contiguous blocks without matching braces across different nesting depths.
    let hist_context = lines_of_kind(hist_lines, DiffLineKind::Context);
    assert!(hist_context.contains(&"fn build_header(id: u64) -> Header {"));
    assert!(hist_context.contains(&"    Header::new(id)"));
    assert!(!hist_context.contains(&"            }"));

    // Myers matches old inner closing braces against deeper wrapped closing braces and churns `build_header`.
    let myers_context = lines_of_kind(myers_lines, DiffLineKind::Context);
    assert!(myers_context.contains(&"            }"));
    assert!(myers_context.contains(&"        }"));
    assert!(
        lines_of_kind(myers_lines, DiffLineKind::Removed)
            .contains(&"fn build_header(id: u64) -> Header {")
    );
    assert!(
        lines_of_kind(myers_lines, DiffLineKind::Added)
            .contains(&"fn build_header(id: u64) -> Header {")
    );
}

#[test]
fn adjacent_method_insertion_histogram_and_indent_heuristic_align_method_boundaries() {
    let repo = TempGitRepo::init("adjacent-methods");
    // Explicitly hostile repo git config: verify diffvet CLI flags override both settings.
    repo.git(&["config", "diff.algorithm", "myers"]);
    repo.git(&["config", "diff.indentHeuristic", "false"]);

    repo.write_str("src/account.rs", ADJACENT_METHODS_BEFORE);
    repo.write_str("src/service.rs", INDENT_HEURISTIC_BEFORE);
    repo.commit_all("initial");

    repo.write_str("src/account.rs", ADJACENT_METHODS_AFTER);
    repo.write_str("src/service.rs", INDENT_HEURISTIC_AFTER);

    let histogram = WorkingTree::new(repo.path()).load().unwrap();
    let myers = WorkingTree::new(repo.path())
        .with_algorithm(DiffAlgorithm::Myers)
        .load()
        .unwrap();

    // 1. AccountService: histogram keeps `balance` untouched and separates `debit` vs `credit`/`freeze`.
    let hist_account = &histogram
        .find_file(Path::new("src/account.rs"))
        .unwrap()
        .hunks[0]
        .lines;
    let myers_account = &myers.find_file(Path::new("src/account.rs")).unwrap().hunks[0].lines;

    let hist_ctx = lines_of_kind(hist_account, DiffLineKind::Context);
    assert!(hist_ctx.contains(&"    pub fn balance(&self) -> u64 {"));
    assert!(hist_ctx.contains(&"        self.balance"));
    assert!(
        !lines_of_kind(hist_account, DiffLineKind::Removed)
            .contains(&"    pub fn balance(&self) -> u64 {")
    );

    // Myers interleaves `debit` and `credit` around `if amount == 0` and churns `balance`.
    assert!(
        lines_of_kind(myers_account, DiffLineKind::Removed)
            .contains(&"    pub fn balance(&self) -> u64 {")
    );
    assert!(
        lines_of_kind(myers_account, DiffLineKind::Added)
            .contains(&"    pub fn balance(&self) -> u64 {")
    );

    // 2. Service: `--indent-heuristic` keeps `#[inline]` attached to the newly inserted `zero`
    // method instead of sliding the addition down past `#[inline]` (even with `diff.indentHeuristic=false`).
    let service_lines = &histogram
        .find_file(Path::new("src/service.rs"))
        .unwrap()
        .hunks[0]
        .lines;
    let added_service = lines_of_kind(service_lines, DiffLineKind::Added);
    assert_eq!(
        added_service,
        vec![
            "    #[inline]",
            "    pub fn zero(&self) {",
            "        zero();",
            "    }",
            "",
        ]
    );
}

#[test]
fn all_git_diff_sources_and_checkpoint_delta_honor_configured_algorithm() {
    let repo = TempGitRepo::init("all-sources");
    repo.write_str("src/dispatch.rs", REPEATED_BRACES_BEFORE);
    repo.commit_all("base");

    // Save a checkpoint at the base state before modifying `src/dispatch.rs`.
    let store = CheckpointStore::resolve(repo.path()).unwrap();
    let cp = store
        .save(
            &CheckpointInput::new("working tree").with_comments(vec![ReviewComment::file(
                "src/dispatch.rs",
                "Check dispatch alignment",
            )]),
        )
        .unwrap();

    // Modify working tree and stage it so WorkingTree, Staged, and CheckpointDelta all see it.
    repo.write_str("src/dispatch.rs", REPEATED_BRACES_AFTER);
    repo.git(&["add", "src/dispatch.rs"]);

    // Verify WorkingTree, Staged, and CheckpointDelta produce identical hunks per algorithm.
    for alg in [
        DiffAlgorithm::Histogram,
        DiffAlgorithm::Patience,
        DiffAlgorithm::Myers,
    ] {
        let wt = WorkingTree::new(repo.path())
            .with_algorithm(alg)
            .load()
            .unwrap();
        let staged = Staged::new(repo.path()).with_algorithm(alg).load().unwrap();
        let delta = CheckpointDelta::for_checkpoint(repo.path(), &cp.id)
            .with_algorithm(alg)
            .load()
            .unwrap();
        assert_eq!(
            first_hunk(&wt, "src/dispatch.rs"),
            first_hunk(&staged, "src/dispatch.rs")
        );
        assert_eq!(
            first_hunk(&wt, "src/dispatch.rs"),
            first_hunk(&delta, "src/dispatch.rs")
        );
    }

    let wt_default = WorkingTree::new(repo.path()).load().unwrap();
    let wt_patience = WorkingTree::new(repo.path())
        .with_algorithm(DiffAlgorithm::Patience)
        .load()
        .unwrap();
    let wt_myers = WorkingTree::new(repo.path())
        .with_algorithm(DiffAlgorithm::Myers)
        .load()
        .unwrap();

    let hist_hunk = first_hunk(&wt_default, "src/dispatch.rs");
    let patience_hunk = first_hunk(&wt_patience, "src/dispatch.rs");
    let myers_hunk = first_hunk(&wt_myers, "src/dispatch.rs");
    assert_ne!(hist_hunk.id, myers_hunk.id);
    assert_ne!(hist_hunk.id, patience_hunk.id);

    // Verify `load_with_resolution_with_engine` honors `config.diff.algorithm` when no explicit
    // `.with_algorithm(...)` override is set, and honors explicit `.with_algorithm(...)` overrides.
    let engine = RuleEngine::with_all_defaults();
    let (_, res_default_diff, resolution) = CheckpointDelta::for_checkpoint(repo.path(), &cp.id)
        .load_with_resolution_with_engine(&Config::default(), &engine)
        .unwrap();
    assert_eq!(first_hunk(&res_default_diff, "src/dispatch.rs"), hist_hunk);
    assert_eq!(resolution.comments.len(), 1);
    assert_eq!(resolution.comments[0].status, ResolutionStatus::Modified);

    let mut myers_config = Config::default();
    myers_config.diff.algorithm = DiffAlgorithm::Myers;
    let (_, res_myers_diff, _) = CheckpointDelta::for_checkpoint(repo.path(), &cp.id)
        .load_with_resolution_with_engine(&myers_config, &engine)
        .unwrap();
    assert_eq!(first_hunk(&res_myers_diff, "src/dispatch.rs"), myers_hunk);

    let (_, res_override_diff, _) = CheckpointDelta::for_checkpoint(repo.path(), &cp.id)
        .with_algorithm(DiffAlgorithm::Myers)
        .load_with_resolution_with_engine(&Config::default(), &engine)
        .unwrap();
    assert_eq!(
        first_hunk(&res_override_diff, "src/dispatch.rs"),
        myers_hunk
    );

    // Commit and verify CommitRange matches Histogram (default), Patience, and Myers overrides.
    repo.commit_all("refactor dispatch");

    let range_hist = CommitRange::new(repo.path(), "HEAD~1..HEAD")
        .load()
        .unwrap();
    let range_patience = CommitRange::new(repo.path(), "HEAD~1..HEAD")
        .with_algorithm(DiffAlgorithm::Patience)
        .load()
        .unwrap();
    let range_myers = CommitRange::new(repo.path(), "HEAD~1..HEAD")
        .with_algorithm(DiffAlgorithm::Myers)
        .load()
        .unwrap();

    assert_eq!(first_hunk(&range_hist, "src/dispatch.rs"), hist_hunk);
    assert_eq!(
        first_hunk(&range_patience, "src/dispatch.rs"),
        patience_hunk
    );
    assert_eq!(first_hunk(&range_myers, "src/dispatch.rs"), myers_hunk);
}

#[test]
fn diff_config_section_supports_layered_merging_and_validation() {
    let root = TempDir::new("diff-cfg");
    let user_cfg = root.path().join("user.toml");
    let repo_dir = root.path().join("repo");
    fs::create_dir_all(repo_dir.join(".git")).unwrap();

    // 1. User config sets patience; repo config does not set [diff] -> patience preserved.
    fs::write(&user_cfg, "[diff]\nalgorithm = \"patience\"\n").unwrap();
    let repo_cfg = repo_dir.join(REPO_CONFIG_FILE_NAME);
    fs::write(&repo_cfg, "[output]\ndefault_target = \"stdout\"\n").unwrap();

    let mut options = ConfigLoadOptions::for_dir(&repo_dir);
    options.user_config_path = Some(user_cfg.clone());
    let loaded = Config::load_with_options(&options).unwrap();
    assert_eq!(loaded.config.diff.algorithm, DiffAlgorithm::Patience);

    // 2. Repo config overrides user config with myers.
    fs::write(&repo_cfg, "[diff]\nalgorithm = \"myers\"\n").unwrap();
    let loaded = Config::load_with_options(&options).unwrap();
    assert_eq!(loaded.config.diff.algorithm, DiffAlgorithm::Myers);

    // 3. Invalid algorithm returns ConfigError::InvalidValue pointing at diff.algorithm.
    fs::write(&repo_cfg, "[diff]\nalgorithm = \"minimal\"\n").unwrap();
    let err = Config::load_with_options(&options).unwrap_err();
    assert!(matches!(
        err,
        Error::Config(ConfigError::InvalidValue { ref field, .. }) if field == "diff.algorithm"
    ));

    // 4. Unknown field under [diff] is rejected by deny_unknown_fields.
    fs::write(&repo_cfg, "[diff]\nalgorithm = \"histogram\"\nextra = 1\n").unwrap();
    let err = Config::load_with_options(&options).unwrap_err();
    assert!(matches!(err, Error::Config(ConfigError::ParseToml { .. })));
}
