//! Protocol `v2` local IPC transport and warm-session lifecycle management.
//!
//! When an `[[analyzers]]` entry enables `session = "warm"`, `diffvet-core` computes a
//! deterministic local IPC endpoint (Unix domain socket on Unix; Windows named pipe on Windows)
//! scoped to `(repo_root, analyzer.name, analyzer.command)`. Consecutive `diffvet check` and
//! `diffvet review --since-last` invocations reuse the warm sidecar daemon until `idle_ttl_secs`
//! expires or [`shutdown_warm_session`] is called. If a configured sidecar only supports Protocol
//! `v1` one-shot stdio, the runner falls back cleanly without failing the review.

use std::fmt;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::config::AnalyzerConfig;

use super::protocol::{
    DEEP_ANALYZER_PROTOCOL_V2, ENV_PROTOCOL_VERSION, ENV_SESSION_ENDPOINT,
    ENV_SESSION_IDLE_TTL_SECS, ENV_SESSION_TRANSPORT, SessionControlRequest,
};
use super::runner::kill_and_reap;

/// Maximum Unix domain socket path byte length targeted across Linux (`108`) and macOS (`104`).
#[cfg(unix)]
const MAX_UNIX_SOCKET_PATH_BYTES: usize = 96;

/// Upper bound on how long we poll for a newly spawned warm daemon to bind its local IPC endpoint.
const MAX_WARM_STARTUP_WAIT: Duration = Duration::from_secs(5);

/// Initial poll interval while waiting for a newly spawned warm daemon to accept connections.
const INITIAL_CONNECT_POLL: Duration = Duration::from_millis(10);

/// Maximum poll interval while waiting for a newly spawned warm daemon to accept connections.
const MAX_CONNECT_POLL: Duration = Duration::from_millis(50);

/// Local IPC transport mechanism used by Protocol `v2` warm analyzer sessions.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionTransport {
    /// Unix domain stream socket (`AF_UNIX`).
    Unix,
    /// Windows local named pipe (`\\.\pipe\...`).
    NamedPipe,
}

impl SessionTransport {
    /// Canonical `snake_case` transport label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unix => "unix",
            Self::NamedPipe => "named_pipe",
        }
    }
}

impl fmt::Display for SessionTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Resolved local IPC endpoint for a Protocol `v2` warm analyzer session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionEndpoint {
    /// Underlying OS-native local IPC transport.
    pub transport: SessionTransport,
    /// Socket filesystem path (Unix) or named pipe path (`\\.\pipe\...` on Windows).
    pub address: String,
}

/// Outcome of attempting to connect to or launch a Protocol `v2` warm analyzer session.
pub(super) enum WarmConnectOutcome {
    /// Connected to a live warm session over local IPC.
    Connected {
        /// Active IPC stream ready for one request/response exchange.
        connection: IpcConnection,
        /// `true` when an already-running daemon handled the connection; `false` when freshly spawned.
        reused: bool,
    },
    /// Sidecar exited before binding the local IPC endpoint (e.g. a `v1`-only binary); fall back
    /// cleanly to Protocol `v1` one-shot stdio.
    FallbackToV1,
    /// Configured sidecar binary was not found on `PATH` or at the configured path.
    MissingBinary,
    /// Spawning the sidecar daemon failed with an OS error.
    SpawnFailed(String),
    /// Sidecar did not bind its IPC endpoint before the analyzer deadline expired.
    Timeout,
}

/// Active local IPC client stream supporting independent read/write halves and prompt cancellation.
pub(super) struct IpcConnection {
    #[cfg(unix)]
    stream: std::os::unix::net::UnixStream,
    #[cfg(windows)]
    stream: std::fs::File,
}

/// Read half cloned from an [`IpcConnection`] for streaming NDJSON responses on a worker thread.
pub(super) struct IpcReader {
    #[cfg(unix)]
    stream: std::os::unix::net::UnixStream,
    #[cfg(windows)]
    stream: std::fs::File,
}

