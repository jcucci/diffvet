//! End-to-end CLI integration tests for `diffvet analyzer list`, `diffvet analyzer doctor`,
//! and `diffvet init --analyzer <preset>`.

use std::fs;

use diffvet_core::{Config, ConfigLoadOptions, REPO_CONFIG_FILE_NAME};
use serde_json::Value;

#[cfg(test)]
mod helpers {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};
    use std::sync::atomic::{AtomicU64, Ordering};

    use diffvet_core::REPO_CONFIG_FILE_NAME;

    pub struct TempEnv {
        pub root: PathBuf,
        pub xdg: PathBuf,
        pub repo: PathBuf,
    }

    impl TempEnv {
        pub fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "diffvet-cli-analyzer-mgmt-{label}-{}-{id}",
                std::process::id()
            ));
            let xdg = root.join("xdg");
            let repo = root.join("repo");
            fs::create_dir_all(xdg.join("diffvet")).expect("create xdg dir");
            fs::create_dir_all(repo.join(".git")).expect("create mock git dir");
            Self { root, xdg, repo }
        }

        pub fn write_user_config(&self, content: &str) -> PathBuf {
            let path = self.xdg.join("diffvet/config.toml");
            fs::write(&path, content).expect("write user config");
            path
        }

        pub fn write_repo_config(&self, content: &str) -> PathBuf {
            let path = self.repo.join(REPO_CONFIG_FILE_NAME);
            fs::write(&path, content).expect("write repo config");
            path
        }

        pub fn run(&self, args: &[&str]) -> Output {
            Command::new(env!("CARGO_BIN_EXE_diffvet"))
                .current_dir(&self.repo)
                .env("XDG_CONFIG_HOME", &self.xdg)
                .env("HOME", self.root.join("empty-home"))
                .args(args)
                .output()
                .expect("run diffvet")
        }

        #[cfg(unix)]
        pub fn run_with_path(&self, args: &[&str], path_env: &std::ffi::OsStr) -> Output {
            Command::new(env!("CARGO_BIN_EXE_diffvet"))
                .current_dir(&self.repo)
                .env("XDG_CONFIG_HOME", &self.xdg)
                .env("HOME", self.root.join("empty-home"))
                .env("PATH", path_env)
                .args(args)
                .output()
                .expect("run diffvet")
        }
    }

    impl Drop for TempEnv {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[cfg(unix)]
    pub fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).expect("write script");
        let mut perms = fs::metadata(&path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod");
        path
    }

    #[cfg(unix)]
    pub fn prepend_path(bin_dir: &Path) -> std::ffi::OsString {
        let current_path = std::env::var_os("PATH").unwrap_or_default();
        let mut path_entries = vec![bin_dir.to_path_buf()];
        path_entries.extend(std::env::split_paths(&current_path));
        std::env::join_paths(path_entries).expect("join PATH")
    }
}

use helpers::TempEnv;
#[cfg(unix)]
use helpers::{prepend_path, write_script};

#[test]
fn analyzer_list_empty_and_layered_human_output() {
    let env = TempEnv::new("list-human");

    let empty_human = env.run(&["analyzer", "list"]);
    assert_eq!(empty_human.status.code(), Some(0));
    let empty_text = String::from_utf8_lossy(&empty_human.stdout);
    assert!(empty_text.contains("Configured deep analyzers (0):"));
    assert!(empty_text.contains("diffvet init --analyzer roslyn"));

    env.write_user_config(
        r#"
[[analyzers]]
name = "roslyn"
command = ["diffvet-roslyn", "--stdio"]
extensions = ["cs"]
timeout_ms = 12000

[analyzers.rules]
"roslyn.CS0168" = "off"

[[analyzers]]
name = "disabled-go"
command = ["diffvet-go", "--stdio"]
extensions = ["go"]
enabled = false
"#,
    );

    env.write_repo_config(
        r#"
[rules]
"roslyn.CS8602" = "error"

[[analyzers]]
name = "roslyn"
timeout_ms = 22000
ignore = ["**/Generated/**"]

[analyzers.rules]
"roslyn.api-breaking-change" = { severity = "error", ignore = ["src/Legacy/**"] }

[[analyzers]]
name = "mypy"
command = ["python3", "scripts/diffvet-mypy.py"]
extensions = ["py", "pyi"]
timeout_ms = 9000
"#,
    );

    let human_out = env.run(&["analyzer", "list"]);
    assert_eq!(human_out.status.code(), Some(0));
    let human = String::from_utf8_lossy(&human_out.stdout);
    assert!(human.contains("Configured deep analyzers (3):"));
    assert!(human.contains("roslyn  [enabled]  [user-trusted]"));
    assert!(human.contains("source:     user + repo"));
    assert!(human.contains("timeout:    22000ms"));
    assert!(human.contains("extensions: .cs"));
    assert!(human.contains("roslyn.CS0168=off"));
    assert!(human.contains("roslyn.CS8602=error"));
    assert!(human.contains("roslyn.api-breaking-change=error (ignore: src/Legacy/**)"));
    assert!(human.contains("disabled-go  [disabled]  [user-trusted]"));
    assert!(human.contains("mypy  [enabled]  [repo-defined (requires --trust-analyzers)]"));
    assert!(human.contains("extensions: .py, .pyi"));
    assert!(human.contains("timeout:    9000ms"));
}

