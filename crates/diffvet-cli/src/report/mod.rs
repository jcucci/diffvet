//! Deterministic `diffvet check` report formatters (`human`, `json`, `markdown`, `sarif`,
//! `github`) and `--fail-on` severity threshold evaluation.

pub mod github;
pub mod sarif;

use std::collections::BTreeMap;
use std::fmt::Write as _;

use diffvet_core::{
    AnalysisReport, AnalyzerDiagnostic, AnalyzerDiagnosticLevel, AnalyzerMetadata,
    CheckpointResolution, CommentAnchor, FileStatus, Finding, FindingRuleId, FlagReason, HunkId,
    HunkMoveProvenance, MechanicalReason, MoveDirection, MoveKind, MovedBlockKind,
    MovedBlockRecord, ResolutionStatus, ResolutionSummary, ReviewBudget, ReviewGroup,
    ReviewGroupSummary, ReviewLane, RuleSeverity, format_line_anchor, normalize_display_path,
};
use serde::Serialize;

use crate::cli::OutputFormat;

pub use github::format_github;
pub use sarif::format_sarif;

/// Version identifier stamped onto `diffvet check --format json` payloads.
pub const CHECK_JSON_SCHEMA_VERSION: u32 = 1;

/// Returns `true` if any active finding in `report` meets or exceeds `fail_on`.
#[must_use]
pub fn exceeds_threshold(report: &AnalysisReport, fail_on: Option<RuleSeverity>) -> bool {
    let Some(threshold) = fail_on else {
        return false;
    };
    report
        .findings
        .iter()
        .any(|finding| finding.severity >= threshold)
}

/// Formats `report` according to `format`, optionally appending round-2 checkpoint resolution
/// tracking when running with `--since-last`.
///
/// # Errors
/// Returns [`diffvet_core::Error::Io`] if JSON or SARIF serialization fails.
pub fn format_check_report(
    report: &AnalysisReport,
    format: OutputFormat,
    fail_on: Option<RuleSeverity>,
    resolution: Option<&CheckpointResolution>,
) -> diffvet_core::Result<String> {
    match format {
        OutputFormat::Human => Ok(format_human(report, resolution)),
        OutputFormat::Json => format_json(report, fail_on, resolution),
        OutputFormat::Markdown => Ok(format_markdown(report, resolution)),
        OutputFormat::Sarif => format_sarif(report, resolution),
        OutputFormat::Github => Ok(format_github(report)),
    }
}

/// Renders a clean, deterministic plain-text report for terminal and CI log consumption.
#[must_use]
pub fn format_human(report: &AnalysisReport, resolution: Option<&CheckpointResolution>) -> String {
    let budget = &report.budget;
    let groups = report.group_summary();
    let mut out = String::new();

    let _ = writeln!(out, "diffvet check ({})", report.source_label);
    let _ = writeln!(
        out,
        "Files: {} ({} Flagged, {} Core Logic, {} Tests, {} Mechanical) | LOC: +{} / -{} ({:.1}% mechanical)",
        budget.total_files,
        groups.flagged.files,
        groups.core_logic.files,
        groups.tests.files,
        groups.mechanical.files,
        budget.lines_added,
        budget.lines_removed,
        budget.mechanical_pct
    );
    let _ = writeln!(
        out,
        "Findings: {} total ({} error, {} warn, {} info)",
        budget.total_findings, budget.error_findings, budget.warn_findings, budget.info_findings
    );

    if report.findings.is_empty() {
        out.push_str("\nNo agent-smell findings detected.\n");
    } else {
        for group in ordered_finding_groups(report) {
            out.push('\n');
            match &group.lane_header {
                Some(header) => {
                    let _ = writeln!(out, "{} [{header}]", group.path);
                }
                None => {
                    let _ = writeln!(out, "{}", group.path);
                }
            }

            for finding in group.findings {
                let sev_label = severity_upper_padded(finding.severity);
                let anchor =
                    format_line_anchor(&finding.path, finding.line_start, finding.line_end);
                let _ = writeln!(
                    out,
                    "  {sev_label}  {anchor}  [{}]  {}",
                    finding.rule_id, finding.title
                );
                let explanation = finding.explanation.trim();
                if !explanation.is_empty() {
                    let _ = writeln!(out, "         {explanation}");
                }
                let hint = finding.remediation_hint.trim();
                if !hint.is_empty() {
                    let _ = writeln!(out, "         Hint: {hint}");
                }
            }
        }
    }

    if let Some(res) = resolution {
        append_human_checkpoint_resolution(&mut out, res);
    }

    if !report.moved_blocks.is_empty() {
        append_human_moved_blocks(&mut out, &report.moved_blocks);
    }

    if !report.analyzer_metadata.is_empty() {
        append_human_analyzer_metadata(&mut out, &report.analyzer_metadata);
    }

    if !report.analyzer_diagnostics.is_empty() {
        append_human_analyzer_diagnostics(&mut out, &report.analyzer_diagnostics);
    }

    out
}

