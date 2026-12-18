//! Out-of-process Deep Analyzer subprocess execution, timeout enforcement, and graceful fallback.

use std::collections::{BTreeMap, HashSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::glob::GlobSet;
use crate::config::{
    AnalyzerConfig, Config, ExternalRuleConfig, FindingRuleId, RuleId, RuleSeverity,
};
use crate::diff::{DiffLineKind, DiffSet, FileDiff, HunkId};
use crate::prompt::{normalize_display_path, normalize_line_span};
use crate::rules::Finding;

use super::protocol::{
    AnalyzeFileRequest, AnalyzeHunkRequest, AnalyzeRequest, DEEP_ANALYZER_PROTOCOL_V2,
    DEEP_ANALYZER_PROTOCOL_VERSION, SidecarDiagnosticLevel, SidecarFinding, SidecarMessage,
    SidecarMetadata, is_supported_protocol_version,
};
use super::session::{
    IpcConnection, WarmConnectOutcome, connect_or_start_warm_session, resolve_session_endpoint,
    spawn_and_connect_warm_session,
};
use super::{
    AnalyzerDiagnostic, AnalyzerDiagnosticKind, AnalyzerDiagnosticLevel, AnalyzerMetadata,
    AnalyzerRunOutput,
};

/// Maximum number of NDJSON lines accepted from a single sidecar invocation.
pub(super) const MAX_SIDECAR_LINES: usize = 50_000;

/// Maximum bytes read from a single NDJSON stdout line (2 MiB).
pub(super) const MAX_SIDECAR_LINE_BYTES: usize = 2 * 1024 * 1024;

/// Maximum bytes captured from sidecar `stderr` for crash diagnostics (8 KiB).
const MAX_STDERR_BYTES: usize = 8 * 1024;

/// Maximum `MalformedOutput` warnings emitted per sidecar invocation to prevent log flooding.
const MAX_MALFORMED_WARNINGS_PER_ANALYZER: usize = 5;

/// Poll interval used while waiting for a child process to exit after stdout EOF.
const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Fallback upper bound used if `started + timeout` would overflow [`Instant`] on extreme
/// `timeout_ms` values.
const MAX_SAFE_DEADLINE_OFFSET: Duration = Duration::from_secs(24 * 60 * 60);

/// Computes a deadline from `started` and `timeout` without panicking on [`Instant`] overflow.
pub(super) fn compute_deadline(started: Instant, timeout: Duration) -> Instant {
    started
        .checked_add(timeout)
        .or_else(|| started.checked_add(MAX_SAFE_DEADLINE_OFFSET))
        .unwrap_or(started)
}

/// Executes all enabled configured `[[analyzers]]` matching files in `diff`.
///
/// Returns immediately with an empty [`AnalyzerRunOutput`] (without spawning any processes)
/// when `config.analyzers` is empty, `diff` is empty, or no enabled analyzer matches any
/// changed file extension.
#[must_use]
pub fn run_analyzers(diff: &DiffSet, config: &Config) -> AnalyzerRunOutput {
    if config.analyzers.is_empty() || diff.is_empty() {
        return AnalyzerRunOutput::default();
    }

    let mut combined = AnalyzerRunOutput::default();
    for analyzer in &config.analyzers {
        if !analyzer.enabled {
            continue;
        }
        let result = run_single_analyzer(analyzer, diff, config);
        combined.findings.extend(result.findings);
        combined.metadata.extend(result.metadata);
        combined.diagnostics.extend(result.diagnostics);
    }

    sort_metadata(&mut combined.metadata);
    combined
}

/// Executes a single [`AnalyzerConfig`] against matching files in `diff`.
///
/// Any failure (missing binary, spawn failure, timeout, non-zero exit, incompatible protocol,
/// or malformed JSON output) degrades gracefully by emitting [`AnalyzerDiagnostic`] warnings
/// rather than aborting analysis.
#[must_use]
pub fn run_single_analyzer(
    analyzer: &AnalyzerConfig,
    diff: &DiffSet,
    config: &Config,
) -> AnalyzerRunOutput {
    let mut output = AnalyzerRunOutput::default();
    if !analyzer.enabled || diff.is_empty() {
        return output;
    }

    let analyzer_ignores = GlobSet::compile(&analyzer.ignore);
    let matched_files: Vec<&FileDiff> = diff
        .files
        .iter()
        .filter(|file| analyzer.matches_path(&file.path) && !analyzer_ignores.is_match(&file.path))
        .collect();

    if matched_files.is_empty() {
        return output;
    }

    if !analyzer.trusted {
        output.diagnostics.push(warn_diag(
            &analyzer.name,
            AnalyzerDiagnosticKind::UntrustedCommand,
            format!(
                "analyzer `{}` declares a command in repository `.diffvet.toml` which is not trusted; define its command in `~/.config/diffvet/config.toml` or pass `--trust-analyzers` to run it",
                analyzer.name
            ),
        ));
        return output;
    }

    let Some(program) = analyzer.command.first() else {
        output.diagnostics.push(warn_diag(
            &analyzer.name,
            AnalyzerDiagnosticKind::SpawnFailed,
            "analyzer command is empty".to_owned(),
        ));
        return output;
    };

    let repo_root = resolve_repo_root(diff);
    let compiled_rules = CompiledRuleOverrides::compile(analyzer, config);

    if analyzer.session.is_warm() {
        if let Some(mut warm_output) = run_warm_analyzer(
            analyzer,
            program,
            diff,
            &compiled_rules,
            &repo_root,
            &matched_files,
            &analyzer_ignores,
        ) {
            dedup_findings(&mut warm_output.findings);
            return warm_output;
        }
    }

    let Some(request_json) = serialize_analyzer_request(
        analyzer,
        diff,
        &repo_root,
        &matched_files,
        DEEP_ANALYZER_PROTOCOL_VERSION,
        &mut output.diagnostics,
    ) else {
        return output;
    };

    let Some(mut child) =
        spawn_analyzer_process(analyzer, program, &repo_root, &mut output.diagnostics)
    else {
        return output;
    };

    let deadline = compute_deadline(Instant::now(), analyzer.timeout());
    let Some(pipes) = take_child_pipes(&mut child, &analyzer.name, &mut output.diagnostics) else {
        return output;
    };

    let stdin_handle = spawn_stdin_writer(pipes.stdin, request_json);
    let stderr_handle = thread::spawn(move || read_bounded_stderr(pipes.stderr));
    let (tx, rx) = mpsc::channel::<StdoutEvent>();
    let stdout_handle = thread::spawn(move || read_stdout_lines(pipes.stdout, &tx));

    let stream_outcome = collect_stream_messages(
        analyzer,
        diff,
        &compiled_rules,
        &repo_root,
        &analyzer_ignores,
        &rx,
        deadline,
        &mut output,
    );
    // Drop receiver before waiting on child exit so stdout reader stops queueing post-`done` lines.
    drop(rx);

    finalize_analyzer_process(
        analyzer,
        &mut child,
        deadline,
        stream_outcome,
        stdin_handle,
        stdout_handle,
        stderr_handle,
        &mut output,
    );

    dedup_findings(&mut output.findings);
    output
}

fn run_warm_analyzer(
    analyzer: &AnalyzerConfig,
    program: &str,
    diff: &DiffSet,
    compiled_rules: &CompiledRuleOverrides,
    repo_root: &Path,
    matched_files: &[&FileDiff],
    analyzer_ignores: &GlobSet,
) -> Option<AnalyzerRunOutput> {
    let mut output = AnalyzerRunOutput::default();
    let request_json = serialize_analyzer_request(
        analyzer,
        diff,
        repo_root,
        matched_files,
        DEEP_ANALYZER_PROTOCOL_V2,
        &mut output.diagnostics,
    )?;

    let deadline = compute_deadline(Instant::now(), analyzer.timeout());
    let endpoint = resolve_session_endpoint(analyzer, repo_root);

    let (connection, reused) =
        match connect_or_start_warm_session(analyzer, program, repo_root, &endpoint, deadline) {
            WarmConnectOutcome::Connected { connection, reused } => (connection, reused),
            other => {
                return handle_warm_connect_outcome(analyzer, program, other, "starting", output);
            }
        };

    match exchange_warm_ipc_request(
        analyzer,
        diff,
        compiled_rules,
        repo_root,
        analyzer_ignores,
        connection,
        &request_json,
        deadline,
        &mut output,
    ) {
        WarmExchangeResult::Done => Some(output),
        WarmExchangeResult::EmptyDisconnect if reused => {
            // The cached warm daemon likely shut down due to idle TTL right as we connected;
            // restart once and retry before falling back.
            output = AnalyzerRunOutput::default();
            match spawn_and_connect_warm_session(analyzer, program, repo_root, &endpoint, deadline)
            {
                WarmConnectOutcome::Connected { connection, .. } => {
                    match exchange_warm_ipc_request(
                        analyzer,
                        diff,
                        compiled_rules,
                        repo_root,
                        analyzer_ignores,
                        connection,
                        &request_json,
                        deadline,
                        &mut output,
                    ) {
                        WarmExchangeResult::Done => Some(output),
                        WarmExchangeResult::EmptyDisconnect => None,
                    }
                }
                other => {
                    handle_warm_connect_outcome(analyzer, program, other, "restarting", output)
                }
            }
        }
        WarmExchangeResult::EmptyDisconnect => None,
    }
}

fn handle_warm_connect_outcome(
    analyzer: &AnalyzerConfig,
    program: &str,
    outcome: WarmConnectOutcome,
    phase: &str,
    mut output: AnalyzerRunOutput,
) -> Option<AnalyzerRunOutput> {
    match outcome {
        WarmConnectOutcome::Connected { .. } | WarmConnectOutcome::FallbackToV1 => None,
        WarmConnectOutcome::MissingBinary => {
            output.diagnostics.push(warn_diag(
                &analyzer.name,
                AnalyzerDiagnosticKind::MissingBinary,
                format!(
                    "analyzer `{}` binary `{program}` was not found on PATH; continuing without it",
                    analyzer.name
                ),
            ));
            Some(output)
        }
        WarmConnectOutcome::SpawnFailed(message) => {
            output.diagnostics.push(warn_diag(
                &analyzer.name,
                AnalyzerDiagnosticKind::SpawnFailed,
                format!("{message}; continuing without it"),
            ));
            Some(output)
        }
        WarmConnectOutcome::Timeout => {
            output.diagnostics.push(warn_diag(
                &analyzer.name,
                AnalyzerDiagnosticKind::Timeout,
                format!(
                    "analyzer `{}` timed out after {}ms {phase} warm session; continuing with built-in analysis",
                    analyzer.name, analyzer.timeout_ms
                ),
            ));
            Some(output)
        }
    }
}

enum WarmExchangeResult {
    Done,
    EmptyDisconnect,
}

#[expect(
    clippy::too_many_arguments,
    reason = "IPC exchange drives request write, bounded NDJSON stream collection, cancellation, and timeout diagnostics"
)]
fn exchange_warm_ipc_request(
    analyzer: &AnalyzerConfig,
    diff: &DiffSet,
    compiled_rules: &CompiledRuleOverrides,
    repo_root: &Path,
    analyzer_ignores: &GlobSet,
    mut connection: IpcConnection,
    request_json: &str,
    deadline: Instant,
    output: &mut AnalyzerRunOutput,
) -> WarmExchangeResult {
    let write_timeout = deadline.checked_duration_since(Instant::now());
    if write_timeout.is_none() {
        output.diagnostics.push(warn_diag(
            &analyzer.name,
            AnalyzerDiagnosticKind::Timeout,
            format!(
                "analyzer `{}` timed out after {}ms before sending warm request; continuing with built-in analysis",
                analyzer.name, analyzer.timeout_ms
            ),
        ));
        return WarmExchangeResult::Done;
    }

    if connection
        .write_request_line(request_json, write_timeout)
        .is_err()
    {
        return WarmExchangeResult::EmptyDisconnect;
    }

    let read_timeout = deadline.checked_duration_since(Instant::now());
    let (reader, cancel) = match connection.into_reader_and_cancel(read_timeout) {
        Ok(handles) => handles,
        Err(err) => {
            output.diagnostics.push(warn_diag(
                &analyzer.name,
                AnalyzerDiagnosticKind::SpawnFailed,
                format!(
                    "failed preparing warm IPC stream for analyzer `{}`: {err}",
                    analyzer.name
                ),
            ));
            return WarmExchangeResult::Done;
        }
    };

    let (tx, rx) = mpsc::channel::<StdoutEvent>();
    let reader_handle = thread::spawn(move || read_stdout_lines(reader, &tx));

    let stream_outcome = collect_stream_messages(
        analyzer,
        diff,
        compiled_rules,
        repo_root,
        analyzer_ignores,
        &rx,
        deadline,
        output,
    );
    drop(rx);
    cancel.cancel();
    if !stream_outcome.timed_out || super::session::IpcCancelHandle::can_cancel_blocking_read() {
        let _ = reader_handle.join();
    }

    if stream_outcome.timed_out {
        output.findings.clear();
        output.metadata.clear();
        output.diagnostics.push(warn_diag(
            &analyzer.name,
            AnalyzerDiagnosticKind::Timeout,
            format!(
                "analyzer `{}` timed out after {}ms during warm session request; continuing with built-in analysis",
                analyzer.name, analyzer.timeout_ms
            ),
        ));
        return WarmExchangeResult::Done;
    }

    if stream_outcome.incompatible_protocol {
        output.findings.clear();
        output.metadata.clear();
        return WarmExchangeResult::Done;
    }

    if !stream_outcome.received_any_line && output.diagnostics.is_empty() {
        return WarmExchangeResult::EmptyDisconnect;
    }

    WarmExchangeResult::Done
}

