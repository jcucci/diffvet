//! End-to-end integration tests for `diffvet-lsp` using an in-binary pure-Rust mock LSP server
//! (`harness = false` so the mock LSP entrypoint writes clean `Content-Length`-framed JSON-RPC to
//! `stdout` with zero libtest banner interference across Linux, macOS, and Windows).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "Integration test binary asserts expected outcomes directly"
)]

use std::fs::{self, OpenOptions};
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use diffvet_lsp::lsp::{path_to_file_uri, read_lsp_message};
use diffvet_lsp::protocol::{
    AnalyzeFileRequest, AnalyzeHunkRequest, AnalyzeRequest, PROTOCOL_V1, PROTOCOL_V2,
    SidecarMessage,
};
use serde_json::{Value, json};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--mock-lsp") {
        run_mock_lsp(&args[2..]);
        return;
    }

    let tests: &[(&str, fn())] = &[
        (
            "cli_contract_version_help_and_fast_empty_doctor_probe",
            test_cli_contract_and_empty_doctor_probe,
        ),
        (
            "hunk_scoped_diagnostics_tags_and_caller_impact_push_lsp",
            test_hunk_scoped_diagnostics_tags_and_caller_impact,
        ),
        (
            "pull_diagnostics_and_cli_server_precedence",
            test_pull_diagnostics_and_cli_server_precedence,
        ),
        (
            "graceful_degradation_on_missing_unconfigured_timeout_and_crash",
            test_graceful_degradation,
        ),
        #[cfg(unix)]
        (
            "v2_warm_session_reuses_lsp_server_and_shuts_down_cleanly",
            test_v2_warm_session_reuse_and_shutdown,
        ),
        #[cfg(unix)]
        (
            "v2_warm_session_idle_ttl_auto_shutdown",
            test_v2_warm_session_idle_ttl_auto_shutdown,
        ),
    ];

    println!("running {} tests", tests.len());
    for (name, func) in tests {
        func();
        println!("test {name} ... ok");
    }
    println!(
        "\ntest result: ok. {} passed; 0 failed; 0 ignored",
        tests.len()
    );
}

// ============================================================================
// Pure-Rust Mock LSP Server (`<this-exe> --mock-lsp <mode> [log-file]`)
// ============================================================================

