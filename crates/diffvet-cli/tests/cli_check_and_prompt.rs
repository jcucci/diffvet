//! End-to-end CLI integration and golden/snapshot tests for `diffvet check` and `diffvet prompt`.

use std::fs;

use diffvet_core::{
    AidlcConfig, Config, ConfigLoadOptions, PromptInput, PromptStore, REPO_CONFIG_FILE_NAME,
    ReviewComment, compile_prompt,
};
use serde_json::Value;

#[cfg(test)]
mod helpers {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};
    use std::sync::atomic::{AtomicU64, Ordering};

    pub struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        pub fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "diffvet-cli-check-{label}-{}-{id}",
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

    pub fn init_git_repo(dir: &Path) {
        fs::create_dir_all(dir).expect("create repo dir");
        run_git(dir, &["init", "-b", "main"]);
        run_git(dir, &["config", "user.name", "Test Reviewer"]);
        run_git(dir, &["config", "user.email", "reviewer@example.com"]);
    }

    pub fn run_diffvet(cwd: &Path, xdg_config_home: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_diffvet"))
            .current_dir(cwd)
            .env("XDG_CONFIG_HOME", xdg_config_home)
            .env("HOME", xdg_config_home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .expect("spawn diffvet binary")
    }

    pub fn assert_golden(actual: &str, expected: &str, relative_path: &str) {
        if std::env::var_os("DIFFVET_UPDATE_GOLDEN").is_some() {
            let full = Path::new(env!("CARGO_MANIFEST_DIR")).join(relative_path);
            fs::write(&full, actual).expect("update golden file");
            return;
        }
        assert_eq!(actual, expected, "golden mismatch for {relative_path}");
    }

    pub const SYNTHETIC_STRIPE_KEY: &str = concat!("sk_live_", "51AbCdEfGhIjKlMnOpQrStUvWxYz1234");

    /// Builds a deterministic git repo with Tier 1 + Tier 2 findings, a Core Logic file, and a
    /// Mechanical version-bump file in the working tree.
    pub fn setup_findings_fixture_repo(repo: &Path) {
        init_git_repo(repo);
        fs::create_dir_all(repo.join("src")).unwrap();

        fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        fs::write(
            repo.join("src/clean.rs"),
            "fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n",
        )
        .unwrap();
        fs::write(
            repo.join("src/service.rs"),
            "fn token() -> &'static str {\n    \"placeholder\"\n}\n",
        )
        .unwrap();
        fs::write(
            repo.join("src/worker.ts"),
            "function runJob(exec: () => void): void {\n  exec();\n}\n",
        )
        .unwrap();

        run_git(repo, &["add", "."]);
        run_git(repo, &["commit", "-m", "initial commit"]);

        // Working tree modifications:
        // 1. Mechanical version bump
        fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.2.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        // 2. Clean core logic change
        fs::write(
            repo.join("src/clean.rs"),
            "fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\nfn double(x: i32) -> i32 {\n    x * 2\n}\n",
        )
        .unwrap();
        // 3. Tier 1 findings (`sec.env-or-secret` error + `code.stub-or-sleep` warn)
        fs::write(
            repo.join("src/service.rs"),
            format!(
                "const API_KEY: &str = \"{SYNTHETIC_STRIPE_KEY}\";\n\nfn token() -> &'static str {{\n    // TODO: rotate token\n    API_KEY\n}}\n"
            ),
        )
        .unwrap();
        // 4. Tier 2 finding (`err.swallowed-catch` warn)
        fs::write(
            repo.join("src/worker.ts"),
            "function runJob(exec: () => void): void {\n  try {\n    exec();\n  } catch (err) {\n  }\n}\n",
        )
        .unwrap();
    }
}

use helpers::{
    SYNTHETIC_STRIPE_KEY, TempDir, assert_golden, init_git_repo, run_diffvet, run_git,
    setup_findings_fixture_repo,
};

