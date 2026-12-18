//! Review-focused LSP signal extraction: hunk-scoped diagnostics, `DiagnosticTag` dead-code /
//! deprecated detection, and public-symbol caller blast-radius metadata (`public_api_impact`).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::lsp::{
    LspClient, LspDiagnostic, LspDocumentSymbol, LspPosition, LspRange, file_uri_to_path,
    language_id_for_path, path_to_file_uri,
};
use crate::protocol::{
    AnalyzeFileRequest, AnalyzeRequest, SidecarFinding, SidecarMessage, SidecarMetadata,
};

/// LSP `DiagnosticSeverity::Error`.
const LSP_SEV_ERROR: u32 = 1;
/// LSP `DiagnosticSeverity::Warning`.
const LSP_SEV_WARNING: u32 = 2;
/// LSP `DiagnosticSeverity::Information`.
const LSP_SEV_INFO: u32 = 3;
/// LSP `DiagnosticSeverity::Hint`.
const LSP_SEV_HINT: u32 = 4;

/// LSP `DiagnosticTag::Unnecessary`.
const LSP_TAG_UNNECESSARY: u32 = 1;
/// LSP `DiagnosticTag::Deprecated`.
const LSP_TAG_DEPRECATED: u32 = 2;

/// Maximum sample caller locations serialized per `public_api_impact` metadata record.
const MAX_SAMPLE_CALLERS: usize = 20;

/// Tunable bridge options parsed from `AnalyzeRequest::options`.
#[expect(
    clippy::struct_excessive_bools,
    reason = "Flat options struct mirrors independent boolean keys in [[analyzers]].options"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeOptions {
    /// Restrict LSP diagnostics to lines overlapping changed diff hunks (default: `true`).
    pub hunk_scoped: bool,
    /// Query `documentSymbol` + `references` for modified public declarations (default: `true`).
    pub caller_impact: bool,
    /// When `true`, query caller references for all modified declarations regardless of visibility.
    pub all_symbols_caller_impact: bool,
    /// Include `Information`-severity LSP diagnostics (default: `false`).
    pub include_info: bool,
    /// Include generic `Hint`-severity LSP diagnostics (default: `false`).
    pub include_hints: bool,
    /// Minimum workspace caller count required to emit `public_api_impact` metadata (default: `1`).
    pub min_caller_count: usize,
    /// Caller count threshold considered high blast-radius (default: `3`).
    pub high_impact_callers: usize,
    /// Maximum `textDocument/references` queries executed per changed file (default: `16`).
    pub max_symbol_queries: usize,
    /// Wait window for push `textDocument/publishDiagnostics` after document sync (default: `250ms`).
    pub diagnostic_wait: Duration,
    /// Per-RPC timeout for `diagnostic`, `documentSymbol`, and `references` (default: `5000ms`).
    pub rpc_timeout: Duration,
    /// Overall wall-clock budget for a single analysis request (default: `12000ms`).
    pub max_request_duration: Duration,
    /// Timeout for LSP `initialize` handshake (default: `10000ms`).
    pub init_timeout: Duration,
    /// Optional target LSP server command configured in `options.server_command`.
    pub server_command: Option<Vec<String>>,
}

impl Default for BridgeOptions {
    fn default() -> Self {
        Self {
            hunk_scoped: true,
            caller_impact: true,
            all_symbols_caller_impact: false,
            include_info: false,
            include_hints: false,
            min_caller_count: 1,
            high_impact_callers: 3,
            max_symbol_queries: 16,
            diagnostic_wait: Duration::from_millis(250),
            rpc_timeout: Duration::from_millis(5_000),
            max_request_duration: Duration::from_secs(12),
            init_timeout: Duration::from_millis(10_000),
            server_command: None,
        }
    }
}

