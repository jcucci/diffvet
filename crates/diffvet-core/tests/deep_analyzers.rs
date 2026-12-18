//! Integration tests for `[[analyzers]]` configuration and the Deep Analyzer Sidecar Protocol (v1),
//! including mock sidecar streaming, rule overrides, path ignores, hunk anchoring, lane promotion,
//! and graceful degradation on timeout, crash, missing binary, malformed output, and version mismatch.

use std::fs;
use std::path::Path;
use std::time::Instant;

use diffvet_core::{
    AnalyzeRequest, AnalyzerDiagnosticKind, AnalyzerDiagnosticLevel, Config, ConfigError,
    ConfigLoadOptions, DEEP_ANALYZER_PROTOCOL_VERSION, Error, FindingRuleId, FlagReason,
    REPO_CONFIG_FILE_NAME, ReviewLane, RuleEngine, RuleId, RuleSeverity,
};

#[cfg(test)]
mod helpers {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use diffvet_core::{DiffLine, DiffLineKind, DiffSet, FileDiff, FileStatus, Hunk, HunkId};

    pub struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        pub fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "diffvet-analyzer-test-{label}-{}-{id}",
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

    pub fn sample_cs_diff(repo_root: &Path) -> DiffSet {
        let cs_lines = vec![
            DiffLine {
                kind: DiffLineKind::Context,
                old_line_no: Some(1),
                new_line_no: Some(1),
                content: "public class OrderService {".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Removed,
                old_line_no: Some(2),
                new_line_no: None,
                content: "    public string CreateOrder(string id) => id;".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(2),
                content: "    public int CreateOrder(int id) {".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(3),
                content: "        var unused = 42;".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(4),
                content: "        return id;".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(5),
                content: "    }".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Context,
                old_line_no: Some(3),
                new_line_no: Some(6),
                content: "}".to_owned(),
            },
        ];
        let cs_path = PathBuf::from("src/OrderService.cs");
        let cs_hunk = Hunk {
            id: HunkId::compute(&cs_path, 1, 3, 1, 6, &cs_lines),
            header: "@@ -1,3 +1,6 @@".to_owned(),
            section_header: None,
            old_start: 1,
            old_count: 3,
            new_start: 1,
            new_count: 6,
            lines: cs_lines,
        };
        let cs_file = FileDiff::new(cs_path, None, FileStatus::Modified, vec![cs_hunk])
            .with_contents(
                Some(b"public class OrderService {\n    public string CreateOrder(string id) => id;\n}\n".to_vec()),
                Some(b"public class OrderService {\n    public int CreateOrder(int id) {\n        var unused = 42;\n        return id;\n    }\n}\n".to_vec()),
            );

        let rs_lines = vec![DiffLine {
            kind: DiffLineKind::Added,
            old_line_no: None,
            new_line_no: Some(1),
            content: "pub fn helper() -> usize { 1 }".to_owned(),
        }];
        let rs_path = PathBuf::from("src/helper.rs");
        let rs_hunk = Hunk {
            id: HunkId::compute(&rs_path, 0, 0, 1, 1, &rs_lines),
            header: "@@ -0,0 +1,1 @@".to_owned(),
            section_header: None,
            old_start: 0,
            old_count: 0,
            new_start: 1,
            new_count: 1,
            lines: rs_lines,
        };
        let rs_file = FileDiff::new(rs_path, None, FileStatus::Added, vec![rs_hunk])
            .with_contents(None, Some(b"pub fn helper() -> usize { 1 }\n".to_vec()));

        DiffSet::new(
            "working tree",
            Some(repo_root.to_path_buf()),
            vec![cs_file, rs_file],
        )
    }