/// Renders a deterministic, pretty-printed JSON report for CI pipelines and scripting.
///
/// # Errors
/// Returns [`diffvet_core::Error::Io`] if JSON serialization unexpectedly fails.
pub fn format_json(
    report: &AnalysisReport,
    fail_on: Option<RuleSeverity>,
    resolution: Option<&CheckpointResolution>,
) -> diffvet_core::Result<String> {
    let passed = !exceeds_threshold(report, fail_on);
    let groups = report.group_summary();

    let files: Vec<JsonFileAnalysis<'_>> = report
        .files
        .iter()
        .map(|file| JsonFileAnalysis {
            file_index: file.file_index,
            path: normalize_display_path(&file.path),
            old_path: file.old_path.as_deref().map(normalize_display_path),
            status: file.status,
            lane: file.lane,
            group: report.file_group(file),
            flag_reasons: &file.flag_reasons,
            mechanical_reason: file.mechanical_reason,
            finding_indices: &file.finding_indices,
            max_severity: file.max_severity,
            additions: file.additions,
            deletions: file.deletions,
            hunks: file
                .hunks
                .iter()
                .map(|hunk| JsonHunkAnalysis {
                    hunk_index: hunk.hunk_index,
                    hunk_id: &hunk.hunk_id,
                    lane: hunk.lane,
                    group: report.hunk_group(hunk),
                    flag_reasons: &hunk.flag_reasons,
                    mechanical_reason: hunk.mechanical_reason,
                    finding_indices: &hunk.finding_indices,
                    max_severity: hunk.max_severity,
                    additions: hunk.additions,
                    deletions: hunk.deletions,
                    move_provenance: hunk
                        .move_provenance
                        .iter()
                        .map(build_json_hunk_move_provenance)
                        .collect(),
                })
                .collect(),
        })
        .collect();

    let findings: Vec<JsonFinding<'_>> = report
        .findings
        .iter()
        .map(|finding| JsonFinding {
            rule_id: &finding.rule_id,
            severity: finding.severity,
            path: normalize_display_path(&finding.path),
            line_start: finding.line_start,
            line_end: finding.line_end,
            anchor: format_line_anchor(&finding.path, finding.line_start, finding.line_end),
            title: &finding.title,
            explanation: &finding.explanation,
            remediation_hint: &finding.remediation_hint,
            hunk_id: finding.hunk_id.as_ref(),
            analyzer: finding.analyzer.as_deref(),
        })
        .collect();

    let checkpoint_resolution = resolution.map(build_json_checkpoint_resolution);
    let moved_blocks: Vec<JsonMovedBlock<'_>> = report
        .moved_blocks
        .iter()
        .map(build_json_moved_block)
        .collect();

    let payload = CheckJsonReport {
        schema_version: CHECK_JSON_SCHEMA_VERSION,
        source_label: &report.source_label,
        passed,
        fail_on,
        budget: &report.budget,
        groups,
        files,
        findings,
        moved_blocks,
        analyzer_metadata: &report.analyzer_metadata,
        analyzer_diagnostics: &report.analyzer_diagnostics,
        checkpoint_resolution,
    };

    let mut json = serde_json::to_string_pretty(&payload)
        .map_err(|err| diffvet_core::Error::Io(std::io::Error::other(err.to_string())))?;
    json.push('\n');
    Ok(json)
}

