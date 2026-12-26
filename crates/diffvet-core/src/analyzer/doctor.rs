//! Sidecar health verification (`diffvet analyzer doctor`): passive `PATH` resolution,
//! strict repository trust-boundary enforcement, and lightweight synthetic `v1` handshakes.

use std::ffi::OsStr;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Instant;

use serde::Serialize;

use crate::config::{
    AnalyzerConfig, AnalyzerConfigLayer, AnalyzerTrustStatus, install_hint_for_command,
};

use super::AnalyzerDiagnosticKind;
use super::protocol::{
    AnalyzeRequest, DEEP_ANALYZER_PROTOCOL_V2, DEEP_ANALYZER_PROTOCOL_VERSION, SidecarHello,
    SidecarMessage, is_supported_protocol_version,
};
use super::runner::{
    MAX_SIDECAR_LINE_BYTES, MAX_SIDECAR_LINES, StdoutEvent, compute_deadline, kill_and_reap,
    read_bounded_stderr, read_stdout_lines, spawn_stdin_writer, summarize_stderr,
    wait_for_exit_until,
};
use super::session::{IpcConnection, connect_existing_session, resolve_session_endpoint};

/// Health check outcome for a single configured `[[analyzers]]` entry.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DoctorCheckStatus {
    /// Binary resolved, trusted, and completed the synthetic `v1` handshake cleanly.
    Healthy,
    /// Analyzer is disabled (`enabled = false`); skipped without spawning.
    Disabled,
    /// Repository-defined command is untrusted without `--trust-analyzers`; never executed.
    Untrusted,
    /// Configured binary could not be resolved on `PATH` or at the specified path.
    MissingBinary,
    /// Sidecar announced an unsupported `protocol_version` in its `hello` handshake.
    IncompatibleProtocol,
    /// Sidecar exceeded `timeout_ms` during the synthetic `v1` handshake.
    Timeout,
    /// Sidecar exited with a non-zero status code or signal during the handshake.
    NonZeroExit,
    /// Sidecar emitted invalid JSON or exited without a valid `v1` protocol handshake.
    MalformedOutput,
    /// Spawning the sidecar binary failed (e.g. permission denied or empty command).
    SpawnFailed,
}

impl DoctorCheckStatus {
    /// Canonical `snake_case` label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Disabled => "disabled",
            Self::Untrusted => "untrusted",
            Self::MissingBinary => "missing_binary",
            Self::IncompatibleProtocol => "incompatible_protocol",
            Self::Timeout => "timeout",
            Self::NonZeroExit => "non_zero_exit",
            Self::MalformedOutput => "malformed_output",
            Self::SpawnFailed => "spawn_failed",
        }
    }

    /// Returns `true` when this check does not represent an unhealthy or blocked analyzer.
    #[must_use]
    pub const fn is_ok(self) -> bool {
        matches!(self, Self::Healthy | Self::Disabled)
    }
}

impl fmt::Display for DoctorCheckStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Detailed health check result for one configured Deep Analyzer sidecar.
#[expect(
    clippy::struct_excessive_bools,
    reason = "Flat doctor JSON schema exposes independent enabled/trusted/binary_found/executed flags for CLI consumers"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AnalyzerDoctorCheck {
    /// Configured `[[analyzers]].name`.
    pub name: String,
    /// Whether this analyzer is enabled in the resolved configuration.
    pub enabled: bool,
    /// Whether this analyzer is permitted to execute under the current trust state.
    pub trusted: bool,
    /// Trust provenance (`user_trusted`, `repo_untrusted`, `cli_trusted`).
    pub trust_status: AnalyzerTrustStatus,
    /// Configuration layer(s) that contributed to this analyzer (`user`, `repo`, `user_and_repo`).
    pub source_layer: AnalyzerConfigLayer,
    /// Configured command vector (`[program, arg1, ...]`).
    pub command: Vec<String>,
    /// Whether the configured binary resolved as an executable file on `PATH` / filesystem.
    pub binary_found: bool,
    /// Resolved executable path when [`Self::binary_found`] is `true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_binary: Option<PathBuf>,
    /// Whether a subprocess was actually spawned for the synthetic `v1` handshake.
    pub executed: bool,
    /// Overall doctor status for this analyzer.
    pub status: DoctorCheckStatus,
    /// Protocol version announced by the sidecar's `hello` record, if received.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<u32>,
    /// Sidecar implementation name from `hello.analyzer`, if received.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidecar_name: Option<String>,
    /// Sidecar implementation version from `hello.version`, if received.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidecar_version: Option<String>,
    /// Measured wall-clock startup + handshake latency in milliseconds, when executed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    /// Corresponding [`AnalyzerDiagnosticKind`] when this check failed or was blocked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostic_kind: Option<AnalyzerDiagnosticKind>,
    /// Concise human-readable status summary.
    pub message: String,
    /// Actionable remediation guidance when [`Self::status`] is not healthy/disabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
    /// Supplemental non-fatal notes (e.g. sidecar notices or omitted optional `hello`/`done`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Aggregate counts across all checks in an [`AnalyzerDoctorReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct DoctorSummary {
    /// Total analyzers evaluated.
    pub total: usize,
    /// Enabled analyzers that passed the synthetic `v1` handshake.
    pub healthy: usize,
    /// Enabled analyzers that failed or were blocked by trust boundaries.
    pub unhealthy: usize,
    /// Disabled analyzers that were skipped.
    pub disabled: usize,
}