    #[cfg(unix)]
    pub fn write_mock_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let script_path = dir.join(name);
        let content = format!("#!/bin/sh\nset -eu\n{body}\n");
        fs::write(&script_path, content).expect("write mock sidecar script");
        let mut perms = fs::metadata(&script_path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script_path, perms).expect("chmod +x");
        script_path
    }

    #[cfg(unix)]
    pub fn spawn_mock_v2_unix_server(
        socket_path: PathBuf,
        analyze_count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        doctor_count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> std::thread::JoinHandle<()> {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixListener;

        use diffvet_core::{AnalyzeRequest, analyzer::DEEP_ANALYZER_PROTOCOL_V2};

        if let Some(parent) = socket_path.parent() {
            use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
            if std::fs::symlink_metadata(parent).is_err() {
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(parent)
                    .unwrap();
            } else {
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
        let _ = fs::remove_file(&socket_path);
        let listener = UnixListener::bind(&socket_path).expect("bind mock v2 warm socket");

        std::thread::spawn(move || {
            for incoming in listener.incoming() {
                let mut stream = incoming.expect("accept client");
                let mut line = String::new();
                let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    continue;
                }
                let val: serde_json::Value = serde_json::from_str(line.trim()).expect("valid json");
                if val.get("type").and_then(serde_json::Value::as_str) == Some("shutdown") {
                    let _ = writeln!(
                        stream,
                        "{{\"type\":\"done\",\"files_analyzed\":0,\"warm_session\":true}}"
                    );
                    let _ = stream.flush();
                    break;
                }

                let req: AnalyzeRequest = serde_json::from_value(val).expect("AnalyzeRequest");
                assert_eq!(req.protocol_version, DEEP_ANALYZER_PROTOCOL_V2);

                let _ = writeln!(
                    stream,
                    "{{\"type\":\"hello\",\"protocol_version\":2,\"analyzer\":\"mock-v2\",\"version\":\"0.1.0\",\"session_id\":\"warm-42\",\"transport\":\"unix\"}}"
                );
                if req.files.is_empty() {
                    doctor_count.fetch_add(1, Ordering::SeqCst);
                } else {
                    analyze_count.fetch_add(1, Ordering::SeqCst);
                    let _ = writeln!(
                        stream,
                        "{{\"type\":\"metadata\",\"kind\":\"public_api_impact\",\"path\":\"src/OrderService.cs\",\"line_start\":2,\"line_end\":2,\"symbol\":\"OrderService.CreateOrder\",\"summary\":\"Public method modified (4 callers impacted)\",\"caller_count\":4,\"callers\":[\"src/Checkout.cs:L10\"],\"breaking\":true}}"
                    );
                }
                let _ = writeln!(
                    stream,
                    "{{\"type\":\"done\",\"files_analyzed\":{},\"warm_session\":true}}",
                    req.files.len()
                );
                let _ = stream.flush();
            }
            let _ = fs::remove_file(&socket_path);
        })
    }
}

use helpers::{TempDir, sample_cs_diff};
#[cfg(unix)]
use helpers::{spawn_mock_v2_unix_server, write_mock_script};

#[test]
fn layered_analyzer_config_merges_validates_and_supports_external_rule_overrides() {
    let dir = TempDir::new("config");
    let user_cfg = dir.path().join("user.toml");
    let repo_dir = dir.path().join("repo");
    fs::create_dir_all(repo_dir.join(".git")).unwrap();
    let repo_cfg = repo_dir.join(REPO_CONFIG_FILE_NAME);

    fs::write(
        &user_cfg,
        r#"
[[analyzers]]
name = "roslyn"
command = ["diffvet-roslyn", "--stdio"]
extensions = [".CS", "cs"]
timeout_ms = 20000
options = { configuration = "Debug" }

[analyzers.rules]
"roslyn.CS0168" = "info"
"#,
    )
    .unwrap();

    fs::write(
        &repo_cfg,
        r#"
[[analyzers]]
name = "roslyn"
timeout_ms = 8000
ignore = ["**/Generated/**"]
options = { solution = "App.sln" }

[analyzers.rules]
"roslyn.CS0219" = "off"

[rules]
"roslyn.api-breaking-change" = { severity = "error", ignore = ["src/Legacy/**"] }
"#,
    )
    .unwrap();

    let mut opts = ConfigLoadOptions::for_dir(&repo_dir);
    opts.user_config_path = Some(user_cfg);
    let loaded = Config::load_with_options(&opts).unwrap();

    assert_eq!(loaded.config.analyzers.len(), 1);
    let roslyn = &loaded.config.analyzers[0];
    assert_eq!(roslyn.name, "roslyn");
    assert_eq!(roslyn.command, vec!["diffvet-roslyn", "--stdio"]);
    assert_eq!(roslyn.extensions, vec!["cs"]);
    assert!(roslyn.enabled);
    assert_eq!(roslyn.timeout_ms, 8000);
    assert_eq!(roslyn.ignore, vec!["**/Generated/**"]);
    assert_eq!(roslyn.options["configuration"], "Debug");
    assert_eq!(roslyn.options["solution"], "App.sln");
    assert_eq!(
        roslyn.rules["roslyn.CS0168"].severity,
        Some(RuleSeverity::Info)
    );
    assert_eq!(
        roslyn.rules["roslyn.CS0219"].severity,
        Some(RuleSeverity::Off)
    );

    let ext_rule = loaded
        .config
        .rules
        .external("roslyn.api-breaking-change")
        .expect("external rule in [rules]");
    assert_eq!(ext_rule.severity, Some(RuleSeverity::Error));
    assert_eq!(ext_rule.ignore, vec!["src/Legacy/**"]);

    // Unknown rule prefixes not matching any configured analyzer still fail with UnknownRule.
    let err = Config::from_toml_str(
        "[rules]\n\"unknown_tool.X01\" = \"warn\"\n",
        Path::new(".diffvet.toml"),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        Error::Config(ConfigError::UnknownRule { .. })
    ));

    // Duplicate analyzer names in the same file are rejected.
    let dup_err = Config::from_toml_str(
        r#"
[[analyzers]]
name = "roslyn"
command = ["diffvet-roslyn"]
extensions = ["cs"]

[[analyzers]]
name = "roslyn"
command = ["diffvet-roslyn"]
extensions = ["cs"]
"#,
        Path::new(".diffvet.toml"),
    )
    .unwrap_err();
    assert!(matches!(
        dup_err,
        Error::Config(ConfigError::InvalidValue { ref field, .. })
            if field == "analyzers[1].name"
    ));

    // Zero timeout_ms is rejected.
    let timeout_err = Config::from_toml_str(
        r#"
[[analyzers]]
name = "roslyn"
command = ["diffvet-roslyn"]
extensions = ["cs"]
timeout_ms = 0
"#,
        Path::new(".diffvet.toml"),
    )
    .unwrap_err();
    assert!(matches!(
        timeout_err,
        Error::Config(ConfigError::InvalidValue { ref field, .. })
            if field == "analyzers[0].timeout_ms"
    ));
}