fn run_mock_lsp(args: &[String]) {
    let mode = args.first().map_or("push", String::as_str);
    let log_path = args.get(1).map(PathBuf::from);

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = stdout.lock();

    let mut root_dir = PathBuf::from(".");

    while let Ok(Some(msg)) = read_lsp_message(&mut reader) {
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let id = msg.get("id").cloned();

        if let Some(ref path) = log_path {
            if !method.is_empty() {
                append_log_line(path, method);
            }
        }

        match method {
            "initialize" => {
                handle_mock_initialize(&msg, id, mode, &mut root_dir, &mut writer);
            }
            "textDocument/didOpen" | "textDocument/didChange" => {
                let should_push = mode == "push"
                    || mode == "slow_refs"
                    || (mode == "push_once" && method == "textDocument/didOpen");
                if should_push {
                    let uri = msg
                        .get("params")
                        .and_then(|p| p.get("textDocument"))
                        .and_then(|td| td.get("uri"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    send_lsp(
                        &mut writer,
                        &json!({
                            "jsonrpc": "2.0",
                            "method": "textDocument/publishDiagnostics",
                            "params": {
                                "uri": uri,
                                "diagnostics": sample_diagnostics_json()
                            }
                        }),
                    );
                }
            }
            "textDocument/diagnostic" => {
                if let Some(ref req_id) = id {
                    send_lsp(&mut writer, &mock_pull_diagnostics_response(req_id));
                }
            }
            "textDocument/documentSymbol" => {
                if let Some(ref req_id) = id {
                    send_lsp(&mut writer, &mock_document_symbols_response(req_id));
                }
            }
            "textDocument/references" => {
                if mode == "slow_refs" {
                    std::thread::sleep(Duration::from_secs(3));
                }
                if let Some(ref req_id) = id {
                    send_lsp(&mut writer, &mock_references_response(req_id, &root_dir));
                }
            }
            "shutdown" => {
                if let Some(req_id) = id {
                    send_lsp(
                        &mut writer,
                        &json!({ "jsonrpc": "2.0", "id": req_id, "result": null }),
                    );
                }
            }
            "exit" => break,
            _ => {}
        }
    }
}

fn handle_mock_initialize<W: Write>(
    msg: &Value,
    id: Option<Value>,
    mode: &str,
    root_dir: &mut PathBuf,
    writer: &mut W,
) {
    if let Some(uri) = msg
        .get("params")
        .and_then(|p| p.get("rootUri"))
        .and_then(Value::as_str)
    {
        if let Some(p) = diffvet_lsp::lsp::file_uri_to_path(uri) {
            *root_dir = p;
        }
    }
    if mode == "crash_on_init" {
        std::process::exit(42);
    }
    if mode == "hang_on_init" {
        std::thread::sleep(Duration::from_secs(10));
    }

    // Exercise server-to-client request handling (`workspace/configuration`).
    send_lsp(
        writer,
        &json!({
            "jsonrpc": "2.0",
            "id": 9001,
            "method": "workspace/configuration",
            "params": { "items": [{ "section": "diffvet" }] }
        }),
    );

    let caps = if mode == "pull" {
        json!({
            "textDocumentSync": 1,
            "diagnosticProvider": { "interFileDependencies": false, "workspaceDiagnostics": false },
            "documentSymbolProvider": true,
            "referencesProvider": true
        })
    } else {
        json!({
            "textDocumentSync": 1,
            "documentSymbolProvider": true,
            "referencesProvider": true
        })
    };
    if let Some(req_id) = id {
        send_lsp(
            writer,
            &json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "capabilities": caps }
            }),
        );
    }
}

fn mock_pull_diagnostics_response(req_id: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": req_id,
        "result": {
            "kind": "full",
            "items": [
                {
                    "range": {
                        "start": { "line": 1, "character": 0 },
                        "end": { "line": 1, "character": 24 }
                    },
                    "severity": 1,
                    "code": "E0308",
                    "source": "mock-pull",
                    "message": "mismatched types: expected `i64`, found `&str`"
                }
            ]
        }
    })
}

fn mock_document_symbols_response(req_id: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": req_id,
        "result": [
            {
                "name": "OrderService",
                "kind": 5,
                "range": {
                    "start": { "line": 0, "character": 0 },
                    "end": { "line": 14, "character": 1 }
                },
                "selectionRange": {
                    "start": { "line": 0, "character": 13 },
                    "end": { "line": 0, "character": 25 }
                },
                "children": [
                    {
                        "name": "createOrder",
                        "kind": 6,
                        "range": {
                            "start": { "line": 1, "character": 2 },
                            "end": { "line": 5, "character": 3 }
                        },
                        "selectionRange": {
                            "start": { "line": 1, "character": 2 },
                            "end": { "line": 1, "character": 13 }
                        },
                        "children": []
                    },
                    {
                        "name": "internalHelper",
                        "kind": 6,
                        "range": {
                            "start": { "line": 7, "character": 2 },
                            "end": { "line": 9, "character": 3 }
                        },
                        "selectionRange": {
                            "start": { "line": 7, "character": 10 },
                            "end": { "line": 7, "character": 24 }
                        },
                        "children": []
                    }
                ]
            }
        ]
    })
}

