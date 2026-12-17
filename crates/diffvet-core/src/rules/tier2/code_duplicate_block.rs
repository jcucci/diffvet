//! Tier 2 rule: `code.duplicate-block` — newly added functions or blocks duplicating existing code.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use diffvet_langs::{BlockFingerprint, TextSpan};

use crate::config::rules::{DEFAULT_DUPLICATE_MIN_LINES, DEFAULT_DUPLICATE_MIN_TOKENS};
use crate::config::{RuleId, RuleThresholds};
use crate::diff::{FileStatus, HunkId};
use crate::rules::ast_diff::AstFileDiff;
use crate::rules::{AnalysisContext, Finding, Rule, RuleCategory};

use super::match_existing_functions;

/// Detects newly added functions or compound blocks whose normalized AST/token hash matches
/// another block in the diff or modified files.
#[derive(Debug, Default, Clone, Copy)]
pub struct CodeDuplicateBlockRule;

struct CandidateBlock<'a> {
    file_index: usize,
    ast_file: &'a AstFileDiff,
    fp: &'a BlockFingerprint,
    is_new: bool,
}

struct DuplicateCandidate {
    path: PathBuf,
    span: TextSpan,
    finding: Finding,
}

impl Rule for CodeDuplicateBlockRule {
    fn id(&self) -> RuleId {
        RuleId::CodeDuplicateBlock
    }

    fn category(&self) -> RuleCategory {
        RuleCategory::Duplication
    }

    fn requires_ast(&self) -> bool {
        true
    }

    fn default_remediation_hint(&self) -> &'static str {
        "Extract the duplicated logic into a shared helper function to avoid diverging copies."
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Vec<Finding> {
        let Some(ast) = ctx.ast() else {
            return Vec::new();
        };

        let rule_cfg = ctx.rule_config(self.id());
        let (min_lines, min_tokens) = match rule_cfg.thresholds {
            RuleThresholds::DuplicateBlock {
                min_lines,
                min_tokens,
            } => (min_lines, min_tokens),
            _ => (DEFAULT_DUPLICATE_MIN_LINES, DEFAULT_DUPLICATE_MIN_TOKENS),
        };
        let severity = rule_cfg.severity;

        let mut groups: BTreeMap<u128, Vec<CandidateBlock<'_>>> = BTreeMap::new();

        for (file_index, ast_file) in ast.files.iter().enumerate() {
            let existed_fn_spans: HashSet<(usize, usize)> = match_existing_functions(ast_file)
                .into_iter()
                .zip(&ast_file.after.function_metrics)
                .filter_map(|(existed, func)| {
                    existed.then_some((func.span.start_byte, func.span.end_byte))
                })
                .collect();

            for fp in &ast_file.after.block_fingerprints {
                if fp.line_count < min_lines || fp.token_count < min_tokens {
                    continue;
                }
                let existed_before = fp.is_function
                    && existed_fn_spans.contains(&(fp.span.start_byte, fp.span.end_byte));
                let is_new = is_newly_added_block(ast_file, fp, existed_before);
                groups.entry(fp.hash).or_default().push(CandidateBlock {
                    file_index,
                    ast_file,
                    fp,
                    is_new,
                });
            }
        }

        let mut candidates = Vec::new();
        for group in groups.into_values() {
            collect_group_duplicates(*self, ctx, severity, group, &mut candidates);
        }

        dedup_nested_findings(candidates)
    }
}