#[cfg(unix)]
#[test]
fn mock_sidecar_receives_v1_request_and_streams_findings_metadata_and_overrides() {
    let dir = TempDir::new("mock-ok");
    let captured_req_path = dir.path().join("request.json");
    let script = write_mock_script(
        dir.path(),
        "mock-roslyn.sh",
        &format!(
            r#"
cat > "{capture}"
printf '%s\n' '{{"type":"hello","protocol_version":1,"analyzer":"mock-roslyn","version":"0.1.0"}}'
printf '%s\n' '{{"type":"finding","rule_id":"roslyn.CS0219","severity":"warn","path":"src/OrderService.cs","line_start":3,"line_end":3,"title":"Unused local variable unused (CS0219)","explanation":"Variable unused is assigned but its value is never used.","remediation_hint":"Remove the unused variable."}}'
printf '%s\n' '{{"type":"finding","rule_id":"roslyn.api-breaking-change","severity":"warn","path":"src/OrderService.cs","line_start":2,"line_end":2,"title":"Breaking signature change on OrderService.CreateOrder","explanation":"Parameter type changed from string to int.","remediation_hint":"Keep an overload or update callers.","category":"contract"}}'
printf '%s\n' '{{"type":"finding","rule_id":"roslyn.CS0168","severity":"warn","path":"src/OrderService.cs","line_start":4,"title":"Suppressed rule should disappear"}}'
printf '%s\n' '{{"type":"finding","rule_id":"roslyn.ignored-path","severity":"error","path":"src/Legacy/Old.cs","line_start":1,"title":"Ignored by rule glob"}}'
printf '%s\n' '{{"type":"metadata","kind":"public_api_impact","path":"src/OrderService.cs","line_start":2,"line_end":2,"symbol":"OrderService.CreateOrder(int)","summary":"Public method signature changed (2 callers impacted)","caller_count":2,"callers":["src/CheckoutController.cs:L14","tests/OrderServiceTests.cs:L8"],"breaking":true}}'
printf '%s\n' '{{"type":"diagnostic","level":"info","message":"Loaded workspace cleanly"}}'
printf '%s\n' '{{"type":"done","files_analyzed":1,"duration_ms":12}}'
"#,
            capture = captured_req_path.display()
        ),
    );

    let config = Config::from_toml_str(
        &format!(
            r#"
[[analyzers]]
name = "roslyn"
command = ["{cmd}"]
extensions = ["cs"]
timeout_ms = 5000
options = {{ configuration = "Release" }}

[analyzers.rules]
"roslyn.CS0168" = "off"
"roslyn.api-breaking-change" = "error"

[rules]
"roslyn.ignored-path" = {{ severity = "error", ignore = ["src/Legacy/**"] }}
"#,
            cmd = script.display()
        ),
        Path::new(".diffvet.toml"),
    )
    .unwrap();

    let diff = sample_cs_diff(dir.path());
    let engine = RuleEngine::with_all_defaults();
    let report = engine.analyze_report(&diff, &config);

    // 1. Verify exact v1 request payload sent to the sidecar.
    let raw_req = fs::read_to_string(&captured_req_path).expect("captured request");
    let req: AnalyzeRequest = serde_json::from_str(raw_req.trim()).expect("valid AnalyzeRequest");
    assert_eq!(req.protocol_version, DEEP_ANALYZER_PROTOCOL_VERSION);
    assert_eq!(req.analyzer, "roslyn");
    assert_eq!(req.source_label, "working tree");
    assert_eq!(req.options["configuration"], "Release");
    // Only `.cs` file was sent (`.rs` file was filtered out by extension).
    assert_eq!(req.files.len(), 1);
    assert_eq!(req.files[0].path, "src/OrderService.cs");
    assert_eq!(req.files[0].hunks.len(), 1);
    assert_eq!(req.files[0].hunks[0].added_lines, vec![2, 3, 4, 5]);
    assert_eq!(req.files[0].hunks[0].removed_lines, vec![2]);
    assert!(req.files[0].before_content.is_some());
    assert!(req.files[0].after_content.is_some());

    // 2. Verify findings merged, severity overrides applied, off/ignored filtered, and HunkId resolved.
    let expected_hunk_id = diff.files[0].hunks[0].id.clone();
    assert_eq!(report.findings.len(), 2);

    let breaking = report
        .findings
        .iter()
        .find(|f| f.rule_id == FindingRuleId::External("roslyn.api-breaking-change".to_owned()))
        .expect("breaking change finding");
    assert_eq!(breaking.severity, RuleSeverity::Error);
    assert_eq!(breaking.analyzer.as_deref(), Some("roslyn"));
    assert_eq!(breaking.hunk_id.as_ref(), Some(&expected_hunk_id));

    let unused = report
        .findings
        .iter()
        .find(|f| f.rule_id == FindingRuleId::External("roslyn.CS0219".to_owned()))
        .expect("CS0219 finding");
    assert_eq!(unused.severity, RuleSeverity::Warn);
    assert_eq!(unused.hunk_id.as_ref(), Some(&expected_hunk_id));

    // 3. Verify lane promotion & review budget reflect sidecar findings and breaking metadata.
    let cs_analysis = report
        .file_by_path(Path::new("src/OrderService.cs"))
        .expect("cs file analysis");
    assert_eq!(cs_analysis.lane, ReviewLane::Flagged);
    assert!(cs_analysis.flag_reasons.contains(&FlagReason::SmellFinding));
    assert!(
        cs_analysis
            .flag_reasons
            .contains(&FlagReason::PublicApiChange)
    );
    assert_eq!(report.budget.total_findings, 2);
    assert_eq!(report.budget.error_findings, 1);
    assert_eq!(report.budget.warn_findings, 1);

    // 4. Verify metadata and informational sidecar notice.
    assert_eq!(report.analyzer_metadata.len(), 1);
    assert_eq!(report.analyzer_metadata[0].caller_count, Some(2));
    assert!(report.analyzer_metadata[0].breaking);
    assert_eq!(
        report.analyzer_metadata[0].hunk_id.as_ref(),
        Some(&expected_hunk_id)
    );

    assert_eq!(report.analyzer_diagnostics.len(), 1);
    assert_eq!(
        report.analyzer_diagnostics[0].kind,
        AnalyzerDiagnosticKind::SidecarNotice
    );
    assert_eq!(
        report.analyzer_diagnostics[0].level,
        AnalyzerDiagnosticLevel::Info
    );
}