/// Renders a GitHub-Flavored Markdown report suited for PR comments and CI job summaries.
#[must_use]
pub fn format_markdown(
    report: &AnalysisReport,
    resolution: Option<&CheckpointResolution>,
) -> String {
    let budget = &report.budget;
    let groups = report.group_summary();
    let mut out = String::new();

    out.push_str("# diffvet Check Report\n\n");
    let _ = writeln!(out, "- **Scope:** `{}`", report.source_label);
    let _ = writeln!(
        out,
        "- **Files:** {} ({} Flagged, {} Core Logic, {} Tests, {} Mechanical) · **LOC:** +{} / -{} ({:.1}% mechanical)",
        budget.total_files,
        groups.flagged.files,
        groups.core_logic.files,
        groups.tests.files,
        groups.mechanical.files,
        budget.lines_added,
        budget.lines_removed,
        budget.mechanical_pct
    );
    let _ = writeln!(
        out,
        "- **Findings:** {} total ({} error, {} warn, {} info)",
        budget.total_findings, budget.error_findings, budget.warn_findings, budget.info_findings
    );

    if report.findings.is_empty() {
        out.push_str("\nNo agent-smell findings detected.\n");
    } else {
        out.push_str("\n## Findings");

        for group in ordered_finding_groups(report) {
            let _ = writeln!(out, "\n\n### `{}`\n", group.path);
            out.push_str("| Severity | Location | Rule | Summary |\n");
            out.push_str("| :--- | :--- | :--- | :--- |\n");

            for finding in &group.findings {
                let anchor =
                    format_line_anchor(&finding.path, finding.line_start, finding.line_end);
                let title = escape_markdown_table_cell(&finding.title);
                let _ = writeln!(
                    out,
                    "| `{}` | `{anchor}` | `{}` | {title} |",
                    finding.severity, finding.rule_id
                );
            }

            let remediations: Vec<(&Finding, &str)> = group
                .findings
                .iter()
                .filter_map(|&finding| {
                    let hint = finding.remediation_hint.trim();
                    (!hint.is_empty()).then_some((finding, hint))
                })
                .collect();

            if !remediations.is_empty() {
                out.push_str("\n#### Remediation Guidance");
                for (finding, hint) in remediations {
                    let anchor =
                        format_line_anchor(&finding.path, finding.line_start, finding.line_end);
                    let _ = write!(out, "\n- `{anchor}` (`{}`): {hint}", finding.rule_id);
                }
            }
        }

        out.push('\n');
    }

    if let Some(res) = resolution {
        append_markdown_checkpoint_resolution(&mut out, res);
    }

    if !report.moved_blocks.is_empty() {
        append_markdown_moved_blocks(&mut out, &report.moved_blocks);
    }

    if !report.analyzer_metadata.is_empty() {
        append_markdown_analyzer_metadata(&mut out, &report.analyzer_metadata);
    }

    if !report.analyzer_diagnostics.is_empty() {
        append_markdown_analyzer_diagnostics(&mut out, &report.analyzer_diagnostics);
    }

    out
}

pub(crate) struct FileFindingGroup<'a> {
    pub(crate) path: String,
    pub(crate) lane_header: Option<String>,
    pub(crate) findings: Vec<&'a Finding>,
}