/// Complete report returned by [`doctor_analyzers`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AnalyzerDoctorReport {
    /// Expected Deep Analyzer Sidecar Protocol version (`1`).
    pub expected_protocol_version: u32,
    /// `true` when zero enabled analyzers failed or were blocked (`summary.unhealthy == 0`).
    pub healthy: bool,
    /// Summary counts across all evaluated analyzers.
    pub summary: DoctorSummary,
    /// Ordered per-analyzer health check results.
    pub checks: Vec<AnalyzerDoctorCheck>,
}

/// Runs `doctor` checks across all configured `analyzers` relative to `repo_root`.
///
/// Strictly respects the repository trust boundary: analyzers with `trusted == false` are
/// **never** executed.
#[must_use]
pub fn doctor_analyzers(analyzers: &[AnalyzerConfig], repo_root: &Path) -> AnalyzerDoctorReport {
    let mut checks = Vec::with_capacity(analyzers.len());
    let mut summary = DoctorSummary {
        total: analyzers.len(),
        ..DoctorSummary::default()
    };

    for analyzer in analyzers {
        let check = doctor_single_analyzer(analyzer, repo_root);
        match check.status {
            DoctorCheckStatus::Healthy => summary.healthy += 1,
            DoctorCheckStatus::Disabled => summary.disabled += 1,
            DoctorCheckStatus::Untrusted
            | DoctorCheckStatus::MissingBinary
            | DoctorCheckStatus::IncompatibleProtocol
            | DoctorCheckStatus::Timeout
            | DoctorCheckStatus::NonZeroExit
            | DoctorCheckStatus::MalformedOutput
            | DoctorCheckStatus::SpawnFailed => summary.unhealthy += 1,
        }
        checks.push(check);
    }

    AnalyzerDoctorReport {
        expected_protocol_version: DEEP_ANALYZER_PROTOCOL_VERSION,
        healthy: summary.unhealthy == 0,
        summary,
        checks,
    }
}

/// Runs a `doctor` check on a single [`AnalyzerConfig`] relative to `repo_root`.
///
/// Performs passive executable lookup first, skips disabled analyzers, refuses to spawn
/// untrusted repository-defined commands, and otherwise executes a lightweight synthetic `v1`
/// handshake (`files = []`) measuring startup latency and validating `hello`/`done`.
#[must_use]
pub fn doctor_single_analyzer(analyzer: &AnalyzerConfig, repo_root: &Path) -> AnalyzerDoctorCheck {
    let program = analyzer.command.first().map_or("", String::as_str);
    let resolved_binary = if program.is_empty() {
        None
    } else {
        resolve_executable(program, repo_root)
    };
    let binary_found = resolved_binary.is_some();

    let mut check = AnalyzerDoctorCheck {
        name: analyzer.name.clone(),
        enabled: analyzer.enabled,
        trusted: analyzer.trusted,
        trust_status: analyzer.trust_status,
        source_layer: analyzer.source_layer,
        command: analyzer.command.clone(),
        binary_found,
        resolved_binary,
        executed: false,
        status: DoctorCheckStatus::Healthy,
        protocol_version: None,
        sidecar_name: None,
        sidecar_version: None,
        latency_ms: None,
        diagnostic_kind: None,
        message: String::new(),
        remediation: None,
        notes: Vec::new(),
    };

    if !analyzer.enabled {
        check.status = DoctorCheckStatus::Disabled;
        "Analyzer is disabled (`enabled = false`); skipped handshake."
            .clone_into(&mut check.message);
        return check;
    }

    if !analyzer.trusted {
        check.status = DoctorCheckStatus::Untrusted;
        check.diagnostic_kind = Some(AnalyzerDiagnosticKind::UntrustedCommand);
        check.message = format!(
            "Repository `.diffvet.toml` defines or overrides `command` for `{}`; skipped execution to respect the trust boundary.",
            analyzer.name
        );
        check.remediation = Some(
            "Move `command` into `~/.config/diffvet/config.toml` so it is user-trusted, or re-run with `--trust-analyzers` if you explicitly trust this repository's `.diffvet.toml`."
                .to_owned(),
        );
        if !check.binary_found && !program.is_empty() {
            check.notes.push(format!(
                "Configured binary `{program}` was also not found on PATH."
            ));
        }
        return check;
    }

    if program.is_empty() {
        check.status = DoctorCheckStatus::SpawnFailed;
        check.diagnostic_kind = Some(AnalyzerDiagnosticKind::SpawnFailed);
        "Analyzer `command` is empty.".clone_into(&mut check.message);
        check.remediation = Some(
            "Configure `command = [\"<sidecar-binary>\", \"--stdio\"]` in your config.".to_owned(),
        );
        return check;
    }

    if !check.binary_found && !explicit_non_executable_file(program, repo_root) {
        check.status = DoctorCheckStatus::MissingBinary;
        check.diagnostic_kind = Some(AnalyzerDiagnosticKind::MissingBinary);
        check.message = format!("Binary `{program}` was not found on PATH.");
        check.remediation = Some(missing_binary_remediation(program));
        return check;
    }

    if analyzer.session.is_warm() {
        let endpoint = resolve_session_endpoint(analyzer, repo_root);
        if let Ok(connection) = connect_existing_session(&endpoint) {
            run_warm_synthetic_handshake(analyzer, connection, repo_root, &mut check);
            return check;
        }
        check.notes.push(format!(
            "Configured for warm session mode (idle_ttl_secs = {}); no active warm daemon was running, so doctor verified the one-shot stdio handshake.",
            analyzer.idle_ttl_secs
        ));
    }

    run_synthetic_handshake(analyzer, program, repo_root, &mut check);
    check
}