/// Cancellation handle used to unblock [`IpcReader`] immediately on timeout or protocol mismatch.
pub(super) struct IpcCancelHandle {
    #[cfg(unix)]
    stream: std::os::unix::net::UnixStream,
    #[cfg(windows)]
    _marker: (),
}

impl Read for IpcReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buf)
    }
}

impl IpcCancelHandle {
    pub(super) fn cancel(&self) {
        #[cfg(unix)]
        {
            let _ = self.stream.shutdown(std::net::Shutdown::Both);
        }
    }

    /// Returns `true` when [`Self::cancel`] reliably unblocks a concurrent [`IpcReader::read`].
    ///
    /// On Windows named pipes, `File` handles do not expose a safe non-blocking shutdown hook,
    /// so callers avoid blocking on `reader_handle.join()` after a timeout.
    pub(super) const fn can_cancel_blocking_read() -> bool {
        cfg!(unix)
    }
}

impl IpcConnection {
    /// Writes a single newline-terminated JSON line and flushes it to the warm session daemon.
    pub(super) fn write_request_line(
        &mut self,
        request_json: &str,
        timeout: Option<Duration>,
    ) -> io::Result<()> {
        #[cfg(unix)]
        {
            let _ = self.stream.set_write_timeout(timeout);
        }
        #[cfg(not(unix))]
        let _ = timeout;

        self.stream.write_all(request_json.as_bytes())?;
        self.stream.flush()
    }

    /// Clones a read handle and cancellation handle for streaming NDJSON lines under a deadline.
    pub(super) fn into_reader_and_cancel(
        self,
        read_timeout: Option<Duration>,
    ) -> io::Result<(IpcReader, IpcCancelHandle)> {
        #[cfg(unix)]
        {
            let _ = self.stream.set_read_timeout(read_timeout);
            let cancel = self.stream.try_clone()?;
            Ok((
                IpcReader {
                    stream: self.stream,
                },
                IpcCancelHandle { stream: cancel },
            ))
        }
        #[cfg(windows)]
        {
            let _ = read_timeout;
            Ok((
                IpcReader {
                    stream: self.stream,
                },
                IpcCancelHandle { _marker: () },
            ))
        }
    }
}

/// Resolves the deterministic local IPC endpoint for `(analyzer, repo_root)`.
///
/// The endpoint is keyed by canonicalized `repo_root`, `analyzer.name`, and `analyzer.command`
/// so distinct repositories, analyzer configurations, or binaries never collide, while
/// consecutive invocations against the same workspace connect to the same warm session.
#[must_use]
pub fn resolve_session_endpoint(analyzer: &AnalyzerConfig, repo_root: &Path) -> SessionEndpoint {
    let key = compute_session_key(analyzer, repo_root);

    #[cfg(unix)]
    {
        let address = resolve_unix_socket_path(&key);
        SessionEndpoint {
            transport: SessionTransport::Unix,
            address,
        }
    }

    #[cfg(windows)]
    {
        SessionEndpoint {
            transport: SessionTransport::NamedPipe,
            address: format!(r"\\.\pipe\diffvet-{key}"),
        }
    }
}

/// Attempts to connect to an already-running warm session at `endpoint` without spawning anything.
pub(super) fn connect_existing_session(endpoint: &SessionEndpoint) -> io::Result<IpcConnection> {
    #[cfg(unix)]
    {
        let path = Path::new(&endpoint.address);
        if let Some(parent) = path.parent() {
            verify_private_socket_parent(parent)?;
        }
        let meta = std::fs::symlink_metadata(path)?;
        if !std::os::unix::fs::FileTypeExt::is_socket(&meta.file_type()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "warm session endpoint is not a Unix domain socket",
            ));
        }
        let stream = std::os::unix::net::UnixStream::connect(path)?;
        Ok(IpcConnection { stream })
    }

    #[cfg(windows)]
    {
        let stream = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&endpoint.address)?;
        Ok(IpcConnection { stream })
    }
}