struct ChildPipes {
    stdin: std::process::ChildStdin,
    stdout: std::process::ChildStdout,
    stderr: std::process::ChildStderr,
}

fn serialize_analyzer_request(
    analyzer: &AnalyzerConfig,
    diff: &DiffSet,
    repo_root: &Path,
    matched_files: &[&FileDiff],
    protocol_version: u32,
    diagnostics: &mut Vec<AnalyzerDiagnostic>,
) -> Option<String> {
    let request = build_request(analyzer, diff, repo_root, matched_files, protocol_version);
    match serde_json::to_string(&request) {
        Ok(mut json) => {
            json.push('\n');
            Some(json)
        }
        Err(err) => {
            diagnostics.push(warn_diag(
                &analyzer.name,
                AnalyzerDiagnosticKind::SpawnFailed,
                format!("failed to serialize analyzer request: {err}"),
            ));
            None
        }
    }
}

fn spawn_analyzer_process(
    analyzer: &AnalyzerConfig,
    program: &str,
    repo_root: &Path,
    diagnostics: &mut Vec<AnalyzerDiagnostic>,
) -> Option<Child> {
    let mut cmd = Command::new(program);
    cmd.args(&analyzer.command[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if repo_root.is_dir() {
        cmd.current_dir(repo_root);
    }

    match cmd.spawn() {
        Ok(child) => Some(child),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            diagnostics.push(warn_diag(
                &analyzer.name,
                AnalyzerDiagnosticKind::MissingBinary,
                format!(
                    "analyzer `{}` binary `{program}` was not found on PATH; continuing without it",
                    analyzer.name
                ),
            ));
            None
        }
        Err(err) => {
            diagnostics.push(warn_diag(
                &analyzer.name,
                AnalyzerDiagnosticKind::SpawnFailed,
                format!(
                    "failed to spawn analyzer `{}` (`{program}`): {err}; continuing without it",
                    analyzer.name
                ),
            ));
            None
        }
    }
}

fn take_child_pipes(
    child: &mut Child,
    analyzer_name: &str,
    diagnostics: &mut Vec<AnalyzerDiagnostic>,
) -> Option<ChildPipes> {
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        kill_and_reap(child);
        diagnostics.push(warn_diag(
            analyzer_name,
            AnalyzerDiagnosticKind::SpawnFailed,
            format!("failed to open stdio pipes for analyzer `{analyzer_name}`"),
        ));
        return None;
    };
    Some(ChildPipes {
        stdin,
        stdout,
        stderr,
    })
}

