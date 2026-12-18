//! Minimal, spec-compliant JSON-RPC 2.0 Language Server Protocol (LSP) stdio client.
//!
//! Supports LSP `initialize`/`initialized`, `textDocument/didOpen`, `textDocument/didChange`,
//! LSP 3.17 pull `textDocument/diagnostic`, push `textDocument/publishDiagnostics`,
//! `textDocument/documentSymbol` (hierarchical `DocumentSymbol` and flat `SymbolInformation`),
//! `textDocument/references`, automatic server-to-client request replies (avoiding deadlocks
//! with strict servers), bounded stderr draining, and graceful `shutdown`/`exit`.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

/// Maximum LSP message payload size accepted from a language server (16 MiB).
const MAX_LSP_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum length of a single LSP header line (8 KiB) to prevent OOM on non-LSP output.
const MAX_LSP_HEADER_LINE_BYTES: usize = 8 * 1024;

/// Maximum number of LSP header lines allowed before the blank separator line.
const MAX_LSP_HEADER_COUNT: usize = 64;

/// Maximum stderr bytes retained for crash diagnostics (8 KiB).
const MAX_STDERR_BYTES: usize = 8 * 1024;

/// Grace period for an LSP server to exit cleanly after `shutdown` + `exit`.
const SHUTDOWN_GRACE: Duration = Duration::from_millis(500);

/// Zero-based LSP document position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
pub struct LspPosition {
    /// Zero-based line number.
    pub line: u32,
    /// Zero-based UTF-16 code-unit character offset.
    pub character: u32,
}

/// Zero-based LSP document range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
pub struct LspRange {
    /// Start position (inclusive).
    pub start: LspPosition,
    /// End position (exclusive).
    pub end: LspPosition,
}

/// LSP diagnostic record received from `textDocument/publishDiagnostics` or `textDocument/diagnostic`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDiagnostic {
    /// Diagnostic range in the document.
    pub range: LspRange,
    /// LSP diagnostic severity (`1` = Error, `2` = Warning, `3` = Information, `4` = Hint).
    pub severity: u32,
    /// Optional diagnostic code (stringified from string or integer).
    pub code: Option<String>,
    /// Optional diagnostic source (e.g. `"rustc"`, `"ts"`, `"pyright"`).
    pub source: Option<String>,
    /// Human-readable diagnostic message.
    pub message: String,
    /// Optional LSP diagnostic tags (`1` = Unnecessary, `2` = Deprecated).
    pub tags: Vec<u32>,
}

/// Flattened document symbol returned by `textDocument/documentSymbol`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDocumentSymbol {
    /// Unqualified symbol name.
    pub name: String,
    /// Qualified symbol name (e.g. `"OrderService.createOrder"`).
    pub qualified_name: String,
    /// LSP `SymbolKind` integer.
    pub kind: u32,
    /// Full enclosing range of the symbol body.
    pub range: LspRange,
    /// Declaration identifier range (used as position anchor for `textDocument/references`).
    pub selection_range: LspRange,
}

/// LSP location returned by `textDocument/references`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
pub struct LspLocation {
    /// Target document URI (`file://...`).
    pub uri: String,
    /// Location range inside the target document.
    pub range: LspRange,
}

/// Relevant LSP server capabilities discovered during `initialize`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerCapabilities {
    /// Server supports LSP 3.17 pull `textDocument/diagnostic`.
    pub diagnostic_provider: bool,
    /// Server supports `textDocument/documentSymbol`.
    pub document_symbol_provider: bool,
    /// Server supports `textDocument/references`.
    pub references_provider: bool,
}

/// Errors produced while spawning or communicating with a target LSP server.
#[derive(Debug)]
pub enum LspError {
    /// Configured LSP binary was not found on `PATH`.
    NotFound(String),
    /// Spawning or I/O failed.
    Io(String),
    /// Request timed out before the server replied.
    Timeout(String),
    /// Server returned a JSON-RPC error object.
    Rpc {
        /// JSON-RPC numeric error code.
        code: i64,
        /// JSON-RPC error message.
        message: String,
    },
    /// Server disconnected unexpectedly before replying.
    Closed(String),
}