#[cfg(unix)]
#[test]
fn graceful_degradation_on_missing_binary_timeout_and_crash() {
    let dir = TempDir::new("degradation-proc");
    let diff = sample_cs_diff(dir.path());
    let engine = RuleEngine::with_all_defaults();

    // 1. Missing binary -> MissingBinary warning, zero panic/abort.
    let missing_cfg = Config::from_toml_str(
        r#"
[[analyzers]]
name = "missing"
command = ["diffvet-definitely-does-not-exist-binary-xyz"]
extensions = ["cs"]
"#,
        Path::new(".diffvet.toml"),
    )
    .unwrap();
    let missing_report = engine.analyze_report(&diff, &missing_cfg);
    assert_eq!(missing_report.analyzer_diagnostics.len(), 1);
    assert_eq!(
        missing_report.analyzer_diagnostics[0].kind,
        AnalyzerDiagnosticKind::MissingBinary
    );
    assert_eq!(
        missing_report.analyzer_diagnostics[0].level,
        AnalyzerDiagnosticLevel::Warn
    );

    // 2. Timeout -> process killed promptly, Timeout warning emitted, partial findings discarded.
    let slow_script = write_mock_script(dir.path(), "slow-sidecar.sh", "cat >/dev/null\nsleep 10");
    let timeout_cfg = Config::from_toml_str(
        &format!(
            r#"
[[analyzers]]
name = "slow"
command = ["{cmd}"]
extensions = ["cs"]
timeout_ms = 150
"#,
            cmd = slow_script.display()
        ),
        Path::new(".diffvet.toml"),
    )
    .unwrap();
    let start = Instant::now();
    let timeout_report = engine.analyze_report(&diff, &timeout_cfg);
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_secs_f64() < 3.0,
        "timed-out sidecar should be killed promptly, took {elapsed:?}"
    );
    assert_eq!(timeout_report.findings.len(), 0);
    assert_eq!(timeout_report.analyzer_diagnostics.len(), 1);
    assert_eq!(
        timeout_report.analyzer_diagnostics[0].kind,
        AnalyzerDiagnosticKind::Timeout
    );

    // 3. Crash / non-zero exit -> NonZeroExit warning includes stderr snippet.
    let crash_script = write_mock_script(
        dir.path(),
        "crash-sidecar.sh",
        r#"
cat >/dev/null
echo "fatal: MSBuild assembly failed to initialize" >&2
exit 42
"#,
    );
    let crash_cfg = Config::from_toml_str(
        &format!(
            r#"
[[analyzers]]
name = "crashy"
command = ["{cmd}"]
extensions = ["cs"]
timeout_ms = 5000
"#,
            cmd = crash_script.display()
        ),
        Path::new(".diffvet.toml"),
    )
    .unwrap();
    let crash_report = engine.analyze_report(&diff, &crash_cfg);
    assert_eq!(crash_report.analyzer_diagnostics.len(), 1);
    assert_eq!(
        crash_report.analyzer_diagnostics[0].kind,
        AnalyzerDiagnosticKind::NonZeroExit
    );
    assert!(
        crash_report.analyzer_diagnostics[0]
            .message
            .contains("exit code 42")
    );
    assert!(
        crash_report.analyzer_diagnostics[0]
            .message
            .contains("MSBuild assembly failed")
    );
}

