//! End-to-end Rust deep analysis orchestration combining Cargo/Clippy diagnostics,
//! public API contract drift detection, cross-crate caller impact, and AST fallback checks.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::Instant;

use crate::api_diff::{ApiBreakingChange, detect_breaking_changes};
use crate::ast_hazards::detect_ast_hazards;
use crate::caller_impact::{CallerImpact, WorkspaceCallerScanner};
use crate::cargo_runner::{FileDiagnosticContext, run_workspace_cargo_pass};
use crate::hunks::HunkSpanIndex;
use crate::protocol::{
    AnalyzeFileRequest, AnalyzeRequest, AnalyzerOptions, FileStatus, RuleCategory, RuleSeverity,
    SidecarDiagnostic, SidecarFinding, SidecarMetadata, normalize_rel_path, sanitize_safe_rel_path,
};
use crate::test_regions::TestRegionIndex;
use crate::workspace::discover_workspaces;

/// Complete output of analyzing one [`AnalyzeRequest`].
#[derive(Debug, Default)]
pub struct AnalysisResult {
    /// Normalized findings ready to stream as `type = "finding"` NDJSON records.
    pub findings: Vec<SidecarFinding>,
    /// Public API impact metadata ready to stream as `type = "metadata"` NDJSON records.
    pub metadata: Vec<SidecarMetadata>,
    /// Non-fatal operational diagnostics ready to stream as `type = "diagnostic"` NDJSON records.
    pub diagnostics: Vec<SidecarDiagnostic>,
    /// Count of `.rs` files analyzed.
    pub files_analyzed: usize,
    /// Measured wall-clock duration in milliseconds.
    pub duration_ms: u64,
}

struct PreparedFile<'a> {
    req: &'a AnalyzeFileRequest,
    rel_path: String,
    hunks: HunkSpanIndex,
    before_syntax: Option<syn::File>,
    after_syntax: Option<syn::File>,
    test_regions: TestRegionIndex,
}

/// Executes all deep Rust analysis passes for `request`.
#[must_use]
pub fn analyze_request(request: &AnalyzeRequest) -> AnalysisResult {
    let started = Instant::now();
    let mut result = AnalysisResult::default();

    let rust_files: Vec<&AnalyzeFileRequest> = request
        .files
        .iter()
        .filter(|f| is_rust_path(&f.path) && f.status != FileStatus::Binary)
        .collect();

    if rust_files.is_empty() {
        result.duration_ms = elapsed_ms(started);
        return result;
    }

    let options = AnalyzerOptions::from_map(&request.options);
    let repo_root_path = Path::new(&request.repo_root);
    let canonical_repo_root = repo_root_path
        .canonicalize()
        .unwrap_or_else(|_| repo_root_path.to_path_buf());

    let (prepared_files, overlay_contents) = prepare_files(&rust_files, &canonical_repo_root);
    result.files_analyzed = prepared_files.len();

    let discovery = discover_workspaces(&canonical_repo_root, &rust_files);
    result.diagnostics.extend(discovery.diagnostics.clone());

    let clippy_covered_files = run_cargo_passes(
        &discovery,
        &rust_files,
        &prepared_files,
        &canonical_repo_root,
        &options,
        &mut result,
    );

    run_api_and_ast_passes(
        &discovery,
        &prepared_files,
        &overlay_contents,
        &clippy_covered_files,
        &canonical_repo_root,
        &options,
        &mut result,
    );

    dedup_and_sort_findings(&mut result.findings);
    sort_metadata(&mut result.metadata);
    result.duration_ms = elapsed_ms(started);
    result
}