impl BridgeOptions {
    /// Parses [`BridgeOptions`] from `request.options`, falling back to review-focused defaults.
    #[must_use]
    pub fn from_request(request: &AnalyzeRequest) -> Self {
        let mut opts = Self::default();
        let map = &request.options;

        if let Some(v) = map.get("hunk_scoped").and_then(Value::as_bool) {
            opts.hunk_scoped = v;
        }
        if let Some(v) = map.get("caller_impact").and_then(Value::as_bool) {
            opts.caller_impact = v;
        }
        if let Some(v) = map
            .get("all_symbols_caller_impact")
            .and_then(Value::as_bool)
        {
            opts.all_symbols_caller_impact = v;
        }
        if let Some(v) = map.get("include_info").and_then(Value::as_bool) {
            opts.include_info = v;
        }
        if let Some(v) = map.get("include_hints").and_then(Value::as_bool) {
            opts.include_hints = v;
        }
        if let Some(v) = map
            .get("min_caller_count")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
        {
            opts.min_caller_count = v;
        }
        if let Some(v) = map
            .get("high_impact_callers")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
        {
            opts.high_impact_callers = v.max(1);
        }
        if let Some(v) = map
            .get("max_symbol_queries")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
        {
            opts.max_symbol_queries = v;
        }
        if let Some(ms) = map.get("diagnostic_wait_ms").and_then(Value::as_u64) {
            opts.diagnostic_wait = Duration::from_millis(ms);
        }
        if let Some(ms) = map
            .get("request_timeout_ms")
            .and_then(Value::as_u64)
            .filter(|&ms| ms > 0)
        {
            opts.rpc_timeout = Duration::from_millis(ms);
        }
        if let Some(ms) = map
            .get("max_request_ms")
            .and_then(Value::as_u64)
            .filter(|&ms| ms > 0)
        {
            opts.max_request_duration = Duration::from_millis(ms);
        }
        if let Some(ms) = map
            .get("init_timeout_ms")
            .and_then(Value::as_u64)
            .filter(|&ms| ms > 0)
        {
            opts.init_timeout = Duration::from_millis(ms);
        }
        if let Some(cmd) = map.get("server_command").and_then(parse_command_value) {
            opts.server_command = Some(cmd);
        }

        opts
    }
}

/// Parses an LSP server command from either a JSON string array or a single whitespace-delimited string.
#[must_use]
pub fn parse_command_value(value: &Value) -> Option<Vec<String>> {
    match value {
        Value::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            (!parts.is_empty()).then_some(parts)
        }
        Value::String(raw) => split_command_string(raw),
        _ => None,
    }
}

/// Splits a single command string into argv tokens when it contains whitespace (preserving paths
/// without whitespace verbatim).
#[must_use]
pub fn split_command_string(raw: &str) -> Option<Vec<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if Path::new(trimmed).exists() {
        return Some(vec![trimmed.to_owned()]);
    }
    let parts: Vec<String> = trimmed.split_whitespace().map(str::to_owned).collect();
    (!parts.is_empty()).then_some(parts)
}

/// Resolves the target LSP server command.
///
/// CLI `--server` arguments take precedence over `options.server_command` so a user-pinned server
/// command cannot be overridden by untrusted repository `.diffvet.toml` options.
#[must_use]
pub fn resolve_server_command(
    cli_server: Option<&[String]>,
    options: &BridgeOptions,
) -> Option<Vec<String>> {
    if let Some(cmd) = cli_server {
        if !cmd.is_empty() {
            return Some(cmd.to_vec());
        }
    }
    options.server_command.clone()
}

/// Result of analyzing one [`AnalyzeRequest`] against a connected [`LspClient`].
#[derive(Debug, Default)]
pub struct AnalysisBatch {
    /// Emitted findings, metadata, and operational diagnostics (excluding `hello`/`done`).
    pub messages: Vec<SidecarMessage>,
    /// Number of non-deleted, non-binary files synchronized and analyzed.
    pub files_analyzed: usize,
    /// Elapsed wall-clock duration in milliseconds.
    pub duration_ms: u64,
}