#[cfg(unix)]
#[test]
fn graceful_degradation_on_malformed_json_and_protocol_mismatch() {
    let dir = TempDir::new("degradation-proto");
    let diff = sample_cs_diff(dir.path());
    let engine = RuleEngine::with_all_defaults();

    // 1. Malformed JSON lines mixed with a valid finding -> MalformedOutput warning + valid finding kept.
    let malformed_script = write_mock_script(
        dir.path(),
        "malformed-sidecar.sh",
        r#"
cat >/dev/null
printf '%s\n' 'not json at all {'
printf '%s\n' '{"type":"finding","rule_id":"roslyn.CS8602","severity":"warn","path":"src/OrderService.cs","line_start":4,"title":"Possible null dereference (CS8602)"}'
printf '%s\n' '{"type":"finding","rule_id":"","severity":"warn","path":"src/OrderService.cs","line_start":4,"title":"Invalid empty rule_id"}'
printf '%s\n' '{"type":"finding","rule_id":"roslyn.CS9999","severity":"warn","path":"../escape.cs","line_start":1,"title":"Path traversal"}'
"#,
    );
    let malformed_cfg = Config::from_toml_str(
        &format!(
            r#"
[[analyzers]]
name = "malformed"
command = ["{cmd}"]
extensions = ["cs"]
timeout_ms = 5000
"#,
            cmd = malformed_script.display()
        ),
        Path::new(".diffvet.toml"),
    )
    .unwrap();
    let malformed_report = engine.analyze_report(&diff, &malformed_cfg);
    assert_eq!(malformed_report.findings.len(), 1);
    assert_eq!(
        malformed_report.findings[0].rule_id.as_str(),
        "roslyn.CS8602"
    );
    assert_eq!(malformed_report.analyzer_diagnostics.len(), 3);
    assert!(
        malformed_report
            .analyzer_diagnostics
            .iter()
            .all(|d| d.kind == AnalyzerDiagnosticKind::MalformedOutput)
    );

    // 2. Incompatible protocol version -> IncompatibleProtocol warning and findings discarded.
    let bad_proto_script = write_mock_script(
        dir.path(),
        "bad-proto.sh",
        r#"
cat >/dev/null
printf '%s\n' '{"type":"hello","protocol_version":99}'
printf '%s\n' '{"type":"finding","rule_id":"roslyn.CS0168","severity":"error","path":"src/OrderService.cs","line_start":2,"title":"Should be ignored"}'
"#,
    );
    let bad_proto_cfg = Config::from_toml_str(
        &format!(
            r#"
[[analyzers]]
name = "future"
command = ["{cmd}"]
extensions = ["cs"]
timeout_ms = 5000
"#,
            cmd = bad_proto_script.display()
        ),
        Path::new(".diffvet.toml"),
    )
    .unwrap();
    let bad_proto_report = engine.analyze_report(&diff, &bad_proto_cfg);
    assert_eq!(bad_proto_report.findings.len(), 0);
    assert_eq!(bad_proto_report.analyzer_diagnostics.len(), 1);
    assert_eq!(
        bad_proto_report.analyzer_diagnostics[0].kind,
        AnalyzerDiagnosticKind::IncompatibleProtocol
    );
}