pub(crate) fn ordered_finding_groups(report: &AnalysisReport) -> Vec<FileFindingGroup<'_>> {
    let mut groups = Vec::new();
    let mut covered = vec![false; report.findings.len()];

    for file in &report.files {
        if file.finding_indices.is_empty() {
            continue;
        }
        let mut findings = Vec::with_capacity(file.finding_indices.len());
        for &idx in &file.finding_indices {
            if let Some(finding) = report.findings.get(idx) {
                covered[idx] = true;
                findings.push(finding);
            }
        }
        if findings.is_empty() {
            continue;
        }

        let lane_header = if file.flag_reasons.is_empty() {
            Some(file.lane.as_str().to_owned())
        } else {
            let reasons: Vec<&str> = file.flag_reasons.iter().map(|r| r.as_str()).collect();
            Some(format!("{}: {}", file.lane, reasons.join(", ")))
        };

        groups.push(FileFindingGroup {
            path: normalize_display_path(&file.path),
            lane_header,
            findings,
        });
    }

    let mut ungrouped: BTreeMap<String, Vec<&Finding>> = BTreeMap::new();
    for (idx, finding) in report.findings.iter().enumerate() {
        if !covered[idx] {
            ungrouped
                .entry(normalize_display_path(&finding.path))
                .or_default()
                .push(finding);
        }
    }
    for (path, findings) in ungrouped {
        groups.push(FileFindingGroup {
            path,
            lane_header: None,
            findings,
        });
    }

    groups
}

const fn severity_upper_padded(severity: RuleSeverity) -> &'static str {
    match severity {
        RuleSeverity::Error => "ERROR",
        RuleSeverity::Warn => "WARN ",
        RuleSeverity::Info => "INFO ",
        RuleSeverity::Off => "OFF  ",
    }
}

fn escape_markdown_table_cell(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('|', "\\|")
}

const fn resolution_upper_padded(status: ResolutionStatus) -> &'static str {
    match status {
        ResolutionStatus::Resolved => "RESOLVED ",
        ResolutionStatus::Modified => "MODIFIED ",
        ResolutionStatus::Unchanged => "UNCHANGED",
    }
}

fn format_comment_location(anchor: &CommentAnchor) -> String {
    anchor
        .format_location()
        .unwrap_or_else(|| "overall".to_owned())
}

fn append_human_checkpoint_resolution(out: &mut String, res: &CheckpointResolution) {
    let _ = writeln!(
        out,
        "\nCheckpoint Resolution ({}): {} resolved, {} modified, {} unchanged",
        res.checkpoint_id, res.summary.resolved, res.summary.modified, res.summary.unchanged
    );

    if res.is_empty() {
        out.push_str("  No previously flagged findings or comments recorded in this checkpoint.\n");
        return;
    }

    if !res.findings.is_empty() {
        out.push_str("\nPrevious Findings:\n");
        for item in &res.findings {
            let status = resolution_upper_padded(item.status);
            let anchor = format_line_anchor(
                &item.finding.path,
                item.finding.line_start,
                item.finding.line_end,
            );
            let _ = writeln!(
                out,
                "  [{status}]  {anchor}  [{}]  {}",
                item.finding.rule_id, item.finding.title
            );
            let _ = writeln!(out, "               {}", item.detail);
        }
    }

    if !res.comments.is_empty() {
        out.push_str("\nPrevious Comments:\n");
        for item in &res.comments {
            let status = resolution_upper_padded(item.status);
            let location = format_comment_location(&item.comment.anchor);
            let first_line = item.comment.body.trim().lines().next().unwrap_or("").trim();
            let _ = writeln!(out, "  [{status}]  {location}  {first_line}");
            let _ = writeln!(out, "               {}", item.detail);
        }
    }
}

