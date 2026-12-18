//! Hunk-scoped `cargo clippy` / `cargo check` execution and compiler/Clippy JSON diagnostic mapping.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::process::Command;

use serde::Deserialize;

use crate::hunks::HunkSpanIndex;
use crate::overlay::prepare_workspace;
use crate::protocol::{
    AnalyzeFileRequest, AnalyzerOptions, RuleCategory, RuleSeverity, SidecarDiagnostic,
    SidecarDiagnosticLevel, SidecarFinding,
};
use crate::test_regions::TestRegionIndex;
use crate::workspace::{DiscoveredWorkspace, map_diagnostic_path_to_repo_rel};

/// Curated high-signal Clippy & rustc lints enabled via `-W` during `cargo clippy` analysis.
const CURATED_CLIPPY_WARN_LINTS: &[&str] = &[
    "clippy::unwrap_used",
    "clippy::expect_used",
    "clippy::panic",
    "clippy::indexing_slicing",
    "clippy::let_underscore_must_use",
    "clippy::drop_non_drop",
    "clippy::await_holding_lock",
    "unsafe_code",
    "dead_code",
    "unused_variables",
    "unused_must_use",
    "unused_assignments",
    "unused_mut",
    "unused_imports",
];

/// Per-file hunk and test-region context needed to scope Cargo diagnostics.
#[derive(Debug)]
pub struct FileDiagnosticContext<'a> {
    /// Hunk index for the changed file.
    pub hunks: &'a HunkSpanIndex,
    /// Test-region index (`#[cfg(test)]`, `#[test]`, `tests/**`, etc.).
    pub test_regions: &'a TestRegionIndex,
}

/// Output from running Cargo analysis on one discovered workspace.
#[derive(Debug, Default)]
pub struct CargoPassOutput {
    /// Hunk-scoped findings produced by rustc and Clippy.
    pub findings: Vec<SidecarFinding>,
    /// Non-fatal operational notices (e.g. fallback from `cargo clippy` to `cargo check`).
    pub diagnostics: Vec<SidecarDiagnostic>,
    /// Normalized repo-relative file paths for which Clippy lint passes completed cleanly.
    pub clippy_covered_files: HashSet<String>,
}

/// Runs scoped `cargo clippy` (or `cargo check` fallback) for only the changed packages in
/// `workspace`, honoring `after_content` snapshots via a non-mutating overlay when needed.
#[must_use]
pub fn run_workspace_cargo_pass(
    workspace: &DiscoveredWorkspace,
    canonical_repo_root: &Path,
    ws_files: &[&AnalyzeFileRequest],
    file_contexts: &BTreeMap<String, FileDiagnosticContext<'_>>,
    options: &AnalyzerOptions,
) -> CargoPassOutput {
    let mut output = CargoPassOutput::default();
    if options.skip_cargo || workspace.changed_packages.is_empty() {
        return output;
    }

    let target_packages: Vec<&str> = workspace
        .changed_packages
        .iter()
        .filter(|pkg_name| {
            workspace
                .packages
                .get(pkg_name.as_str())
                .is_some_and(|p| p.has_prod_target)
        })
        .map(String::as_str)
        .collect();

    if target_packages.is_empty() {
        return output;
    }

    let prepared = match prepare_workspace(workspace, canonical_repo_root, ws_files, options) {
        Ok(prep) => prep,
        Err(err) => {
            output.diagnostics.push(SidecarDiagnostic {
                level: SidecarDiagnosticLevel::Warn,
                message: format!(
                    "Failed to prepare non-mutating workspace overlay for `{}`: {err}; falling back to AST checks.",
                    workspace.workspace_root.display()
                ),
            });
            return output;
        }
    };

    let manifest_path = prepared.exec_workspace_root.join("Cargo.toml");
    let Some(run) = execute_cargo_for_packages(
        &manifest_path,
        &prepared.target_dir,
        &target_packages,
        options,
        &mut output.diagnostics,
    ) else {
        return output;
    };

    let parsed = parse_cargo_json_output(
        &run.stdout,
        &prepared.exec_workspace_root,
        &workspace.workspace_root,
        canonical_repo_root,
        file_contexts,
        options,
    );
    output.findings.extend(parsed.findings);

    if run.used_clippy && parsed.build_succeeded {
        let target_pkg_set: HashSet<&str> = target_packages.iter().copied().collect();
        for (rel_path, pkg_name) in &workspace.file_to_package {
            if target_pkg_set.contains(pkg_name.as_str()) {
                output.clippy_covered_files.insert(rel_path.clone());
            }
        }
    }

    if !run.exit_success && !parsed.saw_error_diagnostic && !parsed.build_succeeded {
        let stderr_summary = summarize_stderr(&run.stderr);
        let detail = if stderr_summary.is_empty() {
            "Cargo exited with a non-zero status without compiler JSON diagnostics".to_owned()
        } else {
            stderr_summary
        };
        output.diagnostics.push(SidecarDiagnostic {
            level: SidecarDiagnosticLevel::Warn,
            message: format!(
                "Cargo analysis failed for workspace `{}`: {detail}; continuing with AST checks.",
                workspace.workspace_root.display()
            ),
        });
    }

    output
}