pub(super) fn spawn_stdin_writer(
    mut stdin: std::process::ChildStdin,
    request_json: String,
) -> thread::JoinHandle<io::Result<()>> {
    thread::spawn(move || -> io::Result<()> {
        stdin.write_all(request_json.as_bytes())?;
        stdin.flush()
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "Finalizer joins worker threads, checks timeout/exit status, and appends degradation warnings"
)]
fn finalize_analyzer_process(
    analyzer: &AnalyzerConfig,
    child: &mut Child,
    deadline: Instant,
    stream_outcome: StreamOutcome,
    stdin_handle: thread::JoinHandle<io::Result<()>>,
    stdout_handle: thread::JoinHandle<()>,
    stderr_handle: thread::JoinHandle<String>,
    output: &mut AnalyzerRunOutput,
) {
    if stream_outcome.timed_out {
        kill_and_reap(child);
        output.findings.clear();
        output.metadata.clear();
        output.diagnostics.push(warn_diag(
            &analyzer.name,
            AnalyzerDiagnosticKind::Timeout,
            format!(
                "analyzer `{}` timed out after {}ms and was terminated; continuing with built-in analysis",
                analyzer.name, analyzer.timeout_ms
            ),
        ));
        return;
    }

    if stream_outcome.incompatible_protocol {
        kill_and_reap(child);
        output.findings.clear();
        output.metadata.clear();
        return;
    }

    let Some(exit_status) = wait_for_exit_until(child, deadline) else {
        kill_and_reap(child);
        output.findings.clear();
        output.metadata.clear();
        output.diagnostics.push(warn_diag(
            &analyzer.name,
            AnalyzerDiagnosticKind::Timeout,
            format!(
                "analyzer `{}` timed out after {}ms while shutting down and was terminated; continuing with built-in analysis",
                analyzer.name, analyzer.timeout_ms
            ),
        ));
        return;
    };

    let _ = stdout_handle.join();
    let stderr_text = stderr_handle.join().unwrap_or_default();
    let stdin_result = stdin_handle.join().ok().and_then(Result::err);

    if !exit_status.success() {
        let exit_desc = exit_status.code().map_or_else(
            || "terminated by signal".to_owned(),
            |c| format!("exit code {c}"),
        );
        let detail = summarize_stderr(&stderr_text);
        let message = if detail.is_empty() {
            format!(
                "analyzer `{}` exited abnormally ({exit_desc}); continuing with available results",
                analyzer.name
            )
        } else {
            format!(
                "analyzer `{}` exited abnormally ({exit_desc}): {detail}",
                analyzer.name
            )
        };
        output.diagnostics.push(warn_diag(
            &analyzer.name,
            AnalyzerDiagnosticKind::NonZeroExit,
            message,
        ));
    } else if let Some(err) = stdin_result {
        if err.kind() != io::ErrorKind::BrokenPipe {
            output.diagnostics.push(warn_diag(
                &analyzer.name,
                AnalyzerDiagnosticKind::SpawnFailed,
                format!(
                    "failed writing request to analyzer `{}` stdin: {err}",
                    analyzer.name
                ),
            ));
        }
    }
}

pub(super) enum StdoutEvent {
    Line { line_no: usize, content: String },
    LineTooLong { line_no: usize },
    LineLimitExceeded,
    ReadError(String),
    Eof,
}

#[derive(Clone, Copy)]
struct StreamOutcome {
    timed_out: bool,
    incompatible_protocol: bool,
    received_any_line: bool,
}

impl StreamOutcome {
    const fn timed_out(received_any_line: bool) -> Self {
        Self {
            timed_out: true,
            incompatible_protocol: false,
            received_any_line,
        }
    }

    const fn incompatible(received_any_line: bool) -> Self {
        Self {
            timed_out: false,
            incompatible_protocol: true,
            received_any_line,
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Stream collector receives pre-compiled analyzer state and takes ownership of rx so it drops before process finalization"
)]
fn collect_stream_messages(
    analyzer: &AnalyzerConfig,
    diff: &DiffSet,
    compiled_rules: &CompiledRuleOverrides,
    repo_root: &Path,
    analyzer_ignores: &GlobSet,
    rx: &mpsc::Receiver<StdoutEvent>,
    deadline: Instant,
    output: &mut AnalyzerRunOutput,
) -> StreamOutcome {
    let mut malformed_count: usize = 0;
    let mut suppressed_malformed: usize = 0;
    let mut received_any_line = false;

    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return StreamOutcome::timed_out(received_any_line);
        };
        let event = match rx.recv_timeout(remaining) {
            Ok(ev) => ev,
            Err(RecvTimeoutError::Timeout) => return StreamOutcome::timed_out(received_any_line),
            Err(RecvTimeoutError::Disconnected) => break,
        };

        match event {
            StdoutEvent::Eof => break,
            StdoutEvent::ReadError(err) => {
                output.diagnostics.push(warn_diag(
                    &analyzer.name,
                    AnalyzerDiagnosticKind::MalformedOutput,
                    format!(
                        "error reading stdout from analyzer `{}`: {err}",
                        analyzer.name
                    ),
                ));
                break;
            }
            StdoutEvent::LineTooLong { line_no } => {
                received_any_line = true;
                record_malformed_warning(
                    &analyzer.name,
                    &mut malformed_count,
                    &mut suppressed_malformed,
                    &mut output.diagnostics,
                    format!(
                        "analyzer `{}` emitted oversized JSON record at line {line_no} (> {} bytes); skipping",
                        analyzer.name, MAX_SIDECAR_LINE_BYTES
                    ),
                );
            }
            StdoutEvent::LineLimitExceeded => {
                received_any_line = true;
                output.diagnostics.push(warn_diag(
                    &analyzer.name,
                    AnalyzerDiagnosticKind::MalformedOutput,
                    format!(
                        "analyzer `{}` exceeded maximum output limit ({MAX_SIDECAR_LINES} records); truncating remaining output",
                        analyzer.name
                    ),
                ));
                break;
            }
            StdoutEvent::Line { line_no, content } => {
                if !content.trim().is_empty() {
                    received_any_line = true;
                }
                match parse_and_dispatch_line(
                    analyzer,
                    diff,
                    compiled_rules,
                    repo_root,
                    analyzer_ignores,
                    line_no,
                    &content,
                    &mut malformed_count,
                    &mut suppressed_malformed,
                    output,
                ) {
                    MessageFlow::Continue => {}
                    MessageFlow::Done => break,
                    MessageFlow::IncompatibleProtocol => {
                        return StreamOutcome::incompatible(received_any_line);
                    }
                }
            }
        }
    }

    if suppressed_malformed > 0 {
        output.diagnostics.push(warn_diag(
            &analyzer.name,
            AnalyzerDiagnosticKind::MalformedOutput,
            format!(
                "analyzer `{}` emitted {suppressed_malformed} additional malformed record(s) that were skipped",
                analyzer.name
            ),
        ));
    }

    StreamOutcome {
        timed_out: false,
        incompatible_protocol: false,
        received_any_line,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Line parser/dispatcher receives pre-compiled analyzer state for a single NDJSON line"
)]
fn parse_and_dispatch_line(
    analyzer: &AnalyzerConfig,
    diff: &DiffSet,
    compiled_rules: &CompiledRuleOverrides,
    repo_root: &Path,
    analyzer_ignores: &GlobSet,
    line_no: usize,
    content: &str,
    malformed_count: &mut usize,
    suppressed_malformed: &mut usize,
    output: &mut AnalyzerRunOutput,
) -> MessageFlow {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return MessageFlow::Continue;
    }

    let message: SidecarMessage = match serde_json::from_str(trimmed) {
        Ok(msg) => msg,
        Err(err) => {
            record_malformed_warning(
                &analyzer.name,
                malformed_count,
                suppressed_malformed,
                &mut output.diagnostics,
                format!(
                    "analyzer `{}` emitted malformed JSON at line {line_no}: {err}",
                    analyzer.name
                ),
            );
            return MessageFlow::Continue;
        }
    };

    handle_sidecar_message(
        analyzer,
        diff,
        compiled_rules,
        repo_root,
        analyzer_ignores,
        line_no,
        message,
        malformed_count,
        suppressed_malformed,
        output,
    )
}

