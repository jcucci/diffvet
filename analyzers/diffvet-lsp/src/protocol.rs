//! Deep Analyzer Sidecar Protocol (`v1` stdio & `v2` warm IPC) wire types for `diffvet-lsp`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Deep Analyzer Sidecar Protocol `v1` version (one-shot JSON over stdio).
pub const PROTOCOL_V1: u32 = 1;

/// Deep Analyzer Sidecar Protocol `v2` version (warm persistent local IPC session).
pub const PROTOCOL_V2: u32 = 2;

/// Canonical sidecar analyzer implementation name announced in `hello`.
pub const SIDECAR_NAME: &str = "diffvet-lsp";

/// Package version of `diffvet-lsp`.
pub const SIDECAR_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Environment variable announcing Protocol `v2` warm launch.
pub const ENV_PROTOCOL_VERSION: &str = "DIFFVET_PROTOCOL_VERSION";

/// Environment variable announcing the local IPC transport (`"unix"` or `"named_pipe"`).
pub const ENV_SESSION_TRANSPORT: &str = "DIFFVET_SESSION_TRANSPORT";

/// Environment variable specifying the local IPC endpoint path.
pub const ENV_SESSION_ENDPOINT: &str = "DIFFVET_SESSION_ENDPOINT";

/// Environment variable specifying the warm-session idle auto-shutdown TTL in seconds.
pub const ENV_SESSION_IDLE_TTL_SECS: &str = "DIFFVET_SESSION_IDLE_TTL_SECS";

/// Incoming analysis request from `diffvet-core`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyzeRequest {
    /// Protocol version (`1` for one-shot stdio, `2` for warm IPC).
    pub protocol_version: u32,
    /// Configured `[[analyzers]].name` (used as the `<analyzer>.*` rule prefix).
    pub analyzer: String,
    /// Absolute path to the repository root.
    pub repo_root: String,
    /// Human-readable diff scope label (`"working tree"`, `"staged"`, `"doctor"`, etc.).
    pub source_label: String,
    /// Free-form analyzer options from `[[analyzers]].options`.
    #[serde(default)]
    pub options: serde_json::Map<String, serde_json::Value>,
    /// Changed files matching configured extensions and not ignored.
    #[serde(default)]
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
    /// File change status (`"added"`, `"modified"`, `"deleted"`, `"renamed"`, `"binary"`).
    pub status: String,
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
    /// Deterministic `HunkId` hex digest.
    pub hunk_id: String,
    /// 1-based starting line number in the old file.
    pub old_start: u32,
    /// Number of old-file lines covered by this hunk.
    pub old_count: u32,
    /// 1-based starting line number in the new file.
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

/// Outgoing NDJSON record streamed from `diffvet-lsp` to `diffvet-core`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SidecarMessage {
    /// Protocol handshake record.
    Hello(SidecarHello),
    /// Normalized finding anchored to a changed file/line span.
    Finding(SidecarFinding),
    /// Symbol / caller blast-radius metadata record.
    Metadata(SidecarMetadata),
    /// Non-fatal operational notice.
    Diagnostic(SidecarDiagnostic),
    /// Stream completion marker.
    Done(SidecarDone),
}

/// Protocol handshake record (`type = "hello"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarHello {
    /// Protocol version (`1` or `2`).
    pub protocol_version: u32,
    /// Sidecar implementation name (`"diffvet-lsp"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analyzer: Option<String>,
    /// Sidecar implementation `SemVer` version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Warm session identifier announced in Protocol `v2`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Active transport (`"stdio"`, `"unix"`, or `"named_pipe"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
}

/// Normalized finding record (`type = "finding"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarFinding {
    /// Canonical external rule ID (`"<analyzer>.<rule>"`).
    pub rule_id: String,
    /// Severity string (`"info"`, `"warn"`, or `"error"`).
    pub severity: String,
    /// Repository-relative file path (`/`-separated).
    pub path: String,
    /// 1-based starting line number.
    pub line_start: u32,
    /// 1-based ending line number (inclusive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_end: Option<u32>,
    /// Concise single-line finding title.
    pub title: String,
    /// Detailed explanation of why the finding fired.
    #[serde(default)]
    pub explanation: String,
    /// Actionable remediation hint for the reviewer / AIDLC prompt compiler.
    #[serde(default)]
    pub remediation_hint: String,
    /// Enclosing `HunkId`, when matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunk_id: Option<String>,
    /// High-level rule category (`"reliability"`, `"contract"`, `"noise"`, `"maintainability"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Optional fully qualified symbol name associated with the finding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
}

/// Symbol / caller impact metadata record (`type = "metadata"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarMetadata {
    /// Metadata kind (e.g. `"public_api_impact"`).
    pub kind: String,
    /// Repository-relative file path (`/`-separated).
    pub path: String,
    /// 1-based starting line number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_start: Option<u32>,
    /// 1-based ending line number (inclusive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_end: Option<u32>,
    /// Enclosing `HunkId`, when matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunk_id: Option<String>,
    /// Qualified symbol name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Concise human-readable impact summary.
    pub summary: String,
    /// Total count of impacted workspace callers/references.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_count: Option<usize>,
    /// Sample caller locations formatted as `"<rel_path>:L<line>"`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub callers: Vec<String>,
    /// Whether this edit represents a breaking API/contract impact.
    #[serde(default)]
    pub breaking: bool,
    /// Optional structured attributes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attributes: BTreeMap<String, serde_json::Value>,
}

/// Non-fatal operational diagnostic (`type = "diagnostic"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarDiagnostic {
    /// Diagnostic level (`"info"` or `"warn"`).
    pub level: String,
    /// Human-readable message.
    pub message: String,
}

/// Stream completion summary (`type = "done"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarDone {
    /// Number of files analyzed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_analyzed: Option<usize>,
    /// Wall-clock analysis duration in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Whether this request was served by a warm Protocol `v2` session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warm_session: Option<bool>,
}

/// Helper constructors for [`SidecarMessage`].
impl SidecarMessage {
    /// Builds a `hello` handshake record.
    #[must_use]
    pub fn hello(
        protocol_version: u32,
        session_id: Option<String>,
        transport: Option<&str>,
    ) -> Self {
        Self::Hello(SidecarHello {
            protocol_version,
            analyzer: Some(SIDECAR_NAME.to_owned()),
            version: Some(SIDECAR_VERSION.to_owned()),
            session_id,
            transport: transport.map(str::to_owned),
        })
    }

    /// Builds a non-fatal `diagnostic` record.
    #[must_use]
    pub fn diagnostic(level: &str, message: impl Into<String>) -> Self {
        Self::Diagnostic(SidecarDiagnostic {
            level: level.to_owned(),
            message: message.into(),
        })
    }

    /// Builds a `done` completion record.
    #[must_use]
    pub fn done(files_analyzed: usize, duration_ms: u64, warm_session: Option<bool>) -> Self {
        Self::Done(SidecarDone {
            files_analyzed: Some(files_analyzed),
            duration_ms: Some(duration_ms),
            warm_session,
        })
    }
}