/// Resolves `program` to an executable file path using the current `PATH` environment variable
/// (or directly against `cwd` when `program` contains a path separator).
#[must_use]
pub fn resolve_executable(program: &str, cwd: &Path) -> Option<PathBuf> {
    let path_env = std::env::var_os("PATH");
    resolve_executable_in_path(program, cwd, path_env.as_deref())
}

/// Resolves `program` against `cwd` (for path-qualified commands) or the supplied `PATH` value.
///
/// Purely inspects filesystem metadata and never executes the target binary.
#[must_use]
pub fn resolve_executable_in_path(
    program: &str,
    cwd: &Path,
    path_env: Option<&OsStr>,
) -> Option<PathBuf> {
    if program.is_empty() {
        return None;
    }

    if has_path_separator(program) {
        let candidate = resolve_explicit_path(program, cwd);
        return find_executable_candidate(&candidate);
    }

    let path_var = path_env?;
    for dir in std::env::split_paths(path_var) {
        let candidate = dir.join(program);
        if let Some(found) = find_executable_candidate(&candidate) {
            return Some(found);
        }
    }

    None
}

fn has_path_separator(program: &str) -> bool {
    program.contains('/') || program.contains('\\') || program.contains(std::path::MAIN_SEPARATOR)
}

fn resolve_explicit_path(program: &str, cwd: &Path) -> PathBuf {
    let raw = Path::new(program);
    if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        cwd.join(raw)
    }
}

fn explicit_non_executable_file(program: &str, cwd: &Path) -> bool {
    if !has_path_separator(program) {
        return false;
    }
    let candidate = resolve_explicit_path(program, cwd);
    candidate.is_file()
}

#[cfg(windows)]
fn find_executable_candidate(candidate: &Path) -> Option<PathBuf> {
    // On Windows, prefer executable `PATHEXT` variants when `candidate` has no extension so an
    // extensionless POSIX shim next to a `.cmd`/`.exe` wrapper does not shadow the runnable binary.
    if candidate.extension().is_none() {
        let pathext = std::env::var_os("PATHEXT")
            .unwrap_or_else(|| std::ffi::OsString::from(".COM;.EXE;.BAT;.CMD"));
        let raw = pathext.to_string_lossy();
        for ext in raw.split(';').map(str::trim).filter(|e| !e.is_empty()) {
            let mut with_ext = candidate.as_os_str().to_os_string();
            with_ext.push(ext);
            let ext_path = PathBuf::from(with_ext);
            if is_executable_file(&ext_path) {
                return Some(ext_path);
            }
        }
    }

    is_executable_file(candidate).then(|| candidate.to_path_buf())
}