enum MessageFlow {
    Continue,
    Done,
    IncompatibleProtocol,
}

#[expect(
    clippy::too_many_arguments,
    reason = "Message dispatcher updates findings, metadata, and diagnostics for a single parsed protocol record"
)]
fn handle_sidecar_message(
    analyzer: &AnalyzerConfig,
    diff: &DiffSet,
    compiled_rules: &CompiledRuleOverrides,
    repo_root: &Path,
    analyzer_ignores: &GlobSet,
    line_no: usize,
    message: SidecarMessage,
    malformed_count: &mut usize,
    suppressed_malformed: &mut usize,
    output: &mut AnalyzerRunOutput,
) -> MessageFlow {
    match message {
        SidecarMessage::Hello(hello) => {
            if !is_supported_protocol_version(hello.protocol_version) {
                output.diagnostics.push(warn_diag(
                    &analyzer.name,
                    AnalyzerDiagnosticKind::IncompatibleProtocol,
                    format!(
                        "analyzer `{}` reported unsupported protocol_version {} (expected {DEEP_ANALYZER_PROTOCOL_VERSION} or {DEEP_ANALYZER_PROTOCOL_V2}); ignoring sidecar results",
                        analyzer.name, hello.protocol_version
                    ),
                ));
                return MessageFlow::IncompatibleProtocol;
            }
            MessageFlow::Continue
        }
        SidecarMessage::Finding(raw_finding) => {
            match normalize_sidecar_finding(
                analyzer,
                diff,
                compiled_rules,
                repo_root,
                analyzer_ignores,
                &raw_finding,
            ) {
                Ok(Some(finding)) => output.findings.push(finding),
                Ok(None) => {}
                Err(reason) => {
                    record_malformed_warning(
                        &analyzer.name,
                        malformed_count,
                        suppressed_malformed,
                        &mut output.diagnostics,
                        format!(
                            "analyzer `{}` emitted invalid finding at line {line_no}: {reason}",
                            analyzer.name
                        ),
                    );
                }
            }
            MessageFlow::Continue
        }
        SidecarMessage::Metadata(raw_meta) => {
            match normalize_sidecar_metadata(analyzer, diff, repo_root, analyzer_ignores, raw_meta)
            {
                Ok(Some(meta)) => output.metadata.push(meta),
                Ok(None) => {}
                Err(reason) => {
                    record_malformed_warning(
                        &analyzer.name,
                        malformed_count,
                        suppressed_malformed,
                        &mut output.diagnostics,
                        format!(
                            "analyzer `{}` emitted invalid metadata at line {line_no}: {reason}",
                            analyzer.name
                        ),
                    );
                }
            }
            MessageFlow::Continue
        }
        SidecarMessage::Diagnostic(diag) => {
            let msg = diag.message.trim();
            if !msg.is_empty() {
                let level = match diag.level {
                    SidecarDiagnosticLevel::Info => AnalyzerDiagnosticLevel::Info,
                    SidecarDiagnosticLevel::Warn => AnalyzerDiagnosticLevel::Warn,
                };
                output.diagnostics.push(AnalyzerDiagnostic {
                    analyzer: analyzer.name.clone(),
                    level,
                    kind: AnalyzerDiagnosticKind::SidecarNotice,
                    message: msg.to_owned(),
                });
            }
            MessageFlow::Continue
        }
        SidecarMessage::Done(_) => MessageFlow::Done,
    }
}