/// Analyzes `request` using an already-initialized [`LspClient`], producing hunk-scoped findings,
/// dead-code/deprecated signals, and public-symbol caller blast-radius metadata.
pub fn analyze_with_client(
    client: &mut LspClient,
    request: &AnalyzeRequest,
    options: &BridgeOptions,
) -> AnalysisBatch {
    let started = Instant::now();
    let mut batch = AnalysisBatch::default();

    let repo_root = Path::new(&request.repo_root);
    let canonical_root = repo_root
        .canonicalize()
        .unwrap_or_else(|_| repo_root.to_path_buf());
    let rule_prefix = if request.analyzer.trim().is_empty() {
        "lsp"
    } else {
        request.analyzer.trim()
    };

    let request_deadline = started
        .checked_add(options.max_request_duration)
        .unwrap_or(started);
    let synced_files =
        sync_request_files(client, &canonical_root, &request.files, &mut batch.messages);

    batch.files_analyzed = synced_files.len();
    if synced_files.is_empty() {
        batch.duration_ms = elapsed_ms(started);
        return batch;
    }

    let expected_uris: Vec<String> = synced_files.iter().map(|(_, uri, _)| uri.clone()).collect();
    if client.capabilities().diagnostic_provider {
        client.drain_pending_events();
    } else if let Some(wait_budget) = remaining_budget(request_deadline, options.diagnostic_wait) {
        client.wait_for_published_diagnostics(&expected_uris, wait_budget);
    }

    let caps = client.capabilities();
    let mut budget_exhausted = false;
    for (file, uri, text) in &synced_files {
        let mut combined_diags: Vec<LspDiagnostic> = Vec::new();
        if caps.diagnostic_provider {
            let Some(timeout) = remaining_budget(request_deadline, options.rpc_timeout) else {
                budget_exhausted = true;
                break;
            };
            match client.pull_diagnostics(uri, timeout) {
                Ok(pulled) => combined_diags.extend(pulled),
                Err(err) => {
                    batch.messages.push(SidecarMessage::diagnostic(
                        "warn",
                        format!(
                            "LSP `textDocument/diagnostic` failed for `{}`: {err}",
                            file.path
                        ),
                    ));
                }
            }
        }
        client.drain_pending_events();
        combined_diags.extend_from_slice(client.published_diagnostics_for(uri));

        let deduped = dedup_diagnostics(combined_diags);
        for diag in &deduped {
            if let Some(finding) = diagnostic_to_finding(rule_prefix, file, diag, options) {
                batch.messages.push(SidecarMessage::Finding(finding));
            }
        }

        if options.caller_impact
            && caps.document_symbol_provider
            && caps.references_provider
            && collect_caller_impact(
                client,
                rule_prefix,
                &canonical_root,
                file,
                uri,
                text,
                options,
                request_deadline,
                &mut batch.messages,
            )
        {
            budget_exhausted = true;
            break;
        }
    }

    if budget_exhausted {
        batch.messages.push(SidecarMessage::diagnostic(
            "warn",
            format!(
                "Reached per-request LSP time budget ({}ms); returning partial results.",
                options.max_request_duration.as_millis()
            ),
        ));
    }

    batch.duration_ms = elapsed_ms(started);
    batch
}

fn sync_request_files<'a>(
    client: &mut LspClient,
    canonical_root: &Path,
    files: &'a [AnalyzeFileRequest],
    messages: &mut Vec<SidecarMessage>,
) -> Vec<(&'a AnalyzeFileRequest, String, String)> {
    let mut synced = Vec::new();
    for file in files {
        if file.status.eq_ignore_ascii_case("deleted") || file.status.eq_ignore_ascii_case("binary")
        {
            continue;
        }
        let Some(abs_path) = resolve_confined_file_path(canonical_root, &file.path) else {
            messages.push(SidecarMessage::diagnostic(
                "warn",
                format!(
                    "Rejected file path `{}` escaping repository root.",
                    file.path
                ),
            ));
            continue;
        };
        let text = match &file.after_content {
            Some(content) => content.clone(),
            None => match read_confined_disk_file(canonical_root, &abs_path) {
                Some(content) => content,
                None => continue,
            },
        };
        let uri = path_to_file_uri(&abs_path);
        let lang_id = language_id_for_path(&file.path);
        if let Err(err) = client.sync_document(&uri, lang_id, &text) {
            messages.push(SidecarMessage::diagnostic(
                "warn",
                format!("Failed to sync `{}` with LSP server: {err}", file.path),
            ));
            continue;
        }
        synced.push((file, uri, text));
    }
    synced
}

fn remaining_budget(deadline: Instant, cap: Duration) -> Option<Duration> {
    let remaining = deadline.checked_duration_since(Instant::now())?;
    if remaining.is_zero() {
        return None;
    }
    Some(remaining.min(cap))
}

/// Validates that `rel_path` stays strictly within `canonical_root` (rejecting absolute paths
/// and `..` traversal components).
#[must_use]
pub fn resolve_confined_file_path(canonical_root: &Path, rel_path: &str) -> Option<PathBuf> {
    let trimmed = rel_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed.replace('\\', "/");
    let raw = Path::new(&normalized);
    if raw.is_absolute() {
        return None;
    }
    let mut clean = PathBuf::new();
    for comp in raw.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => clean.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        return None;
    }
    Some(canonical_root.join(clean))
}

fn read_confined_disk_file(canonical_root: &Path, abs_path: &Path) -> Option<String> {
    let canonical_file = abs_path.canonicalize().ok()?;
    if !canonical_file.starts_with(canonical_root) {
        return None;
    }
    std::fs::read_to_string(&canonical_file).ok()
}

