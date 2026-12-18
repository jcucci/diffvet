//! Deep Analyzer Sidecar Protocol (`v1`) wire models and options parsing.

use std::collections::BTreeMap;
use std::io::{self, Write};

use serde::{Deserialize, Serialize};

/// Protocol major version implemented by `diffvet-rust`.
pub const PROTOCOL_VERSION: u32 = 1;

/// Canonical sidecar binary / implementation name.
pub const ANALYZER_NAME: &str = "diffvet-rust";

/// Package version reported in `hello` and `--version`.
pub const ANALYZER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Request payload received as a single JSON object on `stdin`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyzeRequest {
    /// Protocol version (`1`).
    pub protocol_version: u32,
    /// Configured `[[analyzers]].name` identifying this invocation.
    #[serde(default = "default_analyzer_id")]
    pub analyzer: String,
    /// Absolute path to the repository root (or working directory when outside a git repo).
    pub repo_root: String,
    /// Human-readable diff scope label (e.g. `"working tree"`, `"staged"`).
    #[serde(default)]
    pub source_label: String,
    /// Optional free-form analyzer options from `[[analyzers]].options`.
    #[serde(default)]
    pub options: serde_json::Map<String, serde_json::Value>,
    /// Changed files matching configured extensions and not ignored.
    #[serde(default)]
    pub files: Vec<AnalyzeFileRequest>,
}

fn default_analyzer_id() -> String {
    "rust".to_owned()
}

/// File change status in Protocol `v1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileStatus {
    /// Newly added file.
    Added,
    /// Existing file modified in place.
    Modified,
    /// Existing file removed.
    Deleted,
    /// Existing file renamed/moved.
    Renamed,
    /// Binary file.
    Binary,
}

/// Changed file entry included in an [`AnalyzeRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyzeFileRequest {
    /// Repository-relative file path normalized with forward slashes (`/`).
    pub path: String,
    /// Previous repository-relative path when the file was renamed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// File change status.
    pub status: FileStatus,
    /// Ordered diff hunks for this file.
    #[serde(default)]
    pub hunks: Vec<AnalyzeHunkRequest>,
    /// Full UTF-8 content before the change, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_content: Option<String>,
    /// Full UTF-8 content after the change, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_content: Option<String>,
}

/// Diff hunk coordinate and changed-line detail included in [`AnalyzeFileRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyzeHunkRequest {
    /// Stable deterministic `HunkId` hex digest.
    pub hunk_id: String,
    /// 1-based starting line number in the old file (`0` when adding into a new file).
    pub old_start: u32,
    /// Number of old-file lines covered by this hunk.
    pub old_count: u32,
    /// 1-based starting line number in the new file (`0` when deleting an entire file).
    pub new_start: u32,
    /// Number of new-file lines covered by this hunk.
    pub new_count: u32,
    /// Exact 1-based new-file line numbers added in this hunk.
    #[serde(default)]
    pub added_lines: Vec<u32>,
    /// Exact 1-based old-file line numbers removed in this hunk.
    #[serde(default)]
    pub removed_lines: Vec<u32>,
}

/// Severity level for a sidecar finding (`"info"`, `"warn"`, `"error"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleSeverity {
    /// Informational finding.
    Info,
    /// Warning finding.
    Warn,
    /// Error finding.
    Error,
}

/// High-level rule category matching `diffvet-core`'s `RuleCategory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleCategory {
    /// Security or soundness-critical changes (e.g. `unsafe`).
    Security,
    /// Out-of-scope repository churn.
    Scope,
    /// Observability regressions.
    Observability,
    /// Debug/noise churn.
    Noise,
    /// Suppression directives.
    EscapeHatch,
    /// Shortcuts/stubs.
    Shortcut,
    /// Test coverage issues.
    Tests,
    /// Correctness, panic, or compiler/Clippy reliability hazards.
    Reliability,
    /// Public API or symbol visibility contract changes.
    Contract,
    /// Maintainability or unused/dead-code findings.
    Maintainability,
    /// Duplicated logic blocks.
    Duplication,
}