fn record_malformed_warning(
    analyzer_name: &str,
    malformed_count: &mut usize,
    suppressed_malformed: &mut usize,
    diagnostics: &mut Vec<AnalyzerDiagnostic>,
    message: String,
) {
    if *malformed_count < MAX_MALFORMED_WARNINGS_PER_ANALYZER {
        *malformed_count += 1;
        diagnostics.push(warn_diag(
            analyzer_name,
            AnalyzerDiagnosticKind::MalformedOutput,
            message,
        ));
    } else {
        *suppressed_malformed += 1;
    }
}

fn normalize_sidecar_finding(
    analyzer: &AnalyzerConfig,
    diff: &DiffSet,
    compiled_rules: &CompiledRuleOverrides,
    repo_root: &Path,
    analyzer_ignores: &GlobSet,
    raw: &SidecarFinding,
) -> Result<Option<Finding>, String> {
    let raw_rule_id = raw.rule_id.trim();
    if raw_rule_id.is_empty() {
        return Err("`rule_id` cannot be empty".to_owned());
    }
    let title = raw.title.trim();
    if title.is_empty() {
        return Err("`title` cannot be empty".to_owned());
    }

    let rel_path = normalize_sidecar_path(&raw.path, repo_root)?;
    if analyzer_ignores.is_match(&rel_path) {
        return Ok(None);
    }

    let rule_id = FindingRuleId::parse(raw_rule_id);
    let Some(effective_severity) =
        compiled_rules.resolve_effective_severity(&rule_id, raw.severity, &rel_path)
    else {
        return Ok(None);
    };

    let raw_end = raw
        .line_end
        .filter(|&end| end > 0)
        .unwrap_or(raw.line_start);
    let (line_start, line_end) = normalize_line_span(raw.line_start, raw_end);

    let hunk_id = resolve_hunk_id(
        diff,
        &rel_path,
        line_start,
        line_end,
        raw.hunk_id.as_deref(),
    );

    Ok(Some(Finding {
        rule_id,
        severity: effective_severity,
        path: rel_path,
        line_start,
        line_end,
        title: title.to_owned(),
        explanation: raw.explanation.trim().to_owned(),
        remediation_hint: raw.remediation_hint.trim().to_owned(),
        hunk_id,
        analyzer: Some(analyzer.name.clone()),
        category: raw.category,
    }))
}