#[expect(
    clippy::too_many_arguments,
    reason = "Caller-impact extractor requires client, repo root, file diff, document URI/text, options, deadline, and output sink"
)]
fn collect_caller_impact(
    client: &mut LspClient,
    rule_prefix: &str,
    canonical_root: &Path,
    file: &AnalyzeFileRequest,
    uri: &str,
    text: &str,
    options: &BridgeOptions,
    request_deadline: Instant,
    messages: &mut Vec<SidecarMessage>,
) -> bool {
    let Some(sym_timeout) = remaining_budget(request_deadline, options.rpc_timeout) else {
        return true;
    };
    let symbols = match client.document_symbols(uri, sym_timeout) {
        Ok(syms) => syms,
        Err(err) => {
            messages.push(SidecarMessage::diagnostic(
                "warn",
                format!(
                    "LSP `textDocument/documentSymbol` failed for `{}`: {err}",
                    file.path
                ),
            ));
            return false;
        }
    };

    let source_lines: Vec<&str> = text.lines().collect();
    let exported_parents = collect_exported_parent_names(&file.path, &symbols, &source_lines);
    let changed_member_ranges: Vec<(u32, u32)> = symbols
        .iter()
        .filter(|sym| is_api_symbol_kind(sym.kind) && !is_container_symbol_kind(sym.kind))
        .filter_map(|sym| {
            let (s, e) = lsp_range_to_1based_lines(sym.range);
            overlaps_changed_hunk(file, s, e).map(|_| (s, e))
        })
        .collect();
    let mut queried: usize = 0;

    for sym in &symbols {
        if queried >= options.max_symbol_queries {
            break;
        }
        if !is_api_symbol_kind(sym.kind) {
            continue;
        }
        let (sym_start, sym_end) = lsp_range_to_1based_lines(sym.range);
        let Some(hunk_id) = overlaps_changed_hunk(file, sym_start, sym_end) else {
            continue;
        };
        if is_container_symbol_kind(sym.kind)
            && !should_query_container_symbol(file, sym, &changed_member_ranges)
        {
            continue;
        }
        if !options.all_symbols_caller_impact
            && !is_public_or_exported(&file.path, sym, &source_lines, &exported_parents)
        {
            continue;
        }

        let Some(ref_timeout) = remaining_budget(request_deadline, options.rpc_timeout) else {
            return true;
        };
        queried += 1;
        let locations = match client.references(uri, sym.selection_range.start, ref_timeout) {
            Ok(locs) => locs,
            Err(err) => {
                messages.push(SidecarMessage::diagnostic(
                    "warn",
                    format!(
                        "LSP `textDocument/references` failed for `{}` in `{}`: {err}",
                        sym.qualified_name, file.path
                    ),
                ));
                continue;
            }
        };

        let callers =
            normalize_caller_locations(&locations, uri, sym.selection_range, canonical_root);
        if callers.len() < options.min_caller_count {
            continue;
        }
        emit_symbol_impact(rule_prefix, file, sym, hunk_id, callers, options, messages);
    }

    false
}

/// Container symbols (`Class`, `Enum`, `Interface`, `Struct`) span all of their members. Only
/// attribute caller impact to the container itself when its own declaration header changed or no
/// enclosed member symbol already accounts for the changed lines.
fn should_query_container_symbol(
    file: &AnalyzeFileRequest,
    sym: &LspDocumentSymbol,
    changed_member_ranges: &[(u32, u32)],
) -> bool {
    let (sel_start, sel_end) = lsp_range_to_1based_lines(sym.selection_range);
    if overlaps_changed_hunk(file, sel_start, sel_end).is_some() {
        return true;
    }
    let (sym_start, sym_end) = lsp_range_to_1based_lines(sym.range);
    !changed_member_ranges
        .iter()
        .any(|&(ms, me)| ms >= sym_start && me <= sym_end)
}

