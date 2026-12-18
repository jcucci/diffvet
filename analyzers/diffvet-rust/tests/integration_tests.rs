//! End-to-end and multi-crate integration tests for `diffvet-rust`.

#![expect(
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "Integration test fixtures fail fast on setup I/O and inline multi-crate Rust sources"
)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use diffvet_rust::protocol::{
    ANALYZER_NAME, ANALYZER_VERSION, AnalyzeFileRequest, AnalyzeHunkRequest, AnalyzeRequest,
    FileStatus, PROTOCOL_VERSION, RuleCategory, RuleSeverity, SidecarDiagnosticLevel,
    SidecarMessage,
};

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

struct TestWorkspace {
    root: PathBuf,
}

impl TestWorkspace {
    fn new(label: &str) -> Self {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = base.join(format!("diffvet-rust-it-{label}-{pid}-{nanos}-{seq}"));
        fs::create_dir_all(&root).expect("create test workspace root");
        Self { root }
    }

    fn write(&self, rel: &str, content: &str) {
        let full = self.root.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(&full, content).expect("write fixture file");
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.root.join(rel)).expect("read fixture file")
    }

    fn root_str(&self) -> String {
        self.root.to_string_lossy().into_owned()
    }
}

impl Drop for TestWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn bin_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_diffvet-rust"))
}

fn run_sidecar(request: &AnalyzeRequest) -> (i32, Vec<SidecarMessage>, String) {
    let payload = serde_json::to_string(request).expect("serialize request");
    run_sidecar_raw(&payload, &["--stdio"])
}

fn run_sidecar_raw(stdin_text: &str, args: &[&str]) -> (i32, Vec<SidecarMessage>, String) {
    let mut child = Command::new(bin_path())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn diffvet-rust binary");

    {
        let mut stdin = child.stdin.take().expect("open stdin");
        stdin
            .write_all(stdin_text.as_bytes())
            .expect("write stdin payload");
        stdin.write_all(b"\n").expect("write newline");
    }

    let output = child.wait_with_output().expect("wait for diffvet-rust");
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

    let messages: Vec<SidecarMessage> = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<SidecarMessage>(line)
                .unwrap_or_else(|err| panic!("invalid NDJSON line `{line}`: {err}"))
        })
        .collect();

    (code, messages, stderr)
}

fn build_multi_crate_fixture() -> (TestWorkspace, String) {
    let ws = TestWorkspace::new("multicrate");
    ws.write(
        "Cargo.toml",
        r#"[workspace]
resolver = "3"
members = [
    "crates/core_lib",
    "crates/app_service",
    "crates/cli_consumer",
    "crates/unrelated_crate",
]
"#,
    );

    ws.write(
        "crates/core_lib/Cargo.toml",
        r#"[package]
name = "core_lib"
version = "0.1.0"
edition = "2024"
"#,
    );

    let core_before = r"pub struct Order {
    pub id: u64,
    pub amount: i64,
}

pub enum OrderStatus {
    Pending,
    Paid(u64),
}

pub trait PaymentGateway {
    fn charge(&self, amount: i64) -> bool;
}

pub fn create_order(id: u64, amount: i64) -> Order {
    let normalized = internal_helper(amount);
    Order {
        id,
        amount: normalized,
    }
}

pub(crate) fn internal_helper(amount: i64) -> i64 {
    amount.max(0)
}
";
    ws.write("crates/core_lib/src/lib.rs", core_before);
    ws.write(
        "crates/core_lib/src/internal_use.rs",
        r"use crate::internal_helper;

pub fn check_amount(v: i64) -> i64 {
    internal_helper(v)
}
",
    );

    ws.write(
        "crates/app_service/Cargo.toml",
        r#"[package]
name = "app_service"
version = "0.1.0"
edition = "2024"

[dependencies]
core_lib = { path = "../core_lib" }
"#,
    );
    ws.write(
        "crates/app_service/src/lib.rs",
        r"use core_lib::{Order, OrderStatus, PaymentGateway, create_order};

pub struct StripeGateway;

impl PaymentGateway for StripeGateway {
    fn charge(&self, amount: i64) -> bool {
        amount > 0
    }
}

pub fn process(id: u64, amount: i64, status: OrderStatus) -> i64 {
    let order = create_order(id, amount);
    match status {
        OrderStatus::Pending => order.amount,
        OrderStatus::Paid(tx) => order.amount + i64::try_from(tx).unwrap_or(0),
    }
}

pub fn make_order(id: u64) -> Order {
    Order { id, amount: 100 }
}
",
    );

    ws.write(
        "crates/cli_consumer/Cargo.toml",
        r#"[package]
name = "cli_consumer"
version = "0.1.0"
edition = "2024"

[dependencies]
core_lib = { path = "../core_lib" }
app_service = { path = "../app_service" }
"#,
    );
    ws.write(
        "crates/cli_consumer/src/main.rs",
        r"use core_lib::create_order;

fn main() {
    let order = create_order(1, 500);
    let _ = order.amount;
}
",
    );

    ws.write(
        "crates/unrelated_crate/Cargo.toml",
        r#"[package]
name = "unrelated_crate"
version = "0.1.0"
edition = "2024"
"#,
    );
    ws.write(
        "crates/unrelated_crate/src/lib.rs",
        r"pub fn create_order(x: i32) -> i32 {
    x
}