#[test]
fn analyzer_list_json_reports_trust_provenance_and_rule_overrides() {
    let env = TempEnv::new("list-json");

    let empty_json = env.run(&["analyzer", "list", "--format", "json"]);
    assert_eq!(empty_json.status.code(), Some(0));
    let parsed_empty: Value = serde_json::from_slice(&empty_json.stdout).expect("valid JSON");
    assert_eq!(parsed_empty["schema_version"], 1);
    assert_eq!(parsed_empty["analyzers"].as_array().unwrap().len(), 0);

    env.write_user_config(
        r#"
[[analyzers]]
name = "roslyn"
command = ["diffvet-roslyn", "--stdio"]
extensions = ["cs"]

[analyzers.rules]
"roslyn.CS0168" = "off"
"#,
    );

    env.write_repo_config(
        r#"
[rules]
"roslyn.CS8602" = "error"

[[analyzers]]
name = "roslyn"
timeout_ms = 22000

[[analyzers]]
name = "mypy"
command = ["python3", "scripts/diffvet-mypy.py"]
extensions = ["py", "pyi"]
timeout_ms = 9000
"#,
    );

    let json_out = env.run(&["analyzer", "list", "--format", "json"]);
    assert_eq!(json_out.status.code(), Some(0));
    let parsed: Value = serde_json::from_slice(&json_out.stdout).expect("valid JSON");
    let analyzers = parsed["analyzers"].as_array().expect("analyzers array");
    assert_eq!(analyzers.len(), 2);

    assert_eq!(analyzers[0]["name"], "roslyn");
    assert_eq!(analyzers[0]["trusted"], true);
    assert_eq!(analyzers[0]["trust_status"], "user_trusted");
    assert_eq!(analyzers[0]["requires_trust_flag"], false);
    assert_eq!(analyzers[0]["source_layer"], "user_and_repo");
    assert_eq!(analyzers[0]["timeout_ms"], 22000);
    assert_eq!(
        analyzers[0]["rule_overrides"]["roslyn.CS0168"]["severity"],
        "off"
    );
    assert_eq!(
        analyzers[0]["rule_overrides"]["roslyn.CS8602"]["severity"],
        "error"
    );

    assert_eq!(analyzers[1]["name"], "mypy");
    assert_eq!(analyzers[1]["trusted"], false);
    assert_eq!(analyzers[1]["trust_status"], "repo_untrusted");
    assert_eq!(analyzers[1]["requires_trust_flag"], true);
    assert_eq!(analyzers[1]["source_layer"], "repo");

    let trusted_json = env.run(&["analyzer", "list", "--format", "json", "--trust-analyzers"]);
    assert_eq!(trusted_json.status.code(), Some(0));
    let trusted_parsed: Value = serde_json::from_slice(&trusted_json.stdout).expect("valid JSON");
    assert_eq!(
        trusted_parsed["analyzers"][0]["trust_status"],
        "user_trusted"
    );
    assert_eq!(
        trusted_parsed["analyzers"][1]["trust_status"],
        "cli_trusted"
    );
    assert_eq!(trusted_parsed["analyzers"][1]["trusted"], true);
    assert_eq!(trusted_parsed["analyzers"][1]["requires_trust_flag"], false);
}

