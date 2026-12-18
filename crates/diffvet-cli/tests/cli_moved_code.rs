//! End-to-end CLI integration tests for Issue #58 move provenance in
//! `diffvet check --format json|markdown|human`.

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
                "diffvet-cli-moved-{label}-{}-{id}",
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

    pub fn setup_moved_code_repo(repo: &Path) {
        fs::create_dir_all(repo.join("src")).expect("create src dir");
        run_git(repo, &["init", "-b", "main"]);
        run_git(repo, &["config", "user.name", "Test Reviewer"]);
        run_git(repo, &["config", "user.email", "reviewer@example.com"]);

        fs::write(
            repo.join("src/old.rs"),
            "\
fn keep_old() -> usize {
    1
}

fn compute_tax(subtotal: f64, rate: f64, discount: f64) -> f64 {
    let net = (subtotal - discount).max(0.0);
    let clamped = rate.clamp(0.0, 1.0);
    let tax = net * clamped;
    (tax * 100.0).round() / 100.0
}

fn normalize_scores(values: &[f64], floor: f64, ceiling: f64) -> Vec<f64> {
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        let clamped = value.clamp(floor, ceiling);
        let scaled = (clamped * 100.0).round() / 100.0;
        out.push(scaled);
    }
    out
}
",
        )
        .expect("write old.rs");
        fs::write(
            repo.join("src/exact_dest.rs"),
            "fn keep_exact() -> usize {\n    2\n}\n",
        )
        .expect("write exact_dest.rs");
        fs::write(
            repo.join("src/modified_dest.rs"),
            "fn keep_modified() -> usize {\n    3\n}\n",
        )
        .expect("write modified_dest.rs");

        run_git(repo, &["add", "."]);
        run_git(repo, &["commit", "-m", "initial"]);

        fs::write(
            repo.join("src/old.rs"),
            "fn keep_old() -> usize {\n    1\n}\n",
        )
        .expect("update old.rs");
        fs::write(
            repo.join("src/exact_dest.rs"),
            "\
fn keep_exact() -> usize {
    2
}

fn compute_tax(subtotal: f64, rate: f64, discount: f64) -> f64 {
    let net = (subtotal - discount).max(0.0);
    let clamped = rate.clamp(0.0, 1.0);
    let tax = net * clamped;
    (tax * 100.0).round() / 100.0
}
",
        )
        .expect("update exact_dest.rs");
        fs::write(
            repo.join("src/modified_dest.rs"),
            "\
fn keep_modified() -> usize {
    3
}

fn normalize_scores(values: &[f64], floor: f64, ceiling: f64) -> Vec<f64> {
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        let clamped = value.clamp(floor, ceiling + 1.0);
        let scaled = (clamped * 100.0).ceil() / 100.0;
        out.push(scaled);
    }
    out
}
",
        )
        .expect("update modified_dest.rs");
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
}

#[test]
fn check_json_markdown_and_human_render_exact_and_modified_move_provenance() {
    let temp = helpers::TempDir::new("reports");
    let repo = temp.path().join("repo");
    let xdg = temp.path().join("xdg");
    std::fs::create_dir_all(&xdg).expect("xdg");
    helpers::setup_moved_code_repo(&repo);

    // 1. JSON report
    let json_out = helpers::run_diffvet(&repo, &xdg, &["check", "--format", "json"]);
    assert!(
        json_out.status.success(),
        "json check failed: {}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let json_text = String::from_utf8(json_out.stdout).expect("utf8 json");
    let doc: Value = serde_json::from_str(&json_text).expect("parse json");

    let moved_blocks = doc["moved_blocks"].as_array().expect("moved_blocks array");
    assert_eq!(moved_blocks.len(), 2);

    let exact = moved_blocks
        .iter()
        .find(|m| m["symbol_name"] == "compute_tax")
        .expect("compute_tax record");
    assert_eq!(exact["kind"], "exact");
    assert_eq!(exact["edited_lines"], 0);
    assert_eq!(exact["moved_from"], "src/old.rs:L5-L10");
    assert_eq!(exact["moved_to"], "src/exact_dest.rs:L5-L10");

    let modified = moved_blocks
        .iter()
        .find(|m| m["symbol_name"] == "normalize_scores")
        .expect("normalize_scores record");
    assert_eq!(modified["kind"], "modified");
    assert_eq!(modified["edited_lines"], 2);
    assert_eq!(modified["moved_from"], "src/old.rs:L12-L20");
    assert_eq!(modified["moved_to"], "src/modified_dest.rs:L5-L13");

    let files = doc["files"].as_array().expect("files array");
    let exact_file = files
        .iter()
        .find(|f| f["path"] == "src/exact_dest.rs")
        .expect("exact_dest file");
    assert_eq!(exact_file["lane"], "mechanical");
    assert_eq!(exact_file["mechanical_reason"], "moved_code");
    assert_eq!(
        exact_file["hunks"][0]["move_provenance"][0]["moved_from"],
        "src/old.rs:L5-L10"
    );

    let mod_file = files
        .iter()
        .find(|f| f["path"] == "src/modified_dest.rs")
        .expect("modified_dest file");
    assert_eq!(mod_file["lane"], "core_logic");
    assert_eq!(
        mod_file["hunks"][0]["move_provenance"][0]["moved_from"],
        "src/old.rs:L12-L20"
    );
    assert_eq!(
        mod_file["hunks"][0]["move_provenance"][0]["edited_lines"],
        2
    );

    // 2. Markdown report
    let md_out = helpers::run_diffvet(&repo, &xdg, &["check", "--format", "markdown"]);
    assert!(md_out.status.success());
    let md = String::from_utf8(md_out.stdout).expect("utf8 md");
    assert!(md.contains("## Moved Code"));
    assert!(md.contains(
        "`exact` | `compute_tax` | `src/old.rs:L5-L10` | `src/exact_dest.rs:L5-L10` | unchanged"
    ));
    assert!(md.contains(
        "`modified` | `normalize_scores` | `src/old.rs:L12-L20` | `src/modified_dest.rs:L5-L13` | 2 lines edited"
    ));

    // 3. Human report
    let human_out = helpers::run_diffvet(&repo, &xdg, &["check", "--format", "human"]);
    assert!(human_out.status.success());
    let human = String::from_utf8(human_out.stdout).expect("utf8 human");
    assert!(human.contains("Moved Code (2):"));
    assert!(
        human.contains("src/old.rs:L5-L10 -> src/exact_dest.rs:L5-L10  compute_tax (unchanged)")
    );
    assert!(human.contains(
        "src/old.rs:L12-L20 -> src/modified_dest.rs:L5-L13  normalize_scores (2 lines edited)"
    ));
}