impl std::fmt::Display for LspError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(prog) => write!(f, "LSP server binary `{prog}` was not found on PATH"),
            Self::Io(msg) | Self::Timeout(msg) | Self::Closed(msg) => f.write_str(msg),
            Self::Rpc { code, message } => write!(f, "LSP RPC error ({code}): {message}"),
        }
    }
}

enum IncomingEvent {
    Response {
        id: u64,
        result: Option<Value>,
        error: Option<(i64, String)>,
    },
    Diagnostics {
        uri: String,
        diagnostics: Vec<LspDiagnostic>,
    },
    Eof,
}

/// Stateful client wrapping a single running LSP child process over stdio.
pub struct LspClient {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    rx: Receiver<IncomingEvent>,
    reader_handle: Option<JoinHandle<()>>,
    stderr_handle: Option<JoinHandle<String>>,
    next_id: u64,
    capabilities: ServerCapabilities,
    published_diagnostics: HashMap<String, Vec<LspDiagnostic>>,
    open_docs: HashMap<String, i32>,
    pending_responses: HashMap<u64, Result<Value, LspError>>,
}

impl LspClient {
    /// Spawns the configured LSP `server_command` in `repo_root` and completes `initialize` +
    /// `initialized` within `init_timeout`.
    ///
    /// # Errors
    /// Returns [`LspError`] if the binary is missing, spawning fails, initialization times out,
    /// or the server exits before completing `initialize`.
    pub fn start(
        server_command: &[String],
        repo_root: &Path,
        init_timeout: Duration,
    ) -> Result<Self, LspError> {
        let Some(program) = server_command.first() else {
            return Err(LspError::Io("LSP server command is empty".to_owned()));
        };

        let mut cmd = Command::new(program);
        cmd.args(&server_command[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if repo_root.is_dir() {
            cmd.current_dir(repo_root);
        }

        let mut child = cmd.spawn().map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                LspError::NotFound(program.clone())
            } else {
                LspError::Io(format!("failed to spawn LSP server `{program}`: {err}"))
            }
        })?;

        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            kill_and_reap(&mut child);
            return Err(LspError::Io(format!(
                "failed to open stdio pipes for LSP server `{program}`"
            )));
        };

        let shared_stdin = Arc::new(Mutex::new(stdin));
        let reader_stdin = Arc::clone(&shared_stdin);
        let (tx, rx) = mpsc::channel();
        let reader_handle = thread::spawn(move || lsp_reader_loop(stdout, &reader_stdin, &tx));
        let stderr_handle = thread::spawn(move || read_bounded_stderr(stderr));

        let mut client = Self {
            child,
            stdin: shared_stdin,
            rx,
            reader_handle: Some(reader_handle),
            stderr_handle: Some(stderr_handle),
            next_id: 1,
            capabilities: ServerCapabilities::default(),
            published_diagnostics: HashMap::new(),
            open_docs: HashMap::new(),
            pending_responses: HashMap::new(),
        };

        client.initialize(repo_root, init_timeout)?;
        Ok(client)
    }

    /// Returns the capabilities advertised by the connected LSP server.
    #[must_use]
    pub const fn capabilities(&self) -> ServerCapabilities {
        self.capabilities
    }

    /// Returns `true` when the underlying LSP child process has not yet exited.
    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn initialize(&mut self, repo_root: &Path, timeout: Duration) -> Result<(), LspError> {
        let canonical = repo_root
            .canonicalize()
            .unwrap_or_else(|_| repo_root.to_path_buf());
        let root_uri = path_to_file_uri(&canonical);
        let root_name = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workspace");

        let params = json!({
            "processId": std::process::id(),
            "clientInfo": {
                "name": "diffvet-lsp",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "rootUri": root_uri,
            "workspaceFolders": [
                {
                    "uri": root_uri,
                    "name": root_name,
                }
            ],
            "capabilities": {
                "textDocument": {
                    "synchronization": {
                        "dynamicRegistration": false,
                        "didSave": false
                    },
                    "publishDiagnostics": {
                        "tagSupport": {
                            "valueSet": [1, 2]
                        }
                    },
                    "diagnostic": {
                        "dynamicRegistration": false
                    },
                    "documentSymbol": {
                        "hierarchicalDocumentSymbolSupport": true
                    },
                    "references": {
                        "dynamicRegistration": false
                    }
                }
            }
        });

        let result = self.send_request("initialize", &params, timeout)?;
        self.capabilities = parse_server_capabilities(&result);
        self.send_notification("initialized", &json!({}))?;
        Ok(())
    }

    /// Synchronizes `uri` with `text`, sending `textDocument/didOpen` on first sight or
    /// `textDocument/didChange` with an incremented version on subsequent updates in a warm session.
    ///
    /// # Errors
    /// Returns [`LspError`] if writing the notification fails.
    pub fn sync_document(
        &mut self,
        uri: &str,
        language_id: &str,
        text: &str,
    ) -> Result<(), LspError> {
        // Clear any previously cached push diagnostics for this document so a subsequent warm-session
        // run never leaks stale findings if fresh push diagnostics have not arrived yet.
        self.published_diagnostics.remove(uri);

        if let Some(version) = self.open_docs.get_mut(uri) {
            *version = version.saturating_add(1);
            let next_ver = *version;
            self.send_notification(
                "textDocument/didChange",
                &json!({
                    "textDocument": {
                        "uri": uri,
                        "version": next_ver
                    },
                    "contentChanges": [
                        { "text": text }
                    ]
                }),
            )
        } else {
            self.open_docs.insert(uri.to_owned(), 1);
            self.send_notification(
                "textDocument/didOpen",
                &json!({
                    "textDocument": {
                        "uri": uri,
                        "languageId": language_id,
                        "version": 1,
                        "text": text
                    }
                }),
            )
        }
    }

    /// Waits up to `wait_budget` for `textDocument/publishDiagnostics` notifications covering
    /// `expected_uris`, returning early once all expected URIs have received fresh notifications
    /// or `wait_budget` elapses.
    pub fn wait_for_published_diagnostics(
        &mut self,
        expected_uris: &[String],
        wait_budget: Duration,
    ) {
        if expected_uris.is_empty() || wait_budget.is_zero() {
            return;
        }
        let deadline = Instant::now() + wait_budget;
        let expected: HashSet<&str> = expected_uris.iter().map(String::as_str).collect();
        let mut received_fresh: HashSet<String> = HashSet::new();

        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            match self.rx.recv_timeout(remaining) {
                Ok(IncomingEvent::Diagnostics { uri, diagnostics }) => {
                    self.published_diagnostics.insert(uri.clone(), diagnostics);
                    if expected.contains(uri.as_str()) {
                        received_fresh.insert(uri);
                        if received_fresh.len() >= expected.len() {
                            break;
                        }
                    }
                }
                Ok(IncomingEvent::Response { id, result, error }) => {
                    self.store_response(id, result, error);
                }
                Ok(IncomingEvent::Eof)
                | Err(RecvTimeoutError::Disconnected | RecvTimeoutError::Timeout) => break,
            }
        }
    }

    /// Drains any already-queued notifications without blocking.
    pub fn drain_pending_events(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                IncomingEvent::Diagnostics { uri, diagnostics } => {
                    self.published_diagnostics.insert(uri, diagnostics);
                }
                IncomingEvent::Response { id, result, error } => {
                    self.store_response(id, result, error);
                }
                IncomingEvent::Eof => break,
            }
        }
    }

    /// Returns the most recently published push diagnostics for `uri`, if any.
    #[must_use]
    pub fn published_diagnostics_for(&self, uri: &str) -> &[LspDiagnostic] {
        self.published_diagnostics
            .get(uri)
            .map_or(&[], Vec::as_slice)
    }

    /// Requests LSP 3.17 pull diagnostics (`textDocument/diagnostic`) for `uri`.
    ///
    /// # Errors
    /// Returns [`LspError`] on timeout, disconnect, or JSON-RPC error.
    pub fn pull_diagnostics(
        &mut self,
        uri: &str,
        timeout: Duration,
    ) -> Result<Vec<LspDiagnostic>, LspError> {
        let result = self.send_request(
            "textDocument/diagnostic",
            &json!({
                "textDocument": { "uri": uri }
            }),
            timeout,
        )?;
        Ok(parse_pull_diagnostic_report(&result))
    }

    /// Requests `textDocument/documentSymbol` for `uri`, normalizing both hierarchical
    /// `DocumentSymbol[]` and flat `SymbolInformation[]` responses.
    ///
    /// # Errors
    /// Returns [`LspError`] on timeout, disconnect, or JSON-RPC error.
    pub fn document_symbols(
        &mut self,
        uri: &str,
        timeout: Duration,
    ) -> Result<Vec<LspDocumentSymbol>, LspError> {
        let result = self.send_request(
            "textDocument/documentSymbol",
            &json!({
                "textDocument": { "uri": uri }
            }),
            timeout,
        )?;
        Ok(parse_document_symbols(&result))
    }

    /// Requests `textDocument/references` for `uri` at `position` (`includeDeclaration = false`).
    ///
    /// # Errors
    /// Returns [`LspError`] on timeout, disconnect, or JSON-RPC error.
    pub fn references(
        &mut self,
        uri: &str,
        position: LspPosition,
        timeout: Duration,
    ) -> Result<Vec<LspLocation>, LspError> {
        let result = self.send_request(
            "textDocument/references",
            &json!({
                "textDocument": { "uri": uri },
                "position": {
                    "line": position.line,
                    "character": position.character
                },
                "context": {
                    "includeDeclaration": false
                }
            }),
            timeout,
        )?;
        Ok(parse_locations(&result))
    }

    /// Gracefully shuts down the LSP server (`shutdown` request + `exit` notification) and reaps
    /// the child process.
    pub fn shutdown(mut self) {
        let _ = self.send_request("shutdown", &Value::Null, SHUTDOWN_GRACE);
        let _ = self.send_notification("exit", &Value::Null);
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(None) => thread::sleep(Duration::from_millis(10)),
                Ok(Some(_)) | Err(_) => break,
            }
        }
        kill_and_reap(&mut self.child);
        if let Some(handle) = self.reader_handle.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_handle.take() {
            let _ = handle.join();
        }
    }

    fn send_request(
        &mut self,
        method: &str,
        params: &Value,
        timeout: Duration,
    ) -> Result<Value, LspError> {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        });
        write_lsp_message(&self.stdin, &payload)?;

        if let Some(ready) = self.pending_responses.remove(&id) {
            return ready;
        }

        let deadline = Instant::now() + timeout;
        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Err(LspError::Timeout(format!(
                    "LSP request `{method}` timed out after {}ms",
                    timeout.as_millis()
                )));
            };
            match self.rx.recv_timeout(remaining) {
                Ok(IncomingEvent::Response {
                    id: resp_id,
                    result,
                    error,
                }) => {
                    if resp_id == id {
                        return decode_rpc_result(result, error);
                    }
                    self.store_response(resp_id, result, error);
                }
                Ok(IncomingEvent::Diagnostics { uri, diagnostics }) => {
                    self.published_diagnostics.insert(uri, diagnostics);
                }
                Ok(IncomingEvent::Eof) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(LspError::Closed(format!(
                        "LSP server closed stdout while waiting for `{method}`"
                    )));
                }
                Err(RecvTimeoutError::Timeout) => {
                    return Err(LspError::Timeout(format!(
                        "LSP request `{method}` timed out after {}ms",
                        timeout.as_millis()
                    )));
                }
            }
        }
    }

    fn send_notification(&self, method: &str, params: &Value) -> Result<(), LspError> {
        let payload = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        });
        write_lsp_message(&self.stdin, &payload)
    }

    fn store_response(&mut self, id: u64, result: Option<Value>, error: Option<(i64, String)>) {
        self.pending_responses
            .insert(id, decode_rpc_result(result, error));
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        kill_and_reap(&mut self.child);
    }
}