fn emit_symbol_impact(
    rule_prefix: &str,
    file: &AnalyzeFileRequest,
    sym: &LspDocumentSymbol,
    hunk_id: &str,
    callers: Vec<String>,
    options: &BridgeOptions,
    messages: &mut Vec<SidecarMessage>,
) {
    let caller_count = callers.len();
    let (sym_start, _) = lsp_range_to_1based_lines(sym.range);
    let (sel_start, sel_end) = lsp_range_to_1based_lines(sym.selection_range);
    let header_modified = overlaps_changed_hunk(file, sel_start, sel_end).is_some()
        || overlaps_added_lines(file, sym_start, sym_start).is_some();
    let high_impact = caller_count >= options.high_impact_callers;
    let breaking = header_modified || high_impact;
    let sample_callers: Vec<String> = callers.into_iter().take(MAX_SAMPLE_CALLERS).collect();

    let caller_word = if caller_count == 1 {
        "caller"
    } else {
        "callers"
    };
    let summary = if header_modified {
        format!(
            "Modified public symbol `{}` signature ({caller_count} workspace {caller_word} impacted)",
            sym.qualified_name
        )
    } else {
        format!(
            "Modified public symbol `{}` ({caller_count} workspace {caller_word} impacted)",
            sym.qualified_name
        )
    };

    let mut attributes = BTreeMap::new();
    attributes.insert("high_impact".to_owned(), Value::Bool(high_impact));
    attributes.insert("header_modified".to_owned(), Value::Bool(header_modified));

    messages.push(SidecarMessage::Metadata(SidecarMetadata {
        kind: "public_api_impact".to_owned(),
        path: file.path.clone(),
        line_start: Some(sel_start),
        line_end: Some(sel_end),
        hunk_id: Some(hunk_id.to_owned()),
        symbol: Some(sym.qualified_name.clone()),
        summary,
        caller_count: Some(caller_count),
        callers: sample_callers.clone(),
        breaking,
        attributes,
    }));

    if header_modified {
        let severity = if high_impact { "error" } else { "warn" };
        let callers_preview = sample_callers
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        messages.push(SidecarMessage::Finding(SidecarFinding {
            rule_id: format!("{rule_prefix}.api-breaking-change"),
            severity: severity.to_owned(),
            path: file.path.clone(),
            line_start: sel_start,
            line_end: Some(sel_end),
            title: format!(
                "Public API declaration `{}` changed ({caller_count} workspace {caller_word})",
                sym.qualified_name
            ),
            explanation: format!(
                "The declaration header of `{}` was modified in this diff and is referenced by {caller_count} workspace {caller_word} (e.g. {callers_preview}).",
                sym.qualified_name
            ),
            remediation_hint:
                "Verify backwards compatibility or update all impacted callers across the workspace."
                    .to_owned(),
            hunk_id: Some(hunk_id.to_owned()),
            category: Some("contract".to_owned()),
            symbol: Some(sym.qualified_name.clone()),
        }));
    }
}

/// Converts a single [`LspDiagnostic`] into a [`SidecarFinding`] when it passes hunk scoping,
/// severity filtering, or `DiagnosticTag` (`Unnecessary` / `Deprecated`) rules.
#[must_use]
pub fn diagnostic_to_finding(
    rule_prefix: &str,
    file: &AnalyzeFileRequest,
    diag: &LspDiagnostic,
    options: &BridgeOptions,
) -> Option<SidecarFinding> {
    let (line_start, line_end) = lsp_range_to_1based_lines(diag.range);

    let added_hunk = overlaps_added_lines(file, line_start, line_end);
    let changed_hunk = added_hunk.or_else(|| overlaps_changed_hunk(file, line_start, line_end));

    if options.hunk_scoped && changed_hunk.is_none() {
        return None;
    }

    let is_unnecessary = diag.tags.contains(&LSP_TAG_UNNECESSARY);
    let is_deprecated = diag.tags.contains(&LSP_TAG_DEPRECATED);

    // Unused / dead-code and deprecated usage on newly added lines are surfaced even when the
    // language server assigns Hint/Information severity to tagged diagnostics.
    if is_unnecessary && added_hunk.is_some() {
        return Some(SidecarFinding {
            rule_id: format!("{rule_prefix}.unused-code"),
            severity: "warn".to_owned(),
            path: file.path.clone(),
            line_start,
            line_end: Some(line_end),
            title: format_diagnostic_title(diag),
            explanation: format_diagnostic_explanation(
                diag,
                "Unnecessary or dead code on added line",
            ),
            remediation_hint:
                "Remove the unused symbol, import, or unreachable code introduced in this change."
                    .to_owned(),
            hunk_id: added_hunk.map(str::to_owned),
            category: Some("noise".to_owned()),
            symbol: None,
        });
    }

    if is_deprecated && added_hunk.is_some() {
        return Some(SidecarFinding {
            rule_id: format!("{rule_prefix}.deprecated-usage"),
            severity: "warn".to_owned(),
            path: file.path.clone(),
            line_start,
            line_end: Some(line_end),
            title: format_diagnostic_title(diag),
            explanation: format_diagnostic_explanation(diag, "Deprecated API used on added line"),
            remediation_hint: "Replace the deprecated symbol with the current supported API."
                .to_owned(),
            hunk_id: added_hunk.map(str::to_owned),
            category: Some("maintainability".to_owned()),
            symbol: None,
        });
    }

    let (rule_suffix, severity, category, hint) = match diag.severity {
        LSP_SEV_ERROR => (
            "diagnostic-error",
            "error",
            "reliability",
            "Resolve the semantic/type error reported by the language server.",
        ),
        LSP_SEV_WARNING => (
            "diagnostic-warning",
            "warn",
            "reliability",
            "Review and address the warning reported by the language server.",
        ),
        LSP_SEV_INFO if options.include_info => (
            "diagnostic-info",
            "info",
            "maintainability",
            "Review the informational diagnostic reported by the language server.",
        ),
        LSP_SEV_HINT if options.include_hints => (
            "diagnostic-hint",
            "info",
            "maintainability",
            "Consider applying the language server hint.",
        ),
        _ => return None,
    };

    Some(SidecarFinding {
        rule_id: format!("{rule_prefix}.{rule_suffix}"),
        severity: severity.to_owned(),
        path: file.path.clone(),
        line_start,
        line_end: Some(line_end),
        title: format_diagnostic_title(diag),
        explanation: format_diagnostic_explanation(diag, "Language server diagnostic"),
        remediation_hint: hint.to_owned(),
        hunk_id: changed_hunk.map(str::to_owned),
        category: Some(category.to_owned()),
        symbol: None,
    })
}