pub fn call_local() -> i32 {
    create_order(42)
}
",
    );

    (ws, core_before.to_owned())
}

#[test]
fn cli_version_help_and_fast_doctor_probe() {
    let ver = Command::new(bin_path())
        .arg("--version")
        .output()
        .expect("run --version");
    assert!(ver.status.success());
    let ver_str = String::from_utf8_lossy(&ver.stdout);
    assert_eq!(
        ver_str.trim(),
        format!("{ANALYZER_NAME} {ANALYZER_VERSION}")
    );

    let help = Command::new(bin_path())
        .arg("--help")
        .output()
        .expect("run --help");
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("--stdio"));

    let bad = Command::new(bin_path())
        .arg("--bogus-flag")
        .output()
        .expect("run unknown flag");
    assert_eq!(bad.status.code(), Some(2));

    let started = Instant::now();
    let req = AnalyzeRequest {
        protocol_version: PROTOCOL_VERSION,
        analyzer: "rust".to_owned(),
        repo_root: "/nonexistent/path/for/doctor/probe".to_owned(),
        source_label: "doctor".to_owned(),
        options: serde_json::Map::new(),
        files: Vec::new(),
    };
    let (code, messages, stderr) = run_sidecar(&req);
    let elapsed = started.elapsed();

    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(
        elapsed.as_secs() < 2,
        "doctor probe should be near-instant, took {elapsed:?}"
    );
    assert_eq!(messages.len(), 2);
    match &messages[0] {
        SidecarMessage::Hello(h) => {
            assert_eq!(h.protocol_version, PROTOCOL_VERSION);
            assert_eq!(h.analyzer.as_deref(), Some(ANALYZER_NAME));
            assert_eq!(h.version.as_deref(), Some(ANALYZER_VERSION));
        }
        other => panic!("expected Hello first, got {other:?}"),
    }
    match &messages[1] {
        SidecarMessage::Done(d) => {
            assert_eq!(d.files_analyzed, Some(0));
        }
        other => panic!("expected Done second, got {other:?}"),
    }
}

#[test]
fn protocol_handles_unsupported_version_and_malformed_json() {
    let req = AnalyzeRequest {
        protocol_version: 99,
        analyzer: "rust".to_owned(),
        repo_root: ".".to_owned(),
        source_label: "test".to_owned(),
        options: serde_json::Map::new(),
        files: Vec::new(),
    };
    let (code, messages, _) = run_sidecar(&req);
    assert_eq!(code, 0);
    assert!(messages.iter().any(|m| matches!(
        m,
        SidecarMessage::Diagnostic(d) if d.level == SidecarDiagnosticLevel::Warn
    )));
    assert!(matches!(messages.last(), Some(SidecarMessage::Done(_))));

    let (bad_code, _, stderr) = run_sidecar_raw("{not valid json", &[]);
    assert_eq!(bad_code, 2);
    assert!(stderr.contains("invalid request JSON"));
}

#[test]
fn multi_crate_breaking_api_and_cross_crate_caller_impact_without_mutating_disk() {
    let (ws, core_before) = build_multi_crate_fixture();

    let core_after = r"pub struct Order {
    pub id: u64,
    amount: i64,
}

pub enum OrderStatus {
    Pending,
    Paid(u64),
    Refunded,
}

pub trait PaymentGateway {
    fn charge(&self, amount: i64) -> bool;
    fn refund(&self, tx_id: u64) -> bool;
}