fn mock_references_response(req_id: &Value, root_dir: &Path) -> Value {
    let caller_a = path_to_file_uri(&root_dir.join("src/checkout.ts"));
    let caller_b = path_to_file_uri(&root_dir.join("src/api.ts"));
    let caller_c = path_to_file_uri(&root_dir.join("tests/order.spec.ts"));
    json!({
        "jsonrpc": "2.0",
        "id": req_id,
        "result": [
            {
                "uri": caller_a,
                "range": {
                    "start": { "line": 14, "character": 4 },
                    "end": { "line": 14, "character": 15 }
                }
            },
            {
                "uri": caller_b,
                "range": {
                    "start": { "line": 41, "character": 8 },
                    "end": { "line": 41, "character": 19 }
                }
            },
            {
                "uri": caller_c,
                "range": {
                    "start": { "line": 8, "character": 2 },
                    "end": { "line": 8, "character": 13 }
                }
            }
        ]
    })
}

fn sample_diagnostics_json() -> Value {
    json!([
        // Error overlapping changed line 2 (0-based line 1) -> INCLUDED as lsp.diagnostic-error
        {
            "range": {
                "start": { "line": 1, "character": 15 },
                "end": { "line": 1, "character": 28 }
            },
            "severity": 1,
            "code": "TS2322",
            "source": "ts",
            "message": "Type 'string' is not assignable to type 'number'."
        },
        // Warning overlapping changed line 3 (0-based line 2) -> INCLUDED as lsp.diagnostic-warning
        {
            "range": {
                "start": { "line": 2, "character": 4 },
                "end": { "line": 2, "character": 20 }
            },
            "severity": 2,
            "code": "TS7006",
            "source": "ts",
            "message": "Parameter 'amount' implicitly has an 'any' type."
        },
        // Hint with DiagnosticTag.Unnecessary (1) on added line 4 (0-based line 3) -> lsp.unused-code
        {
            "range": {
                "start": { "line": 3, "character": 10 },
                "end": { "line": 3, "character": 20 }
            },
            "severity": 4,
            "code": "6133",
            "source": "ts",
            "message": "'unusedTemp' is declared but its value is never read.",
            "tags": [1]
        },
        // Hint with DiagnosticTag.Deprecated (2) on added line 5 (0-based line 4) -> lsp.deprecated-usage
        {
            "range": {
                "start": { "line": 4, "character": 4 },
                "end": { "line": 4, "character": 15 }
            },
            "severity": 4,
            "source": "ts",
            "message": "'legacyCharge' is deprecated.",
            "tags": [2]
        },
        // Generic Hint without tags on added line 4 -> FILTERED OUT by default
        {
            "range": {
                "start": { "line": 3, "character": 0 },
                "end": { "line": 3, "character": 5 }
            },
            "severity": 4,
            "source": "ts",
            "message": "Convert function to arrow expression."
        },
        // Pre-existing untouched Error on line 13 (0-based line 12) -> FILTERED OUT by hunk_scoped
        {
            "range": {
                "start": { "line": 12, "character": 2 },
                "end": { "line": 12, "character": 25 }
            },
            "severity": 1,
            "code": "TS2532",
            "source": "ts",
            "message": "Pre-existing untouched debt outside changed hunks."
        }
    ])
}

fn send_lsp<W: Write>(writer: &mut W, payload: &Value) {
    let body = serde_json::to_string(payload).expect("serialize lsp payload");
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    let _ = writer.write_all(header.as_bytes());
    let _ = writer.write_all(body.as_bytes());
    let _ = writer.flush();
}

fn append_log_line(path: &Path, line: &str) {
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

// ============================================================================
// Test Helpers
// ============================================================================

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "diffvet-lsp-e2e-{label}-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn diffvet_lsp_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_diffvet-lsp"))
}

fn mock_lsp_bin() -> PathBuf {
    std::env::current_exe().expect("current test binary path")
}

