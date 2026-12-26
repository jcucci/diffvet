//! Out-of-process Deep Analyzer Sidecar Protocol (JSON over stdio) and subprocess runner.
//!
//! Enables compiler-grade semantic analyzers (such as the first-party `diffvet-roslyn` .NET
//! sidecar or third-party `tsserver`, `rust-analyzer`, and `mypy` bridges) to run against
//! changed files matching configured `[[analyzers]]` extensions, stream normalized [`Finding`]
//! and [`AnalyzerMetadata`] records back to `diffvet-core`, and degrade gracefully with
//! [`AnalyzerDiagnostic`] warnings on timeout, crash, missing binary, or malformed output.

pub mod doctor;
pub mod protocol;
pub mod runner;
pub mod session;

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::diff::HunkId;
use crate::rules::Finding;

pub use doctor::{
    AnalyzerDoctorCheck, AnalyzerDoctorReport, DoctorCheckStatus, DoctorSummary, doctor_analyzers,
    doctor_single_analyzer, resolve_executable, resolve_executable_in_path,
};
pub use protocol::{
    AnalyzeFileRequest, AnalyzeHunkRequest, AnalyzeRequest, DEEP_ANALYZER_PROTOCOL_V2,
    DEEP_ANALYZER_PROTOCOL_VERSION, ENV_PROTOCOL_VERSION, ENV_SESSION_ENDPOINT,
    ENV_SESSION_IDLE_TTL_SECS, ENV_SESSION_TRANSPORT, SessionControlRequest, SidecarDiagnostic,
    SidecarDiagnosticLevel, SidecarDone, SidecarFinding, SidecarHello, SidecarMessage,
    SidecarMetadata, is_supported_protocol_version,
};
pub use runner::{run_analyzers, run_single_analyzer};
pub use session::{
    SessionEndpoint, SessionTransport, resolve_session_endpoint, shutdown_endpoint,
    shutdown_warm_session,
};

/// Severity level for an [`AnalyzerDiagnostic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnalyzerDiagnosticLevel {
    /// Informational operational notice.
    Info,
    /// Non-fatal degradation warning (review continues with available findings).
    Warn,
}

impl AnalyzerDiagnosticLevel {
    /// Canonical lowercase label (`"info"` or `"warn"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
        }
    }
}

impl fmt::Display for AnalyzerDiagnosticLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Machine-readable reason code describing a deep analyzer warning or operational notice.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalyzerDiagnosticKind {
    /// Configured sidecar binary was not found on `PATH` or at the configured path.
    MissingBinary,
    /// Spawning the sidecar process or writing its stdin request failed.
    SpawnFailed,
    /// Sidecar exceeded its configured `timeout_ms` wall-clock limit and was terminated.
    Timeout,
    /// Sidecar exited with a non-zero status code or signal.
    NonZeroExit,
    /// Sidecar emitted invalid JSON, an invalid record, or exceeded output limits.
    MalformedOutput,
    /// Sidecar announced an unsupported protocol version in its `hello` handshake.
    IncompatibleProtocol,
    /// Repository `.diffvet.toml` declared or overrode an analyzer `command` without user trust.
    UntrustedCommand,
    /// Non-fatal operational diagnostic explicitly emitted by the sidecar (`type = "diagnostic"`).
    SidecarNotice,
}

impl AnalyzerDiagnosticKind {
    /// Canonical `snake_case` label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MissingBinary => "missing_binary",
            Self::SpawnFailed => "spawn_failed",
            Self::Timeout => "timeout",
            Self::NonZeroExit => "non_zero_exit",
            Self::MalformedOutput => "malformed_output",
            Self::IncompatibleProtocol => "incompatible_protocol",
            Self::UntrustedCommand => "untrusted_command",
            Self::SidecarNotice => "sidecar_notice",
        }
    }
}

impl fmt::Display for AnalyzerDiagnosticKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Non-fatal warning or operational notice emitted while running a deep analyzer sidecar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyzerDiagnostic {
    /// Configured `[[analyzers]].name` identifying the sidecar.
    pub analyzer: String,
    /// Diagnostic level (`info` or `warn`).
    pub level: AnalyzerDiagnosticLevel,
    /// Machine-readable diagnostic kind.
    pub kind: AnalyzerDiagnosticKind,
    /// Human-readable explanation suitable for CLI warnings, SARIF notifications, and TUI status.
    pub message: String,
}

/// Normalized symbol or impact metadata record emitted by a deep analyzer sidecar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyzerMetadata {
    /// Configured `[[analyzers]].name` that produced this metadata.
    pub analyzer: String,
    /// Metadata kind (e.g. `"public_api_impact"`, `"symbol_impact"`).
    pub kind: String,
    /// Repository-relative file path.
    pub path: PathBuf,
    /// Optional 1-based starting line number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_start: Option<u32>,
    /// Optional 1-based ending line number (inclusive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_end: Option<u32>,
    /// Optional enclosing [`HunkId`] resolved from the diff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunk_id: Option<HunkId>,
    /// Optional fully qualified symbol name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Concise human-readable impact summary.
    pub summary: String,
    /// Optional count of impacted callers/references.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_count: Option<usize>,
    /// Optional sample caller locations (`path:Lline`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub callers: Vec<String>,
    /// Whether this metadata record flags a breaking public API/contract change.
    #[serde(default)]
    pub breaking: bool,
    /// Optional free-form attributes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attributes: BTreeMap<String, serde_json::Value>,
}

/// Aggregated normalized output returned from running one or more deep analyzer sidecars.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnalyzerRunOutput {
    /// Normalized, config-filtered findings emitted by sidecars.
    pub findings: Vec<Finding>,
    /// Normalized symbol/impact metadata records emitted by sidecars.
    pub metadata: Vec<AnalyzerMetadata>,
    /// Non-fatal warnings and operational diagnostics emitted during sidecar execution.
    pub diagnostics: Vec<AnalyzerDiagnostic>,
}
