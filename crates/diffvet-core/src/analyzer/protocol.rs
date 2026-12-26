//! Versioned JSON wire types for the Deep Analyzer Sidecar Protocol (`v1` stdio and `v2` warm IPC).
//!
//! - **Protocol `v1` (one-shot stdio):** Core sends one single-line JSON [`AnalyzeRequest`]
//!   (`protocol_version = 1`) on the sidecar's `stdin` and closes `stdin`. The sidecar streams
//!   newline-delimited JSON (NDJSON) [`SidecarMessage`] records on `stdout`.
//! - **Protocol `v2` (warm local IPC):** Core connects to a persistent sidecar daemon over a local
//!   Unix domain socket (Unix) or named pipe (Windows), sends one single-line JSON
//!   [`AnalyzeRequest`] (`protocol_version = 2`), and reads NDJSON [`SidecarMessage`] records
//!   until [`SidecarMessage::Done`]. The daemon stays warm until its configured idle TTL expires
//!   or it receives a [`SessionControlRequest::Shutdown`] control message.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::config::RuleSeverity;
use crate::diff::FileStatus;
use crate::rules::RuleCategory;

/// Deep Analyzer Sidecar Protocol v1 major version (one-shot JSON over stdio; default).
pub const DEEP_ANALYZER_PROTOCOL_VERSION: u32 = 1;

/// Deep Analyzer Sidecar Protocol v2 major version (optional warm persistent local IPC sessions).
pub const DEEP_ANALYZER_PROTOCOL_V2: u32 = 2;

/// Environment variable set when launching a Protocol `v2` warm sidecar daemon: `"2"`.
pub const ENV_PROTOCOL_VERSION: &str = "DIFFVET_PROTOCOL_VERSION";

/// Environment variable announcing the local IPC transport (`"unix"` or `"named_pipe"`).
pub const ENV_SESSION_TRANSPORT: &str = "DIFFVET_SESSION_TRANSPORT";

/// Environment variable specifying the local IPC endpoint path (Unix socket path or Windows pipe).
pub const ENV_SESSION_ENDPOINT: &str = "DIFFVET_SESSION_ENDPOINT";

/// Environment variable specifying the warm-session idle auto-shutdown TTL in seconds.
pub const ENV_SESSION_IDLE_TTL_SECS: &str = "DIFFVET_SESSION_IDLE_TTL_SECS";

/// Returns `true` when `version` is supported by this version of `diffvet-core` (`v1` or `v2`).
#[must_use]
pub const fn is_supported_protocol_version(version: u32) -> bool {
    matches!(
        version,
        DEEP_ANALYZER_PROTOCOL_VERSION | DEEP_ANALYZER_PROTOCOL_V2
    )
}

/// Lightweight Protocol `v2` session control message sent over local IPC.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionControlRequest {
    /// Requests that a warm sidecar daemon shut down cleanly and release its local IPC endpoint.
    Shutdown {
        /// Protocol version (`2`).
        protocol_version: u32,
    },
}

/// Request payload written as a single JSON line to a sidecar's `stdin`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyzeRequest {
    /// Protocol version (`1`).
    pub protocol_version: u32,
    /// Configured `[[analyzers]].name` identifying this invocation.
    pub analyzer: String,
    /// Absolute path to the repository root (or working directory when outside a git repo).
    pub repo_root: String,
    /// Human-readable diff scope label (e.g. `"working tree"`, `"staged"`, `"origin/main...HEAD"`).
    pub source_label: String,
    /// Optional free-form analyzer options from `[[analyzers]].options`.
    #[serde(default)]
    pub options: serde_json::Map<String, serde_json::Value>,
    /// Changed files matching this analyzer's configured extensions and not ignored.
    pub files: Vec<AnalyzeFileRequest>,
}

/// Changed file entry included in an [`AnalyzeRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyzeFileRequest {
    /// Repository-relative file path normalized with forward slashes (`/`).
    pub path: String,
    /// Previous repository-relative path when the file was renamed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// File change status (`added`, `modified`, `deleted`, `renamed`, `binary`).
    pub status: FileStatus,
    /// Ordered diff hunks for this file.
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