/// Converts a zero-based [`LspRange`] into an inclusive 1-based `(line_start, line_end)` span.
#[must_use]
pub fn lsp_range_to_1based_lines(range: LspRange) -> (u32, u32) {
    let start = range.start.line.saturating_add(1);
    let end = if range.end.line > range.start.line && range.end.character == 0 {
        range.end.line
    } else {
        range.end.line.saturating_add(1)
    };
    (start, end.max(start))
}

/// Returns the matching `hunk_id` when `[line_start, line_end]` overlaps any `added_lines` entry.
#[must_use]
pub fn overlaps_added_lines(
    file: &AnalyzeFileRequest,
    line_start: u32,
    line_end: u32,
) -> Option<&str> {
    for hunk in &file.hunks {
        if hunk
            .added_lines
            .iter()
            .any(|&ln| ln >= line_start && ln <= line_end)
        {
            return Some(hunk.hunk_id.as_str());
        }
    }
    None
}

/// Returns the matching `hunk_id` when `[line_start, line_end]` overlaps a hunk's changed lines
/// (added lines, or the hunk anchor line for pure-deletion hunks).
#[must_use]
pub fn overlaps_changed_hunk(
    file: &AnalyzeFileRequest,
    line_start: u32,
    line_end: u32,
) -> Option<&str> {
    if let Some(id) = overlaps_added_lines(file, line_start, line_end) {
        return Some(id);
    }
    for hunk in &file.hunks {
        if hunk.added_lines.is_empty()
            && !hunk.removed_lines.is_empty()
            && hunk.new_start > 0
            && hunk.new_start >= line_start
            && hunk.new_start <= line_end
        {
            return Some(hunk.hunk_id.as_str());
        }
    }
    None
}

fn format_diagnostic_title(diag: &LspDiagnostic) -> String {
    let first_line = diag.message.lines().next().map_or("", str::trim);
    let prefix = match (&diag.source, &diag.code) {
        (Some(src), Some(code)) => format!("[{src} {code}] "),
        (None, Some(code)) => format!("[{code}] "),
        (Some(src), None) => format!("[{src}] "),
        (None, None) => String::new(),
    };
    let full = format!("{prefix}{first_line}");
    if full.chars().count() > 160 {
        let mut out: String = full.chars().take(157).collect();
        out.push_str("...");
        out
    } else {
        full
    }
}

fn format_diagnostic_explanation(diag: &LspDiagnostic, label: &str) -> String {
    match (&diag.source, &diag.code) {
        (Some(src), Some(code)) => format!("{label} ({src} {code}): {}", diag.message),
        (None, Some(code)) => format!("{label} ({code}): {}", diag.message),
        (Some(src), None) => format!("{label} ({src}): {}", diag.message),
        (None, None) => format!("{label}: {}", diag.message),
    }
}