/// Connects to an existing warm session or launches a detached Protocol `v2` sidecar daemon and
/// waits until it accepts connections on its local IPC endpoint.
pub(super) fn connect_or_start_warm_session(
    analyzer: &AnalyzerConfig,
    program: &str,
    repo_root: &Path,
    endpoint: &SessionEndpoint,
    deadline: Instant,
) -> WarmConnectOutcome {
    match connect_existing_session(endpoint) {
        Ok(connection) => {
            return WarmConnectOutcome::Connected {
                connection,
                reused: true,
            };
        }
        Err(err) => {
            cleanup_stale_endpoint_if_needed(endpoint, &err);
        }
    }

    spawn_and_connect_warm_session(analyzer, program, repo_root, endpoint, deadline)
}

/// Spawns a fresh detached warm-session daemon and connects to its local IPC endpoint once ready.
pub(super) fn spawn_and_connect_warm_session(
    analyzer: &AnalyzerConfig,
    program: &str,
    repo_root: &Path,
    endpoint: &SessionEndpoint,
    deadline: Instant,
) -> WarmConnectOutcome {
    if let Err(err) = prepare_endpoint_parent(endpoint) {
        return WarmConnectOutcome::SpawnFailed(format!(
            "failed to prepare local IPC directory for `{}`: {err}",
            analyzer.name
        ));
    }

    // Remove any dead socket file left behind by an exited warm daemon before spawning a fresh one
    // (including restart retries after `EmptyDisconnect`) so sidecars that do not unlink before
    // `bind` start cleanly.
    cleanup_stale_socket_before_spawn(endpoint);

    let mut child = match spawn_warm_daemon(analyzer, program, repo_root, endpoint) {
        Ok(child) => child,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return WarmConnectOutcome::MissingBinary;
        }
        Err(err) => {
            return WarmConnectOutcome::SpawnFailed(format!(
                "failed to spawn warm analyzer `{}` (`{program}`): {err}",
                analyzer.name
            ));
        }
    };

    wait_for_warm_endpoint(&mut child, endpoint, deadline)
}

/// Sends a graceful Protocol `v2` [`SessionControlRequest::Shutdown`] to an active warm session
/// for `(analyzer, repo_root)`, if one is running.
///
/// Returns `true` when an active session accepted the shutdown request, or `false` when no
/// running session was reachable.
#[must_use]
pub fn shutdown_warm_session(analyzer: &AnalyzerConfig, repo_root: &Path) -> bool {
    let endpoint = resolve_session_endpoint(analyzer, repo_root);
    shutdown_endpoint(&endpoint)
}

/// Sends a graceful Protocol `v2` shutdown request to a specific [`SessionEndpoint`].
///
/// Returns `true` when a running listener accepted the shutdown command.
#[must_use]
pub fn shutdown_endpoint(endpoint: &SessionEndpoint) -> bool {
    let Ok(mut conn) = connect_existing_session(endpoint) else {
        return false;
    };

    let control = SessionControlRequest::Shutdown {
        protocol_version: DEEP_ANALYZER_PROTOCOL_V2,
    };
    let Ok(mut payload) = serde_json::to_string(&control) else {
        return false;
    };
    payload.push('\n');

    if conn
        .write_request_line(&payload, Some(Duration::from_secs(2)))
        .is_err()
    {
        return false;
    }

    if let Ok((mut reader, _cancel)) = conn.into_reader_and_cancel(Some(Duration::from_secs(2))) {
        let mut sink = [0u8; 256];
        let _ = reader.read(&mut sink);
    }

    true
}