struct CompiledExternalRule {
    severity: Option<RuleSeverity>,
    ignore: Option<GlobSet>,
}

impl CompiledExternalRule {
    fn from_config(cfg: &ExternalRuleConfig) -> Self {
        Self {
            severity: cfg.severity,
            ignore: (!cfg.ignore.is_empty()).then(|| GlobSet::compile(&cfg.ignore)),
        }
    }

    fn apply(&self, path: &Path, severity: &mut RuleSeverity) -> bool {
        if self.ignore.as_ref().is_some_and(|set| set.is_match(path)) {
            return false;
        }
        if let Some(override_sev) = self.severity {
            *severity = override_sev;
        }
        true
    }
}

struct CompiledBuiltinRule {
    severity: RuleSeverity,
    ignore: Option<GlobSet>,
}

/// Precompiled per-rule severity overrides and glob ignore sets for a single analyzer run so
/// streaming findings never recompile glob patterns per record.
struct CompiledRuleOverrides {
    builtins: BTreeMap<RuleId, CompiledBuiltinRule>,
    global_external: BTreeMap<String, CompiledExternalRule>,
    analyzer_rules: BTreeMap<String, CompiledExternalRule>,
}

impl CompiledRuleOverrides {
    fn compile(analyzer: &AnalyzerConfig, config: &Config) -> Self {
        let builtins = config
            .rules
            .entries()
            .iter()
            .map(|(&id, cfg)| {
                (
                    id,
                    CompiledBuiltinRule {
                        severity: cfg.severity,
                        ignore: (!cfg.ignore.is_empty()).then(|| GlobSet::compile(&cfg.ignore)),
                    },
                )
            })
            .collect();

        let global_external = config
            .rules
            .external_entries()
            .iter()
            .map(|(id, cfg)| (id.clone(), CompiledExternalRule::from_config(cfg)))
            .collect();

        let analyzer_rules = analyzer
            .rules
            .iter()
            .map(|(id, cfg)| (id.clone(), CompiledExternalRule::from_config(cfg)))
            .collect();

        Self {
            builtins,
            global_external,
            analyzer_rules,
        }
    }

    fn resolve_effective_severity(
        &self,
        rule_id: &FindingRuleId,
        sidecar_severity: RuleSeverity,
        path: &Path,
    ) -> Option<RuleSeverity> {
        let mut severity = sidecar_severity;

        // 1. Apply global `[rules]` config (built-in or `<analyzer>.*` external rule override).
        // Defer `RuleSeverity::Off` filtering until after analyzer-scoped overrides run so
        // `[[analyzers]].rules` retains highest precedence (matching `effective_analyzer_rules`).
        match rule_id {
            FindingRuleId::Builtin(builtin) => {
                if let Some(rule_cfg) = self.builtins.get(builtin) {
                    if rule_cfg
                        .ignore
                        .as_ref()
                        .is_some_and(|set| set.is_match(path))
                    {
                        return None;
                    }
                    severity = rule_cfg.severity;
                }
            }
            FindingRuleId::External(ext_id) => {
                if let Some(ext_cfg) = self.global_external.get(ext_id) {
                    if !ext_cfg.apply(path, &mut severity) {
                        return None;
                    }
                }
            }
        }

        // 2. Apply analyzer-scoped `[[analyzers]].rules` override (highest precedence).
        if let Some(analyzer_rule_cfg) = self.analyzer_rules.get(rule_id.as_str()) {
            if !analyzer_rule_cfg.apply(path, &mut severity) {
                return None;
            }
        }

        if severity == RuleSeverity::Off {
            return None;
        }

        Some(severity)
    }
}