/// One NDJSON record streamed on `stdout`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SidecarMessage {
    /// Initial handshake announcing sidecar identity and protocol version.
    Hello(SidecarHello),
    /// Normalized finding anchored to a file/line span.
    Finding(SidecarFinding),
    /// Symbol / caller impact metadata record.
    Metadata(SidecarMetadata),
    /// Non-fatal operational notice.
    Diagnostic(SidecarDiagnostic),
    /// Stream completion summary.
    Done(SidecarDone),
}

/// Handshake record (`type = "hello"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarHello {
    /// Protocol version (`1`).
    pub protocol_version: u32,
    /// Sidecar implementation name (`"diffvet-rust"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analyzer: Option<String>,
    /// Sidecar implementation version string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// Normalized finding emitted by the sidecar (`type = "finding"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarFinding {
    /// Canonical rule identifier (e.g., `"rust.api-breaking-change"`, `"rust.unwrap_used"`).
    pub rule_id: String,
    /// Default finding severity (`"info"`, `"warn"`, `"error"`).
    pub severity: RuleSeverity,
    /// Repository-relative `/`-separated file path.
    pub path: String,
    /// 1-based starting line number.
    pub line_start: u32,
    /// Optional 1-based ending line number (inclusive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_end: Option<u32>,
    /// Concise single-line finding summary.
    pub title: String,
    /// Detailed explanation of why the finding fired.
    #[serde(default)]
    pub explanation: String,
    /// Actionable remediation hint.
    #[serde(default)]
    pub remediation_hint: String,
    /// Optional enclosing `HunkId`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunk_id: Option<String>,
    /// Optional high-level rule category.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<RuleCategory>,
    /// Optional fully qualified symbol name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
}

/// Symbol or caller impact metadata (`type = "metadata"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarMetadata {
    /// Metadata kind (e.g., `"public_api_impact"`).
    pub kind: String,
    /// Repository-relative `/`-separated file path.
    pub path: String,
    /// Optional 1-based starting line number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_start: Option<u32>,
    /// Optional 1-based ending line number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_end: Option<u32>,
    /// Optional enclosing `HunkId`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunk_id: Option<String>,
    /// Optional fully qualified symbol name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Concise human-readable impact summary.
    pub summary: String,
    /// Optional number of workspace callers impacted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_count: Option<usize>,
    /// Sample caller locations (`path:Lline`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub callers: Vec<String>,
    /// Whether this metadata represents a breaking public API/contract change.
    #[serde(default)]
    pub breaking: bool,
    /// Free-form structured attributes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attributes: BTreeMap<String, serde_json::Value>,
}

/// Non-fatal diagnostic severity (`"info"` or `"warn"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SidecarDiagnosticLevel {
    /// Informational operational notice.
    Info,
    /// Non-fatal degradation warning.
    Warn,
}

/// Non-fatal operational diagnostic (`type = "diagnostic"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarDiagnostic {
    /// Diagnostic severity level.
    pub level: SidecarDiagnosticLevel,
    /// Human-readable notice message.
    pub message: String,
}

/// Stream completion record (`type = "done"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarDone {
    /// Number of files analyzed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_analyzed: Option<usize>,
    /// Wall-clock duration in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// Typed analyzer options extracted from [`AnalyzeRequest::options`].
#[expect(
    clippy::struct_excessive_bools,
    reason = "Flat analyzer option flags map directly to TOML [[analyzers]].options booleans"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalyzerOptions {
    /// Whether to restrict compiler/Clippy diagnostics to changed hunks (default: `true`).
    pub hunk_scoped: bool,
    /// Whether to scan workspace crates for callers impacted by breaking public APIs (default: `true`).
    pub caller_impact: bool,
    /// Whether to run `cargo clippy` instead of plain `cargo check` (default: `true`).
    pub check_clippy: bool,
    /// Whether to track `pub(crate)` contract changes alongside `pub` (default: `true`).
    pub include_pub_crate: bool,
    /// Pass `--all-features` to Cargo (default: `false`).
    pub all_features: bool,
    /// Pass `--no-default-features` to Cargo (default: `false`).
    pub no_default_features: bool,
    /// Optional explicit `--features` list passed to Cargo.
    pub features: Vec<String>,
    /// Optional custom `CARGO_TARGET_DIR` override.
    pub target_dir: Option<String>,
    /// Pass `--offline` to Cargo (default: `false`).
    pub offline: bool,
    /// Whether to skip invoking Cargo entirely (useful for fast AST-only checks; default: `false`).
    pub skip_cargo: bool,
}

