//! Tier 2 rule: `err.swallowed-catch` — newly introduced empty or silent-default error handlers.

use diffvet_langs::{CatchBlockInfo, CatchBodyKind};

use crate::config::RuleId;
use crate::rules::ast_diff::AstFileDiff;
use crate::rules::{AnalysisContext, Finding, Rule, RuleCategory};

/// Detects newly introduced empty `catch`/`except`/error-handler blocks or broad handlers
/// returning a silent default without logging or rethrowing.
#[derive(Debug, Default, Clone, Copy)]
pub struct ErrSwallowedCatchRule;

impl Rule for ErrSwallowedCatchRule {
    fn id(&self) -> RuleId {
        RuleId::ErrSwallowedCatch
    }

    fn category(&self) -> RuleCategory {
        RuleCategory::Reliability
    }

    fn requires_ast(&self) -> bool {
        true
    }

    fn default_remediation_hint(&self) -> &'static str {
        "Log the error with context, handle a specific expected failure case, or rethrow/propagate the error instead of swallowing it silently."
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Vec<Finding> {
        let mut findings = Vec::new();
        let severity = ctx.rule_config(self.id()).severity;

        for ast_file in ctx.ast_files_for_rule(self.id()) {
            let before_catches = ast_file
                .before
                .as_ref()
                .map_or(&[][..], |before| before.catch_blocks.as_slice());
            let matched =
                match_catch_blocks(ast_file, before_catches, &ast_file.after.catch_blocks);

            for (after_idx, after_catch) in ast_file.after.catch_blocks.iter().enumerate() {
                if after_catch.has_errors || !after_catch.is_swallowed() {
                    continue;
                }

                let matched_before = matched[after_idx].map(|idx| &before_catches[idx]);

                if !ast_file
                    .hunks
                    .is_modified(matched_before.map(|b| b.span), after_catch.span)
                {
                    continue;
                }

                // Do not flag pre-existing swallowed catch blocks that were already swallowed
                // before this diff.
                if matched_before.is_some_and(CatchBlockInfo::is_swallowed) {
                    continue;
                }

                let (title, explanation) = if after_catch.body_kind == CatchBodyKind::Empty {
                    (
                        "Empty error handler swallows exceptions silently".to_owned(),
                        "A newly introduced catch/error handler block has no executable statements, silently hiding runtime failures.".to_owned(),
                    )
                } else {
                    (
                        "Broad error handler returns silent default without logging or rethrowing"
                            .to_owned(),
                        "A newly introduced broad catch/error handler returns a silent default value without logging or rethrowing, masking unexpected failures.".to_owned(),
                    )
                };

                let hunk_id = ast_file
                    .hunks
                    .hunk_for_change(matched_before.map(|b| b.span), after_catch.span);

                findings.push(Finding {
                    rule_id: self.id().into(),
                    severity,
                    path: ast_file.path.clone(),
                    line_start: after_catch.span.start_line,
                    line_end: after_catch.span.end_line,
                    title,
                    explanation,
                    remediation_hint: self.default_remediation_hint().to_owned(),
                    hunk_id,
                    analyzer: None,
                    category: None,
                });
            }
        }

        findings
    }
}

/// Performs 1-to-1 matching between `after_catches` and `before_catches` so a single
/// pre-existing catch block cannot suppress multiple newly added adjacent catch blocks.
fn match_catch_blocks(
    ast_file: &AstFileDiff,
    before_catches: &[CatchBlockInfo],
    after_catches: &[CatchBlockInfo],
) -> Vec<Option<usize>> {
    let mut used_before = vec![false; before_catches.len()];
    let mut matched = vec![None; after_catches.len()];

    for (after_idx, after_catch) in after_catches.iter().enumerate() {
        let mapped_start = ast_file
            .hunks
            .map_new_line_to_old(after_catch.span.start_line);
        let best = before_catches
            .iter()
            .enumerate()
            .filter(|&(idx, bc)| {
                !used_before[idx] && ast_file.hunks.spans_correspond(bc.span, after_catch.span)
            })
            .min_by_key(|&(_, bc)| bc.span.start_line.abs_diff(mapped_start));

        if let Some((before_idx, _)) = best {
            used_before[before_idx] = true;
            matched[after_idx] = Some(before_idx);
        }
    }

    matched
}