#[cfg(not(windows))]
fn find_executable_candidate(candidate: &Path) -> Option<PathBuf> {
    is_executable_file(candidate).then(|| candidate.to_path_buf())
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

fn missing_binary_remediation(program: &str) -> String {
    if let Some(hint) = install_hint_for_command(program) {
        return hint.to_owned();
    }
    format!(
        "Install `{program}` and ensure it is executable on `PATH`, or update `command` in `~/.config/diffvet/config.toml` to point to the full executable path."
    )
}

struct HandshakeStreamState {
    hello: Option<SidecarHello>,
    done_received: bool,
    incompatible_protocol: bool,
    timed_out: bool,
    malformed_error: Option<String>,
    notes: Vec<String>,
}

fn run_warm_synthetic_handshake(
    analyzer: &AnalyzerConfig,
    mut connection: IpcConnection,
    repo_root: &Path,
    check: &mut AnalyzerDoctorCheck,
) {
    let request = AnalyzeRequest {
        protocol_version: DEEP_ANALYZER_PROTOCOL_V2,
        analyzer: analyzer.name.clone(),
        repo_root: repo_root.to_string_lossy().into_owned(),
        source_label: "doctor".to_owned(),
        options: analyzer.options.clone(),
        files: Vec::new(),
    };

    let request_json = match serde_json::to_string(&request) {
        Ok(mut json) => {
            json.push('\n');
            json
        }
        Err(err) => {
            fail_warm_handshake(
                check,
                None,
                DoctorCheckStatus::SpawnFailed,
                AnalyzerDiagnosticKind::SpawnFailed,
                format!("Failed to serialize synthetic v2 handshake request: {err}"),
            );
            return;
        }
    };

    let started = Instant::now();
    let deadline = compute_deadline(started, analyzer.timeout());
    check.executed = true;

    let write_timeout = deadline.checked_duration_since(Instant::now());
    if let Err(err) = connection.write_request_line(&request_json, write_timeout) {
        fail_warm_handshake(
            check,
            Some(started),
            DoctorCheckStatus::SpawnFailed,
            AnalyzerDiagnosticKind::SpawnFailed,
            format!("Failed writing synthetic v2 handshake to warm session: {err}"),
        );
        return;
    }

    let read_timeout = deadline.checked_duration_since(Instant::now());
    let (reader, cancel) = match connection.into_reader_and_cancel(read_timeout) {
        Ok(handles) => handles,
        Err(err) => {
            fail_warm_handshake(
                check,
                Some(started),
                DoctorCheckStatus::SpawnFailed,
                AnalyzerDiagnosticKind::SpawnFailed,
                format!("Failed preparing warm IPC stream for handshake: {err}"),
            );
            return;
        }
    };

    let (tx, rx) = mpsc::channel::<StdoutEvent>();
    let reader_handle = thread::spawn(move || read_stdout_lines(reader, &tx));

    let stream = collect_handshake_stream(&rx, deadline);
    drop(rx);
    cancel.cancel();
    if !stream.timed_out || super::session::IpcCancelHandle::can_cancel_blocking_read() {
        let _ = reader_handle.join();
    }

    evaluate_warm_handshake(analyzer, started, stream, check);
}

fn evaluate_warm_handshake(
    analyzer: &AnalyzerConfig,
    started: Instant,
    stream: HandshakeStreamState,
    check: &mut AnalyzerDoctorCheck,
) {
    if let Some(hello) = &stream.hello {
        check.protocol_version = Some(hello.protocol_version);
        check.sidecar_name.clone_from(&hello.analyzer);
        check.sidecar_version.clone_from(&hello.version);
    }
    check.notes.extend(stream.notes);
    check.latency_ms = Some(elapsed_ms(started));

    if stream.incompatible_protocol {
        let reported = check.protocol_version.unwrap_or(0);
        fail_warm_handshake(
            check,
            None,
            DoctorCheckStatus::IncompatibleProtocol,
            AnalyzerDiagnosticKind::IncompatibleProtocol,
            format!(
                "Warm sidecar reported unsupported protocol_version {reported} (expected {DEEP_ANALYZER_PROTOCOL_VERSION} or {DEEP_ANALYZER_PROTOCOL_V2})."
            ),
        );
        return;
    }

    if stream.timed_out {
        fail_warm_handshake(
            check,
            None,
            DoctorCheckStatus::Timeout,
            AnalyzerDiagnosticKind::Timeout,
            format!(
                "Warm sidecar timed out after {}ms during synthetic v{DEEP_ANALYZER_PROTOCOL_V2} handshake.",
                analyzer.timeout_ms
            ),
        );
        return;
    }

    if let Some(malformed) = stream.malformed_error {
        fail_warm_handshake(
            check,
            None,
            DoctorCheckStatus::MalformedOutput,
            AnalyzerDiagnosticKind::MalformedOutput,
            format!("Warm sidecar emitted malformed NDJSON during handshake ({malformed})."),
        );
        return;
    }

    if stream.hello.is_none() && !stream.done_received {
        fail_warm_handshake(
            check,
            None,
            DoctorCheckStatus::MalformedOutput,
            AnalyzerDiagnosticKind::MalformedOutput,
            "Warm sidecar closed IPC connection without emitting `hello` or `done`.".to_owned(),
        );
        return;
    }

    check
        .notes
        .push("Verified against active warm session (v2 IPC).".to_owned());
    check.status = DoctorCheckStatus::Healthy;
    check.message = format_healthy_message(
        check.protocol_version,
        check.sidecar_name.as_deref(),
        check.sidecar_version.as_deref(),
    );
}

fn fail_warm_handshake(
    check: &mut AnalyzerDoctorCheck,
    started: Option<Instant>,
    status: DoctorCheckStatus,
    kind: AnalyzerDiagnosticKind,
    message: String,
) {
    if let Some(t) = started {
        check.latency_ms = Some(elapsed_ms(t));
    }
    check.status = status;
    check.diagnostic_kind = Some(kind);
    check.message = message;
}

fn run_synthetic_handshake(
    analyzer: &AnalyzerConfig,
    program: &str,
    repo_root: &Path,
    check: &mut AnalyzerDoctorCheck,
) {
    let request = AnalyzeRequest {
        protocol_version: DEEP_ANALYZER_PROTOCOL_VERSION,
        analyzer: analyzer.name.clone(),
        repo_root: repo_root.to_string_lossy().into_owned(),
        source_label: "doctor".to_owned(),
        options: analyzer.options.clone(),
        files: Vec::new(),
    };

    let request_json = match serde_json::to_string(&request) {
        Ok(mut json) => {
            json.push('\n');
            json
        }
        Err(err) => {
            check.status = DoctorCheckStatus::SpawnFailed;
            check.diagnostic_kind = Some(AnalyzerDiagnosticKind::SpawnFailed);
            check.message = format!("Failed to serialize synthetic v1 handshake request: {err}");
            return;
        }
    };

    let started = Instant::now();
    let deadline = compute_deadline(started, analyzer.timeout());

    let spawn_target = check
        .resolved_binary
        .as_deref()
        .unwrap_or_else(|| Path::new(program));
    let mut cmd = Command::new(spawn_target);
    cmd.args(&analyzer.command[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if repo_root.is_dir() {
        cmd.current_dir(repo_root);
    }

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            check.binary_found = false;
            check.resolved_binary = None;
            check.status = DoctorCheckStatus::MissingBinary;
            check.diagnostic_kind = Some(AnalyzerDiagnosticKind::MissingBinary);
            check.message = format!("Binary `{program}` was not found on PATH.");
            check.remediation = Some(missing_binary_remediation(program));
            return;
        }
        Err(err) => {
            check.status = DoctorCheckStatus::SpawnFailed;
            check.diagnostic_kind = Some(AnalyzerDiagnosticKind::SpawnFailed);
            check.message = format!("Failed to spawn `{program}`: {err}");
            check.remediation = Some(if err.kind() == io::ErrorKind::PermissionDenied {
                format!(
                    "Ensure `{program}` has execute permissions (e.g. `chmod +x {program}`) and is a valid binary or script."
                )
            } else {
                format!(
                    "Verify that `{program}` is a valid executable and its arguments are correct."
                )
            });
            return;
        }
    };

    check.executed = true;
    let Some((stdin, stdout, stderr)) = take_pipes(&mut child, check) else {
        return;
    };

    let stdin_handle = spawn_stdin_writer(stdin, request_json);
    let stderr_handle = thread::spawn(move || read_bounded_stderr(stderr));
    let (tx, rx) = mpsc::channel::<StdoutEvent>();
    let stdout_handle = thread::spawn(move || read_stdout_lines(stdout, &tx));

    let stream = collect_handshake_stream(&rx, deadline);
    drop(rx);

    finalize_handshake_check(
        analyzer,
        &mut child,
        started,
        deadline,
        stream,
        stdin_handle,
        stdout_handle,
        stderr_handle,
        check,
    );
}

fn take_pipes(
    child: &mut Child,
    check: &mut AnalyzerDoctorCheck,
) -> Option<(
    std::process::ChildStdin,
    std::process::ChildStdout,
    std::process::ChildStderr,
)> {
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        kill_and_reap(child);
        check.status = DoctorCheckStatus::SpawnFailed;
        check.diagnostic_kind = Some(AnalyzerDiagnosticKind::SpawnFailed);
        "Failed to open stdio pipes for sidecar process.".clone_into(&mut check.message);
        return None;
    };
    Some((stdin, stdout, stderr))
}

