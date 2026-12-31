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

    pub fn assert_sarif_golden(actual: &str, expected_template: &str, relative_path: &str) {
        let version = env!("CARGO_PKG_VERSION");
        let normalized_actual = actual.replace(
            &format!("\"version\": \"{version}\""),
            "\"version\": \"{{VERSION}}\"",
        );
        let normalized_actual = normalized_actual.replace(
            &format!("\"semanticVersion\": \"{version}\""),
            "\"semanticVersion\": \"{{VERSION}}\"",
        );
        assert_golden(&normalized_actual, expected_template, relative_path);
    }

    /// Validates a parsed SARIF 2.1.0 JSON document for schema structure, required fields,
    /// GitHub Code Scanning compatibility, and rule/result cross-reference integrity.
    pub fn assert_valid_sarif_2_1_0(doc: &serde_json::Value) {
        assert_eq!(
            doc["$schema"].as_str(),
            Some("https://json.schemastore.org/sarif-2.1.0.json")
        );
        assert_eq!(doc["version"].as_str(), Some("2.1.0"));

        let runs = doc["runs"].as_array().expect("SARIF runs must be an array");
        assert_eq!(runs.len(), 1);
        assert!(
            runs[0]["originalUriBaseIds"]["%SRCROOT%"]["description"]["text"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
            "SARIF run must declare %SRCROOT% in originalUriBaseIds"
        );

        let rule_ids = assert_valid_sarif_driver(&runs[0]["tool"]["driver"]);

        let invocations = runs[0]["invocations"]
            .as_array()
            .expect("SARIF invocations must be an array");
        assert_eq!(invocations.len(), 1);
        assert_eq!(invocations[0]["executionSuccessful"].as_bool(), Some(true));

        let results = runs[0]["results"]
            .as_array()
            .expect("SARIF results must be an array");
        for result in results {
            assert_valid_sarif_result(result, &rule_ids);
        }
    }

    fn assert_valid_sarif_driver(driver: &serde_json::Value) -> Vec<String> {
        use std::collections::BTreeSet;

        assert_eq!(driver["name"].as_str(), Some("diffvet"));
        assert_eq!(driver["version"].as_str(), Some(env!("CARGO_PKG_VERSION")));
        assert_eq!(
            driver["semanticVersion"].as_str(),
            Some(env!("CARGO_PKG_VERSION"))
        );
        assert!(
            driver["informationUri"]
                .as_str()
                .is_some_and(|u| u.starts_with("https://"))
        );

        let rules = driver["rules"]
            .as_array()
            .expect("SARIF driver.rules must be an array");
        assert_eq!(rules.len(), diffvet_core::RuleId::ALL.len());

        let mut seen = BTreeSet::new();
        let mut rule_ids = Vec::with_capacity(rules.len());
        for rule in rules {
            let id = rule["id"].as_str().expect("rule.id");
            assert!(seen.insert(id.to_owned()), "duplicate rule id: {id}");
            rule_ids.push(id.to_owned());
            assert!(
                rule["shortDescription"]["text"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
            );
            assert!(
                rule["fullDescription"]["text"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
            );
            assert!(rule["help"]["text"].as_str().is_some_and(|s| !s.is_empty()));
            assert!(
                rule["help"]["markdown"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
            );
            assert!(matches!(
                rule["defaultConfiguration"]["level"].as_str(),
                Some("error" | "warning" | "note" | "none")
            ));
        }
        rule_ids
    }

    fn assert_valid_sarif_result(result: &serde_json::Value, rule_ids: &[String]) {
        let rule_id = result["ruleId"].as_str().expect("result.ruleId");
        let rule_index = usize::try_from(result["ruleIndex"].as_u64().expect("ruleIndex"))
            .expect("ruleIndex fits in usize");
        assert_eq!(rule_ids.get(rule_index).map(String::as_str), Some(rule_id));
        assert!(matches!(
            result["level"].as_str(),
            Some("error" | "warning" | "note" | "none")
        ));
        assert!(
            result["message"]["text"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        );

        let locations = result["locations"]
            .as_array()
            .expect("result.locations must be an array");
        assert_ne!(locations.len(), 0);
        for loc in locations {
            let phys = &loc["physicalLocation"];
            let uri = phys["artifactLocation"]["uri"]
                .as_str()
                .expect("artifactLocation.uri");
            assert!(!uri.is_empty() && !uri.contains('\\') && !uri.contains(' '));
            assert_eq!(
                phys["artifactLocation"]["uriBaseId"].as_str(),
                Some("%SRCROOT%")
            );
            let start_line = phys["region"]["startLine"].as_u64().expect("startLine");
            let end_line = phys["region"]["endLine"].as_u64().expect("endLine");
            assert!(start_line >= 1);
            assert!(end_line >= start_line);
        }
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
    SYNTHETIC_STRIPE_KEY, TempDir, assert_golden, assert_sarif_golden, assert_valid_sarif_2_1_0,
    init_git_repo, run_diffvet, run_git, setup_findings_fixture_repo,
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

    // SARIF 2.1.0 format with --fail-on warn => exit 1 and schema-valid SARIF
    let sarif = run_diffvet(
        &repo,
        &xdg,
        &["check", "--format", "sarif", "--fail-on", "warn"],
    );
    assert_eq!(
        sarif.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&sarif.stderr)
    );
    let sarif_stdout = String::from_utf8(sarif.stdout).unwrap();
    let sarif_parsed: Value = serde_json::from_str(&sarif_stdout).expect("valid SARIF JSON");
    assert_valid_sarif_2_1_0(&sarif_parsed);
    assert_eq!(
        sarif_parsed["runs"][0]["results"].as_array().unwrap().len(),
        3
    );
    assert_sarif_golden(
        &sarif_stdout,
        include_str!("golden/check_findings_sarif.sarif.json"),
        "tests/golden/check_findings_sarif.sarif.json",
    );

    // GitHub Actions annotation format with --fail-on error => exit 1
    let github = run_diffvet(
        &repo,
        &xdg,
        &["check", "--format", "github", "--fail-on", "error"],
    );
    assert_eq!(
        github.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&github.stderr)
    );
    let github_stdout = String::from_utf8(github.stdout).unwrap();
    assert_golden(
        &github_stdout,
        include_str!("golden/check_findings_github.txt"),
        "tests/golden/check_findings_github.txt",
    );
}

#[test]
fn check_single_pass_writes_sarif_and_markdown_alongside_github_annotations() {
    let dir = TempDir::new("single-pass-outputs");
    let xdg = dir.path().join("xdg");
    let repo = dir.path().join("repo");
    fs::create_dir_all(&xdg).unwrap();
    setup_findings_fixture_repo(&repo);

    let sarif_file = dir.path().join("nested/diffvet.sarif");
    let markdown_file = dir.path().join("nested/summary.md");
    let single_pass = run_diffvet(
        &repo,
        &xdg,
        &[
            "check",
            "--format",
            "github",
            "--sarif-out",
            sarif_file.to_str().unwrap(),
            "--markdown-out",
            markdown_file.to_str().unwrap(),
            "--fail-on",
            "error",
        ],
    );
    assert_eq!(single_pass.status.code(), Some(1));

    let github_stdout = String::from_utf8(single_pass.stdout).unwrap();
    assert_golden(
        &github_stdout,
        include_str!("golden/check_findings_github.txt"),
        "tests/golden/check_findings_github.txt",
    );

    let sarif_written = fs::read_to_string(&sarif_file).unwrap();
    let sarif_parsed: Value = serde_json::from_str(&sarif_written).expect("valid SARIF JSON");
    assert_valid_sarif_2_1_0(&sarif_parsed);
    assert_sarif_golden(
        &sarif_written,
        include_str!("golden/check_findings_sarif.sarif.json"),
        "tests/golden/check_findings_sarif.sarif.json",
    );

    let markdown_written = fs::read_to_string(&markdown_file).unwrap();
    assert_golden(
        &markdown_written,
        include_str!("golden/check_findings_markdown.md"),
        "tests/golden/check_findings_markdown.md",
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

    let sarif = run_diffvet(
        &repo,
        &xdg,
        &["check", "--format", "sarif", "--fail-on", "info"],
    );
    assert_eq!(sarif.status.code(), Some(0));
    let sarif_stdout = String::from_utf8(sarif.stdout).unwrap();
    let sarif_parsed: Value = serde_json::from_str(&sarif_stdout).expect("valid SARIF JSON");
    assert_valid_sarif_2_1_0(&sarif_parsed);
    assert_eq!(
        sarif_parsed["runs"][0]["results"].as_array().unwrap().len(),
        0
    );
    assert_sarif_golden(
        &sarif_stdout,
        include_str!("golden/check_clean_sarif.sarif.json"),
        "tests/golden/check_clean_sarif.sarif.json",
    );

    let github = run_diffvet(
        &repo,
        &xdg,
        &["check", "--format", "github", "--fail-on", "info"],
    );
    assert_eq!(github.status.code(), Some(0));
    assert_eq!(String::from_utf8(github.stdout).unwrap(), "");
}

#[test]
fn check_sarif_and_github_handle_empty_diff_and_special_character_paths() {
    let dir = TempDir::new("sarif-github-edge");
    let xdg = dir.path().join("xdg");
    let repo = dir.path().join("repo");
    fs::create_dir_all(&xdg).unwrap();
    init_git_repo(&repo);
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(repo.join("src/base.rs"), "fn ok() {}\n").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "initial"]);

    // 1. Completely empty diff (no modified/untracked files)
    let empty_sarif = run_diffvet(
        &repo,
        &xdg,
        &["check", "--format", "sarif", "--fail-on", "info"],
    );
    assert_eq!(empty_sarif.status.code(), Some(0));
    let parsed_empty: Value =
        serde_json::from_slice(&empty_sarif.stdout).expect("valid empty-diff SARIF");
    assert_valid_sarif_2_1_0(&parsed_empty);
    assert_eq!(
        parsed_empty["runs"][0]["results"].as_array().unwrap().len(),
        0
    );

    let empty_github = run_diffvet(
        &repo,
        &xdg,
        &["check", "--format", "github", "--fail-on", "info"],
    );
    assert_eq!(empty_github.status.code(), Some(0));
    assert_eq!(String::from_utf8(empty_github.stdout).unwrap(), "");

    // 2. Special characters in file path (spaces, comma, percent)
    let special_dir = repo.join("src/dir with space");
    fs::create_dir_all(&special_dir).unwrap();
    fs::write(
        special_dir.join("file,100%.rs"),
        "fn work() {\n    // TODO: fix 100%, handle: edge\n}\n",
    )
    .unwrap();

    let special_sarif = run_diffvet(&repo, &xdg, &["check", "--format", "sarif"]);
    assert_eq!(special_sarif.status.code(), Some(0));
    let parsed_special: Value =
        serde_json::from_slice(&special_sarif.stdout).expect("valid SARIF for special path");
    assert_valid_sarif_2_1_0(&parsed_special);
    let results = parsed_special["runs"][0]["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(
        results[0]["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
        "src/dir%20with%20space/file%2C100%25.rs"
    );

    let special_github = run_diffvet(&repo, &xdg, &["check", "--format", "github"]);
    assert_eq!(special_github.status.code(), Some(0));
    let gh_out = String::from_utf8(special_github.stdout).unwrap();
    assert!(
        gh_out.starts_with(
            "::warning file=src/dir with space/file%2C100%25.rs,line=2,title=[code.stub-or-sleep] "
        ),
        "unexpected github output: {gh_out}"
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

    // Invalid `--format` value -> exit code 2:
    let bad_fmt = run_diffvet(&repo, &xdg, &["check", "--format", "bogus"]);
    assert_eq!(bad_fmt.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad_fmt.stderr).contains("invalid value"));

    // Outside a git repository -> exit code 2:
    let non_repo = dir.path().join("not-a-repo");
    fs::create_dir_all(&non_repo).unwrap();
    let outside = run_diffvet(&non_repo, &xdg, &["check"]);
    assert_eq!(outside.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&outside.stderr).contains("not a git repository"));
}

#[test]
fn check_sarif_and_github_honor_config_overrides_and_fail_on() {
    let dir = TempDir::new("sarif-github-overrides");
    let xdg = dir.path().join("xdg");
    let repo = dir.path().join("repo");
    fs::create_dir_all(&xdg).unwrap();
    init_git_repo(&repo);
    fs::create_dir_all(repo.join("src")).unwrap();

    fs::write(repo.join("src/secret.rs"), "const EMPTY: &str = \"\";\n").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "initial"]);

    fs::write(
        repo.join("src/secret.rs"),
        format!("const SECRET: &str = \"{SYNTHETIC_STRIPE_KEY}\";\n"),
    )
    .unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "add secret"]);

    fs::write(
        repo.join(REPO_CONFIG_FILE_NAME),
        "[rules]\n\"sec.env-or-secret\" = \"info\"\n",
    )
    .unwrap();

    let sarif = run_diffvet(
        &repo,
        &xdg,
        &[
            "check",
            "HEAD~1..HEAD",
            "--format",
            "sarif",
            "--fail-on",
            "error",
        ],
    );
    assert_eq!(sarif.status.code(), Some(0));
    let sarif_json: Value = serde_json::from_slice(&sarif.stdout).expect("valid SARIF JSON");
    assert_valid_sarif_2_1_0(&sarif_json);
    assert!(
        sarif_json["runs"][0]["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["ruleId"] == "sec.env-or-secret" && r["level"] == "note"),
        "expected overridden sec.env-or-secret finding to have SARIF level `note`"
    );

    let github = run_diffvet(
        &repo,
        &xdg,
        &[
            "check",
            "HEAD~1..HEAD",
            "--format",
            "github",
            "--fail-on",
            "error",
        ],
    );
    assert_eq!(github.status.code(), Some(0));
    let github_out = String::from_utf8(github.stdout).unwrap();
    assert!(
        github_out.contains("::notice file=src/secret.rs,line=1,title=[sec.env-or-secret]"),
        "expected overridden sec.env-or-secret finding to emit ::notice, got: {github_out}"
    );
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

fn find_json_file<'a>(report: &'a Value, path: &str) -> Option<&'a Value> {
    report["files"]
        .as_array()?
        .iter()
        .find(|f| f["path"] == path)
}