impl Default for AnalyzerOptions {
    fn default() -> Self {
        Self {
            hunk_scoped: true,
            caller_impact: true,
            check_clippy: true,
            include_pub_crate: true,
            all_features: false,
            no_default_features: false,
            features: Vec::new(),
            target_dir: None,
            offline: false,
            skip_cargo: false,
        }
    }
}

impl AnalyzerOptions {
    /// Parses typed options from the free-form JSON options map in [`AnalyzeRequest`].
    #[must_use]
    pub fn from_map(map: &serde_json::Map<String, serde_json::Value>) -> Self {
        let mut opts = Self::default();
        if let Some(v) = map.get("hunk_scoped").and_then(serde_json::Value::as_bool) {
            opts.hunk_scoped = v;
        }
        if let Some(v) = map
            .get("caller_impact")
            .and_then(serde_json::Value::as_bool)
        {
            opts.caller_impact = v;
        }
        if let Some(v) = map.get("check_clippy").and_then(serde_json::Value::as_bool) {
            opts.check_clippy = v;
        }
        if let Some(v) = map
            .get("include_pub_crate")
            .and_then(serde_json::Value::as_bool)
        {
            opts.include_pub_crate = v;
        }
        if let Some(v) = map.get("all_features").and_then(serde_json::Value::as_bool) {
            opts.all_features = v;
        }
        if let Some(v) = map
            .get("no_default_features")
            .and_then(serde_json::Value::as_bool)
        {
            opts.no_default_features = v;
        }
        if let Some(arr) = map.get("features").and_then(serde_json::Value::as_array) {
            opts.features = arr
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect();
        } else if let Some(csv) = map.get("features").and_then(serde_json::Value::as_str) {
            opts.features = csv
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
        }
        if let Some(dir) = map.get("target_dir").and_then(serde_json::Value::as_str) {
            let trimmed = dir.trim();
            if !trimmed.is_empty() {
                opts.target_dir = Some(trimmed.to_owned());
            }
        }
        if let Some(v) = map.get("offline").and_then(serde_json::Value::as_bool) {
            opts.offline = v;
        }
        if let Some(v) = map.get("skip_cargo").and_then(serde_json::Value::as_bool) {
            opts.skip_cargo = v;
        }
        opts
    }
}

/// Writes a single NDJSON protocol message followed by `\n` and flushes.
///
/// # Errors
/// Returns an [`io::Error`] if serialization or writing to `writer` fails.
pub fn write_message<W: Write>(writer: &mut W, message: &SidecarMessage) -> io::Result<()> {
    let line = serde_json::to_string(message)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    writer.write_all(line.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()
}

/// Constructs the standard `hello` handshake message for `diffvet-rust`.
#[must_use]
pub fn hello_message() -> SidecarMessage {
    SidecarMessage::Hello(SidecarHello {
        protocol_version: PROTOCOL_VERSION,
        analyzer: Some(ANALYZER_NAME.to_owned()),
        version: Some(ANALYZER_VERSION.to_owned()),
    })
}

/// Normalizes a relative path to use forward slashes (`/`) without leading `./`.
#[must_use]
pub fn normalize_rel_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let stripped = replaced.strip_prefix("./").unwrap_or(&replaced);
    stripped.to_owned()
}

/// Validates that `path` is a strictly repository-relative path containing no parent-directory
/// (`..`), root (`/`), or Windows prefix components, returning a clean [`std::path::PathBuf`].
#[must_use]
pub fn sanitize_safe_rel_path(path: &str) -> Option<std::path::PathBuf> {
    use std::path::{Component, Path, PathBuf};

    let normalized = normalize_rel_path(path);
    if normalized.is_empty() {
        return None;
    }

    let mut clean = PathBuf::new();
    for component in Path::new(&normalized).components() {
        match component {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }

    if clean.as_os_str().is_empty() {
        None
    } else {
        Some(clean)
    }
}