/// One NDJSON record streamed from a sidecar on `stdout`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SidecarMessage {
    /// Optional initial handshake announcing sidecar identity and protocol version.
    Hello(SidecarHello),
    /// Normalized smell or semantic diagnostic finding anchored to a file/line span.
    Finding(SidecarFinding),
    /// Optional symbol, caller, or impact metadata record for a changed file/symbol.
    Metadata(SidecarMetadata),
    /// Non-fatal operational diagnostic emitted by the sidecar (e.g. partial restore warning).
    Diagnostic(SidecarDiagnostic),
    /// Optional stream completion summary.
    Done(SidecarDone),
}

/// Optional handshake record (`type = "hello"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarHello {
    /// Protocol version implemented by the sidecar (`1` or `2`).
    pub protocol_version: u32,
    /// Optional sidecar implementation name (e.g. `"diffvet-roslyn"`, `"diffvet-lsp"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analyzer: Option<String>,
    /// Optional sidecar implementation version string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Optional warm session identifier announced by Protocol `v2` sidecars.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Optional transport label announced by the sidecar (`"stdio"`, `"unix"`, or `"named_pipe"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
}

/// Normalized finding emitted by a sidecar (`type = "finding"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarFinding {
    /// Canonical rule identifier (built-in like `"err.swallowed-catch"` or external like
    /// `"roslyn.CS0168"` / `"roslyn.api-breaking-change"`).
    pub rule_id: String,
    /// Default finding severity (`"info"`, `"warn"`, or `"error"`).
    pub severity: RuleSeverity,
    /// Repository-relative path (or absolute path under `repo_root`) of the affected file.
    pub path: String,
    /// 1-based starting line number in the affected file.
    pub line_start: u32,
    /// 1-based ending line number (inclusive); defaults to `line_start` when omitted or `0`.
    #[serde(default)]
    pub line_end: Option<u32>,
    /// Concise single-line summary shown inline in the TUI and reports.
    pub title: String,
    /// Detailed explanation of why the finding fired.
    #[serde(default)]
    pub explanation: String,
    /// Actionable remediation hint consumed by the AIDLC prompt compiler.
    #[serde(default)]
    pub remediation_hint: String,
    /// Optional enclosing `HunkId`; resolved automatically from `DiffSet` when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunk_id: Option<String>,
    /// Optional high-level rule category (`security`, `reliability`, `contract`, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<RuleCategory>,
    /// Optional fully qualified symbol name associated with the finding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
}

/// Optional symbol or impact metadata emitted by a sidecar (`type = "metadata"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarMetadata {
    /// Metadata kind (e.g. `"public_api_impact"`, `"symbol_impact"`, `"diagnostic_summary"`).
    pub kind: String,
    /// Repository-relative path (or absolute path under `repo_root`) of the affected file.
    pub path: String,
    /// Optional 1-based starting line number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_start: Option<u32>,
    /// Optional 1-based ending line number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_end: Option<u32>,
    /// Optional enclosing `HunkId`; resolved automatically when omitted and lines are provided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunk_id: Option<String>,
    /// Optional fully qualified symbol name (e.g. `"SampleApp.OrderService.CreateOrder(string)"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Concise human-readable impact summary.
    pub summary: String,
    /// Optional number of workspace callers/references impacted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_count: Option<usize>,
    /// Optional sample caller locations (`path:Lline`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub callers: Vec<String>,
    /// Whether this metadata record represents a breaking API/contract change.
    #[serde(default)]
    pub breaking: bool,
    /// Optional free-form key/value attributes for downstream tooling.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attributes: BTreeMap<String, serde_json::Value>,
}

/// Severity level for a non-fatal sidecar operational diagnostic (`type = "diagnostic"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SidecarDiagnosticLevel {
    /// Informational operational notice.
    Info,
    /// Non-fatal degradation warning.
    Warn,
}

/// Non-fatal operational diagnostic emitted by a sidecar (`type = "diagnostic"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarDiagnostic {
    /// Diagnostic level (`"info"` or `"warn"`).
    #[serde(default = "default_sidecar_diag_level")]
    pub level: SidecarDiagnosticLevel,
    /// Human-readable message.
    pub message: String,
}

const fn default_sidecar_diag_level() -> SidecarDiagnosticLevel {
    SidecarDiagnosticLevel::Warn
}

/// Optional stream completion record (`type = "done"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarDone {
    /// Number of files analyzed by the sidecar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_analyzed: Option<usize>,
    /// Wall-clock duration in milliseconds reported by the sidecar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Optional Protocol `v2` flag indicating whether this request was served by a warm session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warm_session: Option<bool>,
}
