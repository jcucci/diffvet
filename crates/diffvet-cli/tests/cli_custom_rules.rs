//! End-to-end CLI tests verifying `[[custom_rules]]` across `diffvet check`
//! (`human`, `json`, `markdown`, `sarif`, `github`), `--fail-on`, `diffvet prompt`,
//! and exit-code-2 config validation diagnostics.

use std::fs;

use serde_json::Value;

#[cfg(test)]
mod helpers {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    pub struct TempRepo {
        path: PathBuf,
    }

    impl TempRepo {
        pub fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "diffvet-cli-custom-rules-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp repo");
            run_git(&path, &["init", "-q"]);
            run_git(&path, &["config", "user.name", "Test User"]);
            run_git(&path, &["config", "user.email", "test@example.com"]);
            Self { path }
        }

        pub fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    pub fn run_git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    pub fn diffvet_bin() -> &'static str {
        env!("CARGO_BIN_EXE_diffvet")
    }

    pub fn run_check(dir: &Path, args: &[&str]) -> std::process::Output {
        Command::new(diffvet_bin())
            .arg("check")
            .args(args)
            .current_dir(dir)
            .env("XDG_CONFIG_HOME", dir.join(".empty-xdg"))
            .env("HOME", dir.join(".empty-home"))
            .output()
            .expect("run diffvet check")
    }
}

use helpers::{TempRepo, run_check, run_git};