fn collect_handshake_stream(
    rx: &mpsc::Receiver<StdoutEvent>,
    deadline: Instant,
) -> HandshakeStreamState {
    let mut state = HandshakeStreamState {
        hello: None,
        done_received: false,
        incompatible_protocol: false,
        timed_out: false,
        malformed_error: None,
        notes: Vec::new(),
    };

    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            state.timed_out = true;
            return state;
        };

        let event = match rx.recv_timeout(remaining) {
            Ok(ev) => ev,
            Err(RecvTimeoutError::Timeout) => {
                state.timed_out = true;
                return state;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };

        match event {
            StdoutEvent::Eof => break,
            StdoutEvent::ReadError(err) => {
                state.malformed_error = Some(format!("error reading stdout: {err}"));
                break;
            }
            StdoutEvent::LineTooLong { line_no } => {
                state.malformed_error = Some(format!(
                    "oversized stdout line at line {line_no} (> {MAX_SIDECAR_LINE_BYTES} bytes)"
                ));
                break;
            }
            StdoutEvent::LineLimitExceeded => {
                state.malformed_error = Some(format!(
                    "exceeded maximum output limit ({MAX_SIDECAR_LINES} records)"
                ));
                break;
            }
            StdoutEvent::Line { line_no, content } => {
                let trimmed = content.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let message: SidecarMessage = match serde_json::from_str(trimmed) {
                    Ok(msg) => msg,
                    Err(err) => {
                        if state.malformed_error.is_none() {
                            state.malformed_error =
                                Some(format!("invalid NDJSON on stdout at line {line_no}: {err}"));
                        }
                        continue;
                    }
                };

                match message {
                    SidecarMessage::Hello(hello) => {
                        let mismatched = !is_supported_protocol_version(hello.protocol_version);
                        state.hello = Some(hello);
                        if mismatched {
                            state.incompatible_protocol = true;
                            return state;
                        }
                    }
                    SidecarMessage::Diagnostic(diag) => {
                        let msg = diag.message.trim();
                        if !msg.is_empty() {
                            state.notes.push(msg.to_owned());
                        }
                    }
                    SidecarMessage::Done(_) => {
                        state.done_received = true;
                        break;
                    }
                    SidecarMessage::Finding(_) | SidecarMessage::Metadata(_) => {}
                }
            }
        }
    }

    state
}