fn append_markdown_checkpoint_resolution(out: &mut String, res: &CheckpointResolution) {
    out.push_str("\n## Checkpoint Resolution\n\n");
    let _ = writeln!(out, "- **Baseline Checkpoint:** `{}`", res.checkpoint_id);
    let _ = writeln!(
        out,
        "- **Status Summary:** {} resolved, {} modified, {} unchanged",
        res.summary.resolved, res.summary.modified, res.summary.unchanged
    );

    if res.is_empty() {
        out.push_str("\nNo previously flagged findings or comments recorded in this checkpoint.\n");
        return;
    }

    if !res.findings.is_empty() {
        out.push_str("\n### Previously Flagged Findings\n\n");
        out.push_str("| Status | Location | Rule | Detail |\n");
        out.push_str("| :--- | :--- | :--- | :--- |\n");
        for item in &res.findings {
            let anchor = format_line_anchor(
                &item.finding.path,
                item.finding.line_start,
                item.finding.line_end,
            );
            let detail = escape_markdown_table_cell(&item.detail);
            let _ = writeln!(
                out,
                "| `{}` | `{anchor}` | `{}` | {detail} |",
                item.status, item.finding.rule_id
            );
        }
    }

    if !res.comments.is_empty() {
        out.push_str("\n### Previous Reviewer Comments\n\n");
        out.push_str("| Status | Location | Comment | Detail |\n");
        out.push_str("| :--- | :--- | :--- | :--- |\n");
        for item in &res.comments {
            let location = format_comment_location(&item.comment.anchor);
            let body = escape_markdown_table_cell(&item.comment.body);
            let detail = escape_markdown_table_cell(&item.detail);
            let _ = writeln!(
                out,
                "| `{}` | `{location}` | {body} | {detail} |",
                item.status
            );
        }
    }
}

fn append_human_moved_blocks(out: &mut String, moved_blocks: &[MovedBlockRecord]) {
    let _ = writeln!(out, "\nMoved Code ({}):", moved_blocks.len());
    for item in moved_blocks {
        let kind_tag = match item.kind {
            MoveKind::Exact => "EXACT   ",
            MoveKind::Modified => "MODIFIED",
        };
        let from = item.moved_from_anchor();
        let to = item.moved_to_anchor();
        let summary = item.edit_summary();
        match &item.symbol_name {
            Some(sym) => {
                let _ = writeln!(out, "  [{kind_tag}]  {from} -> {to}  {sym} ({summary})");
            }
            None => {
                let _ = writeln!(out, "  [{kind_tag}]  {from} -> {to}  ({summary})");
            }
        }
    }
}

fn append_markdown_moved_blocks(out: &mut String, moved_blocks: &[MovedBlockRecord]) {
    out.push_str("\n## Moved Code\n\n");
    out.push_str("| Kind | Symbol | From | To | Edits |\n");
    out.push_str("| :--- | :--- | :--- | :--- | :--- |\n");
    for item in moved_blocks {
        let kind = match item.kind {
            MoveKind::Exact => "exact",
            MoveKind::Modified => "modified",
        };
        let symbol = item.symbol_name.as_deref().map_or_else(
            || format!("`{}`", item.block_kind.as_str()),
            |name| format!("`{}`", escape_markdown_table_cell(name)),
        );
        let from = item.moved_from_anchor();
        let to = item.moved_to_anchor();
        let summary = item.edit_summary();
        let _ = writeln!(
            out,
            "| `{kind}` | {symbol} | `{from}` | `{to}` | {summary} |"
        );
    }
}

fn build_json_moved_block(record: &MovedBlockRecord) -> JsonMovedBlock<'_> {
    JsonMovedBlock {
        kind: record.kind,
        block_kind: record.block_kind,
        is_cross_file: record.is_cross_file,
        symbol_name: record.symbol_name.as_deref(),
        moved_from: record.moved_from_anchor(),
        moved_to: record.moved_to_anchor(),
        similarity: record.similarity(),
        edited_lines: record.edited_lines,
    }
}

fn build_json_hunk_move_provenance(prov: &HunkMoveProvenance) -> JsonHunkMoveProvenance<'_> {
    let anchor = prov.counterpart_anchor();
    let (moved_from, moved_to) = match prov.direction {
        MoveDirection::MovedFrom => (Some(anchor), None),
        MoveDirection::MovedTo => (None, Some(anchor)),
    };
    JsonHunkMoveProvenance {
        direction: prov.direction,
        kind: prov.kind,
        block_kind: prov.block_kind,
        moved_from,
        moved_to,
        counterpart_path: normalize_display_path(&prov.counterpart_path),
        counterpart_line_start: prov.counterpart_line_start,
        counterpart_line_end: prov.counterpart_line_end,
        local_line_start: prov.local_line_start,
        local_line_end: prov.local_line_end,
        symbol_name: prov.symbol_name.as_deref(),
        similarity: prov.similarity(),
        edited_lines: prov.edited_lines,
        edited_local_lines: &prov.edited_local_lines,
    }
}