#[test]
fn check_surfaces_custom_tree_sitter_rules_across_all_output_formats() {
    let repo = TempRepo::new("all-formats");
    let src_dir = repo.path().join("src");
    let rules_dir = repo.path().join(".diffvet/rules");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&rules_dir).unwrap();

    fs::write(
        src_dir.join("OrderRepo.cs"),
        "public class OrderRepo\n{\n    public void Existing(Db db)\n    {\n        db.FromSqlRaw(\"SELECT 1\");\n    }\n\n    public void Load(Db db, string id)\n    {\n    }\n}\n",
    )
    .unwrap();
    fs::write(
        rules_dir.join("no-raw-sql.scm"),
        r#"
(invocation_expression
  function: (member_access_expression
    name: (identifier) @_method)
  (#eq? @_method "FromSqlRaw")) @match
"#,
    )
    .unwrap();
    fs::write(
        repo.path().join(".diffvet.toml"),
        r#"
[[custom_rules]]
id = "custom.no-raw-sql"
languages = ["csharp"]
severity = "error"
category = "security"
title = "Raw SQL execution detected"
remediation_hint = "Use parameterized LINQ or FromSqlInterpolated queries."
query_file = ".diffvet/rules/no-raw-sql.scm"
"#,
    )
    .unwrap();

    run_git(repo.path(), &["add", "."]);
    run_git(repo.path(), &["commit", "-q", "-m", "initial"]);

    // Modify ONLY `Load`; `Existing` on line 5 must NOT trigger in default `added` mode.
    fs::write(
        src_dir.join("OrderRepo.cs"),
        "public class OrderRepo\n{\n    public void Existing(Db db)\n    {\n        db.FromSqlRaw(\"SELECT 1\");\n    }\n\n    public void Load(Db db, string id)\n    {\n        db.FromSqlRaw(\"SELECT * FROM Orders WHERE Id = \" + id);\n    }\n}\n",
    )
    .unwrap();

    // 1-3. Human, JSON, and Markdown formats.
    assert_human_json_markdown(repo.path());

    // 4-5. SARIF 2.1.0 and GitHub Actions formats.
    assert_sarif_and_github(repo.path());

    // 6. `diffvet prompt --output stdout` replays a saved prompt containing the custom finding.
    assert_prompt_cli_replay(repo.path());
}

#[cfg(test)]
fn assert_human_json_markdown(repo_dir: &std::path::Path) {
    let human = run_check(repo_dir, &["--format", "human", "--fail-on", "error"]);
    assert_eq!(human.status.code(), Some(1));
    let human_stdout = String::from_utf8_lossy(&human.stdout);
    assert!(human_stdout.contains("src/OrderRepo.cs:L10-L10"));
    assert!(human_stdout.contains("[custom.no-raw-sql]"));
    assert!(human_stdout.contains("Raw SQL execution detected"));
    assert!(human_stdout.contains("FromSqlInterpolated"));
    assert!(
        !human_stdout.contains("L5-L5"),
        "untouched pre-existing FromSqlRaw on line 5 must not fire:\n{human_stdout}"
    );

    let json_out = run_check(repo_dir, &["--format", "json"]);
    assert_eq!(json_out.status.code(), Some(0));
    let parsed: Value = serde_json::from_slice(&json_out.stdout).expect("valid json");
    let findings = parsed["findings"].as_array().expect("findings array");
    let custom = findings
        .iter()
        .find(|f| f["rule_id"] == "custom.no-raw-sql")
        .expect("custom finding in json");
    assert_eq!(custom["severity"], "error");
    assert_eq!(custom["line_start"], 10);
    assert!(custom.get("analyzer").is_none());

    let md_out = run_check(repo_dir, &["--format", "markdown"]);
    assert_eq!(md_out.status.code(), Some(0));
    let md_stdout = String::from_utf8_lossy(&md_out.stdout);
    assert!(md_stdout.contains("`custom.no-raw-sql`"));
    assert!(md_stdout.contains("`src/OrderRepo.cs:L10-L10`"));
}

#[cfg(test)]
fn assert_sarif_and_github(repo_dir: &std::path::Path) {
    let sarif_out = run_check(repo_dir, &["--format", "sarif"]);
    assert_eq!(sarif_out.status.code(), Some(0));
    let sarif: Value = serde_json::from_slice(&sarif_out.stdout).expect("valid sarif json");
    let rules = sarif["runs"][0]["tool"]["driver"]["rules"]
        .as_array()
        .expect("sarif rules");
    let custom_rule_idx = rules
        .iter()
        .position(|r| r["id"] == "custom.no-raw-sql")
        .expect("custom rule descriptor in sarif");
    let descriptor = &rules[custom_rule_idx];
    assert_eq!(descriptor["name"], "CustomNoRawSql");
    assert_eq!(descriptor["properties"]["category"], "Security");
    assert_eq!(
        descriptor["fullDescription"]["text"],
        "Raw SQL execution detected"
    );
    assert!(
        !descriptor["fullDescription"]["text"]
            .as_str()
            .unwrap()
            .contains("SELECT * FROM Orders"),
        "rule-level SARIF fullDescription must not leak per-occurrence source snippets"
    );
    let tags = descriptor["properties"]["tags"]
        .as_array()
        .expect("sarif tags");
    assert!(tags.iter().any(|t| t == "custom-rule"));
    assert!(!tags.iter().any(|t| t == "deep-analyzer"));

    let results = sarif["runs"][0]["results"]
        .as_array()
        .expect("sarif results");
    let custom_res = results
        .iter()
        .find(|r| r["ruleId"] == "custom.no-raw-sql")
        .expect("custom result in sarif");
    assert_eq!(custom_res["ruleIndex"], custom_rule_idx);
    assert_eq!(custom_res["level"], "error");
    assert!(
        custom_res["message"]["text"]
            .as_str()
            .unwrap()
            .contains("FromSqlRaw"),
        "result-level SARIF message should preserve occurrence snippet"
    );
    assert_eq!(
        custom_res["locations"][0]["physicalLocation"]["region"]["startLine"],
        10
    );

    let gh_out = run_check(repo_dir, &["--format", "github"]);
    assert_eq!(gh_out.status.code(), Some(0));
    let gh_stdout = String::from_utf8_lossy(&gh_out.stdout);
    assert!(
        gh_stdout.contains(
            "::error file=src/OrderRepo.cs,line=10,title=[custom.no-raw-sql] Raw SQL execution detected::"
        ),
        "unexpected github annotation:\n{gh_stdout}"
    );
}

#[cfg(test)]
fn assert_prompt_cli_replay(repo_dir: &std::path::Path) {
    let loaded = diffvet_core::Config::load_with_options(&{
        let mut opts = diffvet_core::ConfigLoadOptions::for_dir(repo_dir);
        opts.skip_user_config = true;
        opts
    })
    .expect("load repo config");
    let diff = diffvet_core::DiffSource::load(&diffvet_core::WorkingTree::new(repo_dir))
        .expect("load working tree diff");
    let report = diffvet_core::RuleEngine::new(Vec::new()).analyze_report(&diff, &loaded.config);
    let compiled = diffvet_core::compile_prompt(
        &diffvet_core::PromptInput {
            verdict: diffvet_core::GateVerdict::RequestChanges,
            scope_label: diff.source_label.clone(),
            diff_summary: None,
            findings: report.findings,
            comments: Vec::new(),
            remediation_overrides: std::collections::BTreeMap::new(),
        },
        &loaded.config.aidlc,
    );
    diffvet_core::PromptStore::resolve(repo_dir)
        .save(&compiled)
        .expect("save prompt");

    let prompt_out = std::process::Command::new(helpers::diffvet_bin())
        .args(["prompt", "--output", "stdout"])
        .current_dir(repo_dir)
        .env("XDG_CONFIG_HOME", repo_dir.join(".empty-xdg"))
        .env("HOME", repo_dir.join(".empty-home"))
        .output()
        .expect("run diffvet prompt");
    assert_eq!(prompt_out.status.code(), Some(0));
    let prompt_stdout = String::from_utf8_lossy(&prompt_out.stdout);
    assert!(prompt_stdout.contains("`src/OrderRepo.cs:L10-L10`"));
    assert!(prompt_stdout.contains("`custom.no-raw-sql`"));
    assert!(prompt_stdout.contains("FromSqlInterpolated"));
}

#[test]
fn check_exits_with_code_2_on_path_traversal_or_invalid_custom_query() {
    let repo = TempRepo::new("invalid-config");
    fs::write(repo.path().join("README.md"), "hello\n").unwrap();
    run_git(repo.path(), &["add", "."]);
    run_git(repo.path(), &["commit", "-q", "-m", "initial"]);

    // Path traversal attempt in repo `.diffvet.toml`.
    fs::write(
        repo.path().join(".diffvet.toml"),
        r#"
[[custom_rules]]
id = "custom.escape"
languages = ["rust"]
title = "Escape attempt"
query_file = "../outside.scm"
"#,
    )
    .unwrap();
    let traversal = run_check(repo.path(), &[]);
    assert_eq!(traversal.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&traversal.stderr);
    assert!(stderr.contains(".."), "expected traversal error: {stderr}");

    // Invalid Tree-sitter `.scm` syntax.
    fs::write(
        repo.path().join(".diffvet.toml"),
        r#"
[[custom_rules]]
id = "custom.broken"
languages = ["rust"]
title = "Broken query"
query = "(call_expression @match"
"#,
    )
    .unwrap();
    let broken = run_check(repo.path(), &[]);
    assert_eq!(broken.status.code(), Some(2));
    let broken_stderr = String::from_utf8_lossy(&broken.stderr);
    assert!(
        broken_stderr.contains("custom.broken"),
        "expected rule id in error: {broken_stderr}"
    );
}
