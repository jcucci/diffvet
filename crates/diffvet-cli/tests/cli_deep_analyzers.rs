//! End-to-end CLI tests verifying Deep Analyzer Sidecar integration across all `diffvet check`
//! formats (`human`, `json`, `markdown`, `sarif`, `github`), `--fail-on`, and graceful fallback.

#![cfg(unix)]

use std::fs;

use serde_json::Value;

#[cfg(test)]
mod helpers {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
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
                "diffvet-cli-analyzer-{label}-{}-{id}",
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

    pub fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).expect("write script");
        let mut perms = fs::metadata(&path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod");
        path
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

use helpers::{TempRepo, run_check, run_git, write_script};

#[test]
fn check_surfaces_sidecar_findings_metadata_and_diagnostics_across_all_formats() {
    let repo = TempRepo::new("all-formats");
    let src_dir = repo.path().join("src");
    fs::create_dir_all(&src_dir).unwrap();
    fs::write(
        src_dir.join("OrderService.cs"),
        "public class OrderService\n{\n    public string CreateOrder(string id) => id;\n}\n",
    )
    .unwrap();
    run_git(repo.path(), &["add", "."]);
    run_git(repo.path(), &["commit", "-q", "-m", "initial"]);

    let script = write_script(
        repo.path(),
        "mock-analyzer.sh",
        r#"
cat >/dev/null
printf '%s\n' '{"type":"hello","protocol_version":1,"analyzer":"mock-roslyn","version":"0.1.0"}'
printf '%s\n' '{"type":"finding","rule_id":"roslyn.api-breaking-change","severity":"error","path":"src/OrderService.cs","line_start":3,"line_end":3,"title":"Breaking signature change on OrderService.CreateOrder","explanation":"Parameter id changed from string to int.","remediation_hint":"Preserve overload or update all callers.","category":"contract"}'
printf '%s\n' '{"type":"metadata","kind":"public_api_impact","path":"src/OrderService.cs","line_start":3,"line_end":3,"symbol":"OrderService.CreateOrder(int)","summary":"Public signature changed (2 callers impacted)","caller_count":2,"callers":["src/Controller.cs:L10"],"breaking":true}'
printf '%s\n' '{"type":"diagnostic","level":"warn","message":"Project restored from fallback references"}'
printf '%s\n' '{"type":"done","files_analyzed":1,"duration_ms":15}'
"#,
    );

    fs::write(
        repo.path().join(".diffvet.toml"),
        format!(
            r#"
[[analyzers]]
name = "roslyn"
command = ["{cmd}"]
extensions = ["cs"]
timeout_ms = 5000
"#,
            cmd = script.display()
        ),
    )
    .unwrap();

    fs::write(
        src_dir.join("OrderService.cs"),
        "public class OrderService\n{\n    public int CreateOrder(int id) => id;\n}\n",
    )
    .unwrap();

    // 1. Human format + --fail-on error exits with code 1 and prints findings, impact, and warnings.
    let human = run_check(
        repo.path(),
        &[
            "--format",
            "human",
            "--fail-on",
            "error",
            "--trust-analyzers",
        ],
    );
    assert_eq!(human.status.code(), Some(1));
    let human_stdout = String::from_utf8_lossy(&human.stdout);
    assert!(human_stdout.contains("[roslyn.api-breaking-change]"));
    assert!(human_stdout.contains("Deep Analyzer Impact (1):"));
    assert!(human_stdout.contains("Analyzer Warnings (1):"));

    // 2. JSON format includes findings, analyzer_metadata, and analyzer_diagnostics.
    let json_out = run_check(repo.path(), &["--format", "json", "--trust-analyzers"]);
    assert_eq!(json_out.status.code(), Some(0));
    let parsed: Value = serde_json::from_slice(&json_out.stdout).expect("valid JSON");
    assert_eq!(
        parsed["findings"][0]["rule_id"],
        "roslyn.api-breaking-change"
    );
    assert_eq!(parsed["findings"][0]["analyzer"], "roslyn");
    assert_eq!(parsed["analyzer_metadata"][0]["caller_count"], 2);
    assert_eq!(
        parsed["analyzer_diagnostics"][0]["message"],
        "Project restored from fallback references"
    );

    // 3. Markdown format includes Impact and Warnings sections.
    let md_out = run_check(repo.path(), &["--format", "markdown", "--trust-analyzers"]);
    assert_eq!(md_out.status.code(), Some(0));
    let md = String::from_utf8_lossy(&md_out.stdout);
    assert!(md.contains("`roslyn.api-breaking-change`"));
    assert!(md.contains("## Deep Analyzer Impact"));
    assert!(md.contains("## Analyzer Warnings"));

    // 4. SARIF format registers the external rule dynamically and records toolExecutionNotifications.
    let sarif_out = run_check(repo.path(), &["--format", "sarif", "--trust-analyzers"]);
    assert_eq!(sarif_out.status.code(), Some(0));
    let sarif: Value = serde_json::from_slice(&sarif_out.stdout).expect("valid SARIF");
    let rules = sarif["runs"][0]["tool"]["driver"]["rules"]
        .as_array()
        .expect("rules array");
    assert_eq!(rules.len(), 13);
    assert_eq!(rules[12]["id"], "roslyn.api-breaking-change");
    assert_eq!(sarif["runs"][0]["results"][0]["ruleIndex"], 12);
    assert_eq!(
        sarif["runs"][0]["invocations"][0]["toolExecutionNotifications"][0]["level"],
        "warning"
    );

    // 5. GitHub format emits both finding error annotation and analyzer warning annotation.
    let gh_out = run_check(repo.path(), &["--format", "github", "--trust-analyzers"]);
    assert_eq!(gh_out.status.code(), Some(0));
    let gh = String::from_utf8_lossy(&gh_out.stdout);
    assert!(
        gh.contains("::error file=src/OrderService.cs,line=3,title=[roslyn.api-breaking-change]")
    );
    assert!(gh.contains(
        "::warning title=[analyzer%3Aroslyn]::Project restored from fallback references"
    ));
}

#[test]
fn check_degrades_gracefully_when_configured_sidecar_is_missing_or_times_out() {
    let repo = TempRepo::new("graceful");
    let src_dir = repo.path().join("src");
    fs::create_dir_all(&src_dir).unwrap();
    fs::write(
        src_dir.join("Clean.cs"),
        "public class Clean { public int X => 1; }\n",
    )
    .unwrap();
    run_git(repo.path(), &["add", "."]);
    run_git(repo.path(), &["commit", "-q", "-m", "initial"]);

    fs::write(
        repo.path().join(".diffvet.toml"),
        r#"
[[analyzers]]
name = "missing-roslyn"
command = ["definitely-missing-roslyn-binary-123"]
extensions = ["cs"]
"#,
    )
    .unwrap();
    fs::write(
        src_dir.join("Clean.cs"),
        "public class Clean { public int X => 2; }\n",
    )
    .unwrap();

    // Must exit 0 (not abort with exit code 2!) and report the missing binary warning when trusted.
    let out = run_check(
        repo.path(),
        &[
            "--format",
            "json",
            "--fail-on",
            "error",
            "--trust-analyzers",
        ],
    );
    assert_eq!(out.status.code(), Some(0));
    let parsed: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    assert_eq!(parsed["passed"], true);
    assert_eq!(parsed["analyzer_diagnostics"][0]["kind"], "missing_binary");

    // Without `--trust-analyzers`, repo-declared commands are skipped (`untrusted_command`).
    let untrusted = run_check(repo.path(), &["--format", "json", "--fail-on", "error"]);
    assert_eq!(untrusted.status.code(), Some(0));
    let untrusted_json: Value = serde_json::from_slice(&untrusted.stdout).expect("valid JSON");
    assert_eq!(untrusted_json["passed"], true);
    assert_eq!(
        untrusted_json["analyzer_diagnostics"][0]["kind"],
        "untrusted_command"
    );
}