#[test]
fn golden_check_outputs_human_markdown_and_json_with_findings() {
    let dir = TempDir::new("golden-findings");
    let xdg = dir.path().join("xdg");
    let repo = dir.path().join("repo");
    fs::create_dir_all(&xdg).unwrap();
    setup_findings_fixture_repo(&repo);

    // Human format (no --fail-on => exit 0)
    let human = run_diffvet(&repo, &xdg, &["check", "--format", "human"]);
    assert_eq!(
        human.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&human.stderr)
    );
    let human_stdout = String::from_utf8(human.stdout).unwrap();
    assert_golden(
        &human_stdout,
        include_str!("golden/check_findings_human.txt"),
        "tests/golden/check_findings_human.txt",
    );

    // Markdown format
    let markdown = run_diffvet(&repo, &xdg, &["check", "--format", "markdown"]);
    assert_eq!(markdown.status.code(), Some(0));
    let markdown_stdout = String::from_utf8(markdown.stdout).unwrap();
    assert_golden(
        &markdown_stdout,
        include_str!("golden/check_findings_markdown.md"),
        "tests/golden/check_findings_markdown.md",
    );

    // JSON format with --fail-on warn => exit 1 and `passed: false`
    let json = run_diffvet(
        &repo,
        &xdg,
        &["check", "--format", "json", "--fail-on", "warn"],
    );
    assert_eq!(json.status.code(), Some(1));
    let json_stdout = String::from_utf8(json.stdout).unwrap();
    let parsed: Value = serde_json::from_str(&json_stdout).expect("valid JSON");
    assert_eq!(parsed["schema_version"], 1);
    assert_eq!(parsed["passed"], false);
    assert_eq!(parsed["fail_on"], "warn");
    assert_golden(
        &json_stdout,
        include_str!("golden/check_findings_json.json"),
        "tests/golden/check_findings_json.json",
    );
}

#[test]
fn golden_check_outputs_clean_diff_for_human_markdown_and_json() {
    let dir = TempDir::new("golden-clean");
    let xdg = dir.path().join("xdg");
    let repo = dir.path().join("repo");
    fs::create_dir_all(&xdg).unwrap();
    init_git_repo(&repo);
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(
        repo.join("src/math.rs"),
        "fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n",
    )
    .unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "initial"]);

    fs::write(
        repo.join("src/math.rs"),
        "fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\nfn mul(a: i32, b: i32) -> i32 {\n    a * b\n}\n",
    )
    .unwrap();

    let human = run_diffvet(&repo, &xdg, &["check", "--fail-on", "info"]);
    assert_eq!(human.status.code(), Some(0));
    assert_golden(
        &String::from_utf8(human.stdout).unwrap(),
        include_str!("golden/check_clean_human.txt"),
        "tests/golden/check_clean_human.txt",
    );

    let markdown = run_diffvet(
        &repo,
        &xdg,
        &["check", "--format", "markdown", "--fail-on", "info"],
    );
    assert_eq!(markdown.status.code(), Some(0));
    assert_golden(
        &String::from_utf8(markdown.stdout).unwrap(),
        include_str!("golden/check_clean_markdown.md"),
        "tests/golden/check_clean_markdown.md",
    );

    let json = run_diffvet(
        &repo,
        &xdg,
        &["check", "--format", "json", "--fail-on", "info"],
    );
    assert_eq!(json.status.code(), Some(0));
    assert_golden(
        &String::from_utf8(json.stdout).unwrap(),
        include_str!("golden/check_clean_json.json"),
        "tests/golden/check_clean_json.json",
    );
}