fn decode_rpc_result(
    result: Option<Value>,
    error: Option<(i64, String)>,
) -> Result<Value, LspError> {
    if let Some((code, message)) = error {
        return Err(LspError::Rpc { code, message });
    }
    Ok(result.unwrap_or(Value::Null))
}

fn write_lsp_message(stdin: &Arc<Mutex<ChildStdin>>, message: &Value) -> Result<(), LspError> {
    let body = serde_json::to_string(message)
        .map_err(|err| LspError::Io(format!("failed serializing LSP message: {err}")))?;
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    let mut guard = stdin
        .lock()
        .map_err(|_| LspError::Io("LSP stdin mutex poisoned".to_owned()))?;
    guard
        .write_all(header.as_bytes())
        .and_then(|()| guard.write_all(body.as_bytes()))
        .and_then(|()| guard.flush())
        .map_err(|err| LspError::Io(format!("failed writing LSP message: {err}")))
}

fn lsp_reader_loop<R: Read>(stdout: R, stdin: &Arc<Mutex<ChildStdin>>, tx: &Sender<IncomingEvent>) {
    let mut reader = BufReader::new(stdout);
    loop {
        let Ok(Some(msg)) = read_lsp_message(&mut reader) else {
            let _ = tx.send(IncomingEvent::Eof);
            break;
        };

        let has_id = msg.get("id").is_some_and(|v| !v.is_null());
        let method = msg.get("method").and_then(Value::as_str);

        match (has_id, method) {
            (true, Some(req_method)) => {
                // Server-to-client request (e.g. `workspace/configuration`,
                // `client/registerCapability`, `window/workDoneProgress/create`): reply cleanly
                // so strict language servers never deadlock.
                let reply_result = if req_method == "workspace/configuration" {
                    let count = msg
                        .get("params")
                        .and_then(|p| p.get("items"))
                        .and_then(Value::as_array)
                        .map_or(0, Vec::len);
                    Value::Array(vec![Value::Null; count])
                } else {
                    Value::Null
                };
                if let Some(id_val) = msg.get("id") {
                    let reply = json!({
                        "jsonrpc": "2.0",
                        "id": id_val,
                        "result": reply_result
                    });
                    let _ = write_lsp_message(stdin, &reply);
                }
            }
            (true, None) => {
                let Some(id) = msg.get("id").and_then(Value::as_u64) else {
                    continue;
                };
                let error = msg.get("error").map(|e| {
                    let code = e.get("code").and_then(Value::as_i64).unwrap_or(-32603);
                    let message = e
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown LSP error")
                        .to_owned();
                    (code, message)
                });
                let result = msg.get("result").cloned();
                if tx
                    .send(IncomingEvent::Response { id, result, error })
                    .is_err()
                {
                    break;
                }
            }
            (false, Some("textDocument/publishDiagnostics")) => {
                if let Some((uri, diagnostics)) =
                    msg.get("params").and_then(parse_publish_diagnostics_params)
                {
                    if tx
                        .send(IncomingEvent::Diagnostics { uri, diagnostics })
                        .is_err()
                    {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
}

/// Reads a single `Content-Length`-framed JSON-RPC message from `reader`.
///
/// Header line lengths and header counts are strictly bounded so misconfigured non-LSP binaries
/// cannot cause unbounded memory allocation.
///
/// # Errors
/// Returns an `io::Error` if underlying stream reads fail or framing limits are exceeded.
pub fn read_lsp_message<R: BufRead>(reader: &mut R) -> io::Result<Option<Value>> {
    let mut content_length: Option<usize> = None;
    let mut line = Vec::new();
    let mut header_count: usize = 0;

    loop {
        line.clear();
        let got_line = read_bounded_header_line(reader, &mut line, MAX_LSP_HEADER_LINE_BYTES)?;
        if !got_line {
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&line);
        let trimmed = text.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if content_length.is_some() {
                break;
            }
            continue;
        }
        header_count += 1;
        if header_count > MAX_LSP_HEADER_COUNT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("LSP message exceeded maximum header count ({MAX_LSP_HEADER_COUNT})"),
            ));
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("Content-Length") {
                if let Ok(len) = val.trim().parse::<usize>() {
                    content_length = Some(len);
                }
            }
        }
    }

    let Some(len) = content_length else {
        return Ok(None);
    };
    if len > MAX_LSP_MESSAGE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("LSP message size {len} exceeds maximum {MAX_LSP_MESSAGE_BYTES} bytes"),
        ));
    }

    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    let parsed: Value = serde_json::from_slice(&body)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok(Some(parsed))
}