fn sample_ts_source() -> &'static str {
    concat!(
        "export class OrderService {\n",         // line 1 (0-based 0)
        "  createOrder(id: number): number {\n", // line 2 (0-based 1)
        "    const total = compute(amount);\n",  // line 3 (0-based 2)
        "    const unusedTemp = 42;\n",          // line 4 (0-based 3)
        "    legacyCharge(total);\n",            // line 5 (0-based 4)
        "    return id;\n",                      // line 6 (0-based 5)
        "  }\n",                                 // line 7 (0-based 6)
        "  private internalHelper() {\n",        // line 8 (0-based 7)
        "    return 1;\n",                       // line 9 (0-based 8)
        "  }\n",                                 // line 10 (0-based 9)
        "\n",                                    // line 11 (0-based 10)
        "  untouchedMethod() {\n",               // line 12 (0-based 11)
        "    return maybeNull.value;\n",         // line 13 (0-based 12)
        "  }\n",                                 // line 14 (0-based 13)
        "}\n",                                   // line 15 (0-based 14)
    )
}

fn sample_request(
    repo_root: &Path,
    protocol_version: u32,
    options: serde_json::Map<String, Value>,
) -> AnalyzeRequest {
    AnalyzeRequest {
        protocol_version,
        analyzer: "lsp".to_owned(),
        repo_root: repo_root.to_string_lossy().into_owned(),
        source_label: "working tree".to_owned(),
        options,
        files: vec![AnalyzeFileRequest {
            path: "src/order.ts".to_owned(),
            old_path: None,
            status: "modified".to_owned(),
            hunks: vec![AnalyzeHunkRequest {
                hunk_id: "hunk-order-1".to_owned(),
                old_start: 2,
                old_count: 2,
                new_start: 2,
                new_count: 8,
                added_lines: vec![2, 3, 4, 5, 8],
                removed_lines: vec![2],
            }],
            before_content: Some("export class OrderService {\n  createOrder(id: string): string { return id; }\n}\n".to_owned()),
            after_content: Some(sample_ts_source().to_owned()),
        }],
    }
}

fn run_stdio_bridge(args: &[&str], request: &AnalyzeRequest) -> Vec<SidecarMessage> {
    let mut child = Command::new(diffvet_lsp_bin())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn diffvet-lsp");

    let payload = format!(
        "{}\n",
        serde_json::to_string(request).expect("serialize request")
    );
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(payload.as_bytes())
        .expect("write stdin");

    let output = child.wait_with_output().expect("wait diffvet-lsp");
    assert!(
        output.status.success(),
        "diffvet-lsp exited with {:?}, stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<SidecarMessage>(line)
                .unwrap_or_else(|err| panic!("invalid NDJSON `{line}`: {err}"))
        })
        .collect()
}

// ============================================================================
// End-to-End Test Cases
// ============================================================================

fn test_cli_contract_and_empty_doctor_probe() {
    let ver = Command::new(diffvet_lsp_bin())
        .arg("--version")
        .output()
        .expect("--version");
    assert!(ver.status.success());
    let ver_text = String::from_utf8_lossy(&ver.stdout);
    assert!(
        ver_text.starts_with("diffvet-lsp "),
        "unexpected version output: {ver_text}"
    );

    let short_ver = Command::new(diffvet_lsp_bin())
        .arg("-V")
        .output()
        .expect("-V");
    assert!(short_ver.status.success());
    assert_eq!(short_ver.stdout, ver.stdout);

    let help = Command::new(diffvet_lsp_bin())
        .arg("--help")
        .output()
        .expect("--help");
    assert!(help.status.success());
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("--stdio"));
    assert!(help_text.contains("--server"));

    let bad = Command::new(diffvet_lsp_bin())
        .arg("--definitely-unknown-flag")
        .output()
        .expect("bad flag");
    assert!(!bad.status.success());

    // Fast empty-file `doctor` probe: completes quickly even when pointing at a nonexistent LSP.
    let dir = TempDir::new("doctor");
    let mut opts = serde_json::Map::new();
    opts.insert(
        "server_command".to_owned(),
        json!(["nonexistent-language-server-xyz"]),
    );
    let doctor_req = AnalyzeRequest {
        protocol_version: PROTOCOL_V1,
        analyzer: "lsp".to_owned(),
        repo_root: dir.path().to_string_lossy().into_owned(),
        source_label: "doctor".to_owned(),
        options: opts,
        files: Vec::new(),
    };
    let start = Instant::now();
    let messages = run_stdio_bridge(&["--stdio"], &doctor_req);
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "doctor probe must be fast"
    );
    assert_eq!(messages.len(), 2);
    assert!(matches!(
        &messages[0],
        SidecarMessage::Hello(h)
            if h.protocol_version == 1 && h.analyzer.as_deref() == Some("diffvet-lsp")
    ));
    assert!(matches!(
        &messages[1],
        SidecarMessage::Done(d) if d.files_analyzed == Some(0)
    ));
}