#[test]
fn check_enforces_fail_on_thresholds_staged_ranges_config_overrides_and_exit_codes() {
    let dir = TempDir::new("thresholds");
    let xdg = dir.path().join("xdg");
    let repo = dir.path().join("repo");
    fs::create_dir_all(&xdg).unwrap();
    init_git_repo(&repo);
    fs::create_dir_all(repo.join("src")).unwrap();

    fs::write(repo.join("src/lib.rs"), "fn start() {}\n").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "initial"]);

    // Add a WARN-only finding (`code.stub-or-sleep`) to staged index, and an ERROR finding
    // (`sec.env-or-secret`) only in the unstaged working tree.
    fs::write(
        repo.join("src/lib.rs"),
        "fn start() {\n    // TODO: implement retry\n}\n",
    )
    .unwrap();
    run_git(&repo, &["add", "src/lib.rs"]);
    fs::write(
        repo.join("src/secret.rs"),
        format!("const SECRET: &str = \"{SYNTHETIC_STRIPE_KEY}\";\n"),
    )
    .unwrap();

    // `--staged` only sees the WARN finding:
    assert_eq!(
        run_diffvet(&repo, &xdg, &["check", "--staged"])
            .status
            .code(),
        Some(0)
    );
    assert_eq!(
        run_diffvet(&repo, &xdg, &["check", "--staged", "--fail-on", "error"])
            .status
            .code(),
        Some(0)
    );
    assert_eq!(
        run_diffvet(&repo, &xdg, &["check", "--staged", "--fail-on", "warn"])
            .status
            .code(),
        Some(1)
    );
    assert_eq!(
        run_diffvet(&repo, &xdg, &["check", "--staged", "--fail-on", "info"])
            .status
            .code(),
        Some(1)
    );

    // Working tree sees the untracked secret ERROR finding:
    assert_eq!(
        run_diffvet(&repo, &xdg, &["check", "--fail-on", "error"])
            .status
            .code(),
        Some(1)
    );

    // Commit both files and verify commit range `HEAD~1..HEAD` catches them even with clean tree:
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "add findings"]);
    assert_eq!(
        run_diffvet(&repo, &xdg, &["check", "--fail-on", "info"])
            .status
            .code(),
        Some(0)
    );
    let range_out = run_diffvet(
        &repo,
        &xdg,
        &[
            "check",
            "HEAD~1..HEAD",
            "--format",
            "json",
            "--fail-on",
            "error",
        ],
    );
    assert_eq!(range_out.status.code(), Some(1));
    let range_json: Value = serde_json::from_slice(&range_out.stdout).unwrap();
    assert_eq!(range_json["source_label"], "HEAD~1..HEAD");
    assert_eq!(range_json["passed"], false);

    // Repo `.diffvet.toml` overriding `sec.env-or-secret` to `info` makes `--fail-on error` pass:
    fs::write(
        repo.join(REPO_CONFIG_FILE_NAME),
        "[rules]\n\"sec.env-or-secret\" = \"info\"\n",
    )
    .unwrap();
    assert_eq!(
        run_diffvet(
            &repo,
            &xdg,
            &["check", "HEAD~1..HEAD", "--fail-on", "error"]
        )
        .status
        .code(),
        Some(0)
    );

    // Invalid commit range -> exit code 2:
    let bad_range = run_diffvet(&repo, &xdg, &["check", "does-not-exist..HEAD"]);
    assert_eq!(bad_range.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad_range.stderr).contains("invalid commit range"));

    // Unsupported SARIF format -> exit code 2:
    let sarif = run_diffvet(&repo, &xdg, &["check", "--format", "sarif"]);
    assert_eq!(sarif.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&sarif.stderr).contains("SARIF"));

    // Outside a git repository -> exit code 2:
    let non_repo = dir.path().join("not-a-repo");
    fs::create_dir_all(&non_repo).unwrap();
    let outside = run_diffvet(&non_repo, &xdg, &["check"]);
    assert_eq!(outside.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&outside.stderr).contains("not a git repository"));
}