fn execute_cargo_for_packages(
    manifest_path: &Path,
    target_dir: &Path,
    target_packages: &[&str],
    options: &AnalyzerOptions,
    diagnostics: &mut Vec<SidecarDiagnostic>,
) -> Option<CargoRawOutput> {
    if options.check_clippy {
        match invoke_cargo_clippy(manifest_path, target_dir, target_packages, options) {
            CargoExecResult::Output(exec) => return Some(exec),
            CargoExecResult::ClippyUnavailable(reason) => {
                diagnostics.push(SidecarDiagnostic {
                    level: SidecarDiagnosticLevel::Warn,
                    message: format!(
                        "`cargo clippy` is unavailable ({reason}); falling back to `cargo check` + AST hazard checks."
                    ),
                });
            }
            CargoExecResult::SpawnError(err) => {
                diagnostics.push(SidecarDiagnostic {
                    level: SidecarDiagnosticLevel::Warn,
                    message: format!(
                        "Failed to execute `cargo clippy`: {err}; falling back to AST checks."
                    ),
                });
                return None;
            }
        }
    }

    match invoke_cargo_check(manifest_path, target_dir, target_packages, options) {
        Ok(exec) => Some(exec),
        Err(err) => {
            diagnostics.push(SidecarDiagnostic {
                level: SidecarDiagnosticLevel::Warn,
                message: format!(
                    "Failed to execute `cargo check`: {err}; falling back to AST checks."
                ),
            });
            None
        }
    }
}

struct CargoRawOutput {
    stdout: String,
    stderr: String,
    exit_success: bool,
    used_clippy: bool,
}

enum CargoExecResult {
    Output(CargoRawOutput),
    ClippyUnavailable(String),
    SpawnError(String),
}

fn invoke_cargo_clippy(
    manifest_path: &Path,
    target_dir: &Path,
    packages: &[&str],
    options: &AnalyzerOptions,
) -> CargoExecResult {
    let mut cmd = Command::new("cargo");
    cmd.arg("clippy")
        .arg("--no-deps")
        .arg("--message-format=json")
        .arg("--manifest-path")
        .arg(manifest_path);

    append_package_and_feature_args(&mut cmd, packages, options);

    cmd.arg("--");
    for lint in CURATED_CLIPPY_WARN_LINTS {
        cmd.arg("-W").arg(lint);
    }

    cmd.env("CARGO_TARGET_DIR", target_dir)
        .env("CARGO_TERM_COLOR", "never");

    match cmd.output() {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
            if !out.status.success() && is_clippy_missing_stderr(&stderr) {
                return CargoExecResult::ClippyUnavailable(summarize_stderr(&stderr));
            }
            CargoExecResult::Output(CargoRawOutput {
                stdout,
                stderr,
                exit_success: out.status.success(),
                used_clippy: true,
            })
        }
        Err(err) => CargoExecResult::SpawnError(err.to_string()),
    }
}