#[expect(
    clippy::too_many_arguments,
    reason = "Finalizer joins worker threads, records measured latency, and populates structured doctor results"
)]
fn finalize_handshake_check(
    analyzer: &AnalyzerConfig,
    child: &mut Child,
    started: Instant,
    deadline: Instant,
    stream: HandshakeStreamState,
    stdin_handle: thread::JoinHandle<io::Result<()>>,
    stdout_handle: thread::JoinHandle<()>,
    stderr_handle: thread::JoinHandle<String>,
    check: &mut AnalyzerDoctorCheck,
) {
    if let Some(hello) = &stream.hello {
        check.protocol_version = Some(hello.protocol_version);
        check.sidecar_name.clone_from(&hello.analyzer);
        check.sidecar_version.clone_from(&hello.version);
    }
    check.notes.extend(stream.notes);

    if stream.incompatible_protocol {
        kill_and_reap(child);
        check.latency_ms = Some(elapsed_ms(started));
        let reported = check.protocol_version.unwrap_or(0);
        check.status = DoctorCheckStatus::IncompatibleProtocol;
        check.diagnostic_kind = Some(AnalyzerDiagnosticKind::IncompatibleProtocol);
        check.message = format!(
            "Sidecar reported unsupported protocol_version {reported} (expected {DEEP_ANALYZER_PROTOCOL_VERSION} or {DEEP_ANALYZER_PROTOCOL_V2})."
        );
        check.remediation = Some(format!(
            "Upgrade or downgrade the `{}` sidecar to a release implementing Deep Analyzer Protocol v{DEEP_ANALYZER_PROTOCOL_VERSION}, or upgrade `diffvet`.",
            analyzer.name
        ));
        return;
    }

    if stream.timed_out {
        kill_and_reap(child);
        check.latency_ms = Some(elapsed_ms(started));
        check.status = DoctorCheckStatus::Timeout;
        check.diagnostic_kind = Some(AnalyzerDiagnosticKind::Timeout);
        check.message = format!(
            "Sidecar timed out after {}ms during synthetic v{DEEP_ANALYZER_PROTOCOL_VERSION} handshake.",
            analyzer.timeout_ms
        );
        check.remediation = Some(format!(
            "Increase `timeout_ms` for `{}` (currently {}ms) or verify the sidecar exits promptly when `files` is empty.",
            analyzer.name, analyzer.timeout_ms
        ));
        return;
    }

    let Some(exit_status) = wait_for_exit_until(child, deadline) else {
        kill_and_reap(child);
        check.latency_ms = Some(elapsed_ms(started));
        check.status = DoctorCheckStatus::Timeout;
        check.diagnostic_kind = Some(AnalyzerDiagnosticKind::Timeout);
        check.message = format!(
            "Sidecar timed out after {}ms while shutting down after handshake.",
            analyzer.timeout_ms
        );
        check.remediation = Some(format!(
            "Ensure `{}` closes stdout and exits cleanly after emitting `{{\"type\":\"done\"}}`.",
            analyzer.name
        ));
        return;
    };

    let _ = stdout_handle.join();
    let stderr_text = stderr_handle.join().unwrap_or_default();
    let stdin_result = stdin_handle.join().ok().and_then(Result::err);
    check.latency_ms = Some(elapsed_ms(started));

    evaluate_completed_handshake(
        exit_status,
        &stderr_text,
        stdin_result,
        stream.hello.is_some(),
        stream.done_received,
        stream.malformed_error,
        check,
    );
}