fn prepare_files<'a>(
    rust_files: &[&'a AnalyzeFileRequest],
    canonical_repo_root: &Path,
) -> (Vec<PreparedFile<'a>>, HashMap<String, String>) {
    let mut prepared_files = Vec::with_capacity(rust_files.len());
    let mut overlay_contents = HashMap::new();

    for &file in rust_files {
        let rel_path = normalize_rel_path(&file.path);
        let hunks = HunkSpanIndex::from_hunks(&file.hunks);

        let before_syntax = file
            .before_content
            .as_deref()
            .and_then(|src| syn::parse_file(src).ok());

        let after_source = if file.status == FileStatus::Deleted {
            None
        } else if let Some(after) = &file.after_content {
            Some(after.clone())
        } else {
            sanitize_safe_rel_path(&file.path)
                .and_then(|safe_rel| fs::read_to_string(canonical_repo_root.join(safe_rel)).ok())
        };

        if let Some(src) = &after_source {
            overlay_contents.insert(rel_path.clone(), src.clone());
        }

        let after_syntax = after_source
            .as_deref()
            .and_then(|src| syn::parse_file(src).ok());
        let test_regions = TestRegionIndex::build(&rel_path, after_syntax.as_ref());

        prepared_files.push(PreparedFile {
            req: file,
            rel_path,
            hunks,
            before_syntax,
            after_syntax,
            test_regions,
        });
    }

    (prepared_files, overlay_contents)
}