fn read_bounded_header_line<R: BufRead>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<bool> {
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(!out.is_empty());
        }
        let newline_pos = available.iter().position(|&b| b == b'\n');
        let consume_len = newline_pos.map_or(available.len(), |pos| pos + 1);
        if out.len().saturating_add(consume_len) > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("LSP header line exceeded maximum length ({max_bytes} bytes)"),
            ));
        }
        out.extend_from_slice(&available[..consume_len]);
        reader.consume(consume_len);
        if newline_pos.is_some() {
            return Ok(true);
        }
    }
}

fn parse_server_capabilities(init_result: &Value) -> ServerCapabilities {
    let Some(caps) = init_result.get("capabilities") else {
        return ServerCapabilities::default();
    };
    ServerCapabilities {
        diagnostic_provider: is_capability_enabled(caps.get("diagnosticProvider")),
        document_symbol_provider: is_capability_enabled(caps.get("documentSymbolProvider")),
        references_provider: is_capability_enabled(caps.get("referencesProvider")),
    }
}

fn is_capability_enabled(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(enabled)) => *enabled,
        Some(Value::Object(_)) => true,
        _ => false,
    }
}

fn parse_publish_diagnostics_params(params: &Value) -> Option<(String, Vec<LspDiagnostic>)> {
    let uri = params.get("uri")?.as_str()?.to_owned();
    let items = params
        .get("diagnostics")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |arr| {
            arr.iter().filter_map(parse_diagnostic).collect()
        });
    Some((uri, items))
}