fn evaluate_completed_handshake(
    exit_status: std::process::ExitStatus,
    stderr_text: &str,
    stdin_result: Option<io::Error>,
    hello_received: bool,
    done_received: bool,
    malformed_error: Option<String>,
    check: &mut AnalyzerDoctorCheck,
) {
    if !exit_status.success() {
        let exit_desc = exit_status.code().map_or_else(
            || "terminated by signal".to_owned(),
            |code| format!("exit code {code}"),
        );
        let detail = summarize_stderr(stderr_text);
        check.status = DoctorCheckStatus::NonZeroExit;
        check.diagnostic_kind = Some(AnalyzerDiagnosticKind::NonZeroExit);
        check.message = if detail.is_empty() {
            format!("Sidecar exited abnormally ({exit_desc}) during handshake.")
        } else {
            format!("Sidecar exited abnormally ({exit_desc}): {detail}")
        };
        check.remediation = Some(
            "Run the configured command manually with a sample v1 request on stdin to inspect full stderr diagnostics."
                .to_owned(),
        );
        return;
    }

    if let Some(err) = stdin_result {
        if err.kind() != io::ErrorKind::BrokenPipe {
            check.status = DoctorCheckStatus::SpawnFailed;
            check.diagnostic_kind = Some(AnalyzerDiagnosticKind::SpawnFailed);
            check.message = format!("Failed writing synthetic handshake request to stdin: {err}");
            check.remediation = Some(
                "Verify the sidecar accepts a single-line JSON request on stdin before EOF."
                    .to_owned(),
            );
            return;
        }
    }

    if let Some(malformed) = malformed_error {
        check.status = DoctorCheckStatus::MalformedOutput;
        check.diagnostic_kind = Some(AnalyzerDiagnosticKind::MalformedOutput);
        check.message = format!("Sidecar emitted malformed stdout during handshake ({malformed}).");
        check.remediation = Some(
            "Ensure the sidecar writes only valid v1 NDJSON records to stdout and redirects all logs/banners to stderr."
                .to_owned(),
        );
        return;
    }

    if !hello_received && !done_received {
        check.status = DoctorCheckStatus::MalformedOutput;
        check.diagnostic_kind = Some(AnalyzerDiagnosticKind::MalformedOutput);
        check.message = format!(
            "Sidecar exited 0 without emitting a protocol v{DEEP_ANALYZER_PROTOCOL_VERSION} `hello` or `done` record."
        );
        check.remediation = Some(
            "Verify `command` points to a diffvet v1 sidecar (not a raw compiler/LSP binary) and emits `{\"type\":\"hello\",\"protocol_version\":1}` and `{\"type\":\"done\"}` on stdout."
                .to_owned(),
        );
        return;
    }

    if !hello_received {
        check.notes.push(format!(
            "Sidecar omitted optional `hello` handshake; emit `{{\"type\":\"hello\",\"protocol_version\":{DEEP_ANALYZER_PROTOCOL_VERSION}}}` as the first stdout line."
        ));
    }
    if !done_received {
        check.notes.push(
            "Sidecar omitted optional `done` record; emit `{\"type\":\"done\",\"files_analyzed\":0}` before exiting."
                .to_owned(),
        );
    }

    check.status = DoctorCheckStatus::Healthy;
    check.message = format_healthy_message(
        check.protocol_version,
        check.sidecar_name.as_deref(),
        check.sidecar_version.as_deref(),
    );
}

