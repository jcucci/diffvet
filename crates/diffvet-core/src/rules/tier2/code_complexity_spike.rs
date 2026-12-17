//! Tier 2 rule: `code.complexity-spike` — newly added functions exceeding size/nesting/complexity thresholds.

use diffvet_langs::FunctionMetrics;

use crate::config::rules::{
    DEFAULT_COMPLEXITY_MAX_CYCLOMATIC, DEFAULT_COMPLEXITY_MAX_LINES, DEFAULT_COMPLEXITY_MAX_NESTING,
};
use crate::config::{RuleId, RuleThresholds};
use crate::diff::FileStatus;
use crate::rules::{AnalysisContext, Finding, Rule, RuleCategory};

use super::match_existing_functions;

/// Detects newly added functions exceeding configurable `max_lines`, `max_nesting`, or
/// `max_cyclomatic` thresholds from `.diffvet.toml`.
#[derive(Debug, Default, Clone, Copy)]
pub struct CodeComplexitySpikeRule;

impl Rule for CodeComplexitySpikeRule {
    fn id(&self) -> RuleId {
        RuleId::CodeComplexitySpike
    }

    fn category(&self) -> RuleCategory {
        RuleCategory::Maintainability
    }

    fn requires_ast(&self) -> bool {
        true
    }

    fn default_remediation_hint(&self) -> &'static str {
        "Decompose this newly added function into smaller, focused helper functions and use early returns to reduce nesting."
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Vec<Finding> {
        let rule_cfg = ctx.rule_config(self.id());
        let (max_lines, max_nesting, max_cyclomatic) = match rule_cfg.thresholds {
            RuleThresholds::ComplexitySpike {
                max_lines,
                max_nesting,
                max_cyclomatic,
            } => (max_lines, max_nesting, max_cyclomatic),
            _ => (
                DEFAULT_COMPLEXITY_MAX_LINES,
                DEFAULT_COMPLEXITY_MAX_NESTING,
                DEFAULT_COMPLEXITY_MAX_CYCLOMATIC,
            ),
        };

        let mut findings = Vec::new();
        let severity = rule_cfg.severity;

        for ast_file in ctx.ast_files_for_rule(self.id()) {
            let after_fns = &ast_file.after.function_metrics;
            let existed_before = match_existing_functions(ast_file);

            for (idx, func) in after_fns.iter().enumerate() {
                if func.has_errors || existed_before[idx] {
                    continue;
                }
                if ast_file.status != FileStatus::Added && !ast_file.hunks.overlaps_added(func.span)
                {
                    continue;
                }

                let mut breaches = Vec::new();
                if func.line_count > max_lines {
                    breaches.push(format!("{} lines > {max_lines}", func.line_count));
                }
                if func.max_nesting > max_nesting {
                    breaches.push(format!("nesting {} > {max_nesting}", func.max_nesting));
                }
                if func.cyclomatic > max_cyclomatic {
                    breaches.push(format!("cyclomatic {} > {max_cyclomatic}", func.cyclomatic));
                }

                if breaches.is_empty() {
                    continue;
                }

                let label = format_fn_label(func);
                let summary = breaches.join(", ");
                let hunk_id = ast_file.hunks.hunk_for_change(None, func.span);

                findings.push(Finding {
                    rule_id: self.id().into(),
                    severity,
                    path: ast_file.path.clone(),
                    line_start: func.span.start_line,
                    line_end: func.span.end_line,
                    title: format!("Function `{label}` exceeds complexity threshold ({summary})"),
                    explanation: format!(
                        "Newly added function `{label}` spans {} line(s) with max nesting depth {} and cyclomatic complexity {}, exceeding configured thresholds ({summary}).",
                        func.line_count, func.max_nesting, func.cyclomatic,
                    ),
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

fn format_fn_label(func: &FunctionMetrics) -> String {
    match (&func.name, func.scope.is_empty()) {
        (Some(name), true) => name.clone(),
        (Some(name), false) => format!("{}::{name}", func.scope.join("::")),
        (None, false) => format!("{}::<anonymous>", func.scope.join("::")),
        (None, true) => "<anonymous>".to_owned(),
    }
}