fn normalize_sidecar_metadata(
    analyzer: &AnalyzerConfig,
    diff: &DiffSet,
    repo_root: &Path,
    analyzer_ignores: &GlobSet,
    raw: SidecarMetadata,
) -> Result<Option<AnalyzerMetadata>, String> {
    let kind = raw.kind.trim();
    if kind.is_empty() {
        return Err("`kind` cannot be empty".to_owned());
    }
    let summary = raw.summary.trim();
    if summary.is_empty() {
        return Err("`summary` cannot be empty".to_owned());
    }

    let rel_path = normalize_sidecar_path(&raw.path, repo_root)?;
    if analyzer_ignores.is_match(&rel_path) {
        return Ok(None);
    }

    let (line_start, line_end) = match (raw.line_start, raw.line_end) {
        (Some(start), Some(end)) if start > 0 || end > 0 => {
            let (s, e) = normalize_line_span(start, if end == 0 { start } else { end });
            (Some(s), Some(e))
        }
        (Some(start), None) if start > 0 => (Some(start), Some(start)),
        _ => (None, None),
    };

    let hunk_id = match (line_start, line_end) {
        (Some(start), Some(end)) => {
            resolve_hunk_id(diff, &rel_path, start, end, raw.hunk_id.as_deref())
        }
        _ => raw
            .hunk_id
            .as_deref()
            .and_then(|id| find_matching_hunk_id_in_file(diff, &rel_path, id)),
    };

    Ok(Some(AnalyzerMetadata {
        analyzer: analyzer.name.clone(),
        kind: kind.to_owned(),
        path: rel_path,
        line_start,
        line_end,
        hunk_id,
        symbol: raw
            .symbol
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        summary: summary.to_owned(),
        caller_count: raw.caller_count,
        callers: raw.callers,
        breaking: raw.breaking,
        attributes: raw.attributes,
    }))
}

fn normalize_sidecar_path(raw: &str, repo_root: &Path) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("`path` cannot be empty".to_owned());
    }

    let candidate = Path::new(trimmed);
    let relative = if candidate.is_absolute() {
        if let Ok(stripped) = candidate.strip_prefix(repo_root) {
            stripped.to_path_buf()
        } else if let (Ok(canon_root), Ok(canon_cand)) =
            (repo_root.canonicalize(), candidate.canonicalize())
        {
            canon_cand
                .strip_prefix(&canon_root)
                .map(Path::to_path_buf)
                .map_err(|_| {
                    format!(
                        "absolute path `{trimmed}` is outside repository root `{}`",
                        repo_root.display()
                    )
                })?
        } else {
            return Err(format!(
                "absolute path `{trimmed}` is outside repository root `{}`",
                repo_root.display()
            ));
        }
    } else {
        PathBuf::from(trimmed.replace('\\', "/"))
    };

    let mut clean = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => clean.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("path `{trimmed}` must stay within repository root"));
            }
        }
    }

    if clean.as_os_str().is_empty() {
        return Err(format!("path `{trimmed}` resolved to empty path"));
    }

    Ok(clean)
}

fn resolve_hunk_id(
    diff: &DiffSet,
    path: &Path,
    line_start: u32,
    line_end: u32,
    hint: Option<&str>,
) -> Option<HunkId> {
    if let Some(id_str) = hint {
        if let Some(found) = find_matching_hunk_id_in_file(diff, path, id_str) {
            return Some(found);
        }
    }

    let file = diff.find_file(path)?;

    // Prefer a hunk whose added lines overlap `[line_start, line_end]`.
    for hunk in &file.hunks {
        let overlaps_added = hunk.lines.iter().any(|line| {
            line.kind == DiffLineKind::Added
                && line
                    .new_line_no
                    .is_some_and(|ln| ln >= line_start && ln <= line_end)
        });
        if overlaps_added {
            return Some(hunk.id.clone());
        }
    }

    // Fall back to any hunk whose new-file span covers `[line_start, line_end]`.
    for hunk in &file.hunks {
        if hunk.new_count == 0 {
            continue;
        }
        let hunk_end = hunk
            .new_start
            .saturating_add(hunk.new_count)
            .saturating_sub(1);
        if line_start <= hunk_end && line_end >= hunk.new_start {
            return Some(hunk.id.clone());
        }
    }

    // For deleted files or deletions-only hunks, fall back to old-file span overlap.
    for hunk in &file.hunks {
        if hunk.old_count == 0 {
            continue;
        }
        let hunk_end = hunk
            .old_start
            .saturating_add(hunk.old_count)
            .saturating_sub(1);
        if line_start <= hunk_end && line_end >= hunk.old_start {
            return Some(hunk.id.clone());
        }
    }

    None
}

fn find_matching_hunk_id_in_file(diff: &DiffSet, path: &Path, id_str: &str) -> Option<HunkId> {
    let file = diff.find_file(path)?;
    file.hunks
        .iter()
        .find(|h| h.id.as_str() == id_str)
        .map(|h| h.id.clone())
}

