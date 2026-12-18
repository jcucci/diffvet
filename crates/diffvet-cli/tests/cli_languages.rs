//! End-to-end CLI integration tests for `diffvet languages`, `[languages.overrides]`,
//! and shebang language detection in `diffvet check`.

use std::fs;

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
                "diffvet-cli-langs-{label}-{}-{id}",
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

    pub fn run_git(repo: &Path, args: &[&str]) {
        let output = Command::new("git")
            .current_dir(repo)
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

    pub fn init_git_repo(repo: &Path) {
        fs::create_dir_all(repo).unwrap();
        run_git(repo, &["init", "-b", "main"]);
        run_git(repo, &["config", "user.name", "DiffVet Test"]);
        run_git(repo, &["config", "user.email", "test@diffvet.dev"]);
        fs::write(repo.join("README.md"), "# demo\n").unwrap();
        run_git(repo, &["add", "README.md"]);
        run_git(repo, &["commit", "-m", "chore: initial commit"]);
    }

    pub fn run_diffvet(cwd: &Path, xdg_config_home: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_diffvet"))
            .current_dir(cwd)
            .env("XDG_CONFIG_HOME", xdg_config_home)
            .env("HOME", xdg_config_home)
            .args(args)
            .output()
            .expect("spawn diffvet binary")
    }
}

use helpers::{TempDir, init_git_repo, run_diffvet, run_git};

#[test]
fn languages_command_outputs_human_and_json_including_overrides_and_analyzers() {
    let dir = TempDir::new("languages-cmd");
    let xdg = dir.path().join("xdg");
    let non_git = dir.path().join("non-git");
    fs::create_dir_all(&xdg).unwrap();
    fs::create_dir_all(&non_git).unwrap();

    // Works outside a git repository with zero config files.
    let plain_human = run_diffvet(&non_git, &xdg, &["languages"]);
    assert_eq!(plain_human.status.code(), Some(0));
    let human_stdout = String::from_utf8_lossy(&plain_human.stdout);
    assert!(human_stdout.contains("Built-in Tree-sitter language packs"));
    assert!(human_stdout.contains("csharp"));
    assert!(human_stdout.contains("typescript"));
    assert!(human_stdout.contains("rust"));
    assert!(human_stdout.contains("go"));
    assert!(human_stdout.contains("python"));
    assert!(human_stdout.contains("programming"));
    assert!(human_stdout.contains("python3"));
    assert!(human_stdout.contains("node"));

    // Inside a repo with `[languages.overrides]` and `[[analyzers]]` configured.
    let repo = dir.path().join("repo");
    init_git_repo(&repo);
    fs::write(
        repo.join(".diffvet.toml"),
        r#"
[languages.overrides]
"*.csx" = "csharp"
"scripts/*" = "python"

[[analyzers]]
name = "roslyn"
command = ["diffvet-roslyn", "--stdio"]
extensions = ["cs"]
timeout_ms = 12000
"#,
    )
    .unwrap();

    let json_output = run_diffvet(&repo, &xdg, &["languages", "--format", "json"]);
    assert_eq!(json_output.status.code(), Some(0));
    let payload: serde_json::Value =
        serde_json::from_slice(&json_output.stdout).expect("valid JSON output");

    let packs = payload["packs"].as_array().expect("packs array");
    assert!(packs.len() >= 5);
    let python_pack = packs
        .iter()
        .find(|p| p["id"] == "python")
        .expect("python pack in JSON");
    assert_eq!(python_pack["tier"], "programming");
    assert!(
        python_pack["shebangs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "python3")
    );
    assert_eq!(python_pack["capabilities"]["semantic"], true);
    assert_eq!(python_pack["capabilities"]["symbols"], true);
    assert_eq!(python_pack["capabilities"]["highlights"], true);

    let overrides = payload["overrides"].as_array().expect("overrides array");
    assert_eq!(overrides.len(), 2);
    assert!(
        overrides
            .iter()
            .any(|o| o["glob"] == "*.csx" && o["language"] == "csharp")
    );
    assert!(
        overrides
            .iter()
            .any(|o| o["glob"] == "scripts/*" && o["language"] == "python")
    );

    let analyzers = payload["analyzers"].as_array().expect("analyzers array");
    assert_eq!(analyzers.len(), 1);
    assert_eq!(analyzers[0]["name"], "roslyn");
    assert_eq!(analyzers[0]["timeout_ms"], 12000);
    assert_eq!(analyzers[0]["trusted"], false);
}

#[test]
fn check_applies_language_overrides_and_shebang_sniffing_and_rejects_unknown_language_id() {
    let dir = TempDir::new("check-overrides-shebang");
    let xdg = dir.path().join("xdg");
    let repo = dir.path().join("repo");
    fs::create_dir_all(&xdg).unwrap();
    init_git_repo(&repo);

    fs::write(
        repo.join(".diffvet.toml"),
        r#"
[languages.overrides]
"*.csx" = "csharp"
"#,
    )
    .unwrap();

    // 1. Custom extension mapped via `[languages.overrides]`
    fs::create_dir_all(repo.join("tools")).unwrap();
    fs::write(
        repo.join("tools/Migrate.csx"),
        r"using System;
public class Migrator
{
    public void Run()
    {
        try
        {
            Execute();
        }
        catch (Exception)
        {
        }
    }
}
",
    )
    .unwrap();

    // 2. Extensionless script detected via `#!` shebang
    fs::create_dir_all(repo.join("bin")).unwrap();
    fs::write(
        repo.join("bin/deploy"),
        r"#!/usr/bin/env python3
def run():
    try:
        step()
    except Exception:
        pass
",
    )
    .unwrap();

    run_git(&repo, &["add", "tools/Migrate.csx", "bin/deploy"]);

    let check = run_diffvet(&repo, &xdg, &["check", "--staged", "--format", "json"]);
    assert_eq!(
        check.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&check.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&check.stdout).expect("valid check JSON");
    let findings = report["findings"].as_array().expect("findings array");

    assert!(
        findings
            .iter()
            .any(|f| f["path"] == "tools/Migrate.csx" && f["rule_id"] == "err.swallowed-catch"),
        "expected err.swallowed-catch on overridden Migrate.csx, got {findings:?}"
    );
    assert!(
        findings
            .iter()
            .any(|f| f["path"] == "bin/deploy" && f["rule_id"] == "err.swallowed-catch"),
        "expected err.swallowed-catch on extensionless python shebang script, got {findings:?}"
    );

    // 3. Invalid language ID in `.diffvet.toml` fails cleanly with exit code 2 + typo hint.
    fs::write(
        repo.join(".diffvet.toml"),
        r#"
[languages.overrides]
"*.py3" = "pyton"
"#,
    )
    .unwrap();

    let invalid = run_diffvet(&repo, &xdg, &["languages"]);
    assert_eq!(invalid.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&invalid.stderr);
    assert!(stderr.contains("unknown language `pyton`"), "got: {stderr}");
    assert!(stderr.contains("did you mean `python`"), "got: {stderr}");
}
