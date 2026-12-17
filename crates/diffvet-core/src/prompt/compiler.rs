//! Deterministic Markdown prompt compiler for AIDLC review gates.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::config::aidlc::DEFAULT_APPROVE_PROMPT;
use crate::config::{AidlcConfig, FindingRuleId, RuleId, RuleSeverity};
use crate::prompt::{
    CommentAnchor, CompiledPrompt, DiffScopeSummary, GateVerdict, PromptInput, ReviewComment,
    normalize_display_path, normalize_line_span,
};
use crate::rules::Finding;

/// Compiles a deterministic AIDLC review gate prompt from `input` and `[aidlc]` configuration.
///
/// - For [`GateVerdict::Approve`], emits the resolved `[aidlc].approve_prompt`.
/// - For [`GateVerdict::RequestChanges`], emits structured Markdown containing:
///   1. Configurable header and diff scope summary,
///   2. Deduplicated confirmed automated findings grouped by file with exact `path:Lstart-Lend`
///      anchors, rule metadata, and remediation guidance,
///   3. Deduplicated reviewer-authored overall, file, hunk, and line-range comments anchored to
///      exact `path:Lstart-Lend` coordinates (with optional fenced code snippets), and
///   4. Configurable closing instruction.
#[must_use]
pub fn compile_prompt(input: &PromptInput, config: &AidlcConfig) -> CompiledPrompt {
    match input.verdict {
        GateVerdict::Approve => compile_approve_prompt(input, config),
        GateVerdict::RequestChanges => compile_request_changes_prompt(input, config),
    }
}