fn resolve_repo_root(diff: &DiffSet) -> PathBuf {
    if let Some(root) = &diff.repo_root {
        return root.clone();
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn build_request(
    analyzer: &AnalyzerConfig,
    diff: &DiffSet,
    repo_root: &Path,
    files: &[&FileDiff],
    protocol_version: u32,
) -> AnalyzeRequest {
    let file_requests = files
        .iter()
        .map(|file| {
            let hunks = file
                .hunks
                .iter()
                .map(|hunk| {
                    let added_lines: Vec<u32> = hunk
                        .lines
                        .iter()
                        .filter(|line| line.kind == DiffLineKind::Added)
                        .filter_map(|line| line.new_line_no)
                        .collect();
                    let removed_lines: Vec<u32> = hunk
                        .lines
                        .iter()
                        .filter(|line| line.kind == DiffLineKind::Removed)
                        .filter_map(|line| line.old_line_no)
                        .collect();
                    AnalyzeHunkRequest {
                        hunk_id: hunk.id.as_str().to_owned(),
                        old_start: hunk.old_start,
                        old_count: hunk.old_count,
                        new_start: hunk.new_start,
                        new_count: hunk.new_count,
                        added_lines,
                        removed_lines,
                    }
                })
                .collect();

            AnalyzeFileRequest {
                path: normalize_display_path(&file.path),
                old_path: file.old_path.as_deref().map(normalize_display_path),
                status: file.status,
                hunks,
                before_content: file.before_content_utf8().map(str::to_owned),
                after_content: file.after_content_utf8().map(str::to_owned),
            }
        })
        .collect();

    AnalyzeRequest {
        protocol_version,
        analyzer: analyzer.name.clone(),
        repo_root: repo_root.to_string_lossy().into_owned(),
        source_label: diff.source_label.clone(),
        options: analyzer.options.clone(),
        files: file_requests,
    }
}

pub(super) fn read_stdout_lines<R: Read>(stdout: R, tx: &mpsc::Sender<StdoutEvent>) {
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    let mut line_no: usize = 0;

    loop {
        buf.clear();
        let read_res = read_bounded_line(&mut reader, &mut buf, MAX_SIDECAR_LINE_BYTES);
        match read_res {
            Ok(BoundedLine::Eof) => {
                let _ = tx.send(StdoutEvent::Eof);
                break;
            }
            Ok(BoundedLine::Line) => {
                line_no += 1;
                if line_no > MAX_SIDECAR_LINES {
                    let _ = tx.send(StdoutEvent::LineLimitExceeded);
                    break;
                }
                let content = String::from_utf8_lossy(&buf).into_owned();
                if tx.send(StdoutEvent::Line { line_no, content }).is_err() {
                    break;
                }
            }
            Ok(BoundedLine::TooLong) => {
                line_no += 1;
                if tx.send(StdoutEvent::LineTooLong { line_no }).is_err() {
                    break;
                }
            }
            Err(err) => {
                let _ = tx.send(StdoutEvent::ReadError(err.to_string()));
                break;
            }
        }
    }
}

enum BoundedLine {
    Eof,
    Line,
    TooLong,
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<BoundedLine> {
    let mut exceeded = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if out.is_empty() && !exceeded {
                return Ok(BoundedLine::Eof);
            }
            return Ok(if exceeded {
                BoundedLine::TooLong
            } else {
                BoundedLine::Line
            });
        }

        let newline_pos = available.iter().position(|&b| b == b'\n');
        let consume_len = newline_pos.map_or(available.len(), |pos| pos + 1);

        if !exceeded {
            if out.len().saturating_add(consume_len) > max_bytes {
                exceeded = true;
                out.clear();
            } else {
                out.extend_from_slice(&available[..consume_len]);
            }
        }

        reader.consume(consume_len);
        if newline_pos.is_some() {
            return Ok(if exceeded {
                BoundedLine::TooLong
            } else {
                BoundedLine::Line
            });
        }
    }
}

pub(super) fn read_bounded_stderr<R: Read>(mut stderr: R) -> String {
    let mut collected = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stderr.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let remaining = MAX_STDERR_BYTES.saturating_sub(collected.len());
                if remaining > 0 {
                    collected.extend_from_slice(&chunk[..n.min(remaining)]);
                }
            }
        }
    }
    String::from_utf8_lossy(&collected).into_owned()
}

pub(super) fn summarize_stderr(stderr: &str) -> String {
    let compact: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(3)
        .collect();
    let joined = compact.join(" | ");
    if joined.len() > 240 {
        let mut truncated = String::new();
        for ch in joined.chars().take(237) {
            truncated.push(ch);
        }
        truncated.push_str("...");
        truncated
    } else {
        joined
    }
}

pub(super) fn wait_for_exit_until(child: &mut Child, deadline: Instant) -> Option<ExitStatus> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {
                let remaining = deadline.checked_duration_since(Instant::now())?;
                thread::sleep(remaining.min(EXIT_POLL_INTERVAL));
            }
            Err(_) => return None,
        }
    }
}

pub(super) fn kill_and_reap(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn warn_diag(analyzer: &str, kind: AnalyzerDiagnosticKind, message: String) -> AnalyzerDiagnostic {
    AnalyzerDiagnostic {
        analyzer: analyzer.to_owned(),
        level: AnalyzerDiagnosticLevel::Warn,
        kind,
        message,
    }
}

fn dedup_findings(findings: &mut Vec<Finding>) {
    let mut seen = HashSet::new();
    findings.retain(|f| {
        seen.insert((
            f.rule_id.clone(),
            f.path.clone(),
            f.line_start,
            f.line_end,
            f.title.clone(),
        ))
    });
}

fn sort_metadata(metadata: &mut [AnalyzerMetadata]) {
    metadata.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then_with(|| a.line_start.cmp(&b.line_start))
            .then_with(|| a.line_end.cmp(&b.line_end))
            .then_with(|| b.breaking.cmp(&a.breaking))
            .then_with(|| a.analyzer.cmp(&b.analyzer))
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.symbol.cmp(&b.symbol))
            .then_with(|| a.summary.cmp(&b.summary))
    });
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use crate::config::{Config, FindingRuleId, RuleSeverity};

    use super::{CompiledRuleOverrides, compute_deadline};

    #[test]
    fn compute_deadline_never_panics_on_extreme_timeout() {
        let now = Instant::now();
        let deadline = compute_deadline(now, Duration::from_millis(u64::MAX));
        assert!(deadline >= now);
    }

    #[test]
    fn analyzer_scoped_rule_override_can_reenable_globally_disabled_rule() {
        let cfg = Config::from_toml_str(
            r#"
[[analyzers]]
name = "roslyn"
command = ["diffvet-roslyn", "--stdio"]
extensions = ["cs"]

[analyzers.rules]
"roslyn.CS0168" = "warn"

[rules]
"roslyn.CS0168" = "off"
"#,
            Path::new("config.toml"),
        )
        .unwrap();

        let compiled = CompiledRuleOverrides::compile(&cfg.analyzers[0], &cfg);
        let effective = compiled.resolve_effective_severity(
            &FindingRuleId::parse("roslyn.CS0168"),
            RuleSeverity::Info,
            Path::new("src/App.cs"),
        );
        assert_eq!(effective, Some(RuleSeverity::Warn));
    }
}