fn test_hunk_scoped_diagnostics_tags_and_caller_impact() {
    let dir = TempDir::new("push-signals");
    let mut opts = serde_json::Map::new();
    opts.insert(
        "server_command".to_owned(),
        json!([mock_lsp_bin().to_string_lossy(), "--mock-lsp", "push"]),
    );

    let req = sample_request(dir.path(), PROTOCOL_V1, opts);
    let messages = run_stdio_bridge(&["--stdio"], &req);

    let findings: Vec<_> = messages
        .iter()
        .filter_map(|m| match m {
            SidecarMessage::Finding(f) => Some(f),
            _ => None,
        })
        .collect();
    let metadata: Vec<_> = messages
        .iter()
        .filter_map(|m| match m {
            SidecarMessage::Metadata(m) => Some(m),
            _ => None,
        })
        .collect();

    // Verify hunk-scoped error + warning + unused-code + deprecated-usage + api-breaking-change.
    assert!(
        findings.iter().any(|f| f.rule_id == "lsp.diagnostic-error"
            && f.line_start == 2
            && f.severity == "error"),
        "expected hunk-scoped error finding, got: {findings:#?}"
    );
    assert!(
        findings
            .iter()
            .any(|f| f.rule_id == "lsp.diagnostic-warning"
                && f.line_start == 3
                && f.severity == "warn"),
        "expected hunk-scoped warning finding, got: {findings:#?}"
    );
    assert!(
        findings
            .iter()
            .any(|f| f.rule_id == "lsp.unused-code" && f.line_start == 4),
        "expected DiagnosticTag.Unnecessary -> lsp.unused-code, got: {findings:#?}"
    );
    assert!(
        findings
            .iter()
            .any(|f| f.rule_id == "lsp.deprecated-usage" && f.line_start == 5),
        "expected DiagnosticTag.Deprecated -> lsp.deprecated-usage, got: {findings:#?}"
    );
    // Untouched line 13 error and generic untagged Hint must be excluded!
    assert!(
        !findings.iter().any(|f| f.line_start == 13),
        "pre-existing untouched error on line 13 must be filtered out: {findings:#?}"
    );
    assert!(
        !findings.iter().any(|f| f.rule_id == "lsp.diagnostic-hint"),
        "generic untagged hint must be filtered out by default: {findings:#?}"
    );

    // Verify public_api_impact metadata emitted ONLY for modified public `OrderService.createOrder`,
    // NOT for the enclosing `OrderService` container (whose header line 1 was untouched) and NOT
    // for `private internalHelper`.
    assert_eq!(
        metadata.len(),
        1,
        "only modified public member should emit public_api_impact, got: {metadata:#?}"
    );
    assert!(
        metadata.iter().any(|m| {
            m.kind == "public_api_impact"
                && m.symbol.as_deref() == Some("OrderService.createOrder")
                && m.caller_count == Some(3)
                && m.breaking
                && m.callers.contains(&"src/checkout.ts:L15".to_owned())
                && m.callers.contains(&"src/api.ts:L42".to_owned())
                && m.callers.contains(&"tests/order.spec.ts:L9".to_owned())
        }),
        "expected public_api_impact metadata with 3 callers, got: {metadata:#?}"
    );
    assert!(
        !metadata
            .iter()
            .any(|m| m.symbol.as_deref() == Some("OrderService.internalHelper")),
        "private method should not emit public_api_impact: {metadata:#?}"
    );
    assert!(
        findings.iter().any(|f| {
            f.rule_id == "lsp.api-breaking-change"
                && f.category.as_deref() == Some("contract")
                && f.symbol.as_deref() == Some("OrderService.createOrder")
        }),
        "expected api-breaking-change finding for modified signature with 3 callers: {findings:#?}"
    );
}

