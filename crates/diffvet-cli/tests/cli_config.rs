//! End-to-end CLI integration tests for `diffvet init` and config error exit codes.

use std::fs;

use diffvet_core::{Config, ConfigLoadOptions, REPO_CONFIG_FILE_NAME};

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
                "diffvet-cli-test-{label}-{}-{id}",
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

use helpers::{TempDir, run_diffvet};

#[test]
fn init_creates_valid_starter_config_refuses_overwrite_and_supports_force() {
    let dir = TempDir::new("init");
    let xdg = dir.path().join("xdg");
    let repo = dir.path().join("repo");
    let sub = repo.join("src/nested");
    fs::create_dir_all(&xdg).unwrap();
    fs::create_dir_all(&sub).unwrap();
    fs::create_dir(repo.join(".git")).unwrap();

    // 1. `diffvet init` creates `.diffvet.toml` at repo root and exits 0.
    let output = run_diffvet(&sub, &xdg, &["init"]);
    assert_eq!(output.status.code(), Some(0));
    let config_path = repo.join(REPO_CONFIG_FILE_NAME);
    assert!(config_path.is_file());

    // Generated file parses cleanly with diffvet-core.
    let mut options = ConfigLoadOptions::for_dir(&sub);
    options.skip_user_config = true;
    let loaded = Config::load_with_options(&options).unwrap();
    assert_eq!(loaded.config, Config::default());

    // 2. Running `diffvet init` again without `--force` exits with code 2.
    fs::write(&config_path, "# keep me\n").unwrap();
    let second = run_diffvet(&sub, &xdg, &["init"]);
    assert_eq!(second.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(stderr.contains(".diffvet.toml"));
    assert!(stderr.contains("--force"));
    assert_eq!(fs::read_to_string(&config_path).unwrap(), "# keep me\n");

    // 3. Running `diffvet init --force` overwrites and exits 0.
    let forced = run_diffvet(&sub, &xdg, &["init", "--force"]);
    assert_eq!(forced.status.code(), Some(0));
    let content = fs::read_to_string(&config_path).unwrap();
    assert!(content.contains("[rules]"));
    assert!(content.contains("[mechanical]"));
    assert!(content.contains("[aidlc]"));
}

#[test]
fn invalid_repo_or_user_config_exits_with_code_2_and_reports_file_and_field() {
    let dir = TempDir::new("invalid-config");
    let xdg = dir.path().join("xdg");
    let repo = dir.path().join("repo");
    fs::create_dir_all(xdg.join("diffvet")).unwrap();
    fs::create_dir_all(repo.join(".git")).unwrap();

    // Invalid rule ID in repo `.diffvet.toml`:
    let repo_cfg = repo.join(REPO_CONFIG_FILE_NAME);
    fs::write(&repo_cfg, "[rules]\n\"unknown.rule\" = \"warn\"\n").unwrap();

    let output = run_diffvet(&repo, &xdg, &["check"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(".diffvet.toml"), "stderr was: {stderr}");
    assert!(
        stderr.contains("rules.unknown.rule"),
        "stderr was: {stderr}"
    );

    // Repo-defined `aidlc.command_hook` is rejected with exit code 2 for security:
    fs::write(&repo_cfg, "[aidlc]\ncommand_hook = [\"pbcopy\"]\n").unwrap();
    let output = run_diffvet(&repo, &xdg, &["check"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(".diffvet.toml"), "stderr was: {stderr}");
    assert!(
        stderr.contains("aidlc.command_hook"),
        "stderr was: {stderr}"
    );

    // Fix repo config and introduce invalid color in user `$XDG_CONFIG_HOME/diffvet/config.toml`:
    fs::write(&repo_cfg, "[rules]\n\"sec.env-or-secret\" = \"error\"\n").unwrap();
    let user_cfg = xdg.join("diffvet/config.toml");
    fs::write(&user_cfg, "[theme]\nsmell_error = \"#nothex\"\n").unwrap();

    let output = run_diffvet(&repo, &xdg, &["review"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("config.toml"), "stderr was: {stderr}");
    assert!(stderr.contains("theme.smell_error"), "stderr was: {stderr}");

    // Conflicting keybinding in user config exits with code 2 and names file + field:
    fs::write(&user_cfg, "[keybindings]\ncomment = \"a\"\n").unwrap();
    let output = run_diffvet(&repo, &xdg, &["review"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("config.toml"), "stderr was: {stderr}");
    assert!(
        stderr.contains("keybindings.comment"),
        "stderr was: {stderr}"
    );

    // Fix user config and pass invalid `--output` CLI override:
    fs::write(&user_cfg, "[theme]\npreset = \"catppuccin\"\n").unwrap();
    let output = run_diffvet(&repo, &xdg, &["review", "--output", "invalid-target"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("output.default_target"),
        "stderr was: {stderr}"
    );
}