#[test]
fn prompt_command_prints_exports_runs_hook_and_reports_missing_saved_prompt() {
    let dir = TempDir::new("prompt-cli");
    let xdg = dir.path().join("xdg");
    let repo = dir.path().join("repo");
    fs::create_dir_all(xdg.join("diffvet")).unwrap();
    init_git_repo(&repo);
    fs::write(repo.join("README.md"), "hi\n").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "initial"]);

    // 1. Before any prompt is saved, `diffvet prompt` exits with code 2.
    let missing = run_diffvet(&repo, &xdg, &["prompt"]);
    assert_eq!(missing.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("no saved gate prompt"),
        "stderr: {}",
        String::from_utf8_lossy(&missing.stderr)
    );

    // 2. Save a compiled REQUEST_CHANGES prompt and verify `diffvet prompt` prints it cleanly.
    let compiled = compile_prompt(
        &PromptInput::request_changes("working tree").with_comments(vec![ReviewComment::line(
            "src/app.rs",
            14,
            "Handle timeout error cleanly.",
        )]),
        &AidlcConfig::default(),
    );
    PromptStore::resolve(&repo).save(&compiled).unwrap();

    let printed = run_diffvet(&repo, &xdg, &["prompt"]);
    assert_eq!(printed.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(printed.stdout).unwrap(),
        compiled.markdown
    );

    // 3. `diffvet prompt --output file:<path>` writes the saved prompt to a file.
    let file_out = run_diffvet(&repo, &xdg, &["prompt", "--output", "file:out/gate.md"]);
    assert_eq!(file_out.status.code(), Some(0));
    assert_eq!(file_out.stdout, b"");
    assert_eq!(
        fs::read_to_string(repo.join("out/gate.md")).unwrap(),
        compiled.markdown
    );

    // 4. `diffvet prompt --output none` suppresses stdout.
    let none_out = run_diffvet(&repo, &xdg, &["prompt", "--output", "none"]);
    assert_eq!(none_out.status.code(), Some(0));
    assert_eq!(none_out.stdout, b"");

    // 5. Invalid `--output` exits with code 2.
    let bad_out = run_diffvet(&repo, &xdg, &["prompt", "--output", "bogus"]);
    assert_eq!(bad_out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad_out.stderr).contains("output.default_target"));

    // 5b. `--run-hook` without a configured user `command_hook` exits with code 2.
    let unconfigured_hook = run_diffvet(&repo, &xdg, &["prompt", "--output", "none", "--run-hook"]);
    assert_eq!(unconfigured_hook.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&unconfigured_hook.stderr).contains("command_hook"),
        "stderr: {}",
        String::from_utf8_lossy(&unconfigured_hook.stderr)
    );

    // 6. User-configured `[aidlc].command_hook` runs only when `--run-hook` is passed.
    #[cfg(unix)]
    {
        fs::write(
            xdg.join("diffvet/config.toml"),
            "[aidlc]\ncommand_hook = [\"/bin/sh\", \"-c\", \"cat > hook_captured.md\"]\n",
        )
        .unwrap();

        let without_flag = run_diffvet(&repo, &xdg, &["prompt"]);
        assert_eq!(without_flag.status.code(), Some(0));
        assert!(!repo.join("hook_captured.md").exists());

        let with_flag = run_diffvet(&repo, &xdg, &["prompt", "--output", "none", "--run-hook"]);
        assert_eq!(
            with_flag.status.code(),
            Some(0),
            "stderr: {}",
            String::from_utf8_lossy(&with_flag.stderr)
        );
        assert_eq!(
            fs::read_to_string(repo.join("hook_captured.md")).unwrap(),
            compiled.markdown
        );
    }

    // 7. Saving an APPROVE prompt using layered repo config is served verbatim by `diffvet prompt`.
    fs::write(
        repo.join(REPO_CONFIG_FILE_NAME),
        "[aidlc]\napprove_prompt = \"Ship it: commit and open PR.\"\n",
    )
    .unwrap();
    let mut opts = ConfigLoadOptions::for_dir(&repo);
    opts.skip_user_config = true;
    let loaded = Config::load_with_options(&opts).unwrap();
    let approve = compile_prompt(&PromptInput::approve("working tree"), &loaded.config.aidlc);
    PromptStore::resolve(&repo).save(&approve).unwrap();

    let approve_out = run_diffvet(&repo, &xdg, &["prompt"]);
    assert_eq!(approve_out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(approve_out.stdout).unwrap(),
        "Ship it: commit and open PR.\n"
    );
}
