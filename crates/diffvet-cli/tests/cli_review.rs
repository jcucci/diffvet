//! End-to-end CLI integration tests for `diffvet review` argument/source wiring and non-TTY safety.

use std::fs;

use diffvet_core::{CheckpointInput, CheckpointStore};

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
                "diffvet-cli-review-{label}-{}-{id}",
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
}

use helpers::{TempDir, init_git_repo, run_diffvet, run_git};

#[test]
fn review_loads_working_tree_staged_range_and_since_last_then_reports_non_tty_cleanly() {
    let tmp = TempDir::new("sources");
    let repo = tmp.path().join("repo");
    let xdg = tmp.path().join("xdg");
    let non_git = tmp.path().join("non-git");
    fs::create_dir_all(&xdg).unwrap();
    fs::create_dir_all(&non_git).unwrap();
    init_git_repo(&repo);

    fs::write(repo.join("lib.rs"), "pub fn v() -> i32 { 1 }\n").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "initial"]);

    fs::write(repo.join("lib.rs"), "pub fn v() -> i32 { 2 }\n").unwrap();
    run_git(&repo, &["add", "lib.rs"]);
    run_git(&repo, &["commit", "-m", "second"]);

    // Save a checkpoint so `--since-last` resolves cleanly before TUI launch.
    let store = CheckpointStore::resolve(&repo).unwrap();
    store.save(&CheckpointInput::new("working tree")).unwrap();

    // Create a staged change and a working-tree change.
    fs::write(repo.join("lib.rs"), "pub fn v() -> i32 { 3 }\n").unwrap();
    run_git(&repo, &["add", "lib.rs"]);
    fs::write(repo.join("lib.rs"), "pub fn v() -> i32 { 4 }\n").unwrap();

    // Bare `diffvet` and all four review source modes parse config + diff cleanly and exit cleanly
    // with code 2 reporting TTY requirement when invoked non-interactively (piped stdin/stdout).
    for args in [
        &[][..],
        &["review"][..],
        &["review", "--staged"][..],
        &["review", "HEAD~1..HEAD"][..],
        &["review", "--since-last"][..],
        &["review", "--output", "stdout"][..],
    ] {
        let out = run_diffvet(&repo, &xdg, args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "args={args:?} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("TTY"),
            "expected clean TTY error for {args:?}, got: {stderr}"
        );
    }

    // Outside a git repository, bare `diffvet` and `diffvet review` both report a git repo error
    // before attempting TTY initialization.
    for args in [&[][..], &["review"][..]] {
        let non_git_out = run_diffvet(&non_git, &xdg, args);
        assert_eq!(non_git_out.status.code(), Some(2), "args={args:?}");
        assert!(
            String::from_utf8_lossy(&non_git_out.stderr).contains("not a git repository"),
            "args={args:?} stderr: {}",
            String::from_utf8_lossy(&non_git_out.stderr)
        );
    }
}

#[test]
fn help_version_and_unknown_flag_behavior_preserved() {
    let tmp = TempDir::new("help-version");
    let xdg = tmp.path().join("xdg");
    fs::create_dir_all(&xdg).unwrap();

    for flag in ["--help", "-h"] {
        let out = run_diffvet(tmp.path(), &xdg, &[flag]);
        assert_eq!(out.status.code(), Some(0), "flag={flag}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("defaults to `diffvet review`"),
            "expected `{flag}` output to mention default review behavior, got:\n{stdout}"
        );
    }

    for flag in ["--version", "-V"] {
        let out = run_diffvet(tmp.path(), &xdg, &[flag]);
        assert_eq!(out.status.code(), Some(0), "flag={flag}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.starts_with(&format!("diffvet {}", env!("CARGO_PKG_VERSION"))),
            "unexpected `{flag}` output: {stdout}"
        );
    }

    let unknown = run_diffvet(tmp.path(), &xdg, &["--unknown-flag"]);
    assert_eq!(unknown.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&unknown.stderr).contains("--unknown-flag"),
        "stderr: {}",
        String::from_utf8_lossy(&unknown.stderr)
    );
}