fn parse_pull_diagnostic_report(result: &Value) -> Vec<LspDiagnostic> {
    result
        .get("items")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |arr| {
            arr.iter().filter_map(parse_diagnostic).collect()
        })
}

fn parse_diagnostic(val: &Value) -> Option<LspDiagnostic> {
    let range: LspRange = serde_json::from_value(val.get("range")?.clone()).ok()?;
    let message = val.get("message")?.as_str()?.trim().to_owned();
    if message.is_empty() {
        return None;
    }
    let severity = val
        .get("severity")
        .and_then(Value::as_u64)
        .and_then(|s| u32::try_from(s).ok())
        .unwrap_or(1);
    let code = val.get("code").and_then(|c| match c {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    });
    let source = val.get("source").and_then(Value::as_str).map(str::to_owned);
    let tags = val
        .get("tags")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |arr| {
            arr.iter()
                .filter_map(Value::as_u64)
                .filter_map(|t| u32::try_from(t).ok())
                .collect()
        });

    Some(LspDiagnostic {
        range,
        severity,
        code,
        source,
        message,
        tags,
    })
}

fn parse_document_symbols(result: &Value) -> Vec<LspDocumentSymbol> {
    let Some(items) = result.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        collect_symbol_item(item, None, &mut out);
    }
    out
}