fn invoke_cargo_check(
    manifest_path: &Path,
    target_dir: &Path,
    packages: &[&str],
    options: &AnalyzerOptions,
) -> Result<CargoRawOutput, String> {
    let mut cmd = Command::new("cargo");
    cmd.arg("check")
        .arg("--message-format=json")
        .arg("--manifest-path")
        .arg(manifest_path);

    append_package_and_feature_args(&mut cmd, packages, options);

    cmd.env("CARGO_TARGET_DIR", target_dir)
        .env("CARGO_TERM_COLOR", "never");

    let out = cmd.output().map_err(|err| err.to_string())?;
    Ok(CargoRawOutput {
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        exit_success: out.status.success(),
        used_clippy: false,
    })
}

fn append_package_and_feature_args(
    cmd: &mut Command,
    packages: &[&str],
    options: &AnalyzerOptions,
) {
    for pkg in packages {
        cmd.arg("-p").arg(pkg);
    }
    if options.all_features {
        cmd.arg("--all-features");
    }
    if options.no_default_features {
        cmd.arg("--no-default-features");
    }
    if !options.features.is_empty() {
        cmd.arg("--features").arg(options.features.join(","));
    }
    if options.offline {
        cmd.arg("--offline");
    }
}

fn is_clippy_missing_stderr(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("no such command: `clippy`")
        || lower.contains("no such subcommand: `clippy`")
        || lower.contains("clippy` is not installed")
        || lower.contains("component 'clippy'")
}

fn summarize_stderr(stderr: &str) -> String {
    stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(3)
        .collect::<Vec<_>>()
        .join(" | ")
}

#[derive(Debug, Deserialize)]
struct CargoJsonEnvelope {
    reason: String,
    #[serde(default)]
    message: Option<RustcDiagnostic>,
    #[serde(default)]
    success: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct RustcDiagnostic {
    message: String,
    #[serde(default)]
    code: Option<RustcDiagnosticCode>,
    level: String,
    #[serde(default)]
    spans: Vec<RustcSpan>,
    #[serde(default)]
    children: Vec<RustcDiagnostic>,
}

#[derive(Debug, Deserialize)]
struct RustcDiagnosticCode {
    code: String,
}

#[derive(Debug, Deserialize)]
struct RustcSpan {
    file_name: String,
    line_start: u32,
    line_end: u32,
    #[serde(default)]
    is_primary: bool,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    expansion: Option<Box<RustcSpanExpansion>>,
}

#[derive(Debug, Deserialize)]
struct RustcSpanExpansion {
    span: RustcSpan,
}

struct ParsedCargoOutput {
    findings: Vec<SidecarFinding>,
    saw_error_diagnostic: bool,
    build_succeeded: bool,
}

fn parse_cargo_json_output(
    stdout: &str,
    exec_workspace_root: &Path,
    real_workspace_root: &Path,
    canonical_repo_root: &Path,
    file_contexts: &BTreeMap<String, FileDiagnosticContext<'_>>,
    options: &AnalyzerOptions,
) -> ParsedCargoOutput {
    let mut findings = Vec::new();
    let mut saw_error_diagnostic = false;
    let mut build_succeeded = false;

    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(envelope) = serde_json::from_str::<CargoJsonEnvelope>(trimmed) else {
            continue;
        };

        if envelope.reason == "build-finished" {
            if envelope.success == Some(true) {
                build_succeeded = true;
            }
            continue;
        }

        if envelope.reason != "compiler-message" {
            continue;
        }
        let Some(diag) = envelope.message else {
            continue;
        };

        let is_error = diag.level == "error" || diag.level.starts_with("error:");
        let is_warning = diag.level == "warning";
        if is_error && !diag.spans.is_empty() {
            saw_error_diagnostic = true;
        }
        if !is_error && !is_warning {
            continue;
        }

        let Some((rel_path, line_start, line_end, span_label)) = resolve_span_in_changed_files(
            &diag.spans,
            exec_workspace_root,
            real_workspace_root,
            canonical_repo_root,
            file_contexts,
        ) else {
            continue;
        };

        let Some(ctx) = file_contexts.get(&rel_path) else {
            continue;
        };

        let raw_code = diag.code.as_ref().map(|c| c.code.as_str());
        let loc = ResolvedDiagnosticLocation {
            rel_path: &rel_path,
            line_start,
            line_end,
            span_label: span_label.as_deref(),
        };
        if let Some(finding) = map_rustc_diagnostic(&diag, raw_code, is_error, &loc, ctx, options) {
            findings.push(finding);
        }
    }