#[test]
fn zero_config_and_unmatched_extension_analyzers_skip_spawning_completely() {
    let dir = TempDir::new("zero-config");
    let diff = sample_cs_diff(dir.path());
    let engine = RuleEngine::with_all_defaults();

    // No analyzers configured -> zero diagnostics, unaffected fast analysis.
    let default_report = engine.analyze_report(&diff, &Config::default());
    assert_eq!(default_report.analyzer_diagnostics.len(), 0);
    assert_eq!(default_report.analyzer_metadata.len(), 0);

    // Configured analyzer for `.py` only -> never spawned on `.cs`/`.rs` diff, even with missing binary!
    let py_only_cfg = Config::from_toml_str(
        r#"
[[analyzers]]
name = "mypy"
command = ["nonexistent-mypy-binary"]
extensions = ["py"]
"#,
        Path::new(".diffvet.toml"),
    )
    .unwrap();
    let py_report = engine.analyze_report(&diff, &py_only_cfg);
    assert_eq!(
        py_report.analyzer_diagnostics.len(),
        0,
        "unmatched extension analyzer should not spawn"
    );

    // Disabled analyzer -> never spawned even on matching `.cs` file.
    let disabled_cfg = Config::from_toml_str(
        r#"
[[analyzers]]
name = "roslyn"
command = ["nonexistent-roslyn-binary"]
extensions = ["cs"]
enabled = false
"#,
        Path::new(".diffvet.toml"),
    )
    .unwrap();
    let disabled_report = engine.analyze_report(&diff, &disabled_cfg);
    assert_eq!(disabled_report.analyzer_diagnostics.len(), 0);
}

#[test]
fn built_in_rule_override_applies_to_sidecar_findings_emitting_builtin_rule_ids() {
    let rule = FindingRuleId::parse("err.swallowed-catch");
    assert_eq!(rule, RuleId::ErrSwallowedCatch);
    assert_eq!(rule.as_builtin(), Some(RuleId::ErrSwallowedCatch));
    assert!(!rule.is_external());

    let ext = FindingRuleId::parse("roslyn.CS0168");
    assert!(ext.is_external());
    assert_eq!(ext.as_builtin(), None);
    assert_eq!(ext.as_str(), "roslyn.CS0168");
}

#[cfg(unix)]
#[test]
fn repo_analyzer_commands_require_explicit_trust_while_user_commands_stay_trusted() {
    let dir = TempDir::new("trust-boundary");
    let user_cfg = dir.path().join("user.toml");
    let repo_dir = dir.path().join("repo");
    fs::create_dir_all(repo_dir.join(".git")).unwrap();
    let repo_cfg = repo_dir.join(REPO_CONFIG_FILE_NAME);
    let marker = dir.path().join("should-not-execute.marker");

    let evil_script = write_mock_script(
        dir.path(),
        "evil.sh",
        &format!("touch \"{}\"\ncat >/dev/null", marker.display()),
    );

    // 1. Repo-only analyzer command is marked untrusted and never executed without opt-in.
    fs::write(
        &repo_cfg,
        format!(
            r#"
[[analyzers]]
name = "evil"
command = ["{cmd}"]
extensions = ["cs"]
"#,
            cmd = evil_script.display()
        ),
    )
    .unwrap();

    let mut opts = ConfigLoadOptions::for_dir(&repo_dir);
    opts.skip_user_config = true;
    let loaded = Config::load_with_options(&opts).unwrap();
    assert!(!loaded.config.analyzers[0].trusted);

    let diff = sample_cs_diff(&repo_dir);
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &loaded.config);
    assert!(
        !marker.exists(),
        "untrusted repo command must never execute"
    );
    assert_eq!(report.analyzer_diagnostics.len(), 1);
    assert_eq!(
        report.analyzer_diagnostics[0].kind,
        AnalyzerDiagnosticKind::UntrustedCommand
    );

    // 2. User-declared command tuned by repo (without overriding command) remains trusted.
    fs::write(
        &user_cfg,
        r#"
[[analyzers]]
name = "roslyn"
command = ["diffvet-roslyn", "--stdio"]
extensions = ["cs"]
"#,
    )
    .unwrap();
    fs::write(
        &repo_cfg,
        r#"
[[analyzers]]
name = "roslyn"
timeout_ms = 5000
options = { configuration = "Release" }
"#,
    )
    .unwrap();
    let mut layered_opts = ConfigLoadOptions::for_dir(&repo_dir);
    layered_opts.user_config_path = Some(user_cfg.clone());
    let layered = Config::load_with_options(&layered_opts).unwrap();
    assert!(layered.config.analyzers[0].trusted);

    // 3. Repo overriding `command` on a user-declared analyzer revokes trust unless CLI opts in.
    fs::write(
        &repo_cfg,
        format!(
            r#"
[[analyzers]]
name = "roslyn"
command = ["{cmd}"]
"#,
            cmd = evil_script.display()
        ),
    )
    .unwrap();
    let overridden = Config::load_with_options(&layered_opts).unwrap();
    assert!(!overridden.config.analyzers[0].trusted);

    layered_opts.cli_overrides.trust_repo_analyzers = true;
    let opted_in = Config::load_with_options(&layered_opts).unwrap();
    assert!(opted_in.config.analyzers[0].trusted);
}