fn append_human_analyzer_metadata(out: &mut String, metadata: &[AnalyzerMetadata]) {
    let _ = writeln!(out, "\nDeep Analyzer Impact ({}):", metadata.len());
    for item in metadata {
        let location = match (item.line_start, item.line_end) {
            (Some(start), Some(end)) => format_line_anchor(&item.path, start, end),
            (Some(start), None) => format_line_anchor(&item.path, start, start),
            _ => normalize_display_path(&item.path),
        };
        let breaking_tag = if item.breaking { " [BREAKING]" } else { "" };
        let _ = writeln!(
            out,
            "  [{}]{breaking_tag}  {location}  {}",
            item.analyzer, item.summary
        );
        if let Some(symbol) = &item.symbol {
            let _ = writeln!(out, "         Symbol: {symbol}");
        }
        if !item.callers.is_empty() {
            let _ = writeln!(out, "         Callers: {}", item.callers.join(", "));
        }
    }
}

fn append_human_analyzer_diagnostics(out: &mut String, diagnostics: &[AnalyzerDiagnostic]) {
    let _ = writeln!(out, "\nAnalyzer Warnings ({}):", diagnostics.len());
    for diag in diagnostics {
        let level = match diag.level {
            AnalyzerDiagnosticLevel::Warn => "WARN",
            AnalyzerDiagnosticLevel::Info => "INFO",
        };
        let _ = writeln!(
            out,
            "  {level}  [{}]  {} ({})",
            diag.analyzer, diag.message, diag.kind
        );
    }
}

fn append_markdown_analyzer_metadata(out: &mut String, metadata: &[AnalyzerMetadata]) {
    out.push_str("\n## Deep Analyzer Impact\n\n");
    out.push_str("| Analyzer | Location | Kind | Summary |\n");
    out.push_str("| :--- | :--- | :--- | :--- |\n");
    for item in metadata {
        let location = match (item.line_start, item.line_end) {
            (Some(start), Some(end)) => format_line_anchor(&item.path, start, end),
            (Some(start), None) => format_line_anchor(&item.path, start, start),
            _ => normalize_display_path(&item.path),
        };
        let summary = escape_markdown_table_cell(&item.summary);
        let _ = writeln!(
            out,
            "| `{}` | `{location}` | `{}` | {summary} |",
            item.analyzer, item.kind
        );
    }
}

fn append_markdown_analyzer_diagnostics(out: &mut String, diagnostics: &[AnalyzerDiagnostic]) {
    out.push_str("\n## Analyzer Warnings\n");
    for diag in diagnostics {
        let _ = writeln!(
            out,
            "- **[{}]** (`{}` / `{}`): {}",
            diag.level, diag.analyzer, diag.kind, diag.message
        );
    }
}

