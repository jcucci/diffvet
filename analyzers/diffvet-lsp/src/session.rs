//! Protocol `v1` one-shot stdio and Protocol `v2` warm persistent IPC session runners for
//! `diffvet-lsp`.

use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::analysis::{BridgeOptions, analyze_with_client, resolve_server_command};
use crate::lsp::LspClient;
use crate::protocol::{AnalyzeRequest, PROTOCOL_V1, PROTOCOL_V2, SidecarMessage};

/// Default warm-session idle auto-shutdown TTL in seconds (5 minutes).
pub const DEFAULT_IDLE_TTL_SECS: u64 = 300;

/// Poll interval used by the warm IPC accept loop to observe idle TTL expiration promptly.
#[cfg(unix)]
const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Runs a single Protocol `v1` one-shot analysis reading one JSON line from `reader` and
/// streaming NDJSON [`SidecarMessage`] lines to `writer`.
///
/// # Errors
/// Returns an `io::Error` if reading from `reader` or writing to `writer` fails.
pub fn run_oneshot_stdio<R: BufRead, W: Write>(
    mut reader: R,
    mut writer: W,
    cli_server: Option<&[String]>,
) -> io::Result<()> {
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 || line.trim().is_empty() {
        return Ok(());
    }

    let request: AnalyzeRequest = match serde_json::from_str(line.trim()) {
        Ok(req) => req,
        Err(err) => {
            write_message(
                &mut writer,
                &SidecarMessage::hello(PROTOCOL_V1, None, Some("stdio")),
            )?;
            write_message(
                &mut writer,
                &SidecarMessage::diagnostic("warn", format!("Invalid analyze request JSON: {err}")),
            )?;
            write_message(&mut writer, &SidecarMessage::done(0, 0, None))?;
            return Ok(());
        }
    };

    let mut manager = LspSessionManager::new();
    handle_analyze_request(
        &mut manager,
        &request,
        cli_server,
        PROTOCOL_V1,
        None,
        Some("stdio"),
        None,
        &mut writer,
    )?;
    manager.shutdown_all();
    Ok(())
}

/// Runs the Protocol `v2` warm persistent IPC daemon bound to `endpoint`, keeping the underlying
/// LSP server alive across consecutive `diffvet` invocations until `idle_ttl` elapses with no
/// incoming requests or a `{"type":"shutdown"}` control message is received.
///
/// # Errors
/// Returns an `io::Error` if binding or serving the local IPC endpoint fails.
#[cfg(unix)]
pub fn run_warm_unix_server(
    endpoint: &Path,
    idle_ttl: Duration,
    cli_server: Option<&[String]>,
) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::UnixListener;

    if let Some(parent) = endpoint.parent() {
        if std::fs::symlink_metadata(parent).is_err() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
        }
        let parent_meta = std::fs::symlink_metadata(parent)?;
        if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to bind warm IPC socket inside non-directory or symlink `{}`",
                    parent.display()
                ),
            ));
        }
        if parent_meta.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to bind warm IPC socket inside overly permissive directory `{}` (mode {:o}, expected 0700)",
                    parent.display(),
                    parent_meta.mode() & 0o777
                ),
            ));
        }
        // POSIX `chmod(2)` fails with `EPERM` unless the current user owns the directory.
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
    }
    if let Ok(meta) = std::fs::symlink_metadata(endpoint) {
        if meta.file_type().is_socket() {
            let _ = std::fs::remove_file(endpoint);
        } else {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "refusing to overwrite non-socket path `{}`",
                    endpoint.display()
                ),
            ));
        }
    }

    let listener = UnixListener::bind(endpoint)?;
    let _ = std::fs::set_permissions(endpoint, std::fs::Permissions::from_mode(0o600));
    listener.set_nonblocking(true)?;

    let session_id = format!("diffvet-lsp-{}", std::process::id());
    let mut manager = LspSessionManager::new();
    let mut last_activity = Instant::now();

    let result = loop {
        match listener.accept() {
            Ok((mut stream, _addr)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

                let should_shutdown = handle_ipc_connection(
                    &mut manager,
                    &mut stream,
                    cli_server,
                    &session_id,
                    "unix",
                );
                if should_shutdown {
                    break Ok(());
                }
                last_activity = Instant::now();
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                if last_activity.elapsed() >= idle_ttl {
                    break Ok(());
                }
                std::thread::sleep(ACCEPT_POLL_INTERVAL);
            }
            Err(err) => break Err(err),
        }
    };

    manager.shutdown_all();
    let _ = std::fs::remove_file(endpoint);
    result
}

/// Non-Unix warm IPC placeholder: returns a clear `Unsupported` error so `diffvet-core`
/// automatically falls back cleanly to Protocol `v1` one-shot stdio.
#[cfg(not(unix))]
pub fn run_warm_unix_server(
    _endpoint: &Path,
    _idle_ttl: Duration,
    _cli_server: Option<&[String]>,
) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "warm IPC listener is currently implemented for Unix domain sockets; falling back to v1 stdio",
    ))
}