fn collect_group_duplicates(
    rule: CodeDuplicateBlockRule,
    ctx: &AnalysisContext<'_>,
    severity: crate::config::RuleSeverity,
    mut group: Vec<CandidateBlock<'_>>,
    candidates: &mut Vec<DuplicateCandidate>,
) {
    if group.len() < 2 {
        return;
    }

    group.sort_by(|a, b| {
        a.ast_file
            .path
            .cmp(&b.ast_file.path)
            .then_with(|| a.fp.span.start_line.cmp(&b.fp.span.start_line))
            .then_with(|| a.fp.span.end_line.cmp(&b.fp.span.end_line))
    });

    // Remove entries overlapping an outer entry in the same file within the same hash group.
    let mut distinct: Vec<CandidateBlock<'_>> = Vec::with_capacity(group.len());
    for item in group {
        let overlaps_existing_in_same_file = distinct.iter().any(|kept| {
            kept.file_index == item.file_index && spans_overlap(kept.fp.span, item.fp.span)
        });
        if !overlaps_existing_in_same_file {
            distinct.push(item);
        }
    }
    if distinct.len() < 2 {
        return;
    }

    // Anchor on the first pre-existing block when present; otherwise anchor on the first
    // newly added block and flag subsequent duplicates.
    let anchor_idx = distinct.iter().position(|item| !item.is_new).unwrap_or(0);
    let anchor = &distinct[anchor_idx];

    for (idx, item) in distinct.iter().enumerate() {
        if idx == anchor_idx || !item.is_new || ctx.is_ignored(rule.id(), &item.ast_file.path) {
            continue;
        }

        let target_label = format_block_label(item.fp);
        let anchor_loc = format!(
            "{}:L{}",
            anchor.ast_file.path.display(),
            anchor.fp.span.start_line
        );
        let anchor_desc = anchor.fp.name.as_deref().map_or_else(
            || anchor_loc.clone(),
            |name| format!("`{name}` ({anchor_loc})"),
        );
        let hunk_id: Option<HunkId> = item.ast_file.hunks.hunk_for_change(None, item.fp.span);

        candidates.push(DuplicateCandidate {
            path: item.ast_file.path.clone(),
            span: item.fp.span,
            finding: Finding {
                rule_id: rule.id().into(),
                severity,
                path: item.ast_file.path.clone(),
                line_start: item.fp.span.start_line,
                line_end: item.fp.span.end_line,
                title: format!("{target_label} duplicates {anchor_desc}"),
                explanation: format!(
                    "Newly added {} ({} lines, {} normalized tokens) has the same normalized AST/token fingerprint as {anchor_desc}.",
                    if item.fp.is_function {
                        "function"
                    } else {
                        "code block"
                    },
                    item.fp.line_count,
                    item.fp.token_count,
                ),
                remediation_hint: rule.default_remediation_hint().to_owned(),
                hunk_id,
                analyzer: None,
                category: None,
            },
        });
    }
}

fn is_newly_added_block(
    ast_file: &AstFileDiff,
    fp: &BlockFingerprint,
    existed_before_fn: bool,
) -> bool {
    if ast_file.status == FileStatus::Added {
        return true;
    }
    if !ast_file.hunks.overlaps_added(fp.span) {
        return false;
    }
    if fp.is_function {
        return !existed_before_fn;
    }

    // For standalone compound blocks inside a modified file, require at least half the block's
    // lines to be newly added so 1-line tweaks inside an existing loop aren't flagged as new.
    let added = ast_file.hunks.added_line_count(fp.span);
    added.saturating_mul(2) >= fp.line_count
}

fn spans_overlap(a: TextSpan, b: TextSpan) -> bool {
    a.start_byte < b.end_byte && b.start_byte < a.end_byte
}

fn span_contains(outer: TextSpan, inner: TextSpan) -> bool {
    outer.start_byte <= inner.start_byte && inner.end_byte <= outer.end_byte
}

fn dedup_nested_findings(mut candidates: Vec<DuplicateCandidate>) -> Vec<Finding> {
    // Keep outermost findings first so inner duplicated blocks inside an already-flagged
    // duplicate function are suppressed.
    candidates.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then_with(|| b.span.byte_len().cmp(&a.span.byte_len()))
            .then_with(|| a.span.start_byte.cmp(&b.span.start_byte))
    });

    let mut kept: Vec<DuplicateCandidate> = Vec::with_capacity(candidates.len());
    for cand in candidates {
        let shadowed = kept
            .iter()
            .any(|outer| outer.path == cand.path && span_contains(outer.span, cand.span));
        if !shadowed {
            kept.push(cand);
        }
    }

    kept.into_iter().map(|c| c.finding).collect()
}

fn format_block_label(fp: &BlockFingerprint) -> String {
    match (&fp.name, fp.is_function) {
        (Some(name), true) => format!("Function `{name}`"),
        (Some(name), false) => format!("Block in `{name}`"),
        (None, true) => "Anonymous function".to_owned(),
        (None, false) => "Code block".to_owned(),
    }
}