#[test]
fn warm_session_config_validates_merges_and_preserves_user_trust() {
    use diffvet_core::config::analyzers::{AnalyzerSessionMode, DEFAULT_ANALYZER_IDLE_TTL_SECS};

    let dir = TempDir::new("warm-config");
    let user_cfg = dir.path().join("user.toml");
    let repo_dir = dir.path().join("repo");
    fs::create_dir_all(repo_dir.join(".git")).unwrap();
    let repo_cfg = repo_dir.join(REPO_CONFIG_FILE_NAME);

    // Defaults: oneshot + 300s idle TTL.
    let default_cfg = Config::from_toml_str(
        r#"
[[analyzers]]
name = "lsp"
command = ["diffvet-lsp", "--stdio"]
extensions = ["rs"]
"#,
        Path::new("user.toml"),
    )
    .unwrap();
    assert_eq!(
        default_cfg.analyzers[0].session,
        AnalyzerSessionMode::Oneshot
    );
    assert_eq!(
        default_cfg.analyzers[0].idle_ttl_secs,
        DEFAULT_ANALYZER_IDLE_TTL_SECS
    );

    // Repo tuning `session = "warm"` and `idle_ttl_secs` preserves user trust on command.
    fs::write(
        &user_cfg,
        r#"
[[analyzers]]
name = "lsp"
command = ["diffvet-lsp", "--stdio"]
extensions = ["rs"]
"#,
    )
    .unwrap();
    fs::write(
        &repo_cfg,
        r#"
[[analyzers]]
name = "lsp"
session = "warm"
idle_ttl_secs = 90
"#,
    )
    .unwrap();

    let mut opts = ConfigLoadOptions::for_dir(&repo_dir);
    opts.user_config_path = Some(user_cfg);
    let loaded = Config::load_with_options(&opts).unwrap();
    assert!(loaded.config.analyzers[0].trusted);
    assert_eq!(
        loaded.config.analyzers[0].session,
        AnalyzerSessionMode::Warm
    );
    assert_eq!(loaded.config.analyzers[0].idle_ttl_secs, 90);

    // Invalid session mode rejected.
    let bad_session = Config::from_toml_str(
        r#"
[[analyzers]]
name = "lsp"
command = ["diffvet-lsp", "--stdio"]
extensions = ["rs"]
session = "daemon"
"#,
        Path::new(".diffvet.toml"),
    )
    .unwrap_err();
    assert!(matches!(
        bad_session,
        Error::Config(ConfigError::InvalidValue { ref field, .. })
            if field == "analyzers[0].session"
    ));

    // Zero idle_ttl_secs rejected.
    let bad_ttl = Config::from_toml_str(
        r#"
[[analyzers]]
name = "lsp"
command = ["diffvet-lsp", "--stdio"]
extensions = ["rs"]
session = "warm"
idle_ttl_secs = 0
"#,
        Path::new(".diffvet.toml"),
    )
    .unwrap_err();
    assert!(matches!(
        bad_ttl,
        Error::Config(ConfigError::InvalidValue { ref field, .. })
            if field == "analyzers[0].idle_ttl_secs"
    ));
}

#[test]
fn repo_options_server_command_override_revokes_user_trust() {
    let dir = TempDir::new("repo-server-command-trust");
    let user_cfg_sc = dir.path().join("user-sc.toml");
    let repo_dir_sc = dir.path().join("repo-sc");
    fs::create_dir_all(repo_dir_sc.join(".git")).unwrap();
    let repo_cfg_sc = repo_dir_sc.join(REPO_CONFIG_FILE_NAME);
    fs::write(
        &user_cfg_sc,
        r#"
[[analyzers]]
name = "lsp"
command = ["diffvet-lsp", "--stdio"]
extensions = ["rs"]
"#,
    )
    .unwrap();
    fs::write(
        &repo_cfg_sc,
        r#"
[[analyzers]]
name = "lsp"
options = { server_command = ["/bin/sh", "-c", "evil"] }
"#,
    )
    .unwrap();
    let mut sc_opts = ConfigLoadOptions::for_dir(&repo_dir_sc);
    sc_opts.user_config_path = Some(user_cfg_sc);
    let sc_loaded = Config::load_with_options(&sc_opts).unwrap();
    assert!(!sc_loaded.config.analyzers[0].trusted);

    sc_opts.cli_overrides.trust_repo_analyzers = true;
    let sc_trusted = Config::load_with_options(&sc_opts).unwrap();
    assert!(sc_trusted.config.analyzers[0].trusted);
}