fn test_pull_diagnostics_and_cli_server_precedence() {
    let dir = TempDir::new("pull-cli");
    // Deliberately put a bogus command in `options.server_command` to prove CLI `--server` wins!
    let mut opts = serde_json::Map::new();
    opts.insert(
        "server_command".to_owned(),
        json!(["this-option-must-be-ignored-when-cli-server-is-set"]),
    );
    opts.insert("caller_impact".to_owned(), json!(false));

    let req = sample_request(dir.path(), PROTOCOL_V1, opts);
    let mock_str = mock_lsp_bin().to_string_lossy().into_owned();
    let messages = run_stdio_bridge(
        &[
            "--stdio",
            "--server",
            &mock_str,
            "--server-arg",
            "--mock-lsp",
            "--server-arg",
            "pull",
        ],
        &req,
    );

    let findings: Vec<_> = messages
        .iter()
        .filter_map(|m| match m {
            SidecarMessage::Finding(f) => Some(f),
            _ => None,
        })
        .collect();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].rule_id, "lsp.diagnostic-error");
    assert!(findings[0].title.contains("E0308"));
}

fn test_graceful_degradation() {
    let dir = TempDir::new("degrade");

    // 1. No LSP server configured -> warn diagnostic + done (exit 0).
    let no_server_req = sample_request(dir.path(), PROTOCOL_V1, serde_json::Map::new());
    let msgs = run_stdio_bridge(&["--stdio"], &no_server_req);
    assert!(msgs.iter().any(|m| matches!(
        m,
        SidecarMessage::Diagnostic(d) if d.level == "warn" && d.message.contains("No target LSP server")
    )));
    assert!(msgs.iter().any(|m| matches!(m, SidecarMessage::Done(_))));

    // 2. Missing LSP binary -> warn diagnostic + done (exit 0).
    let mut missing_opts = serde_json::Map::new();
    missing_opts.insert(
        "server_command".to_owned(),
        json!(["definitely-missing-lsp-binary-xyz"]),
    );
    let msgs = run_stdio_bridge(
        &["--stdio"],
        &sample_request(dir.path(), PROTOCOL_V1, missing_opts),
    );
    assert!(msgs.iter().any(|m| matches!(
        m,
        SidecarMessage::Diagnostic(d) if d.level == "warn" && d.message.contains("not found")
    )));

    // 3. Crashing LSP server on initialize -> warn diagnostic + done (exit 0).
    let mut crash_opts = serde_json::Map::new();
    crash_opts.insert(
        "server_command".to_owned(),
        json!([
            mock_lsp_bin().to_string_lossy(),
            "--mock-lsp",
            "crash_on_init"
        ]),
    );
    let msgs = run_stdio_bridge(
        &["--stdio"],
        &sample_request(dir.path(), PROTOCOL_V1, crash_opts),
    );
    assert!(msgs.iter().any(|m| matches!(
        m,
        SidecarMessage::Diagnostic(d) if d.level == "warn" && d.message.contains("Failed to start LSP server")
    )));

    // 4. Slow `textDocument/references` exceeding `request_timeout_ms` -> diagnostics still kept,
    //    timeout surfaced as warn diagnostic, exits 0 cleanly!
    let mut slow_opts = serde_json::Map::new();
    slow_opts.insert(
        "server_command".to_owned(),
        json!([mock_lsp_bin().to_string_lossy(), "--mock-lsp", "slow_refs"]),
    );
    slow_opts.insert("request_timeout_ms".to_owned(), json!(150));
    let msgs = run_stdio_bridge(
        &["--stdio"],
        &sample_request(dir.path(), PROTOCOL_V1, slow_opts),
    );
    assert!(
        msgs.iter().any(
            |m| matches!(m, SidecarMessage::Finding(f) if f.rule_id == "lsp.diagnostic-error")
        ),
        "push diagnostics should be preserved even when references RPC times out: {msgs:#?}"
    );
    assert!(
        msgs.iter().any(|m| matches!(
            m,
            SidecarMessage::Diagnostic(d) if d.level == "warn" && d.message.contains("timed out")
        )),
        "expected timeout diagnostic: {msgs:#?}"
    );
}