pub fn create_order(id: u64, amount: u64) -> Order {
    let normalized = internal_helper(i64::try_from(amount).unwrap_or(0));
    Order {
        id,
        amount: normalized,
    }
}

fn internal_helper(amount: i64) -> i64 {
    amount.max(0)
}
";

    let req = AnalyzeRequest {
        protocol_version: PROTOCOL_VERSION,
        analyzer: "rust".to_owned(),
        repo_root: ws.root_str(),
        source_label: "staged".to_owned(),
        options: serde_json::Map::new(),
        files: vec![AnalyzeFileRequest {
            path: "crates/core_lib/src/lib.rs".to_owned(),
            old_path: None,
            status: FileStatus::Modified,
            hunks: vec![AnalyzeHunkRequest {
                hunk_id: "hunk_api".to_owned(),
                old_start: 1,
                old_count: 25,
                new_start: 1,
                new_count: 27,
                added_lines: vec![3, 9, 14, 17, 18, 25],
                removed_lines: vec![3, 15, 23],
            }],
            before_content: Some(core_before.clone()),
            after_content: Some(core_after.to_owned()),
        }],
    };

    let (code, messages, stderr) = run_sidecar(&req);
    assert_eq!(code, 0, "stderr: {stderr}");

    // Working-tree file must remain completely untouched.
    assert_eq!(ws.read("crates/core_lib/src/lib.rs"), core_before);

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
            SidecarMessage::Metadata(meta) => Some(meta),
            _ => None,
        })
        .collect();

    // 1. `create_order` breaking signature change + cross-crate callers in app_service & cli_consumer (NOT unrelated_crate).
    let create_order_finding = findings
        .iter()
        .find(|f| {
            f.rule_id == "rust.api-breaking-change"
                && f.symbol.as_deref() == Some("core_lib::create_order")
        })
        .expect("expected breaking change finding on core_lib::create_order");
    assert_eq!(create_order_finding.severity, RuleSeverity::Error);
    assert_eq!(create_order_finding.category, Some(RuleCategory::Contract));
    assert_eq!(create_order_finding.hunk_id.as_deref(), Some("hunk_api"));

    let create_order_meta = metadata
        .iter()
        .find(|m| {
            m.kind == "public_api_impact" && m.symbol.as_deref() == Some("core_lib::create_order")
        })
        .expect("expected public_api_impact metadata for create_order");
    assert!(create_order_meta.breaking);
    assert!(
        create_order_meta.caller_count.unwrap_or(0) >= 2,
        "expected >= 2 cross-crate callers, got {create_order_meta:?}"
    );
    assert!(
        create_order_meta
            .callers
            .iter()
            .any(|c| c.starts_with("crates/app_service/src/lib.rs:L")),
        "expected app_service caller, got {:?}",
        create_order_meta.callers
    );
    assert!(
        create_order_meta
            .callers
            .iter()
            .any(|c| c.starts_with("crates/cli_consumer/src/main.rs:L")),
        "expected cli_consumer caller, got {:?}",
        create_order_meta.callers
    );
    assert!(
        !create_order_meta
            .callers
            .iter()
            .any(|c| c.contains("unrelated_crate")),
        "unrelated_crate does not depend on core_lib and must not be reported: {:?}",
        create_order_meta.callers
    );

    // 2. Narrowed struct field `Order::amount`.
    assert!(findings.iter().any(|f| {
        f.rule_id == "rust.api-breaking-change"
            && f.symbol.as_deref() == Some("core_lib::Order::amount")
    }));

    // 3. Added variant to exhaustive enum `OrderStatus`.
    assert!(findings.iter().any(|f| {
        f.rule_id == "rust.api-breaking-change"
            && f.symbol.as_deref() == Some("core_lib::OrderStatus::Refunded")
    }));

    // 4. Added required method on `PaymentGateway` trait with implementor caller in `app_service`.
    let trait_meta = metadata
        .iter()
        .find(|m| {
            m.kind == "public_api_impact"
                && m.symbol.as_deref() == Some("core_lib::PaymentGateway::refund")
        })
        .expect("expected metadata for PaymentGateway::refund");
    assert!(
        trait_meta
            .callers
            .iter()
            .any(|c| c.starts_with("crates/app_service/src/lib.rs:L")),
        "expected PaymentGateway implementor caller in app_service, got {:?}",
        trait_meta.callers
    );

    // 5. Narrowed `pub(crate) fn internal_helper` -> private.
    assert!(findings.iter().any(|f| {
        f.rule_id == "rust.api-breaking-change"
            && f.symbol.as_deref() == Some("core_lib::internal_helper")
    }));
}