fn build_json_checkpoint_resolution(res: &CheckpointResolution) -> JsonCheckpointResolution<'_> {
    let findings = res
        .findings
        .iter()
        .map(|item| JsonFindingResolution {
            status: item.status,
            rule_id: &item.finding.rule_id,
            severity: item.finding.severity,
            path: normalize_display_path(&item.finding.path),
            line_start: item.finding.line_start,
            line_end: item.finding.line_end,
            anchor: format_line_anchor(
                &item.finding.path,
                item.finding.line_start,
                item.finding.line_end,
            ),
            title: &item.finding.title,
            current_path: item.current_path.as_deref().map(normalize_display_path),
            current_line_span: item.current_line_span,
            detail: &item.detail,
        })
        .collect();

    let comments = res
        .comments
        .iter()
        .map(|item| JsonCommentResolution {
            status: item.status,
            location: format_comment_location(&item.comment.anchor),
            body: &item.comment.body,
            current_path: item.current_path.as_deref().map(normalize_display_path),
            current_line_span: item.current_line_span,
            detail: &item.detail,
        })
        .collect();

    JsonCheckpointResolution {
        checkpoint_id: &res.checkpoint_id,
        checkpoint_tree_sha: &res.checkpoint_tree_sha,
        checkpoint_created_at: &res.checkpoint_created_at,
        checkpoint_branch: res.checkpoint_branch.as_deref(),
        checkpoint_head_sha: res.checkpoint_head_sha.as_deref(),
        summary: res.summary,
        findings,
        comments,
    }
}

#[derive(Debug, Serialize)]
struct CheckJsonReport<'a> {
    schema_version: u32,
    source_label: &'a str,
    passed: bool,
    fail_on: Option<RuleSeverity>,
    budget: &'a ReviewBudget,
    groups: ReviewGroupSummary,
    files: Vec<JsonFileAnalysis<'a>>,
    findings: Vec<JsonFinding<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    moved_blocks: Vec<JsonMovedBlock<'a>>,
    #[serde(skip_serializing_if = "is_empty_slice")]
    analyzer_metadata: &'a [AnalyzerMetadata],
    #[serde(skip_serializing_if = "is_empty_slice")]
    analyzer_diagnostics: &'a [AnalyzerDiagnostic],
    #[serde(skip_serializing_if = "Option::is_none")]
    checkpoint_resolution: Option<JsonCheckpointResolution<'a>>,
}

const fn is_empty_slice<T>(slice: &&[T]) -> bool {
    slice.is_empty()
}

#[derive(Debug, Serialize)]
struct JsonCheckpointResolution<'a> {
    checkpoint_id: &'a str,
    checkpoint_tree_sha: &'a str,
    checkpoint_created_at: &'a str,
    checkpoint_branch: Option<&'a str>,
    checkpoint_head_sha: Option<&'a str>,
    summary: ResolutionSummary,
    findings: Vec<JsonFindingResolution<'a>>,
    comments: Vec<JsonCommentResolution<'a>>,
}

#[derive(Debug, Serialize)]
struct JsonFindingResolution<'a> {
    status: ResolutionStatus,
    rule_id: &'a FindingRuleId,
    severity: RuleSeverity,
    path: String,
    line_start: u32,
    line_end: u32,
    anchor: String,
    title: &'a str,
    current_path: Option<String>,
    current_line_span: Option<(u32, u32)>,
    detail: &'a str,
}

#[derive(Debug, Serialize)]
struct JsonCommentResolution<'a> {
    status: ResolutionStatus,
    location: String,
    body: &'a str,
    current_path: Option<String>,
    current_line_span: Option<(u32, u32)>,
    detail: &'a str,
}

#[derive(Debug, Serialize)]
struct JsonFileAnalysis<'a> {
    file_index: usize,
    path: String,
    old_path: Option<String>,
    status: FileStatus,
    lane: ReviewLane,
    group: ReviewGroup,
    flag_reasons: &'a [FlagReason],
    mechanical_reason: Option<MechanicalReason>,
    finding_indices: &'a [usize],
    max_severity: Option<RuleSeverity>,
    additions: usize,
    deletions: usize,
    hunks: Vec<JsonHunkAnalysis<'a>>,
}

#[derive(Debug, Serialize)]
struct JsonHunkAnalysis<'a> {
    hunk_index: usize,
    hunk_id: &'a HunkId,
    lane: ReviewLane,
    group: ReviewGroup,
    flag_reasons: &'a [FlagReason],
    mechanical_reason: Option<MechanicalReason>,
    finding_indices: &'a [usize],
    max_severity: Option<RuleSeverity>,
    additions: usize,
    deletions: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    move_provenance: Vec<JsonHunkMoveProvenance<'a>>,
}