    ParsedCargoOutput {
        findings,
        saw_error_diagnostic,
        build_succeeded,
    }
}

fn resolve_span_in_changed_files(
    spans: &[RustcSpan],
    exec_workspace_root: &Path,
    real_workspace_root: &Path,
    canonical_repo_root: &Path,
    file_contexts: &BTreeMap<String, FileDiagnosticContext<'_>>,
) -> Option<(String, u32, u32, Option<String>)> {
    // Prefer primary spans first, then secondary spans; for each span walk macro expansion
    // chains outward so macro-expanded lints (e.g. `panic!()`) anchor to the user's call site.
    let ordered = spans
        .iter()
        .filter(|s| s.is_primary)
        .chain(spans.iter().filter(|s| !s.is_primary));

    for span in ordered {
        let mut current = Some(span);
        while let Some(curr) = current {
            if let Some(rel) = map_diagnostic_path_to_repo_rel(
                &curr.file_name,
                exec_workspace_root,
                real_workspace_root,
                canonical_repo_root,
            ) && file_contexts.contains_key(&rel)
            {
                let start = curr.line_start.max(1);
                let end = curr.line_end.max(start);
                return Some((rel, start, end, curr.label.clone()));
            }
            current = curr.expansion.as_deref().map(|exp| &exp.span);
        }
    }
    None
}

struct ResolvedDiagnosticLocation<'a> {
    rel_path: &'a str,
    line_start: u32,
    line_end: u32,
    span_label: Option<&'a str>,
}