#[test]
fn hunk_scoped_clippy_hazards_unused_symbols_and_quiet_cfg_test() {
    let ws = TestWorkspace::new("clippy-hazards");
    ws.write(
        "Cargo.toml",
        r#"[package]
name = "hazard_demo"
version = "0.1.0"
edition = "2024"
"#,
    );

    let before = r"#[must_use]
pub fn compute(x: i32) -> i32 {
    x + 1
}

fn preexisting_dead() -> i32 {
    Some(1).unwrap()
}

pub fn unchanged_ok(v: Option<i32>) -> i32 {
    v.unwrap()
}
";

    let after = r#"#[must_use]
pub fn compute(x: i32) -> i32 {
    x + 1
}

fn preexisting_dead() -> i32 {
    Some(1).unwrap()
}

pub fn unchanged_ok(v: Option<i32>) -> i32 {
    v.unwrap()
}

struct NoDrop {
    _val: u8,
}

pub fn risky_added(items: &[i32], opt: Option<i32>, trigger: bool) -> i32 {
    let unused_local = 123;
    let _ = compute(1);
    drop(NoDrop { _val: 7 });
    if trigger {
        panic!("boom");
    }
    let first = items[0];
    let second = opt.unwrap();
    let third = opt.expect("needed");
    let raw = unsafe { first + second + third };
    compute(raw);
    raw
}

pub async fn hold_lock_across_await(lock: &std::sync::Mutex<i32>) -> i32 {
    if let Ok(guard) = lock.lock() {
        async {}.await;
        return *guard;
    }
    0
}

fn newly_dead_helper() -> i32 {
    99
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_code_stays_quiet() {
        let arr = [1, 2, 3];
        let a = Some(arr[0]).unwrap();
        let b = Some(a).expect("ok in test");
        if b < 0 {
            panic!("ok in test");
        }
    }
}
"#;

    ws.write("src/lib.rs", after);

    let req = AnalyzeRequest {
        protocol_version: PROTOCOL_VERSION,
        analyzer: "rust".to_owned(),
        repo_root: ws.root_str(),
        source_label: "working tree".to_owned(),
        options: serde_json::Map::new(),
        files: vec![AnalyzeFileRequest {
            path: "src/lib.rs".to_owned(),
            old_path: None,
            status: FileStatus::Modified,
            hunks: vec![AnalyzeHunkRequest {
                hunk_id: "hunk_added".to_owned(),
                old_start: 12,
                old_count: 1,
                new_start: 12,
                new_count: 45,
                added_lines: (14..=56).collect(),
                removed_lines: vec![],
            }],
            before_content: Some(before.to_owned()),
            after_content: Some(after.to_owned()),
        }],
    };

    let (code, messages, stderr) = run_sidecar(&req);
    assert_eq!(code, 0, "stderr: {stderr}");

    let findings: Vec<_> = messages
        .iter()
        .filter_map(|m| match m {
            SidecarMessage::Finding(f) => Some(f),
            _ => None,
        })
        .collect();

    let rule_ids: Vec<&str> = findings.iter().map(|f| f.rule_id.as_str()).collect();
    assert!(
        rule_ids.contains(&"rust.unwrap_used"),
        "missing unwrap_used in {findings:#?}"
    );
    assert!(
        rule_ids.contains(&"rust.expect_used"),
        "missing expect_used in {findings:#?}"
    );
    assert!(
        rule_ids.contains(&"rust.panic"),
        "missing panic in {findings:#?}"
    );
    assert!(
        rule_ids.contains(&"rust.indexing_slicing"),
        "missing indexing_slicing in {findings:#?}"
    );
    assert!(
        rule_ids.contains(&"rust.let_underscore_must_use"),
        "missing let_underscore_must_use in {findings:#?}"
    );
    assert!(
        rule_ids.contains(&"rust.drop_non_drop"),
        "missing drop_non_drop in {findings:#?}"
    );
    assert!(
        rule_ids.contains(&"rust.await_holding_lock"),
        "missing await_holding_lock in {findings:#?}"
    );
    assert!(
        rule_ids.contains(&"rust.unsafe_code"),
        "missing unsafe_code in {findings:#?}"
    );
    assert!(
        rule_ids.contains(&"rust.unused-symbol"),
        "missing rust.unused-symbol in {findings:#?}"
    );

    // Remediation hint for unwrap_used should be actionable, not a bare Clippy docs URL.
    let unwrap_finding = findings
        .iter()
        .find(|f| f.rule_id == "rust.unwrap_used")
        .expect("unwrap_used finding");
    assert!(
        !unwrap_finding
            .remediation_hint
            .starts_with("for further information visit"),
        "expected actionable remediation hint, got {:?}",
        unwrap_finding.remediation_hint
    );

    // Unsafe finding must have Security category & Error severity.
    let unsafe_finding = findings
        .iter()
        .find(|f| f.rule_id == "rust.unsafe_code")
        .expect("unsafe finding");
    assert_eq!(unsafe_finding.severity, RuleSeverity::Error);
    assert_eq!(unsafe_finding.category, Some(RuleCategory::Security));

    // Pre-existing untouched lines (lines 6..=12) MUST NOT fire.
    assert!(
        !findings.iter().any(|f| f.line_start <= 12),
        "untouched pre-existing code must not fire: {findings:#?}"
    );

    // `#[cfg(test)] mod tests` (lines 43..=56) MUST stay quiet.
    assert!(
        !findings.iter().any(|f| f.line_start >= 43),
        "cfg(test) module must stay quiet: {findings:#?}"
    );
}