fn setup_comment_check_repo(repo: &std::path::Path) -> std::io::Result<()> {
    init_git_repo(repo);
    fs::create_dir_all(repo.join("src"))?;
    fs::write(
        repo.join("src/clean.ts"),
        "export function add(a: number, b: number) {\n  return a + b;\n}\n",
    )?;
    fs::write(
        repo.join("src/risky.ts"),
        "export function run(x: unknown) {\n  return x;\n}\n",
    )?;
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-m", "initial"]);

    let risky_after = concat!(
        "// TO",
        "DO: restore auth check\n// eslint-disable-next-line no-console\nexport function run(x: unknown) {\n  return x;\n}\n"
    );
    fs::write(
        repo.join("src/clean.ts"),
        "// Explains add helper.\nexport function add(a: number, b: number) {\n  return a + b;\n}\n",
    )?;
    fs::write(repo.join("src/risky.ts"), risky_after)
}

#[test]
fn check_ignore_comments_flag_and_config_enforce_smell_safety_invariant() {
    let dir = TempDir::new("ignore-comments");
    let repo = dir.path().join("repo");
    let xdg = dir.path().join("xdg");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&xdg).unwrap();
    setup_comment_check_repo(&repo).unwrap();

    // 1. Without `--ignore-comments`, clean.ts stays in `core_logic`
    let default_out = run_diffvet(&repo, &xdg, &["check", "--format", "json"]);
    assert_eq!(default_out.status.code(), Some(0));
    let default_json: Value = serde_json::from_slice(&default_out.stdout).unwrap();
    let clean_default = find_json_file(&default_json, "src/clean.ts").unwrap();
    assert_eq!(clean_default["lane"], "core_logic");
    assert!(clean_default["mechanical_reason"].is_null());

    // 2. With `--ignore-comments` + `--fail-on warn`, clean collapses while risky stays Flagged
    let ignored_out = run_diffvet(
        &repo,
        &xdg,
        &[
            "check",
            "--format",
            "json",
            "--ignore-comments",
            "--fail-on",
            "warn",
        ],
    );
    assert_eq!(ignored_out.status.code(), Some(1));
    let ignored_json: Value = serde_json::from_slice(&ignored_out.stdout).unwrap();
    let clean_ignored = find_json_file(&ignored_json, "src/clean.ts").unwrap();
    assert_eq!(clean_ignored["lane"], "mechanical");
    assert_eq!(clean_ignored["mechanical_reason"], "comment_only");

    let risky_ignored = find_json_file(&ignored_json, "src/risky.ts").unwrap();
    assert_eq!(risky_ignored["lane"], "flagged");
    assert_eq!(
        risky_ignored["hunks"][0]["mechanical_reason"],
        "comment_only"
    );
    let rule_ids: Vec<&str> = ignored_json["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["rule_id"].as_str())
        .collect();
    assert!(rule_ids.contains(&"code.stub-or-sleep"));
    assert!(rule_ids.contains(&"lint.suppression-added"));

    // 3. Repo `.diffvet.toml` `[mechanical].collapse_comment_only = true` works without CLI flag
    fs::write(
        repo.join(REPO_CONFIG_FILE_NAME),
        "[mechanical]\ncollapse_comment_only = true\n",
    )
    .unwrap();
    let cfg_out = run_diffvet(&repo, &xdg, &["check", "--format", "json"]);
    assert_eq!(cfg_out.status.code(), Some(0));
    let cfg_json: Value = serde_json::from_slice(&cfg_out.stdout).unwrap();
    let clean_cfg = find_json_file(&cfg_json, "src/clean.ts").unwrap();
    assert_eq!(clean_cfg["lane"], "mechanical");
    assert_eq!(clean_cfg["mechanical_reason"], "comment_only");
}