fn map_rustc_diagnostic(
    diag: &RustcDiagnostic,
    raw_code: Option<&str>,
    is_error: bool,
    loc: &ResolvedDiagnosticLocation<'_>,
    ctx: &FileDiagnosticContext<'_>,
    options: &AnalyzerOptions,
) -> Option<SidecarFinding> {
    let normalized_code = raw_code.map(strip_clippy_prefix);
    let in_test_region = ctx.test_regions.is_test_span(loc.line_start, loc.line_end);

    if let Some(code) = normalized_code
        && is_unused_lint(code)
    {
        return build_unused_finding(
            diag,
            raw_code,
            code,
            is_error,
            in_test_region,
            loc,
            ctx,
            options,
        );
    }

    if !is_error && normalized_code == Some("unused_unsafe") {
        return None;
    }

    if let Some(code) = normalized_code
        && let Some((default_sev, category)) = curated_review_lint_meta(code)
    {
        return build_curated_finding(
            diag,
            raw_code,
            code,
            default_sev,
            category,
            is_error,
            in_test_region,
            loc,
            ctx,
            options,
        );
    }

    if is_error {
        return build_compiler_error_finding(diag, raw_code, normalized_code, loc, ctx, options);
    }

    if in_test_region
        || (options.hunk_scoped && !ctx.hunks.overlaps_added_lines(loc.line_start, loc.line_end))
    {
        return None;
    }

    let code = normalized_code?;
    let hunk_id = ctx
        .hunks
        .find_hunk_id_for_new_span(loc.line_start, loc.line_end);
    let help = extract_help_hint(diag).unwrap_or_else(|| default_remediation_hint(code));
    Some(SidecarFinding {
        rule_id: format!("rust.{code}"),
        severity: RuleSeverity::Warn,
        path: loc.rel_path.to_owned(),
        line_start: loc.line_start,
        line_end: Some(loc.line_end),
        title: diag.message.clone(),
        explanation: build_explanation(raw_code, &diag.message, loc.span_label),
        remediation_hint: help,
        hunk_id,
        category: Some(RuleCategory::Reliability),
        symbol: None,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "Unused-symbol finding builder maps rustc diagnostic metadata and hunk/test filters"
)]
fn build_unused_finding(
    diag: &RustcDiagnostic,
    raw_code: Option<&str>,
    code: &str,
    is_error: bool,
    in_test_region: bool,
    loc: &ResolvedDiagnosticLocation<'_>,
    ctx: &FileDiagnosticContext<'_>,
    options: &AnalyzerOptions,
) -> Option<SidecarFinding> {
    if !is_error && in_test_region {
        return None;
    }
    if options.hunk_scoped
        && !ctx
            .hunks
            .overlaps_strictly_added_lines(loc.line_start, loc.line_end)
    {
        return None;
    }
    let (severity, category) = if is_error {
        (RuleSeverity::Error, RuleCategory::Reliability)
    } else if code == "unused_must_use" {
        (RuleSeverity::Warn, RuleCategory::Reliability)
    } else {
        (RuleSeverity::Info, RuleCategory::Maintainability)
    };
    let hunk_id = ctx
        .hunks
        .find_hunk_id_for_new_span(loc.line_start, loc.line_end);
    let help = extract_help_hint(diag).unwrap_or_else(|| default_remediation_hint(code));
    Some(SidecarFinding {
        rule_id: "rust.unused-symbol".to_owned(),
        severity,
        path: loc.rel_path.to_owned(),
        line_start: loc.line_start,
        line_end: Some(loc.line_end),
        title: format!("Unused symbol ({code}): {}", diag.message),
        explanation: build_explanation(raw_code, &diag.message, loc.span_label),
        remediation_hint: help,
        hunk_id,
        category: Some(category),
        symbol: None,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "Curated review lint builder maps severity, category, hunk filter, and test suppression"
)]
fn build_curated_finding(
    diag: &RustcDiagnostic,
    raw_code: Option<&str>,
    code: &str,
    default_sev: RuleSeverity,
    category: RuleCategory,
    is_error: bool,
    in_test_region: bool,
    loc: &ResolvedDiagnosticLocation<'_>,
    ctx: &FileDiagnosticContext<'_>,
    options: &AnalyzerOptions,
) -> Option<SidecarFinding> {
    if !is_error && in_test_region {
        return None;
    }
    if options.hunk_scoped && !ctx.hunks.overlaps_added_lines(loc.line_start, loc.line_end) {
        return None;
    }
    let severity = if is_error {
        RuleSeverity::Error
    } else {
        default_sev
    };
    let hunk_id = ctx
        .hunks
        .find_hunk_id_for_new_span(loc.line_start, loc.line_end);
    let help = extract_help_hint(diag).unwrap_or_else(|| default_remediation_hint(code));
    Some(SidecarFinding {
        rule_id: format!("rust.{code}"),
        severity,
        path: loc.rel_path.to_owned(),
        line_start: loc.line_start,
        line_end: Some(loc.line_end),
        title: diag.message.clone(),
        explanation: build_explanation(raw_code, &diag.message, loc.span_label),
        remediation_hint: help,
        hunk_id,
        category: Some(category),
        symbol: None,
    })
}

fn build_compiler_error_finding(
    diag: &RustcDiagnostic,
    raw_code: Option<&str>,
    normalized_code: Option<&str>,
    loc: &ResolvedDiagnosticLocation<'_>,
    ctx: &FileDiagnosticContext<'_>,
    options: &AnalyzerOptions,
) -> Option<SidecarFinding> {
    if options.hunk_scoped && !ctx.hunks.overlaps_new_hunk(loc.line_start, loc.line_end) {
        return None;
    }
    let rule_id = normalized_code.map_or_else(
        || "rust.compiler-error".to_owned(),
        |code| format!("rust.{code}"),
    );
    let hunk_id = ctx
        .hunks
        .find_hunk_id_for_new_span(loc.line_start, loc.line_end);
    let help = extract_help_hint(diag)
        .unwrap_or_else(|| "Fix the Rust compiler error on this changed hunk.".to_owned());
    Some(SidecarFinding {
        rule_id,
        severity: RuleSeverity::Error,
        path: loc.rel_path.to_owned(),
        line_start: loc.line_start,
        line_end: Some(loc.line_end),
        title: diag.message.clone(),
        explanation: build_explanation(raw_code, &diag.message, loc.span_label),
        remediation_hint: help,
        hunk_id,
        category: Some(RuleCategory::Reliability),
        symbol: None,
    })
}

fn strip_clippy_prefix(code: &str) -> &str {
    code.strip_prefix("clippy::").unwrap_or(code)
}

fn is_unused_lint(code: &str) -> bool {
    matches!(
        code,
        "dead_code"
            | "unused_variables"
            | "unused_must_use"
            | "unused_assignments"
            | "unused_mut"
            | "unused_imports"
            | "unreachable_code"
    )
}

fn curated_review_lint_meta(code: &str) -> Option<(RuleSeverity, RuleCategory)> {
    match code {
        "unsafe_code" => Some((RuleSeverity::Error, RuleCategory::Security)),
        "await_holding_lock" => Some((RuleSeverity::Error, RuleCategory::Reliability)),
        "unwrap_used"
        | "expect_used"
        | "panic"
        | "indexing_slicing"
        | "let_underscore_must_use"
        | "drop_non_drop"
        | "dropping_copy_types"
        | "dropping_references" => Some((RuleSeverity::Warn, RuleCategory::Reliability)),
        _ => None,
    }
}

fn extract_help_hint(diag: &RustcDiagnostic) -> Option<String> {
    diag.children
        .iter()
        .filter(|child| child.level == "help")
        .map(|child| child.message.trim())
        .find(|msg| !msg.is_empty() && !msg.starts_with("for further information visit "))
        .map(str::to_owned)
}

fn build_explanation(raw_code: Option<&str>, message: &str, span_label: Option<&str>) -> String {
    let prefix = raw_code.map_or_else(String::new, |c| format!("[{c}] "));
    match span_label.map(str::trim).filter(|l| !l.is_empty()) {
        Some(label) if !message.contains(label) => format!("{prefix}{message} ({label})"),
        _ => format!("{prefix}{message}"),
    }
}

fn default_remediation_hint(code: &str) -> String {
    match code {
        "unwrap_used" => {
            "Propagate the error with `?` or handle the `None`/`Err` case explicitly instead of calling `.unwrap()` in production code.".to_owned()
        }
        "expect_used" => {
            "Return a structured error with `?` or handle the fallible value explicitly instead of panicking with `.expect()`.".to_owned()
        }
        "panic" => {
            "Return a `Result` error instead of panicking in production code.".to_owned()
        }
        "indexing_slicing" => {
            "Use `.get(...)` with explicit bounds handling instead of panicking slice indexing.".to_owned()
        }
        "let_underscore_must_use" => {
            "Handle the `#[must_use]` result explicitly (or document why discarding it is safe).".to_owned()
        }
        "drop_non_drop" | "dropping_copy_types" | "dropping_references" => {
            "Remove the no-op `drop(...)` call on a `Copy`/non-`Drop` value, or drop the intended owning resource.".to_owned()
        }
        "await_holding_lock" => {
            "Drop the mutex/lock guard before `.await`, or switch to an async-aware lock.".to_owned()
        }
        "unsafe_code" => {
            "Avoid `unsafe` when a safe abstraction exists; otherwise audit all safety invariants and document a `// SAFETY:` justification.".to_owned()
        }
        "unused_must_use" => {
            "Inspect or propagate the `#[must_use]` return value (e.g. with `?`) instead of silently ignoring it.".to_owned()
        }
        "dead_code" | "unused_variables" | "unused_imports" | "unused_assignments" | "unused_mut" => {
            "Remove the newly introduced unused code/binding, or wire it into the intended execution path.".to_owned()
        }
        _ => "Address the Rust compiler/Clippy diagnostic on this changed hunk.".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::{FileDiagnosticContext, parse_cargo_json_output};
    use crate::hunks::HunkSpanIndex;
    use crate::protocol::{AnalyzeHunkRequest, AnalyzerOptions, RuleCategory, RuleSeverity};
    use crate::test_regions::TestRegionIndex;

    #[test]
    fn maps_macro_expanded_panic_and_filters_test_regions() {
        let json_lines = [
            r#"{"reason":"compiler-message","message":{"message":"`panic` should not be present in production","code":{"code":"clippy::panic"},"level":"warning","spans":[{"file_name":"/rustc/core/src/panicking.rs","line_start":1,"line_end":1,"is_primary":true,"expansion":{"span":{"file_name":"crates/app/src/lib.rs","line_start":5,"line_end":5,"is_primary":true,"expansion":null}}}],"children":[]}}"#,
            r#"{"reason":"compiler-message","message":{"message":"used `unwrap()` on an `Option` value","code":{"code":"clippy::unwrap_used"},"level":"warning","spans":[{"file_name":"crates/app/src/lib.rs","line_start":14,"line_end":14,"is_primary":true,"expansion":null}],"children":[]}}"#,
            r#"{"reason":"compiler-message","message":{"message":"unused variable: `tmp`","code":{"code":"unused_variables"},"level":"warning","spans":[{"file_name":"crates/app/src/lib.rs","line_start":6,"line_end":6,"is_primary":true,"expansion":null}],"children":[]}}"#,
            r#"{"reason":"build-finished","success":true}"#,
        ]
        .join("\n");

        let src = r#"
pub fn prod() {
    let x = 1;
    if x == 0 {
        panic!("boom");
        let tmp = 2;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn t() {
        let _ = Some(1).unwrap();
    }
}
"#;
        let parsed = syn::parse_file(src).expect("valid rust");
        let test_regions = TestRegionIndex::build("crates/app/src/lib.rs", Some(&parsed));
        let hunks = HunkSpanIndex::from_hunks(&[AnalyzeHunkRequest {
            hunk_id: "h_prod".to_owned(),
            old_start: 1,
            old_count: 1,
            new_start: 1,
            new_count: 16,
            added_lines: vec![5, 6, 14],
            removed_lines: vec![],
        }]);

        let mut ctxs = BTreeMap::new();
        ctxs.insert(
            "crates/app/src/lib.rs".to_owned(),
            FileDiagnosticContext {
                hunks: &hunks,
                test_regions: &test_regions,
            },
        );

        let root = Path::new("/repo");
        let result = parse_cargo_json_output(
            &json_lines,
            root,
            root,
            root,
            &ctxs,
            &AnalyzerOptions::default(),
        );

        assert!(result.build_succeeded);
        assert_eq!(result.findings.len(), 2);
        assert!(result.findings.iter().any(|f| {
            f.rule_id == "rust.panic"
                && f.line_start == 5
                && f.severity == RuleSeverity::Warn
                && f.category == Some(RuleCategory::Reliability)
        }));
        assert!(result.findings.iter().any(|f| {
            f.rule_id == "rust.unused-symbol"
                && f.line_start == 6
                && f.severity == RuleSeverity::Info
        }));
        // Line 14 is inside `#[cfg(test)]`, so `clippy::unwrap_used` must be suppressed.
        assert!(!result.findings.iter().any(|f| f.line_start == 14));
    }
}