#[test]
fn hunk_scoped_compiler_error_via_non_mutating_overlay() {
    let ws = TestWorkspace::new("compile-err");
    ws.write(
        "Cargo.toml",
        r#"[package]
name = "err_demo"
version = "0.1.0"
edition = "2024"
"#,
    );
    let clean_disk = "pub fn value() -> i32 {\n    42\n}\n";
    let broken_after = "pub fn value() -> i32 {\n    \"not_an_int\"\n}\n";
    ws.write("src/lib.rs", clean_disk);

    let req = AnalyzeRequest {
        protocol_version: PROTOCOL_VERSION,
        analyzer: "rust".to_owned(),
        repo_root: ws.root_str(),
        source_label: "staged".to_owned(),
        options: serde_json::Map::new(),
        files: vec![AnalyzeFileRequest {
            path: "src/lib.rs".to_owned(),
            old_path: None,
            status: FileStatus::Modified,
            hunks: vec![AnalyzeHunkRequest {
                hunk_id: "h_err".to_owned(),
                old_start: 1,
                old_count: 3,
                new_start: 1,
                new_count: 3,
                added_lines: vec![2],
                removed_lines: vec![2],
            }],
            before_content: Some(clean_disk.to_owned()),
            after_content: Some(broken_after.to_owned()),
        }],
    };

    let (code, messages, stderr) = run_sidecar(&req);
    assert_eq!(code, 0, "stderr: {stderr}");
    // Disk remains completely untouched.
    assert_eq!(ws.read("src/lib.rs"), clean_disk);

    let findings: Vec<_> = messages
        .iter()
        .filter_map(|m| match m {
            SidecarMessage::Finding(f) => Some(f),
            _ => None,
        })
        .collect();
    assert!(
        findings
            .iter()
            .any(|f| f.rule_id == "rust.E0308" && f.severity == RuleSeverity::Error),
        "expected rust.E0308 compiler error, got {findings:#?}"
    );
}