#[cfg(unix)]
fn send_unix_request(socket: &Path, payload: &str) -> Vec<SidecarMessage> {
    use std::io::BufRead;
    use std::os::unix::net::UnixStream;

    let mut stream = UnixStream::connect(socket).expect("connect warm socket");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set read timeout");
    stream
        .write_all(payload.as_bytes())
        .expect("write warm payload");
    stream.write_all(b"\n").expect("write newline");
    stream.flush().expect("flush");

    let reader = BufReader::new(stream);
    let mut out = Vec::new();
    for line in reader.lines() {
        let line = line.expect("read line");
        if line.trim().is_empty() {
            continue;
        }
        let msg: SidecarMessage = serde_json::from_str(&line).expect("parse SidecarMessage");
        let is_done = matches!(msg, SidecarMessage::Done(_));
        out.push(msg);
        if is_done {
            break;
        }
    }
    out
}

#[cfg(unix)]
fn wait_for_socket(socket: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if std::os::unix::net::UnixStream::connect(socket).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    panic!(
        "warm socket {} did not become ready in time",
        socket.display()
    );
}

#[cfg(unix)]
fn test_v2_warm_session_reuse_and_shutdown() {
    let dir = TempDir::new("warm-reuse");
    let sock_dir = PathBuf::from(format!("/tmp/dv-lsp-t-{}", std::process::id()));
    let _ = fs::remove_dir_all(&sock_dir);
    let socket = sock_dir.join("s.sock");
    let method_log = dir.path().join("lsp-methods.log");

    // Use `push_once` so Request #1 receives push diagnostics on `didOpen` and Request #2
    // receives NO fresh diagnostics on `didChange` — proving cached diagnostics are cleared
    // before `didChange` and stale diagnostics never leak across warm-session runs!
    let mut daemon = Command::new(diffvet_lsp_bin())
        .arg("--listen")
        .arg(&socket)
        .arg("--idle-ttl-secs")
        .arg("30")
        .arg("--server")
        .arg(mock_lsp_bin())
        .arg("--server-arg")
        .arg("--mock-lsp")
        .arg("--server-arg")
        .arg("push_once")
        .arg("--server-arg")
        .arg(&method_log)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn warm diffvet-lsp");

    wait_for_socket(&socket, Duration::from_secs(3));

    let mut req_opts = serde_json::Map::new();
    req_opts.insert("diagnostic_wait_ms".to_owned(), json!(100));
    req_opts.insert("caller_impact".to_owned(), json!(false));
    let req = sample_request(dir.path(), PROTOCOL_V2, req_opts);
    let req_json = serde_json::to_string(&req).expect("serialize v2 req");

    // First request -> spawns & initializes mock LSP, sends `didOpen`, gets push diagnostics.
    let first = send_unix_request(&socket, &req_json);
    // Second request -> reuses already-warm LSP session, sends `didChange`, must NOT leak stale
    // diagnostics from Request #1 when no fresh diagnostics arrive!
    let second = send_unix_request(&socket, &req_json);

    let first_findings = first
        .iter()
        .filter(|m| matches!(m, SidecarMessage::Finding(_)))
        .count();
    let second_findings = second
        .iter()
        .filter(|m| matches!(m, SidecarMessage::Finding(_)))
        .count();
    assert!(
        first_findings > 0,
        "first request should receive push diagnostics"
    );
    assert_eq!(
        second_findings, 0,
        "stale diagnostics from request 1 must not leak into request 2: {second:#?}"
    );

    let first_sid = match &first[0] {
        SidecarMessage::Hello(h) => {
            assert_eq!(h.protocol_version, 2);
            assert_eq!(h.transport.as_deref(), Some("unix"));
            h.session_id.clone().expect("session_id")
        }
        other => panic!("expected hello, got {other:?}"),
    };
    let second_sid = match &second[0] {
        SidecarMessage::Hello(h) => h.session_id.clone().expect("session_id"),
        other => panic!("expected hello, got {other:?}"),
    };
    assert_eq!(
        first_sid, second_sid,
        "warm session_id must persist across runs"
    );
    assert!(matches!(
        first.last(),
        Some(SidecarMessage::Done(d)) if d.warm_session == Some(true)
    ));

    // Cleanly shut down daemon via Protocol v2 shutdown control message.
    let shutdown_msgs = send_unix_request(&socket, r#"{"type":"shutdown","protocol_version":2}"#);
    assert!(matches!(
        shutdown_msgs.last(),
        Some(SidecarMessage::Done(_))
    ));

    let status = daemon.wait().expect("wait warm daemon exit");
    assert!(status.success(), "warm daemon should exit 0 on shutdown");
    assert!(!socket.exists(), "warm socket should be cleaned up on exit");
    let _ = fs::remove_dir_all(&sock_dir);

    // Verify LSP server was initialized ONCE across both requests (`didOpen` then `didChange`).
    let log_text = fs::read_to_string(&method_log).expect("read mock lsp method log");
    let methods: Vec<&str> = log_text.lines().collect();
    let init_count = methods.iter().filter(|&&m| m == "initialize").count();
    let open_count = methods
        .iter()
        .filter(|&&m| m == "textDocument/didOpen")
        .count();
    let change_count = methods
        .iter()
        .filter(|&&m| m == "textDocument/didChange")
        .count();
    assert_eq!(
        init_count, 1,
        "warm session must initialize LSP only once: {methods:?}"
    );
    assert_eq!(open_count, 1, "first run sends didOpen: {methods:?}");
    assert_eq!(change_count, 1, "second run sends didChange: {methods:?}");
}

#[cfg(unix)]
fn test_v2_warm_session_idle_ttl_auto_shutdown() {
    let sock_dir = PathBuf::from(format!("/tmp/dv-lsp-ttl-{}", std::process::id()));
    let _ = fs::remove_dir_all(&sock_dir);
    let socket = sock_dir.join("s.sock");

    let mut daemon = Command::new(diffvet_lsp_bin())
        .arg("--listen")
        .arg(&socket)
        .arg("--idle-ttl-secs")
        .arg("1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn ttl daemon");

    wait_for_socket(&socket, Duration::from_secs(3));

    // Wait for 1-second idle TTL to shut the daemon down automatically.
    let deadline = Instant::now() + Duration::from_secs(4);
    let exited = loop {
        if let Some(status) = daemon.try_wait().expect("try_wait") {
            break Some(status);
        }
        if Instant::now() >= deadline {
            let _ = daemon.kill();
            let _ = daemon.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };

    let status = exited.expect("warm daemon must auto-shutdown after idle_ttl_secs");
    assert!(status.success());
    assert!(
        !socket.exists(),
        "socket file should be removed after TTL exit"
    );
    let _ = fs::remove_dir_all(&sock_dir);
}