fn collect_symbol_item(item: &Value, parent: Option<&str>, out: &mut Vec<LspDocumentSymbol>) {
    let Some(name) = item.get("name").and_then(Value::as_str) else {
        return;
    };
    let kind = item
        .get("kind")
        .and_then(Value::as_u64)
        .and_then(|k| u32::try_from(k).ok())
        .unwrap_or(0);

    // Hierarchical `DocumentSymbol`: has `range` and `selectionRange`.
    if let (Some(range_val), Some(sel_val)) = (item.get("range"), item.get("selectionRange")) {
        if let (Ok(range), Ok(selection_range)) = (
            serde_json::from_value::<LspRange>(range_val.clone()),
            serde_json::from_value::<LspRange>(sel_val.clone()),
        ) {
            let qualified_name = match parent {
                Some(prefix) if !prefix.is_empty() => format!("{prefix}.{name}"),
                _ => name.to_owned(),
            };
            out.push(LspDocumentSymbol {
                name: name.to_owned(),
                qualified_name: qualified_name.clone(),
                kind,
                range,
                selection_range,
            });
            if let Some(children) = item.get("children").and_then(Value::as_array) {
                for child in children {
                    collect_symbol_item(child, Some(&qualified_name), out);
                }
            }
            return;
        }
    }

    // Flat `SymbolInformation`: has `location.range` and optional `containerName`.
    if let Some(range_val) = item.get("location").and_then(|loc| loc.get("range")) {
        if let Ok(range) = serde_json::from_value::<LspRange>(range_val.clone()) {
            let container = item.get("containerName").and_then(Value::as_str);
            let qualified_name = match container {
                Some(prefix) if !prefix.is_empty() => format!("{prefix}.{name}"),
                _ => name.to_owned(),
            };
            out.push(LspDocumentSymbol {
                name: name.to_owned(),
                qualified_name,
                kind,
                range,
                selection_range: range,
            });
        }
    }
}