#[test]
fn scopes_cargo_execution_to_changed_packages_only() {
    let ws = TestWorkspace::new("pkg-scoping");
    ws.write(
        "Cargo.toml",
        r#"[workspace]
resolver = "3"
members = ["crates/clean_pkg", "crates/broken_other"]
"#,
    );
    ws.write(
        "crates/clean_pkg/Cargo.toml",
        r#"[package]
name = "clean_pkg"
version = "0.1.0"
edition = "2024"
"#,
    );
    let clean_src = "pub fn greet(name: &str) -> String {\n    format!(\"hi {name}\")\n}\n";
    ws.write("crates/clean_pkg/src/lib.rs", clean_src);

    ws.write(
        "crates/broken_other/Cargo.toml",
        r#"[package]
name = "broken_other"
version = "0.1.0"
edition = "2024"
"#,
    );
    ws.write(
        "crates/broken_other/src/lib.rs",
        "pub fn broken() -> i32 { THIS_WILL_NOT_COMPILE }",
    );

    let req = AnalyzeRequest {
        protocol_version: PROTOCOL_VERSION,
        analyzer: "rust".to_owned(),
        repo_root: ws.root_str(),
        source_label: "working tree".to_owned(),
        options: serde_json::Map::new(),
        files: vec![AnalyzeFileRequest {
            path: "crates/clean_pkg/src/lib.rs".to_owned(),
            old_path: None,
            status: FileStatus::Modified,
            hunks: vec![AnalyzeHunkRequest {
                hunk_id: "h_clean".to_owned(),
                old_start: 1,
                old_count: 3,
                new_start: 1,
                new_count: 3,
                added_lines: vec![2],
                removed_lines: vec![2],
            }],
            before_content: Some(
                "pub fn greet(name: &str) -> String {\n    format!(\"hello {name}\")\n}\n"
                    .to_owned(),
            ),
            after_content: Some(clean_src.to_owned()),
        }],
    };

    let (code, messages, stderr) = run_sidecar(&req);
    assert_eq!(code, 0, "stderr: {stderr}");

    let findings: Vec<_> = messages
        .iter()
        .filter_map(|m| match m {
            SidecarMessage::Finding(f) => Some(f),
            _ => None,
        })
        .collect();
    let diagnostics: Vec<_> = messages
        .iter()
        .filter_map(|m| match m {
            SidecarMessage::Diagnostic(d) => Some(d),
            _ => None,
        })
        .collect();

    assert!(findings.is_empty(), "unexpected findings: {findings:#?}");
    assert!(
        diagnostics.is_empty(),
        "clean_pkg should compile cleanly without touching broken_other: {diagnostics:#?}"
    );
}

#[test]
fn graceful_fallback_on_broken_cargo_toml_and_deleted_file_api_break() {
    let ws = TestWorkspace::new("fallback");
    ws.write("Cargo.toml", "this is not valid toml [[[[");
    let before = "pub fn exported(x: i32) -> i32 {\n    x\n}\n";
    let after = "pub fn exported(x: u64) -> u64 {\n    unsafe { Some(x).unwrap() }\n}\n";
    ws.write("src/lib.rs", before);

    let req = AnalyzeRequest {
        protocol_version: PROTOCOL_VERSION,
        analyzer: "rust".to_owned(),
        repo_root: ws.root_str(),
        source_label: "working tree".to_owned(),
        options: serde_json::Map::new(),
        files: vec![AnalyzeFileRequest {
            path: "src/lib.rs".to_owned(),
            old_path: None,
            status: FileStatus::Modified,
            hunks: vec![AnalyzeHunkRequest {
                hunk_id: "h_fb".to_owned(),
                old_start: 1,
                old_count: 3,
                new_start: 1,
                new_count: 3,
                added_lines: vec![1, 2],
                removed_lines: vec![1, 2],
            }],
            before_content: Some(before.to_owned()),
            after_content: Some(after.to_owned()),
        }],
    };

    let (code, messages, stderr) = run_sidecar(&req);
    assert_eq!(code, 0, "stderr: {stderr}");

    assert!(
        messages.iter().any(|m| matches!(
            m,
            SidecarMessage::Diagnostic(d) if d.level == SidecarDiagnosticLevel::Warn
        )),
        "expected non-fatal diagnostic warning on broken Cargo.toml: {messages:#?}"
    );
    let rule_ids: Vec<&str> = messages
        .iter()
        .filter_map(|m| match m {
            SidecarMessage::Finding(f) => Some(f.rule_id.as_str()),
            _ => None,
        })
        .collect();
    assert!(rule_ids.contains(&"rust.api-breaking-change"));
    assert!(rule_ids.contains(&"rust.unsafe_code"));
    assert!(rule_ids.contains(&"rust.unwrap_used"));

    // Verify deleted file breaking public API detection also works cleanly.
    let del_ws = TestWorkspace::new("deleted-api");
    del_ws.write("src/removed.rs", before);
    del_ws.write("src/caller.rs", "pub fn run() -> i32 { exported(1) }\n");
    let del_req = AnalyzeRequest {
        protocol_version: PROTOCOL_VERSION,
        analyzer: "rust".to_owned(),
        repo_root: del_ws.root_str(),
        source_label: "working tree".to_owned(),
        options: serde_json::Map::new(),
        files: vec![AnalyzeFileRequest {
            path: "src/removed.rs".to_owned(),
            old_path: None,
            status: FileStatus::Deleted,
            hunks: vec![AnalyzeHunkRequest {
                hunk_id: "h_del".to_owned(),
                old_start: 1,
                old_count: 3,
                new_start: 0,
                new_count: 0,
                added_lines: vec![],
                removed_lines: vec![1, 2, 3],
            }],
            before_content: Some(before.to_owned()),
            after_content: None,
        }],
    };
    let (del_code, del_msgs, _) = run_sidecar(&del_req);
    assert_eq!(del_code, 0);
    assert!(del_msgs.iter().any(|m| matches!(
        m,
        SidecarMessage::Finding(f) if f.rule_id == "rust.api-breaking-change"
    )));
    assert!(del_msgs.iter().any(|m| matches!(
        m,
        SidecarMessage::Metadata(meta)
            if meta.kind == "public_api_impact"
                && meta.breaking
                && meta.callers.iter().any(|c| c.starts_with("src/caller.rs:L"))
    )));
    // Disk file in `del_ws` must not be deleted by analyzer.
    assert!(Path::new(&del_ws.root).join("src/removed.rs").is_file());
}