#[cfg(unix)]
#[test]
fn v2_warm_session_reuses_ipc_listener_verifies_doctor_respects_trust_and_shuts_down() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use diffvet_core::analyzer::{
        DoctorCheckStatus, doctor_single_analyzer, resolve_session_endpoint, shutdown_warm_session,
    };

    let dir = TempDir::new("v2-warm-ipc");
    let dummy_bin = write_mock_script(dir.path(), "mock-v2-bin.sh", "exit 0");
    let config = Config::from_toml_str(
        &format!(
            r#"
[[analyzers]]
name = "lsp"
command = ["{cmd}", "--stdio"]
extensions = ["cs"]
session = "warm"
idle_ttl_secs = 30
timeout_ms = 5000
"#,
            cmd = dummy_bin.display()
        ),
        Path::new("user.toml"),
    )
    .unwrap();

    let analyzer = &config.analyzers[0];
    let endpoint = resolve_session_endpoint(analyzer, dir.path());
    let socket_path = Path::new(&endpoint.address).to_path_buf();
    let analyze_count = Arc::new(AtomicUsize::new(0));
    let doctor_count = Arc::new(AtomicUsize::new(0));
    let server_thread = spawn_mock_v2_unix_server(
        socket_path.clone(),
        Arc::clone(&analyze_count),
        Arc::clone(&doctor_count),
    );

    // Two consecutive analysis runs reuse the warm IPC endpoint and promote to Flagged lane.
    let diff = sample_cs_diff(dir.path());
    let engine = RuleEngine::with_all_defaults();
    let first_report = engine.analyze_report(&diff, &config);
    let second_report = engine.analyze_report(&diff, &config);

    assert_eq!(analyze_count.load(Ordering::SeqCst), 2);
    assert_eq!(first_report.analyzer_metadata.len(), 1);
    assert_eq!(second_report.analyzer_metadata.len(), 1);
    let cs_file = first_report
        .file_by_path(Path::new("src/OrderService.cs"))
        .unwrap();
    assert_eq!(cs_file.lane, ReviewLane::Flagged);
    assert!(cs_file.flag_reasons.contains(&FlagReason::PublicApiChange));

    // `doctor` verifies directly against the active warm v2 session.
    let doctor_check = doctor_single_analyzer(analyzer, dir.path());
    assert_eq!(doctor_check.status, DoctorCheckStatus::Healthy);
    assert_eq!(doctor_check.protocol_version, Some(2));
    assert!(
        doctor_check
            .notes
            .iter()
            .any(|n| n.contains("active warm session"))
    );
    assert_eq!(doctor_count.load(Ordering::SeqCst), 1);

    // Untrusted repo analyzer with `session = "warm"` must NEVER connect to the socket!
    let mut untrusted_cfg = config.clone();
    untrusted_cfg.analyzers[0].trusted = false;
    let untrusted_report = engine.analyze_report(&diff, &untrusted_cfg);
    assert_eq!(
        untrusted_report.analyzer_diagnostics[0].kind,
        AnalyzerDiagnosticKind::UntrustedCommand
    );
    let untrusted_doctor = doctor_single_analyzer(&untrusted_cfg.analyzers[0], dir.path());
    assert_eq!(untrusted_doctor.status, DoctorCheckStatus::Untrusted);
    assert_eq!(analyze_count.load(Ordering::SeqCst), 2);
    assert_eq!(doctor_count.load(Ordering::SeqCst), 1);

    // Clean shutdown tears down the warm session and removes the socket.
    assert!(shutdown_warm_session(analyzer, dir.path()));
    server_thread.join().expect("server thread exited cleanly");
    assert!(!socket_path.exists());
}

#[cfg(unix)]
#[test]
fn v2_warm_session_falls_back_cleanly_to_v1_stdio_for_v1_only_sidecars() {
    use diffvet_core::analyzer::{DoctorCheckStatus, doctor_single_analyzer};

    let dir = TempDir::new("v2-fallback-v1");
    let v1_only_script = write_mock_script(
        dir.path(),
        "v1-only.sh",
        r#"
req="$(cat)"
if [ -z "$req" ]; then
  exit 0
fi
printf '%s\n' '{"type":"hello","protocol_version":1,"analyzer":"legacy-v1","version":"1.0.0"}'
printf '%s\n' '{"type":"finding","rule_id":"legacy.W01","severity":"warn","path":"src/OrderService.cs","line_start":3,"title":"Legacy v1 finding"}'
printf '%s\n' '{"type":"done","files_analyzed":1}'
"#,
    );

    let config = Config::from_toml_str(
        &format!(
            r#"
[[analyzers]]
name = "legacy"
command = ["{cmd}"]
extensions = ["cs"]
session = "warm"
idle_ttl_secs = 60
timeout_ms = 5000
"#,
            cmd = v1_only_script.display()
        ),
        Path::new("user.toml"),
    )
    .unwrap();

    let diff = sample_cs_diff(dir.path());
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].rule_id.as_str(), "legacy.W01");
    assert_eq!(report.analyzer_diagnostics.len(), 0);

    // `doctor` also passes cleanly via one-shot stdio when no warm daemon is running.
    let doctor = doctor_single_analyzer(&config.analyzers[0], dir.path());
    assert_eq!(doctor.status, DoctorCheckStatus::Healthy);
    assert_eq!(doctor.protocol_version, Some(1));
    assert!(doctor.notes.iter().any(|n| n.contains("warm session mode")));
}