fn parse_locations(result: &Value) -> Vec<LspLocation> {
    let Some(items) = result.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| serde_json::from_value::<LspLocation>(item.clone()).ok())
        .collect()
}

/// Converts a filesystem path into a percent-encoded `file://` URI.
#[must_use]
pub fn path_to_file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let normalized = if raw.starts_with('/') {
        raw
    } else {
        format!("/{raw}")
    };
    let mut encoded = String::with_capacity(normalized.len() + 8);
    encoded.push_str("file://");
    for byte in normalized.bytes() {
        let is_unreserved =
            byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~' | b':');
        if is_unreserved {
            encoded.push(char::from(byte));
        } else {
            let hi = hex_digit(byte >> 4);
            let lo = hex_digit(byte & 0x0f);
            encoded.push('%');
            encoded.push(hi);
            encoded.push(lo);
        }
    }
    encoded
}

/// Converts a `file://` URI back into a local [`PathBuf`].
#[must_use]
pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let stripped = uri
        .strip_prefix("file://localhost")
        .or_else(|| uri.strip_prefix("file://"))?;
    let decoded = percent_decode(stripped);
    // Strip leading `/` before a Windows drive prefix like `/C:/...`.
    let bytes = decoded.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        Some(PathBuf::from(&decoded[1..]))
    } else {
        Some(PathBuf::from(decoded))
    }
}

/// Maps a file extension to a standard LSP `languageId`.
#[must_use]
pub fn language_id_for_path(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    match ext.to_ascii_lowercase().as_str() {
        "rs" => "rust",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        "py" | "pyi" => "python",
        "go" => "go",
        "cs" => "csharp",
        "java" => "java",
        "kt" | "kts" => "kotlin",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" => "cpp",
        "rb" => "ruby",
        "php" => "php",
        "swift" => "swift",
        "json" => "json",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        _ => "plaintext",
    }
}

fn hex_digit(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0' + nibble),
        10..=15 => char::from(b'A' + (nibble - 10)),
        _ => '0',
    }
}

fn from_hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) =
                (from_hex_digit(bytes[i + 1]), from_hex_digit(bytes[i + 2]))
            {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn read_bounded_stderr<R: Read>(mut stderr: R) -> String {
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

fn kill_and_reap(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{file_uri_to_path, language_id_for_path, path_to_file_uri};

    #[test]
    fn file_uri_round_trips_spaces_and_normal_paths() {
        let path = Path::new("/tmp/my repo/src/order service.rs");
        let uri = path_to_file_uri(path);
        assert_eq!(uri, "file:///tmp/my%20repo/src/order%20service.rs");
        assert_eq!(file_uri_to_path(&uri).as_deref(), Some(path));
    }

    #[test]
    fn maps_common_extensions_to_lsp_language_ids() {
        assert_eq!(language_id_for_path("src/main.rs"), "rust");
        assert_eq!(language_id_for_path("src/app.tsx"), "typescriptreact");
        assert_eq!(language_id_for_path("src/service.cs"), "csharp");
        assert_eq!(language_id_for_path("pkg/api.go"), "go");
        assert_eq!(language_id_for_path("app/main.py"), "python");
    }

    #[test]
    fn read_lsp_message_rejects_oversized_or_excessive_headers() {
        use std::fmt::Write as _;
        use std::io::{BufReader, ErrorKind};

        let oversized_header = format!("X-Junk: {}\r\n\r\n", "a".repeat(16 * 1024));
        let mut reader = BufReader::new(oversized_header.as_bytes());
        let err = super::read_lsp_message(&mut reader).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);

        let mut many_headers = String::new();
        for i in 0..80 {
            let _ = write!(many_headers, "X-H-{i}: v\r\n");
        }
        many_headers.push_str("Content-Length: 2\r\n\r\n{}");
        let mut reader2 = BufReader::new(many_headers.as_bytes());
        let err2 = super::read_lsp_message(&mut reader2).unwrap_err();
        assert_eq!(err2.kind(), ErrorKind::InvalidData);
    }
}