fn dedup_diagnostics(diags: Vec<LspDiagnostic>) -> Vec<LspDiagnostic> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(diags.len());
    for diag in diags {
        let key = (
            diag.range,
            diag.severity,
            diag.code.clone(),
            diag.message.clone(),
            diag.tags.clone(),
        );
        if seen.insert(key) {
            out.push(diag);
        }
    }
    out
}

fn is_api_symbol_kind(kind: u32) -> bool {
    // LSP SymbolKind: Class(5), Method(6), Property(7), Constructor(9), Enum(10),
    // Interface(11), Function(12), Constant(14), Struct(23).
    matches!(kind, 5 | 6 | 7 | 9 | 10 | 11 | 12 | 14 | 23)
}

fn is_container_symbol_kind(kind: u32) -> bool {
    // Container types (Class=5, Enum=10, Interface=11, Struct=23).
    matches!(kind, 5 | 10 | 11 | 23)
}

fn collect_exported_parent_names(
    file_path: &str,
    symbols: &[LspDocumentSymbol],
    lines: &[&str],
) -> HashSet<String> {
    let empty = HashSet::new();
    let mut exported = HashSet::new();
    for sym in symbols {
        if is_container_symbol_kind(sym.kind)
            && is_public_or_exported(file_path, sym, lines, &empty)
        {
            exported.insert(sym.qualified_name.clone());
        }
    }
    exported
}

fn is_public_or_exported(
    file_path: &str,
    sym: &LspDocumentSymbol,
    lines: &[&str],
    exported_parents: &HashSet<String>,
) -> bool {
    let ext = Path::new(file_path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let sel_line = lines
        .get(sym.selection_range.start.line as usize)
        .copied()
        .unwrap_or("")
        .trim();
    let start_line = lines
        .get(sym.range.start.line as usize)
        .copied()
        .unwrap_or("")
        .trim();
    let header = if sel_line.is_empty() {
        start_line
    } else {
        sel_line
    };

    let parent_exported = sym
        .qualified_name
        .rsplit_once('.')
        .is_some_and(|(parent, _)| exported_parents.contains(parent));

    match ext.as_str() {
        "rs" => has_rust_pub(header) || has_rust_pub(start_line),
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => {
            if header.starts_with("export ")
                || start_line.starts_with("export ")
                || header.contains(" export ")
            {
                return true;
            }
            if parent_exported {
                return !header.starts_with("private ")
                    && !header.starts_with("protected ")
                    && !sym.name.starts_with('#')
                    && !sym.name.starts_with('_');
            }
            false
        }
        "cs" | "java" | "kt" | "kts" | "swift" => {
            contains_word(header, "public")
                || contains_word(header, "protected")
                || contains_word(start_line, "public")
                || contains_word(start_line, "protected")
        }
        "go" => sym
            .name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase()),
        "py" | "pyi" => {
            !sym.name.starts_with('_') || (sym.name.starts_with("__") && sym.name.ends_with("__"))
        }
        _ => !sym.name.starts_with('_') && !contains_word(header, "private"),
    }
}

fn has_rust_pub(line: &str) -> bool {
    if contains_word(line, "pub") {
        return !line.contains("pub(self)") && !line.contains("pub(super)");
    }
    false
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    haystack
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|tok| tok == needle)
}

fn normalize_caller_locations(
    locations: &[crate::lsp::LspLocation],
    decl_uri: &str,
    decl_sel_range: LspRange,
    canonical_root: &Path,
) -> Vec<String> {
    let mut unique: BTreeSet<String> = BTreeSet::new();
    for loc in locations {
        if loc.uri == decl_uri && positions_overlap_declaration(loc.range.start, decl_sel_range) {
            continue;
        }
        let line = loc.range.start.line.saturating_add(1);
        let rel = file_uri_to_path(&loc.uri)
            .and_then(|path| {
                path.strip_prefix(canonical_root)
                    .ok()
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .or_else(|| {
                        path.canonicalize().ok().and_then(|canon| {
                            canon
                                .strip_prefix(canonical_root)
                                .ok()
                                .map(|p| p.to_string_lossy().replace('\\', "/"))
                        })
                    })
            })
            .unwrap_or_else(|| loc.uri.clone());

        unique.insert(format!("{rel}:L{line}"));
    }
    unique.into_iter().collect()
}