#[cfg(unix)]
#[test]
fn analyzer_doctor_verifies_healthy_missing_and_protocol_mismatch_sidecars() {
    let env = TempEnv::new("doctor-healthy-and-errors");
    let bin_dir = env.root.join("bin");
    fs::create_dir_all(&bin_dir).unwrap();

    let captured_req = env.root.join("doctor-request.json");
    write_script(
        &bin_dir,
        "mock-healthy-sidecar",
        &format!(
            r#"
cat > '{}'
printf '%s\n' '{{"type":"hello","protocol_version":1,"analyzer":"mock-healthy","version":"0.2.0"}}'
printf '%s\n' '{{"type":"done","files_analyzed":0,"duration_ms":1}}'
"#,
            captured_req.display()
        ),
    );

    let mismatch_script = write_script(
        &bin_dir,
        "mock-v99-sidecar",
        r#"
cat >/dev/null
printf '%s\n' '{"type":"hello","protocol_version":99,"analyzer":"future-sidecar","version":"9.0.0"}'
printf '%s\n' '{"type":"done","files_analyzed":0,"duration_ms":1}'
"#,
    );

    env.write_user_config(&format!(
        r#"
[[analyzers]]
name = "healthy-path"
command = ["mock-healthy-sidecar", "--stdio"]
extensions = ["cs"]
options = {{ configuration = "Debug" }}

[[analyzers]]
name = "missing-roslyn"
command = ["/nonexistent/bin/diffvet-roslyn", "--stdio"]
extensions = ["cs"]

[[analyzers]]
name = "mismatch"
command = ["{mismatch}"]
extensions = ["ts"]

[[analyzers]]
name = "disabled-one"
command = ["definitely-missing-disabled-binary"]
extensions = ["go"]
enabled = false
"#,
        mismatch = mismatch_script.display(),
    ));

    let combined_path = prepend_path(&bin_dir);
    let out = env.run_with_path(&["analyzer", "doctor", "--format", "json"], &combined_path);
    assert_eq!(out.status.code(), Some(1));

    let parsed: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    assert_eq!(parsed["schema_version"], 1);
    assert_eq!(parsed["expected_protocol_version"], 1);
    assert_eq!(parsed["healthy"], false);
    assert_eq!(parsed["summary"]["total"], 4);
    assert_eq!(parsed["summary"]["healthy"], 1);
    assert_eq!(parsed["summary"]["unhealthy"], 2);
    assert_eq!(parsed["summary"]["disabled"], 1);

    let healthy = &parsed["checks"][0];
    assert_eq!(healthy["status"], "healthy");
    assert_eq!(healthy["binary_found"], true);
    assert_eq!(healthy["executed"], true);
    assert_eq!(healthy["protocol_version"], 1);
    assert_eq!(healthy["sidecar_name"], "mock-healthy");
    assert_eq!(healthy["sidecar_version"], "0.2.0");
    assert!(healthy["latency_ms"].as_u64().is_some());

    let req_json: Value =
        serde_json::from_str(&fs::read_to_string(&captured_req).expect("read captured req"))
            .expect("valid request JSON");
    assert_eq!(req_json["protocol_version"], 1);
    assert_eq!(req_json["source_label"], "doctor");
    assert_eq!(req_json["files"].as_array().unwrap().len(), 0);
    assert_eq!(req_json["options"]["configuration"], "Debug");

    assert_eq!(parsed["checks"][1]["status"], "missing_binary");
    assert_eq!(parsed["checks"][1]["diagnostic_kind"], "missing_binary");
    assert!(
        parsed["checks"][1]["remediation"]
            .as_str()
            .unwrap()
            .contains("dotnet tool install")
    );

    assert_eq!(parsed["checks"][2]["status"], "incompatible_protocol");
    assert_eq!(parsed["checks"][2]["protocol_version"], 99);
    assert_eq!(
        parsed["checks"][2]["diagnostic_kind"],
        "incompatible_protocol"
    );

    assert_eq!(parsed["checks"][3]["status"], "disabled");

    // Single healthy analyzer filter exits 0; unknown analyzer name exits 2.
    let single_ok = env.run_with_path(&["analyzer", "doctor", "healthy-path"], &combined_path);
    assert_eq!(single_ok.status.code(), Some(0));
    let human = String::from_utf8_lossy(&single_ok.stdout);
    assert!(human.contains("[OK]"));
    assert!(human.contains("protocol:    v1 (mock-healthy 0.2.0)"));

    let unknown = env.run_with_path(&["analyzer", "doctor", "nonexistent"], &combined_path);
    assert_eq!(unknown.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&unknown.stderr)
            .contains("no configured analyzer named `nonexistent`")
    );
}