fn setup_tests_group_repo(repo: &std::path::Path) -> std::io::Result<()> {
    use std::fmt::Write as _;

    fs::create_dir_all(repo.join("src"))?;
    fs::create_dir_all(repo.join("tests"))?;
    init_git_repo(repo);

    fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )?;
    fs::write(
        repo.join("src/core.rs"),
        "fn calc(x: i32) -> i32 {\n    x + 1\n}\n",
    )?;
    fs::write(
        repo.join("src/inline_only.rs"),
        "fn helper(x: i32) -> i32 {\n    x * 2\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn ok() { assert_eq!(super::helper(2), 4); }\n}\n",
    )?;
    let mut mixed_before = String::from("fn prod(x: i32) -> i32 {\n    x + 1\n}\n");
    for i in 0..8 {
        let _ = writeln!(mixed_before, "fn pad_{i}() -> i32 {{ {i} }}");
    }
    mixed_before.push_str(
        "\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn checks() { assert_eq!(super::prod(1), 2); }\n}\n",
    );
    fs::write(repo.join("src/mixed.rs"), &mixed_before)?;
    fs::write(
        repo.join("tests/unit_test.rs"),
        "#[test]\nfn base() {\n    assert_eq!(1, 1);\n}\n",
    )?;
    fs::write(
        repo.join("tests/risky_test.rs"),
        "#[test]\nfn risky() {\n    assert_eq!(1, 1);\n}\n",
    )?;

    run_git(repo, &["add", "."]);
    run_git(repo, &["commit", "-m", "initial"]);

    fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.2.0\"\nedition = \"2024\"\n",
    )?;
    fs::write(
        repo.join("src/core.rs"),
        "fn calc(x: i32) -> i32 {\n    x + 2\n}\n",
    )?;
    fs::write(
        repo.join("src/inline_only.rs"),
        "fn helper(x: i32) -> i32 {\n    x * 2\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn ok() {\n        assert_eq!(super::helper(2), 4);\n        assert_eq!(super::helper(3), 6);\n    }\n}\n",
    )?;
    let mixed_after = mixed_before.replacen("x + 1", "x + 3", 1).replacen(
        "assert_eq!(super::prod(1), 2);",
        "assert_eq!(super::prod(1), 4);",
        1,
    );
    fs::write(repo.join("src/mixed.rs"), mixed_after)?;
    fs::write(
        repo.join("tests/unit_test.rs"),
        "#[test]\nfn base() {\n    assert_eq!(1, 1);\n    assert_eq!(2, 2);\n}\n",
    )?;
    fs::write(
        repo.join("tests/risky_test.rs"),
        concat!(
            "#[test]\n#[",
            "ignore]\nfn risky() {\n    assert_eq!(1, 1);\n}\n"
        ),
    )
}