#[cfg(unix)]
fn handle_ipc_connection(
    manager: &mut LspSessionManager,
    stream: &mut std::os::unix::net::UnixStream,
    cli_server: Option<&[String]>,
    session_id: &str,
    transport: &str,
) -> bool {
    let Ok(read_clone) = stream.try_clone() else {
        return false;
    };
    let mut reader = BufReader::new(read_clone);
    let mut raw_line = String::new();
    match reader.read_line(&mut raw_line) {
        Ok(0) | Err(_) => return false,
        Ok(_) => {}
    }

    let trimmed = raw_line.trim();
    if trimmed.is_empty() {
        return false;
    }

    // Check for Protocol `v2` shutdown control message (`{"type":"shutdown",...}`).
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if val.get("type").and_then(Value::as_str) == Some("shutdown") {
            let _ = write_message(stream, &SidecarMessage::done(0, 0, Some(true)));
            return true;
        }
    }

    let request: AnalyzeRequest = match serde_json::from_str(trimmed) {
        Ok(req) => req,
        Err(err) => {
            let _ = write_message(
                stream,
                &SidecarMessage::hello(PROTOCOL_V2, Some(session_id.to_owned()), Some(transport)),
            );
            let _ = write_message(
                stream,
                &SidecarMessage::diagnostic("warn", format!("Invalid analyze request JSON: {err}")),
            );
            let _ = write_message(stream, &SidecarMessage::done(0, 0, Some(true)));
            return false;
        }
    };

    let _ = handle_analyze_request(
        manager,
        &request,
        cli_server,
        PROTOCOL_V2,
        Some(session_id.to_owned()),
        Some(transport),
        Some(true),
        stream,
    );
    false
}

/// Manages a reusable warm [`LspClient`] keyed by `(repo_root, server_command)`.
pub struct LspSessionManager {
    active_key: Option<(PathBuf, Vec<String>)>,
    client: Option<LspClient>,
}

impl Default for LspSessionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl LspSessionManager {
    /// Creates an empty session manager with no spawned LSP server yet.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            active_key: None,
            client: None,
        }
    }

    /// Returns a live [`LspClient`] matching `(repo_root, server_command)`, spawning (or
    /// restarting) the target language server only when needed.
    ///
    /// Returns `(client, restarted_after_crash)`.
    ///
    /// # Errors
    /// Returns [`crate::lsp::LspError`] if spawning or initializing the target LSP server fails.
    pub fn get_or_start(
        &mut self,
        repo_root: &Path,
        server_command: &[String],
        init_timeout: Duration,
    ) -> Result<(&mut LspClient, bool), crate::lsp::LspError> {
        let canonical_root = repo_root
            .canonicalize()
            .unwrap_or_else(|_| repo_root.to_path_buf());
        let desired_key = (canonical_root.clone(), server_command.to_vec());

        let mut restarted_after_crash = false;
        let reuse = if self.active_key.as_ref() == Some(&desired_key) {
            if let Some(client) = self.client.as_mut() {
                if client.is_alive() {
                    true
                } else {
                    restarted_after_crash = true;
                    false
                }
            } else {
                false
            }
        } else {
            false
        };

        if !reuse {
            self.shutdown_all();
            let client = LspClient::start(server_command, &canonical_root, init_timeout)?;
            self.active_key = Some(desired_key);
            self.client = Some(client);
        }

        // `self.client` was just verified live or freshly inserted above.
        match self.client.as_mut() {
            Some(client) => Ok((client, restarted_after_crash)),
            None => Err(crate::lsp::LspError::Closed(
                "internal error: LSP session missing after start".to_owned(),
            )),
        }
    }

    /// Gracefully shuts down any active LSP server managed by this session.
    pub fn shutdown_all(&mut self) {
        self.active_key = None;
        if let Some(client) = self.client.take() {
            client.shutdown();
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Request handler carries protocol version, optional warm-session identity, CLI fallback server, and output sink"
)]
fn handle_analyze_request<W: Write>(
    manager: &mut LspSessionManager,
    request: &AnalyzeRequest,
    cli_server: Option<&[String]>,
    protocol_version: u32,
    session_id: Option<String>,
    transport: Option<&str>,
    warm_session: Option<bool>,
    writer: &mut W,
) -> io::Result<()> {
    write_message(
        writer,
        &SidecarMessage::hello(protocol_version, session_id, transport),
    )?;

    // Fast empty-file doctor probe: never spawn the underlying language server.
    if request.files.is_empty() {
        write_message(writer, &SidecarMessage::done(0, 0, warm_session))?;
        return Ok(());
    }

    let options = BridgeOptions::from_request(request);
    let Some(server_cmd) = resolve_server_command(cli_server, &options) else {
        write_message(
            writer,
            &SidecarMessage::diagnostic(
                "warn",
                "No target LSP server configured; pass `--server <cmd>` or set `options.server_command` in `.diffvet.toml`.",
            ),
        )?;
        write_message(writer, &SidecarMessage::done(0, 0, warm_session))?;
        return Ok(());
    };

    let repo_root = Path::new(&request.repo_root);
    let (client, restarted) =
        match manager.get_or_start(repo_root, &server_cmd, options.init_timeout) {
            Ok(res) => res,
            Err(err) => {
                write_message(
                    writer,
                    &SidecarMessage::diagnostic(
                        "warn",
                        format!("Failed to start LSP server: {err}"),
                    ),
                )?;
                write_message(writer, &SidecarMessage::done(0, 0, warm_session))?;
                return Ok(());
            }
        };

    if restarted {
        write_message(
            writer,
            &SidecarMessage::diagnostic(
                "info",
                "Restarted warm language server after previous process exit.",
            ),
        )?;
    }

    let batch = analyze_with_client(client, request, &options);
    for msg in &batch.messages {
        write_message(writer, msg)?;
    }
    write_message(
        writer,
        &SidecarMessage::done(batch.files_analyzed, batch.duration_ms, warm_session),
    )?;
    Ok(())
}

fn write_message<W: Write>(writer: &mut W, message: &SidecarMessage) -> io::Result<()> {
    let serialized = serde_json::to_string(message)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    writer.write_all(serialized.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()
}