#[cfg(unix)]
#[test]
fn analyzer_doctor_enforces_repo_trust_boundary_until_opted_in() {
    let env = TempEnv::new("doctor-trust");
    let bin_dir = env.root.join("bin");
    fs::create_dir_all(&bin_dir).unwrap();

    let untrusted_canary = env.root.join("untrusted-ran.canary");
    let repo_script = write_script(
        &bin_dir,
        "mock-repo-sidecar",
        &format!(
            r#"
touch '{}'
cat >/dev/null
printf '%s\n' '{{"type":"hello","protocol_version":1,"analyzer":"repo-sidecar","version":"0.1.0"}}'
printf '%s\n' '{{"type":"done","files_analyzed":0,"duration_ms":1}}'
"#,
            untrusted_canary.display()
        ),
    );

    env.write_repo_config(&format!(
        r#"
[[analyzers]]
name = "repo-sidecar"
command = ["{cmd}"]
extensions = ["py"]
"#,
        cmd = repo_script.display(),
    ));

    // Without `--trust-analyzers`, doctor MUST NOT execute the repo command (both JSON and human).
    let json_blocked = env.run(&["analyzer", "doctor", "--format", "json"]);
    assert_eq!(json_blocked.status.code(), Some(1));
    assert!(
        !untrusted_canary.exists(),
        "untrusted repo sidecar MUST NEVER be executed without --trust-analyzers"
    );
    let parsed: Value = serde_json::from_slice(&json_blocked.stdout).expect("valid JSON");
    assert_eq!(parsed["healthy"], false);
    assert_eq!(parsed["checks"][0]["status"], "untrusted");
    assert_eq!(parsed["checks"][0]["executed"], false);
    assert_eq!(parsed["checks"][0]["diagnostic_kind"], "untrusted_command");
    assert!(
        parsed["checks"][0]["remediation"]
            .as_str()
            .unwrap()
            .contains("--trust-analyzers")
    );

    let human_blocked = env.run(&["analyzer", "doctor"]);
    assert_eq!(human_blocked.status.code(), Some(1));
    assert!(!untrusted_canary.exists());
    let human = String::from_utf8_lossy(&human_blocked.stdout);
    assert!(human.contains("[UNTRUSTED]"));
    assert!(human.contains("reason:      untrusted_command"));

    // With `--trust-analyzers`, doctor executes the synthetic v1 handshake and exits 0.
    let trusted = env.run(&[
        "analyzer",
        "doctor",
        "repo-sidecar",
        "--trust-analyzers",
        "--format",
        "json",
    ]);
    assert_eq!(trusted.status.code(), Some(0));
    assert!(
        untrusted_canary.exists(),
        "repo sidecar should execute when --trust-analyzers is explicitly passed"
    );
    let trusted_json: Value = serde_json::from_slice(&trusted.stdout).expect("valid JSON");
    assert_eq!(trusted_json["healthy"], true);
    assert_eq!(trusted_json["checks"][0]["status"], "healthy");
    assert_eq!(trusted_json["checks"][0]["trust_status"], "cli_trusted");
    assert_eq!(trusted_json["checks"][0]["protocol_version"], 1);
}