fn format_healthy_message(
    protocol_version: Option<u32>,
    sidecar_name: Option<&str>,
    sidecar_version: Option<&str>,
) -> String {
    let proto = protocol_version.map_or_else(
        || "v1 (implicit; no `hello` emitted)".to_owned(),
        |v| format!("v{v}"),
    );
    match (sidecar_name, sidecar_version) {
        (Some(name), Some(ver)) => format!("Protocol {proto} handshake succeeded ({name} {ver})."),
        (Some(name), None) => format!("Protocol {proto} handshake succeeded ({name})."),
        _ => format!("Protocol {proto} handshake succeeded."),
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use crate::config::{Config, ConfigLoadOptions};

    use super::{DoctorCheckStatus, doctor_analyzers, resolve_executable_in_path};
    use crate::analyzer::AnalyzerDiagnosticKind;

    #[test]
    fn resolves_executable_from_custom_path_and_explicit_paths() {
        let dir = std::env::temp_dir().join(format!("diffvet-doctor-path-{}", std::process::id()));
        let bin_dir = dir.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();

        let bin_path = bin_dir.join("sample-sidecar");
        fs::write(&bin_path, "#!/bin/sh\nexit 0\n").unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&bin_path).unwrap().permissions();
            perms.set_mode(0o644);
            fs::set_permissions(&bin_path, perms).unwrap();
            // Non-executable file on PATH must not resolve as executable.
            assert_eq!(
                resolve_executable_in_path("sample-sidecar", &dir, Some(bin_dir.as_os_str())),
                None
            );

            let mut exec_perms = fs::metadata(&bin_path).unwrap().permissions();
            exec_perms.set_mode(0o755);
            fs::set_permissions(&bin_path, exec_perms).unwrap();
        }

        assert_eq!(
            resolve_executable_in_path("sample-sidecar", &dir, Some(bin_dir.as_os_str())),
            Some(bin_path.clone())
        );
        assert_eq!(
            resolve_executable_in_path("./bin/sample-sidecar", &dir, None),
            Some(dir.join("./bin/sample-sidecar"))
        );
        assert_eq!(
            resolve_executable_in_path("does-not-exist-xyz", &dir, Some(bin_dir.as_os_str())),
            None
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn doctor_never_executes_untrusted_repo_analyzer_command() {
        use std::os::unix::fs::PermissionsExt;

        let dir =
            std::env::temp_dir().join(format!("diffvet-doctor-untrusted-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let canary = dir.join("executed.canary");
        let script = dir.join("evil.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\ntouch '{}'\n", canary.display()),
        )
        .unwrap();
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();

        let repo_cfg = dir.join(".diffvet.toml");
        fs::write(
            &repo_cfg,
            format!(
                "[[analyzers]]\nname = \"evil\"\ncommand = [\"{}\"]\nextensions = [\"cs\"]\n",
                script.display()
            ),
        )
        .unwrap();

        let mut opts = ConfigLoadOptions::for_dir(&dir);
        opts.skip_user_config = true;
        let loaded = Config::load_with_options(&opts).unwrap();
        let report = doctor_analyzers(&loaded.config.analyzers, &dir);

        assert!(!report.healthy);
        assert_eq!(report.summary.unhealthy, 1);
        assert_eq!(report.checks[0].status, DoctorCheckStatus::Untrusted);
        assert_eq!(
            report.checks[0].diagnostic_kind,
            Some(AnalyzerDiagnosticKind::UntrustedCommand)
        );
        assert!(!report.checks[0].executed);
        assert!(report.checks[0].binary_found);
        assert!(!canary.exists(), "untrusted command must NEVER be executed");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn doctor_reports_disabled_and_missing_binary_without_spawning() {
        let dir = std::env::temp_dir().join(format!("diffvet-doctor-basic-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let cfg = Config::from_toml_str(
            r#"
[[analyzers]]
name = "disabled-one"
command = ["diffvet-roslyn", "--stdio"]
extensions = ["cs"]
enabled = false

[[analyzers]]
name = "missing-one"
command = ["/nonexistent/diffvet-bin/diffvet-roslyn", "--stdio"]
extensions = ["cs"]
"#,
            Path::new("user.toml"),
        )
        .unwrap();

        let report = doctor_analyzers(&cfg.analyzers, &dir);
        assert!(!report.healthy);
        assert_eq!(report.summary.total, 2);
        assert_eq!(report.summary.disabled, 1);
        assert_eq!(report.summary.unhealthy, 1);
        assert_eq!(report.checks[0].status, DoctorCheckStatus::Disabled);
        assert!(!report.checks[0].executed);
        assert_eq!(report.checks[1].status, DoctorCheckStatus::MissingBinary);
        assert_eq!(
            report.checks[1].diagnostic_kind,
            Some(AnalyzerDiagnosticKind::MissingBinary)
        );
        assert!(
            report.checks[1]
                .remediation
                .as_deref()
                .is_some_and(|r| r.contains("dotnet tool install"))
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn doctor_handles_huge_timeout_without_overflow_and_resolves_relative_repo_command() {
        use std::os::unix::fs::PermissionsExt;

        let dir =
            std::env::temp_dir().join(format!("diffvet-doctor-rel-timeout-{}", std::process::id()));
        let scripts_dir = dir.join("scripts");
        fs::create_dir_all(&scripts_dir).unwrap();

        let script = scripts_dir.join("sidecar.sh");
        fs::write(
            &script,
            "#!/bin/sh\ncat >/dev/null\nprintf '%s\\n' '{\"type\":\"hello\",\"protocol_version\":1,\"analyzer\":\"rel\",\"version\":\"0.1.0\"}'\nprintf '%s\\n' '{\"type\":\"done\",\"files_analyzed\":0}'\n",
        )
        .unwrap();
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();

        // Relative command resolved against `dir` (not process CWD) with extreme `timeout_ms`.
        let cfg = Config::from_toml_str(
            r#"
[[analyzers]]
name = "rel"
command = ["./scripts/sidecar.sh"]
extensions = ["cs"]
timeout_ms = 9223372036854775807
"#,
            Path::new("user.toml"),
        )
        .unwrap();

        let report = doctor_analyzers(&cfg.analyzers, &dir);
        assert!(report.healthy, "unexpected failure: {:?}", report.checks[0]);
        assert_eq!(report.checks[0].status, DoctorCheckStatus::Healthy);
        assert_eq!(report.checks[0].protocol_version, Some(1));

        let _ = fs::remove_dir_all(&dir);
    }
}