#[test]
fn formatting_only_signature_rewrap_has_zero_false_positives_and_repeated_runs_are_deterministic() {
    let ws = TestWorkspace::new("format-and-repeat");
    ws.write(
        "Cargo.toml",
        r#"[package]
name = "repeat_demo"
version = "0.1.0"
edition = "2024"
"#,
    );

    let before = r"pub fn clean_api(first: i32, second: String) -> usize {
    first.unsigned_abs() as usize + second.len()
}
";
    let after = r"pub fn clean_api(
    renamed_first: i32,
    second: String,
) -> usize {
    renamed_first.unsigned_abs() as usize + second.len()
}
";
    ws.write("src/lib.rs", after);

    let req = AnalyzeRequest {
        protocol_version: PROTOCOL_VERSION,
        analyzer: "rust".to_owned(),
        repo_root: ws.root_str(),
        source_label: "working tree".to_owned(),
        options: serde_json::Map::new(),
        files: vec![AnalyzeFileRequest {
            path: "src/lib.rs".to_owned(),
            old_path: None,
            status: FileStatus::Modified,
            hunks: vec![AnalyzeHunkRequest {
                hunk_id: "h_fmt".to_owned(),
                old_start: 1,
                old_count: 3,
                new_start: 1,
                new_count: 6,
                added_lines: vec![1, 2, 3, 4, 5],
                removed_lines: vec![1, 2],
            }],
            before_content: Some(before.to_owned()),
            after_content: Some(after.to_owned()),
        }],
    };

    let (code1, msgs1, stderr1) = run_sidecar(&req);
    assert_eq!(code1, 0, "stderr: {stderr1}");
    assert!(
        !msgs1
            .iter()
            .any(|m| matches!(m, SidecarMessage::Finding(_) | SidecarMessage::Metadata(_))),
        "formatting-only signature rewrap must emit zero findings/metadata: {msgs1:#?}"
    );

    // Now test `check_clippy = false` fallback + repeated deterministic runs on a production unwrap.
    let unwrap_after = r"pub fn clean_api(first: i32, second: Option<usize>) -> usize {
    let s = second.unwrap();
    first.unsigned_abs() as usize + s
}
";
    ws.write("src/lib.rs", unwrap_after);
    let mut opts = serde_json::Map::new();
    opts.insert("check_clippy".to_owned(), serde_json::Value::Bool(false));

    let req2 = AnalyzeRequest {
        protocol_version: PROTOCOL_VERSION,
        analyzer: "rust".to_owned(),
        repo_root: ws.root_str(),
        source_label: "working tree".to_owned(),
        options: opts,
        files: vec![AnalyzeFileRequest {
            path: "src/lib.rs".to_owned(),
            old_path: None,
            status: FileStatus::Modified,
            hunks: vec![AnalyzeHunkRequest {
                hunk_id: "h_unwrap".to_owned(),
                old_start: 1,
                old_count: 3,
                new_start: 1,
                new_count: 4,
                added_lines: vec![1, 2, 3],
                removed_lines: vec![1, 2],
            }],
            before_content: Some(before.to_owned()),
            after_content: Some(unwrap_after.to_owned()),
        }],
    };

    let (c_a, msgs_a, _) = run_sidecar(&req2);
    let (c_b, msgs_b, _) = run_sidecar(&req2);
    assert_eq!(c_a, 0);
    assert_eq!(c_b, 0);

    let findings_a: Vec<_> = msgs_a
        .iter()
        .filter_map(|m| match m {
            SidecarMessage::Finding(f) => Some(f),
            _ => None,
        })
        .collect();
    let findings_b: Vec<_> = msgs_b
        .iter()
        .filter_map(|m| match m {
            SidecarMessage::Finding(f) => Some(f),
            _ => None,
        })
        .collect();
    assert_eq!(findings_a, findings_b);
    assert!(
        findings_a
            .iter()
            .any(|f| f.rule_id == "rust.api-breaking-change")
    );
    assert!(findings_a.iter().any(|f| f.rule_id == "rust.unwrap_used"));
}