#[test]
fn check_surfaces_tests_group_counts_across_human_markdown_and_json_formats() {
    let dir = TempDir::new("tests-group-cli");
    let repo = dir.path().join("repo");
    let xdg = dir.path().join("xdg");
    fs::create_dir_all(&xdg).unwrap();
    setup_tests_group_repo(&repo).unwrap();

    // Human output includes `Tests` count cleanly.
    let human = run_diffvet(&repo, &xdg, &["check", "--format", "human"]);
    assert_eq!(human.status.code(), Some(0));
    let human_str = String::from_utf8(human.stdout).unwrap();
    assert!(
        human_str.contains("Files: 6 (1 Flagged, 2 Core Logic, 2 Tests, 1 Mechanical)"),
        "human:\n{human_str}"
    );

    // Markdown output includes `Tests` count cleanly.
    let md = run_diffvet(&repo, &xdg, &["check", "--format", "markdown"]);
    assert_eq!(md.status.code(), Some(0));
    let md_str = String::from_utf8(md.stdout).unwrap();
    assert!(
        md_str.contains("- **Files:** 6 (1 Flagged, 2 Core Logic, 2 Tests, 1 Mechanical)"),
        "markdown:\n{md_str}"
    );

    // JSON output stays schema_version = 1 with additive `groups` and per-file/hunk `group`.
    let json_out = run_diffvet(&repo, &xdg, &["check", "--format", "json"]);
    assert_eq!(json_out.status.code(), Some(0));
    let doc: Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(doc["schema_version"], 1);
    assert_eq!(doc["budget"]["total_files"], 6);
    assert_eq!(doc["budget"]["flagged_files"], 1);
    assert_eq!(doc["budget"]["core_logic_files"], 4);
    assert_eq!(doc["budget"]["mechanical_files"], 1);
    assert_eq!(doc["groups"]["flagged"]["files"], 1);
    assert_eq!(doc["groups"]["core_logic"]["files"], 2);
    assert_eq!(doc["groups"]["tests"]["files"], 2);
    assert_eq!(doc["groups"]["mechanical"]["files"], 1);

    let unit_test = find_json_file(&doc, "tests/unit_test.rs").unwrap();
    assert_eq!(unit_test["lane"], "core_logic");
    assert_eq!(unit_test["group"], "tests");

    let inline_only = find_json_file(&doc, "src/inline_only.rs").unwrap();
    assert_eq!(inline_only["lane"], "core_logic");
    assert_eq!(inline_only["group"], "tests");

    let mixed = find_json_file(&doc, "src/mixed.rs").unwrap();
    assert_eq!(mixed["lane"], "core_logic");
    assert_eq!(mixed["group"], "core_logic");
    assert_eq!(mixed["hunks"][0]["group"], "core_logic");
    assert_eq!(mixed["hunks"][1]["group"], "tests");

    let risky = find_json_file(&doc, "tests/risky_test.rs").unwrap();
    assert_eq!(risky["lane"], "flagged");
    assert_eq!(risky["group"], "flagged");
}