fn compile_approve_prompt(input: &PromptInput, config: &AidlcConfig) -> CompiledPrompt {
    let trimmed = config.approve_prompt.trim();
    let body = if trimmed.is_empty() {
        DEFAULT_APPROVE_PROMPT
    } else {
        trimmed
    };
    CompiledPrompt {
        verdict: GateVerdict::Approve,
        scope_label: normalized_scope_label(&input.scope_label),
        markdown: format!("{body}\n"),
        finding_count: 0,
        comment_count: 0,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct FindingDedupKey {
    path: String,
    line_start: u32,
    line_end: u32,
    rule_id: FindingRuleId,
    title: String,
    remediation: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NormalizedFinding {
    path: String,
    line_start: u32,
    line_end: u32,
    severity: RuleSeverity,
    rule_id: FindingRuleId,
    title: String,
    remediation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct NormalizedOverallComment {
    body: String,
    snippet: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum FileCommentLocation {
    File,
    Lines { line_start: u32, line_end: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct NormalizedFileComment {
    location: FileCommentLocation,
    body: String,
    snippet: Option<String>,
}

fn compile_request_changes_prompt(input: &PromptInput, config: &AidlcConfig) -> CompiledPrompt {
    let scope_label = normalized_scope_label(&input.scope_label);
    let grouped_findings = collect_grouped_findings(&input.findings, &input.remediation_overrides);
    let (overall_comments, file_comments) = collect_grouped_comments(&input.comments);

    let finding_count: usize = grouped_findings.values().map(Vec::len).sum();
    let comment_count: usize =
        overall_comments.len() + file_comments.values().map(BTreeSet::len).sum::<usize>();

    let mut sections: Vec<String> = Vec::new();

    let header = config.request_changes_header.trim();
    if !header.is_empty() {
        sections.push(header.to_owned());
    }

    sections.push(format_scope_line(&scope_label, input.diff_summary));

    if finding_count > 0 {
        sections.push(render_findings_section(&grouped_findings));
    }

    if comment_count > 0 {
        sections.push(render_comments_section(&overall_comments, &file_comments));
    }

    let footer = config.request_changes_footer.trim();
    if !footer.is_empty() {
        sections.push(footer.to_owned());
    }

    let mut markdown = sections.join("\n\n");
    markdown.push('\n');

    CompiledPrompt {
        verdict: GateVerdict::RequestChanges,
        scope_label,
        markdown,
        finding_count,
        comment_count,
    }
}

fn normalized_scope_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "working tree".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn format_scope_line(scope_label: &str, summary: Option<DiffScopeSummary>) -> String {
    match summary {
        Some(stats) => {
            let file_word = if stats.files_changed == 1 {
                "file"
            } else {
                "files"
            };
            format!(
                "**Scope:** `{scope_label}` ({} {file_word} changed, +{} / -{})",
                stats.files_changed, stats.lines_added, stats.lines_removed
            )
        }
        None => format!("**Scope:** `{scope_label}`"),
    }
}

fn collect_grouped_findings(
    findings: &[Finding],
    overrides: &BTreeMap<RuleId, String>,
) -> BTreeMap<String, Vec<NormalizedFinding>> {
    let mut deduped: BTreeMap<FindingDedupKey, NormalizedFinding> = BTreeMap::new();

    for finding in findings {
        let path = normalize_display_path(&finding.path);
        let (line_start, line_end) = normalize_line_span(finding.line_start, finding.line_end);
        let title = normalize_inline_text(&finding.title);
        let remediation = finding
            .rule_id
            .as_builtin()
            .and_then(|builtin| overrides.get(&builtin))
            .map(|text| normalize_inline_text(text))
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| normalize_inline_text(&finding.remediation_hint));

        let key = FindingDedupKey {
            path: path.clone(),
            line_start,
            line_end,
            rule_id: finding.rule_id.clone(),
            title: title.clone(),
            remediation: remediation.clone(),
        };

        let candidate = NormalizedFinding {
            path,
            line_start,
            line_end,
            severity: finding.severity,
            rule_id: finding.rule_id.clone(),
            title,
            remediation,
        };

        deduped
            .entry(key)
            .and_modify(|existing| {
                if candidate.severity > existing.severity {
                    existing.severity = candidate.severity;
                }
            })
            .or_insert(candidate);
    }

    let mut grouped: BTreeMap<String, Vec<NormalizedFinding>> = BTreeMap::new();
    for item in deduped.into_values() {
        grouped.entry(item.path.clone()).or_default().push(item);
    }

    for items in grouped.values_mut() {
        items.sort_by(|a, b| {
            a.line_start
                .cmp(&b.line_start)
                .then_with(|| a.line_end.cmp(&b.line_end))
                .then_with(|| Reverse(a.severity).cmp(&Reverse(b.severity)))
                .then_with(|| a.rule_id.cmp(&b.rule_id))
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| a.remediation.cmp(&b.remediation))
        });
    }

    grouped
}

fn collect_grouped_comments(
    comments: &[ReviewComment],
) -> (
    BTreeSet<NormalizedOverallComment>,
    BTreeMap<String, BTreeSet<NormalizedFileComment>>,
) {
    let mut overall = BTreeSet::new();
    let mut by_file: BTreeMap<String, BTreeSet<NormalizedFileComment>> = BTreeMap::new();

    for comment in comments {
        let body = normalize_multiline_text(&comment.body);
        if body.is_empty() {
            continue;
        }
        let snippet = comment
            .snippet
            .as_deref()
            .map(normalize_snippet)
            .filter(|text| !text.is_empty());

        match &comment.anchor {
            CommentAnchor::Overall => {
                overall.insert(NormalizedOverallComment { body, snippet });
            }
            CommentAnchor::File { path } => {
                let path_str = normalize_display_path(path);
                by_file
                    .entry(path_str)
                    .or_default()
                    .insert(NormalizedFileComment {
                        location: FileCommentLocation::File,
                        body,
                        snippet,
                    });
            }
            CommentAnchor::Hunk {
                path,
                line_start,
                line_end,
                ..
            }
            | CommentAnchor::LineRange {
                path,
                line_start,
                line_end,
            } => {
                let path_str = normalize_display_path(path);
                let (start, end) = normalize_line_span(*line_start, *line_end);
                by_file
                    .entry(path_str)
                    .or_default()
                    .insert(NormalizedFileComment {
                        location: FileCommentLocation::Lines {
                            line_start: start,
                            line_end: end,
                        },
                        body,
                        snippet,
                    });
            }
        }
    }

    (overall, by_file)
}

fn render_findings_section(grouped: &BTreeMap<String, Vec<NormalizedFinding>>) -> String {
    let mut out = String::from("## Confirmed Automated Findings");

    for (path, items) in grouped {
        let _ = write!(out, "\n\n### `{path}`");
        for item in items {
            let _ = write!(
                out,
                "\n- `{}:L{}-L{}` **[{}]** (`{}`): {}",
                item.path, item.line_start, item.line_end, item.severity, item.rule_id, item.title
            );
            if !item.remediation.is_empty() {
                let _ = write!(out, "\n  - Remediation: {}", item.remediation);
            }
        }
    }

    out
}

fn render_comments_section(
    overall: &BTreeSet<NormalizedOverallComment>,
    by_file: &BTreeMap<String, BTreeSet<NormalizedFileComment>>,
) -> String {
    let mut out = String::from("## Reviewer Feedback");

    if !overall.is_empty() {
        out.push_str("\n\n### Overall");
        for comment in overall {
            append_bullet_body(&mut out, None, &comment.body);
            if let Some(snippet) = &comment.snippet {
                append_indented_snippet(&mut out, snippet);
            }
        }
    }

    for (path, comments) in by_file {
        let _ = write!(out, "\n\n### `{path}`");
        for comment in comments {
            let prefix = match comment.location {
                FileCommentLocation::File => format!("`{path}` (file)"),
                FileCommentLocation::Lines {
                    line_start,
                    line_end,
                } => format!("`{path}:L{line_start}-L{line_end}`"),
            };
            append_bullet_body(&mut out, Some(&prefix), &comment.body);
            if let Some(snippet) = &comment.snippet {
                append_indented_snippet(&mut out, snippet);
            }
        }
    }

    out
}

fn append_bullet_body(out: &mut String, prefix: Option<&str>, body: &str) {
    let mut lines = body.lines();
    let first = lines.next().unwrap_or("");
    match prefix {
        Some(anchor) => {
            let _ = write!(out, "\n- {anchor}: {first}");
        }
        None => {
            let _ = write!(out, "\n- {first}");
        }
    }

    for line in lines {
        if line.is_empty() {
            out.push('\n');
        } else {
            let _ = write!(out, "\n  {line}");
        }
    }
}

fn append_indented_snippet(out: &mut String, snippet: &str) {
    let fence = code_fence_for(snippet);
    let _ = write!(out, "\n  {fence}");
    for line in snippet.lines() {
        if line.is_empty() {
            out.push('\n');
        } else {
            let _ = write!(out, "\n  {line}");
        }
    }
    let _ = write!(out, "\n  {fence}");
}

/// Picks a backtick fence strictly longer than any contiguous backtick run inside `content`.
fn code_fence_for(content: &str) -> String {
    let mut max_run = 0usize;
    let mut current_run = 0usize;
    for ch in content.chars() {
        if ch == '`' {
            current_run += 1;
            max_run = max_run.max(current_run);
        } else {
            current_run = 0;
        }
    }
    "`".repeat(max_run.max(2) + 1)
}

fn normalize_inline_text(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn normalize_multiline_text(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    normalized
        .trim()
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
}

fn normalize_snippet(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.lines().map(str::trim_end).collect();
    let first = lines.iter().position(|line| !line.trim().is_empty());
    let last = lines.iter().rposition(|line| !line.trim().is_empty());
    match (first, last) {
        (Some(start), Some(end)) => lines[start..=end].join("\n"),
        _ => String::new(),
    }
}