fn spawn_warm_daemon(
    analyzer: &AnalyzerConfig,
    program: &str,
    repo_root: &Path,
    endpoint: &SessionEndpoint,
) -> io::Result<Child> {
    let mut cmd = Command::new(program);
    cmd.args(&analyzer.command[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env(ENV_PROTOCOL_VERSION, DEEP_ANALYZER_PROTOCOL_V2.to_string())
        .env(ENV_SESSION_TRANSPORT, endpoint.transport.as_str())
        .env(ENV_SESSION_ENDPOINT, &endpoint.address)
        .env(
            ENV_SESSION_IDLE_TTL_SECS,
            analyzer.idle_ttl_secs.to_string(),
        );

    if repo_root.is_dir() {
        cmd.current_dir(repo_root);
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Isolate the background daemon in its own process group so interactive signals (e.g.
        // SIGINT in a foreground terminal) do not abruptly corrupt an active warm session.
        cmd.process_group(0);
    }

    cmd.spawn()
}

fn wait_for_warm_endpoint(
    child: &mut Child,
    endpoint: &SessionEndpoint,
    deadline: Instant,
) -> WarmConnectOutcome {
    let startup_deadline = Instant::now()
        .checked_add(MAX_WARM_STARTUP_WAIT)
        .map_or(deadline, |cap| cap.min(deadline));
    let mut poll_delay = INITIAL_CONNECT_POLL;

    loop {
        if let Ok(connection) = connect_existing_session(endpoint) {
            return WarmConnectOutcome::Connected {
                connection,
                reused: false,
            };
        }

        match child.try_wait() {
            Ok(Some(_status)) => {
                // One last check in case a daemon forked/daemonized and already bound the socket.
                if let Ok(connection) = connect_existing_session(endpoint) {
                    return WarmConnectOutcome::Connected {
                        connection,
                        reused: false,
                    };
                }
                return WarmConnectOutcome::FallbackToV1;
            }
            Ok(None) => {}
            Err(_) => {
                kill_and_reap(child);
                return WarmConnectOutcome::FallbackToV1;
            }
        }

        let Some(remaining) = startup_deadline.checked_duration_since(Instant::now()) else {
            kill_and_reap(child);
            return if deadline.checked_duration_since(Instant::now()).is_none() {
                WarmConnectOutcome::Timeout
            } else {
                WarmConnectOutcome::FallbackToV1
            };
        };

        thread::sleep(remaining.min(poll_delay));
        poll_delay = (poll_delay.saturating_mul(2)).min(MAX_CONNECT_POLL);
    }
}

fn cleanup_stale_endpoint_if_needed(endpoint: &SessionEndpoint, connect_err: &io::Error) {
    #[cfg(unix)]
    {
        if connect_err.kind() == io::ErrorKind::ConnectionRefused {
            remove_socket_if_safe(Path::new(&endpoint.address));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (endpoint, connect_err);
    }
}

fn cleanup_stale_socket_before_spawn(endpoint: &SessionEndpoint) {
    #[cfg(unix)]
    {
        let path = Path::new(&endpoint.address);
        if let Err(err) = std::os::unix::net::UnixStream::connect(path) {
            if err.kind() == io::ErrorKind::ConnectionRefused {
                remove_socket_if_safe(path);
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = endpoint;
    }
}

#[cfg(unix)]
fn remove_socket_if_safe(path: &Path) {
    use std::os::unix::fs::FileTypeExt;

    if let Some(parent) = path.parent() {
        if verify_private_socket_parent(parent).is_err() {
            return;
        }
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_socket() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn prepare_endpoint_parent(endpoint: &SessionEndpoint) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;

        let path = Path::new(&endpoint.address);
        if let Some(parent) = path.parent() {
            if std::fs::symlink_metadata(parent).is_err() {
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(parent)?;
            }
            verify_private_socket_parent(parent)?;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = endpoint;
    }
    Ok(())
}

/// Ensures `parent` is a real directory (never a symlink) owned by the current user with private
/// `0o700` permissions so another local user cannot hijack or spoof sockets in shared `/tmp`.
#[cfg(unix)]
fn verify_private_socket_parent(parent: &Path) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let meta = std::fs::symlink_metadata(parent)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "refusing to use non-directory or symlink IPC path `{}`",
                parent.display()
            ),
        ));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "refusing to use overly permissive IPC directory `{}` (mode {:o}, expected 0700)",
                parent.display(),
                meta.mode() & 0o777
            ),
        ));
    }
    // POSIX `chmod(2)` fails with `EPERM` unless the current user owns the directory.
    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Computes a deterministic 16-hex-char session key from `(canonical_repo_root, name, command)`.