#[cfg(unix)]
#[test]
fn analyzer_doctor_handles_timeout_non_zero_exit_and_malformed_stdout() {
    let env = TempEnv::new("doctor-edge-cases");
    let bin_dir = env.root.join("bin");
    fs::create_dir_all(&bin_dir).unwrap();

    let slow_script = write_script(&bin_dir, "slow-sidecar", "cat >/dev/null\nsleep 5\n");
    let crash_script = write_script(
        &bin_dir,
        "crash-sidecar",
        "cat >/dev/null\necho 'fatal boom on stderr' >&2\nexit 7\n",
    );
    let noisy_script = write_script(
        &bin_dir,
        "noisy-sidecar",
        "cat >/dev/null\necho 'plain text banner on stdout'\n",
    );
    let silent_script = write_script(&bin_dir, "silent-sidecar", "cat >/dev/null\nexit 0\n");

    env.write_user_config(&format!(
        r#"
[[analyzers]]
name = "slow"
command = ["{slow}"]
extensions = ["cs"]
timeout_ms = 120

[[analyzers]]
name = "crash"
command = ["{crash}"]
extensions = ["cs"]

[[analyzers]]
name = "noisy"
command = ["{noisy}"]
extensions = ["cs"]

[[analyzers]]
name = "silent"
command = ["{silent}"]
extensions = ["cs"]
"#,
        slow = slow_script.display(),
        crash = crash_script.display(),
        noisy = noisy_script.display(),
        silent = silent_script.display(),
    ));

    let out = env.run(&["analyzer", "doctor", "--format", "json"]);
    assert_eq!(out.status.code(), Some(1));
    let parsed: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    assert_eq!(parsed["healthy"], false);
    assert_eq!(parsed["summary"]["unhealthy"], 4);

    assert_eq!(parsed["checks"][0]["status"], "timeout");
    assert_eq!(parsed["checks"][0]["diagnostic_kind"], "timeout");
    assert_eq!(parsed["checks"][1]["status"], "non_zero_exit");
    assert_eq!(parsed["checks"][1]["diagnostic_kind"], "non_zero_exit");
    assert!(
        parsed["checks"][1]["message"]
            .as_str()
            .unwrap()
            .contains("fatal boom on stderr")
    );
    assert_eq!(parsed["checks"][2]["status"], "malformed_output");
    assert_eq!(parsed["checks"][2]["diagnostic_kind"], "malformed_output");
    assert_eq!(parsed["checks"][3]["status"], "malformed_output");
    assert_eq!(parsed["checks"][3]["diagnostic_kind"], "malformed_output");
}

#[test]
fn init_with_analyzer_presets_scaffolds_valid_review_tuned_configs() {
    for preset in ["roslyn", "ts", "rust", "python", "go", "lsp"] {
        let env = TempEnv::new(&format!("init-{preset}"));
        let out = env.run(&["init", "--analyzer", preset]);
        assert_eq!(
            out.status.code(),
            Some(0),
            "init --analyzer {preset} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("Created"));
        assert!(stdout.contains(&format!("Included Deep Analyzer preset(s): {preset}")));
        assert!(stdout.contains("diffvet analyzer doctor --trust-analyzers"));

        let cfg_path = env.repo.join(REPO_CONFIG_FILE_NAME);
        assert!(cfg_path.is_file());

        let mut opts = ConfigLoadOptions::for_dir(&env.repo);
        opts.skip_user_config = true;
        let loaded = Config::load_with_options(&opts).expect("scaffolded config must parse");
        assert_eq!(loaded.config.analyzers.len(), 1);
        assert_eq!(loaded.config.analyzers[0].name, preset);
        assert!(
            !loaded.config.analyzers[0].trusted,
            "repo-scaffolded analyzer must start untrusted until opted in"
        );
        assert!(
            loaded.config.analyzers[0]
                .rules
                .contains_key(&format!("{preset}.api-breaking-change")),
            "preset `{preset}` should tune breaking API checks"
        );
    }

    let multi = TempEnv::new("init-multi");
    let first = multi.run(&[
        "init",
        "--analyzer",
        "roslyn",
        "--analyzer",
        "ts",
        "--analyzer",
        "roslyn",
    ]);
    assert_eq!(first.status.code(), Some(0));

    let second = multi.run(&["init", "--analyzer", "rust"]);
    assert_eq!(second.status.code(), Some(2));

    let listed = multi.run(&["analyzer", "list", "--format", "json"]);
    assert_eq!(listed.status.code(), Some(0));
    let parsed: Value = serde_json::from_slice(&listed.stdout).expect("valid JSON");
    let analyzers = parsed["analyzers"].as_array().unwrap();
    assert_eq!(analyzers.len(), 2);
    assert_eq!(analyzers[0]["name"], "roslyn");
    assert_eq!(analyzers[1]["name"], "ts");

    let forced = multi.run(&["init", "--force", "--analyzer", "go"]);
    assert_eq!(forced.status.code(), Some(0));
    let listed_after = multi.run(&["analyzer", "list", "--format", "json"]);
    let parsed_after: Value = serde_json::from_slice(&listed_after.stdout).expect("valid JSON");
    let analyzers_after = parsed_after["analyzers"].as_array().unwrap();
    assert_eq!(analyzers_after.len(), 1);
    assert_eq!(analyzers_after[0]["name"], "go");
}