fn run_cargo_passes(
    discovery: &crate::workspace::WorkspaceDiscovery,
    rust_files: &[&AnalyzeFileRequest],
    prepared_files: &[PreparedFile<'_>],
    canonical_repo_root: &Path,
    options: &AnalyzerOptions,
    result: &mut AnalysisResult,
) -> HashSet<String> {
    let file_contexts: BTreeMap<String, FileDiagnosticContext<'_>> = prepared_files
        .iter()
        .map(|pf| {
            (
                pf.rel_path.clone(),
                FileDiagnosticContext {
                    hunks: &pf.hunks,
                    test_regions: &pf.test_regions,
                },
            )
        })
        .collect();

    let mut clippy_covered_files = HashSet::new();
    for ws in &discovery.workspaces {
        let ws_files: Vec<&AnalyzeFileRequest> = rust_files
            .iter()
            .copied()
            .filter(|f| {
                ws.file_to_package
                    .contains_key(&normalize_rel_path(&f.path))
            })
            .collect();

        if ws_files.is_empty() {
            continue;
        }

        let cargo_out =
            run_workspace_cargo_pass(ws, canonical_repo_root, &ws_files, &file_contexts, options);
        result.diagnostics.extend(cargo_out.diagnostics);
        result.findings.extend(cargo_out.findings);
        clippy_covered_files.extend(cargo_out.clippy_covered_files);
    }
    clippy_covered_files
}

fn run_api_and_ast_passes(
    discovery: &crate::workspace::WorkspaceDiscovery,
    prepared_files: &[PreparedFile<'_>],
    overlay_contents: &HashMap<String, String>,
    clippy_covered_files: &HashSet<String>,
    canonical_repo_root: &Path,
    options: &AnalyzerOptions,
    result: &mut AnalysisResult,
) {
    let mut caller_scanner = WorkspaceCallerScanner::new(overlay_contents);

    for pf in prepared_files {
        let owner = discovery.find_owner(&pf.rel_path);
        let crate_prefix = owner.map(|(_, pkg)| pkg.crate_ident.as_str());
        let is_deleted = pf.req.status == FileStatus::Deleted;

        if !pf.test_regions.is_whole_file_test() {
            let api_changes = detect_breaking_changes(
                pf.before_syntax.as_ref(),
                pf.after_syntax.as_ref(),
                crate_prefix,
                &pf.hunks,
                options.include_pub_crate,
                is_deleted,
            );

            for change in api_changes {
                let impact = if options.caller_impact {
                    caller_scanner.find_impact(&change, &pf.rel_path, canonical_repo_root, owner)
                } else {
                    CallerImpact::default()
                };
                let (finding, meta) = build_api_breaking_records(
                    &pf.rel_path,
                    &change,
                    impact,
                    owner.map(|(_, pkg)| pkg.name.as_str()),
                );
                result.findings.push(finding);
                result.metadata.push(meta);
            }
        }

        if !clippy_covered_files.contains(&pf.rel_path)
            && let Some(after_syntax) = pf.after_syntax.as_ref()
        {
            let ast_findings = detect_ast_hazards(
                &pf.rel_path,
                after_syntax,
                &pf.hunks,
                &pf.test_regions,
                options.hunk_scoped,
            );
            result.findings.extend(ast_findings);
        }
    }
}

fn build_api_breaking_records(
    rel_path: &str,
    change: &ApiBreakingChange,
    impact: CallerImpact,
    crate_name: Option<&str>,
) -> (SidecarFinding, SidecarMetadata) {
    let caller_note = format_caller_summary(&impact);
    let explanation = if impact.caller_count > 0 {
        format!("{} {caller_note}", change.explanation)
    } else {
        change.explanation.clone()
    };

    let finding = SidecarFinding {
        rule_id: "rust.api-breaking-change".to_owned(),
        severity: RuleSeverity::Error,
        path: rel_path.to_owned(),
        line_start: change.line_start,
        line_end: Some(change.line_end),
        title: change.title.clone(),
        explanation,
        remediation_hint: change.remediation_hint.clone(),
        hunk_id: change.hunk_id.clone(),
        category: Some(RuleCategory::Contract),
        symbol: Some(change.symbol.clone()),
    };

    let mut attributes = BTreeMap::new();
    attributes.insert(
        "change_kind".to_owned(),
        serde_json::Value::String(change.change_kind.as_str().to_owned()),
    );
    attributes.insert(
        "item_kind".to_owned(),
        serde_json::Value::String(change.kind.as_str().to_owned()),
    );
    attributes.insert(
        "visibility_before".to_owned(),
        serde_json::Value::String(change.visibility_before.label().to_owned()),
    );
    attributes.insert(
        "visibility_after".to_owned(),
        serde_json::Value::String(change.visibility_after.label().to_owned()),
    );
    if let Some(pkg) = crate_name {
        attributes.insert(
            "crate".to_owned(),
            serde_json::Value::String(pkg.to_owned()),
        );
    }
    if !impact.affected_crates.is_empty() {
        attributes.insert(
            "affected_crates".to_owned(),
            serde_json::Value::Array(
                impact
                    .affected_crates
                    .iter()
                    .cloned()
                    .map(serde_json::Value::String)
                    .collect(),
            ),
        );
    }

    let summary = if impact.caller_count > 0 {
        format!("{} ({caller_note})", change.title)
    } else {
        format!("{} (no workspace callers detected)", change.title)
    };

    let metadata = SidecarMetadata {
        kind: "public_api_impact".to_owned(),
        path: rel_path.to_owned(),
        line_start: Some(change.line_start),
        line_end: Some(change.line_end),
        hunk_id: change.hunk_id.clone(),
        symbol: Some(change.symbol.clone()),
        summary,
        caller_count: Some(impact.caller_count),
        callers: impact.callers,
        breaking: true,
        attributes,
    };

    (finding, metadata)
}

fn format_caller_summary(impact: &CallerImpact) -> String {
    let noun = if impact.caller_count == 1 {
        "workspace caller"
    } else {
        "workspace callers"
    };
    if impact.affected_crates.is_empty() {
        format!("{} {noun} impacted", impact.caller_count)
    } else {
        let crates = impact
            .affected_crates
            .iter()
            .map(|c| format!("`{c}`"))
            .collect::<Vec<_>>()
            .join(", ");
        format!("{} {noun} impacted across {crates}", impact.caller_count)
    }
}

fn dedup_and_sort_findings(findings: &mut Vec<SidecarFinding>) {
    let mut best_by_key: HashMap<(String, u32, String, Option<String>), SidecarFinding> =
        HashMap::new();
    for finding in findings.drain(..) {
        let key = (
            finding.path.clone(),
            finding.line_start,
            finding.rule_id.clone(),
            finding.symbol.clone(),
        );
        match best_by_key.get_mut(&key) {
            Some(existing) => {
                if finding.severity > existing.severity {
                    *existing = finding;
                }
            }
            None => {
                best_by_key.insert(key, finding);
            }
        }
    }

    *findings = best_by_key.into_values().collect();
    findings.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then_with(|| a.line_start.cmp(&b.line_start))
            .then_with(|| a.line_end.cmp(&b.line_end))
            .then_with(|| a.rule_id.cmp(&b.rule_id))
            .then_with(|| a.symbol.cmp(&b.symbol))
            .then_with(|| a.title.cmp(&b.title))
    });
}

fn sort_metadata(metadata: &mut [SidecarMetadata]) {
    metadata.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then_with(|| a.line_start.cmp(&b.line_start))
            .then_with(|| a.symbol.cmp(&b.symbol))
            .then_with(|| a.kind.cmp(&b.kind))
    });
}

fn is_rust_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"))
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}