#[test]
fn multiple_removed_public_items_in_same_hunk_and_custom_lib_name_callers() {
    let ws = TestWorkspace::new("multi-remove-custom-lib");
    ws.write(
        "Cargo.toml",
        r#"[workspace]
resolver = "3"
members = ["crates/core-pkg", "crates/consumer"]
"#,
    );
    ws.write(
        "crates/core-pkg/Cargo.toml",
        r#"[package]
name = "core-pkg"
version = "0.1.0"
edition = "2024"

[lib]
name = "custom_core"
"#,
    );
    let before = r"pub fn first_api() -> i32 {
    1
}

pub fn second_api() -> i32 {
    2
}

pub fn keep_me() -> i32 {
    3
}
";
    let after = r"pub fn keep_me() -> i32 {
    3
}
";
    ws.write("crates/core-pkg/src/lib.rs", before);

    ws.write(
        "crates/consumer/Cargo.toml",
        r#"[package]
name = "consumer"
version = "0.1.0"
edition = "2024"

[dependencies]
core-pkg = { path = "../core-pkg" }
"#,
    );
    ws.write(
        "crates/consumer/src/lib.rs",
        r"pub fn use_both() -> i32 {
    custom_core::first_api() + custom_core::second_api()
}
",
    );

    let req = AnalyzeRequest {
        protocol_version: PROTOCOL_VERSION,
        analyzer: "rust".to_owned(),
        repo_root: ws.root_str(),
        source_label: "staged".to_owned(),
        options: serde_json::Map::new(),
        files: vec![AnalyzeFileRequest {
            path: "crates/core-pkg/src/lib.rs".to_owned(),
            old_path: None,
            status: FileStatus::Modified,
            hunks: vec![AnalyzeHunkRequest {
                hunk_id: "h_remove_two".to_owned(),
                old_start: 1,
                old_count: 9,
                new_start: 1,
                new_count: 3,
                added_lines: vec![],
                removed_lines: vec![1, 2, 3, 5, 6, 7],
            }],
            before_content: Some(before.to_owned()),
            after_content: Some(after.to_owned()),
        }],
    };

    let (code, messages, stderr) = run_sidecar(&req);
    assert_eq!(code, 0, "stderr: {stderr}");

    let api_findings: Vec<_> = messages
        .iter()
        .filter_map(|m| match m {
            SidecarMessage::Finding(f) if f.rule_id == "rust.api-breaking-change" => Some(f),
            _ => None,
        })
        .collect();
    let api_meta: Vec<_> = messages
        .iter()
        .filter_map(|m| match m {
            SidecarMessage::Metadata(meta) if meta.kind == "public_api_impact" => Some(meta),
            _ => None,
        })
        .collect();

    assert_eq!(
        api_findings.len(),
        2,
        "both removed pub fns in the same hunk must be preserved: {api_findings:#?}"
    );
    assert_eq!(api_meta.len(), 2);

    assert!(
        api_findings
            .iter()
            .any(|f| f.symbol.as_deref() == Some("custom_core::first_api")),
        "expected custom [lib] name `custom_core::first_api`, got {api_findings:#?}"
    );
    assert!(
        api_findings
            .iter()
            .any(|f| f.symbol.as_deref() == Some("custom_core::second_api")),
        "expected custom [lib] name `custom_core::second_api`, got {api_findings:#?}"
    );
    for meta in &api_meta {
        assert!(
            meta.callers
                .iter()
                .any(|c| c.starts_with("crates/consumer/src/lib.rs:L")),
            "expected cross-crate caller via custom_core for {meta:?}"
        );
    }
}