#[derive(Debug, Serialize)]
struct JsonHunkMoveProvenance<'a> {
    direction: MoveDirection,
    kind: MoveKind,
    block_kind: MovedBlockKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    moved_from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    moved_to: Option<String>,
    counterpart_path: String,
    counterpart_line_start: u32,
    counterpart_line_end: u32,
    local_line_start: u32,
    local_line_end: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    symbol_name: Option<&'a str>,
    similarity: f64,
    edited_lines: usize,
    #[serde(skip_serializing_if = "is_empty_slice")]
    edited_local_lines: &'a [u32],
}

#[derive(Debug, Serialize)]
struct JsonMovedBlock<'a> {
    kind: MoveKind,
    block_kind: MovedBlockKind,
    is_cross_file: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    symbol_name: Option<&'a str>,
    moved_from: String,
    moved_to: String,
    similarity: f64,
    edited_lines: usize,
}

#[derive(Debug, Serialize)]
struct JsonFinding<'a> {
    rule_id: &'a FindingRuleId,
    severity: RuleSeverity,
    path: String,
    line_start: u32,
    line_end: u32,
    anchor: String,
    title: &'a str,
    explanation: &'a str,
    remediation_hint: &'a str,
    hunk_id: Option<&'a HunkId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    analyzer: Option<&'a str>,
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use diffvet_core::ReviewBudget;

    pub fn empty_budget(
        total_findings: usize,
        error: usize,
        warn: usize,
        info: usize,
    ) -> ReviewBudget {
        ReviewBudget {
            total_files: 0,
            flagged_files: 0,
            core_logic_files: 0,
            mechanical_files: 0,
            lines_added: 0,
            lines_removed: 0,
            total_loc_delta: 0,
            flagged_loc: 0,
            core_logic_loc: 0,
            mechanical_loc: 0,
            total_hunks: 0,
            flagged_hunks: 0,
            core_logic_hunks: 0,
            mechanical_hunks: 0,
            reviewable_hunks: 0,
            mechanical_pct: 0.0,
            core_logic_pct: 0.0,
            flagged_pct: 0.0,
            total_findings,
            error_findings: error,
            warn_findings: warn,
            info_findings: info,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use diffvet_core::{AnalysisReport, Finding, RuleId, RuleSeverity};

    use super::test_helpers::empty_budget;
    use super::{escape_markdown_table_cell, exceeds_threshold, format_markdown};

    #[test]
    fn threshold_evaluation_handles_all_severities() {
        let report = AnalysisReport {
            source_label: "working tree".to_owned(),
            findings: vec![Finding {
                rule_id: RuleId::CodeStubOrSleep.into(),
                severity: RuleSeverity::Warn,
                path: PathBuf::from("src/lib.rs"),
                line_start: 2,
                line_end: 2,
                title: "Stub | TODO\nadded".to_owned(),
                explanation: String::new(),
                remediation_hint: "Finish implementation.".to_owned(),
                hunk_id: None,
                analyzer: None,
                category: None,
            }],
            files: Vec::new(),
            budget: empty_budget(1, 0, 1, 0),
            analyzer_metadata: Vec::new(),
            analyzer_diagnostics: Vec::new(),
            moved_blocks: Vec::new(),
        };

        assert!(!exceeds_threshold(&report, None));
        assert!(exceeds_threshold(&report, Some(RuleSeverity::Info)));
        assert!(exceeds_threshold(&report, Some(RuleSeverity::Warn)));
        assert!(!exceeds_threshold(&report, Some(RuleSeverity::Error)));

        // Markdown formatter escapes pipes/newlines and includes ungrouped findings.
        assert_eq!(escape_markdown_table_cell("a | b\nc"), "a \\| b c");
        let md = format_markdown(&report, None);
        assert!(md.contains(
            "| `warn` | `src/lib.rs:L2-L2` | `code.stub-or-sleep` | Stub \\| TODO added |"
        ));
    }
}