fn compute_session_key(analyzer: &AnalyzerConfig, repo_root: &Path) -> String {
    let canonical_root = repo_root
        .canonicalize()
        .unwrap_or_else(|_| repo_root.to_path_buf());
    let mut hasher = Fnv1a64::new();
    hasher.write_bytes(b"diffvet-v2-session\0");
    hasher.write_bytes(canonical_root.to_string_lossy().as_bytes());
    hasher.write_bytes(b"\0");
    hasher.write_bytes(analyzer.name.as_bytes());
    hasher.write_bytes(b"\0");
    for arg in &analyzer.command {
        hasher.write_bytes(arg.as_bytes());
        hasher.write_bytes(b"\0");
    }
    format!("{:016x}", hasher.finish())
}

#[cfg(unix)]
fn resolve_unix_socket_path(key: &str) -> String {
    let file_name = format!("s-{key}.sock");

    if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        let dir = std::path::PathBuf::from(runtime_dir).join("diffvet");
        if dir.is_absolute() {
            let candidate = dir.join(&file_name);
            if candidate.as_os_str().len() <= MAX_UNIX_SOCKET_PATH_BYTES {
                return candidate.to_string_lossy().into_owned();
            }
        }
    }

    let user_tag = short_user_tag();
    let temp_candidate = std::env::temp_dir()
        .join(format!("dv-{user_tag}"))
        .join(&file_name);
    if temp_candidate.as_os_str().len() <= MAX_UNIX_SOCKET_PATH_BYTES {
        return temp_candidate.to_string_lossy().into_owned();
    }

    format!("/tmp/dv-{user_tag}/{file_name}")
}

#[cfg(unix)]
fn short_user_tag() -> String {
    let raw = std::env::var("UID")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "u".to_owned());
    let sanitized: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(12)
        .collect();
    if sanitized.is_empty() {
        "u".to_owned()
    } else {
        sanitized
    }
}

/// Compact deterministic 64-bit FNV-1a hasher (pure Rust, zero extra dependencies).
struct Fnv1a64(u64);

impl Fnv1a64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    const fn new() -> Self {
        Self(Self::OFFSET_BASIS)
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    const fn finish(&self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::config::Config;

    use super::{SessionTransport, resolve_session_endpoint};

    #[test]
    fn endpoint_is_deterministic_and_isolated_by_repo_name_and_command() {
        let cfg = Config::from_toml_str(
            r#"
[[analyzers]]
name = "lsp-a"
command = ["diffvet-lsp", "--stdio"]
extensions = ["rs"]
session = "warm"

[[analyzers]]
name = "lsp-b"
command = ["diffvet-lsp", "--stdio"]
extensions = ["rs"]
session = "warm"
"#,
            Path::new("user.toml"),
        )
        .unwrap();

        let repo_one = Path::new("/tmp/diffvet-endpoint-test-repo-1");
        let repo_two = Path::new("/tmp/diffvet-endpoint-test-repo-2");

        let first_repo_alpha = resolve_session_endpoint(&cfg.analyzers[0], repo_one);
        let first_repo_alpha_again = resolve_session_endpoint(&cfg.analyzers[0], repo_one);
        let first_repo_beta = resolve_session_endpoint(&cfg.analyzers[1], repo_one);
        let second_repo_alpha = resolve_session_endpoint(&cfg.analyzers[0], repo_two);

        assert_eq!(first_repo_alpha, first_repo_alpha_again);
        assert_ne!(first_repo_alpha.address, first_repo_beta.address);
        assert_ne!(first_repo_alpha.address, second_repo_alpha.address);

        #[cfg(unix)]
        {
            assert_eq!(first_repo_alpha.transport, SessionTransport::Unix);
            assert!(
                first_repo_alpha.address.len() <= 96,
                "unix socket path must stay within sun_path limit: {}",
                first_repo_alpha.address
            );
            assert!(
                Path::new(&first_repo_alpha.address)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("sock"))
            );
        }
        #[cfg(windows)]
        {
            assert_eq!(first_repo_alpha.transport, SessionTransport::NamedPipe);
            assert!(first_repo_alpha.address.starts_with(r"\\.\pipe\diffvet-"));
        }
    }
}