fn positions_overlap_declaration(pos: LspPosition, decl_range: LspRange) -> bool {
    let after_start = pos.line > decl_range.start.line
        || (pos.line == decl_range.start.line && pos.character >= decl_range.start.character);
    let before_end = pos.line < decl_range.end.line
        || (pos.line == decl_range.end.line && pos.character <= decl_range.end.character);
    after_start && before_end
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use crate::lsp::{LspDiagnostic, LspPosition, LspRange};
    use crate::protocol::{AnalyzeFileRequest, AnalyzeHunkRequest};

    use super::{BridgeOptions, diagnostic_to_finding, lsp_range_to_1based_lines};

    fn sample_file() -> AnalyzeFileRequest {
        AnalyzeFileRequest {
            path: "src/service.ts".to_owned(),
            old_path: None,
            status: "modified".to_owned(),
            hunks: vec![AnalyzeHunkRequest {
                hunk_id: "hunk-1".to_owned(),
                old_start: 10,
                old_count: 3,
                new_start: 10,
                new_count: 5,
                added_lines: vec![11, 12, 13],
                removed_lines: vec![11],
            }],
            before_content: None,
            after_content: None,
        }
    }

    #[test]
    fn converts_exclusive_end_at_col_zero_to_previous_line() {
        let range = LspRange {
            start: LspPosition {
                line: 4,
                character: 0,
            },
            end: LspPosition {
                line: 5,
                character: 0,
            },
        };
        assert_eq!(lsp_range_to_1based_lines(range), (5, 5));
    }

    #[test]
    fn filters_out_untouched_diagnostics_and_extracts_unnecessary_and_deprecated_tags() {
        let file = sample_file();
        let opts = BridgeOptions::default();

        // Untouched line 40 -> filtered out by hunk_scoped = true.
        let untouched = LspDiagnostic {
            range: LspRange {
                start: LspPosition {
                    line: 39,
                    character: 0,
                },
                end: LspPosition {
                    line: 39,
                    character: 10,
                },
            },
            severity: 1,
            code: Some("TS2322".to_owned()),
            source: Some("ts".to_owned()),
            message: "Pre-existing untouched error".to_owned(),
            tags: Vec::new(),
        };
        assert!(diagnostic_to_finding("lsp", &file, &untouched, &opts).is_none());

        // Hint with Unnecessary tag on added line 12 -> extracted as `lsp.unused-code`.
        let unused = LspDiagnostic {
            range: LspRange {
                start: LspPosition {
                    line: 11,
                    character: 4,
                },
                end: LspPosition {
                    line: 11,
                    character: 12,
                },
            },
            severity: 4,
            code: Some("6133".to_owned()),
            source: Some("ts".to_owned()),
            message: "'temp' is declared but its value is never read.".to_owned(),
            tags: vec![1],
        };
        let finding = diagnostic_to_finding("lsp", &file, &unused, &opts)
            .expect("unnecessary tag on added line must produce finding");
        assert_eq!(finding.rule_id, "lsp.unused-code");
        assert_eq!(finding.line_start, 12);
        assert_eq!(finding.hunk_id.as_deref(), Some("hunk-1"));

        // Hint with Deprecated tag on added line 13 -> extracted as `lsp.deprecated-usage`.
        let deprecated = LspDiagnostic {
            range: LspRange {
                start: LspPosition {
                    line: 12,
                    character: 2,
                },
                end: LspPosition {
                    line: 12,
                    character: 14,
                },
            },
            severity: 4,
            code: None,
            source: Some("ts".to_owned()),
            message: "'oldApi' is deprecated.".to_owned(),
            tags: vec![2],
        };
        let dep_finding = diagnostic_to_finding("lsp", &file, &deprecated, &opts)
            .expect("deprecated tag on added line must produce finding");
        assert_eq!(dep_finding.rule_id, "lsp.deprecated-usage");
        assert_eq!(dep_finding.line_start, 13);
    }

    #[test]
    fn rejects_absolute_and_parent_traversal_file_paths() {
        use std::path::Path;

        let root = Path::new("/tmp/workspace");
        assert!(super::resolve_confined_file_path(root, "/etc/passwd").is_none());
        assert!(super::resolve_confined_file_path(root, "../secret.rs").is_none());
        assert!(super::resolve_confined_file_path(root, "src/../../secret.rs").is_none());
        assert!(super::resolve_confined_file_path(root, "").is_none());
        assert_eq!(
            super::resolve_confined_file_path(root, "./src/order.ts"),
            Some(root.join("src/order.ts"))
        );
    }
}
