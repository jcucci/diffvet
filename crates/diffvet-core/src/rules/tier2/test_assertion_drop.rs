//! Tier 2 rule: `test.assertion-drop` — modified test function whose assertion count decreased.

use diffvet_langs::TestFunctionInfo;

use crate::config::RuleId;
use crate::rules::ast_diff::AstFileDiff;
use crate::rules::{AnalysisContext, Finding, Rule, RuleCategory};

/// Detects modified test functions where total AST `@assertion` calls decreased compared to
/// the before-tree.
#[derive(Debug, Default, Clone, Copy)]
pub struct TestAssertionDropRule;

impl Rule for TestAssertionDropRule {
    fn id(&self) -> RuleId {
        RuleId::TestAssertionDrop
    }

    fn category(&self) -> RuleCategory {
        RuleCategory::Tests
    }

    fn requires_ast(&self) -> bool {
        true
    }

    fn default_remediation_hint(&self) -> &'static str {
        "Restore the removed assertions or explain why the behavioral invariant is verified elsewhere."
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Vec<Finding> {
        let mut findings = Vec::new();
        let severity = ctx.rule_config(self.id()).severity;

        for ast_file in ctx.ast_files_for_rule(self.id()) {
            let Some(before) = &ast_file.before else {
                continue;
            };
            analyze_file(
                ast_file,
                &before.test_functions,
                *self,
                severity,
                &mut findings,
            );
        }

        findings
    }
}

fn analyze_file(
    ast_file: &AstFileDiff,
    before_tests: &[TestFunctionInfo],
    rule: TestAssertionDropRule,
    severity: crate::config::RuleSeverity,
    findings: &mut Vec<Finding>,
) {
    let after_tests = &ast_file.after.test_functions;
    if before_tests.is_empty() || after_tests.is_empty() {
        return;
    }

    let pairs = match_test_functions(ast_file, before_tests, after_tests);

    for (before_idx, after_idx) in pairs {
        let before_fn = &before_tests[before_idx];
        let after_fn = &after_tests[after_idx];

        if before_fn.has_errors || after_fn.has_errors {
            continue;
        }
        if !ast_file
            .hunks
            .is_modified(Some(before_fn.span), after_fn.span)
        {
            continue;
        }
        if after_fn.assertion_count >= before_fn.assertion_count {
            continue;
        }

        let label = format_test_label(after_fn);
        let dropped = before_fn.assertion_count - after_fn.assertion_count;
        let hunk_id = ast_file
            .hunks
            .hunk_for_change(Some(before_fn.span), after_fn.span);

        findings.push(Finding {
            rule_id: rule.id().into(),
            severity,
            path: ast_file.path.clone(),
            line_start: after_fn.span.start_line,
            line_end: after_fn.span.end_line,
            title: format!(
                "Test `{label}` dropped {dropped} assertion{} ({} -> {})",
                if dropped == 1 { "" } else { "s" },
                before_fn.assertion_count,
                after_fn.assertion_count,
            ),
            explanation: format!(
                "Modified test `{label}` had {} assertion(s) before this change and now has {} assertion(s), indicating weakened test verification.",
                before_fn.assertion_count, after_fn.assertion_count,
            ),
            remediation_hint: rule.default_remediation_hint().to_owned(),
            hunk_id,
            analyzer: None,
            category: None,
        });
    }
}

fn match_test_functions(
    ast_file: &AstFileDiff,
    before_tests: &[TestFunctionInfo],
    after_tests: &[TestFunctionInfo],
) -> Vec<(usize, usize)> {
    let mut matched_before = vec![false; before_tests.len()];
    let mut matched_after = vec![false; after_tests.len()];
    let mut pairs = Vec::new();

    // Pass 1a: exact `(scope, name)` pairs that also correspond by hunk line mapping,
    // ensuring existing tests pair with themselves before newly added duplicate-named tests.
    for (after_idx, after_fn) in after_tests.iter().enumerate() {
        let Some(after_name) = after_fn.name.as_deref() else {
            continue;
        };
        if let Some((before_idx, _)) = before_tests.iter().enumerate().find(|&(idx, bf)| {
            !matched_before[idx]
                && bf.name.as_deref() == Some(after_name)
                && bf.scope == after_fn.scope
                && ast_file.hunks.spans_correspond(bf.span, after_fn.span)
        }) {
            matched_before[before_idx] = true;
            matched_after[after_idx] = true;
            pairs.push((before_idx, after_idx));
        }
    }

    // Pass 1b: remaining exact `(scope, name)` matches (handles relocated tests).
    for (after_idx, after_fn) in after_tests.iter().enumerate() {
        if matched_after[after_idx] {
            continue;
        }
        let Some(after_name) = after_fn.name.as_deref() else {
            continue;
        };
        if let Some((before_idx, _)) = before_tests.iter().enumerate().find(|&(idx, bf)| {
            !matched_before[idx]
                && bf.name.as_deref() == Some(after_name)
                && bf.scope == after_fn.scope
        }) {
            matched_before[before_idx] = true;
            matched_after[after_idx] = true;
            pairs.push((before_idx, after_idx));
        }
    }

    // Pass 2: hunk-mapped span overlap fallback for renamed or unnamed tests.
    for (after_idx, after_fn) in after_tests.iter().enumerate() {
        if matched_after[after_idx] {
            continue;
        }
        if let Some((before_idx, _)) = before_tests.iter().enumerate().find(|&(idx, bf)| {
            !matched_before[idx] && ast_file.hunks.spans_correspond(bf.span, after_fn.span)
        }) {
            matched_before[before_idx] = true;
            matched_after[after_idx] = true;
            pairs.push((before_idx, after_idx));
        }
    }

    pairs
}

fn format_test_label(test_fn: &TestFunctionInfo) -> String {
    match (&test_fn.name, test_fn.scope.is_empty()) {
        (Some(name), true) => name.clone(),
        (Some(name), false) => format!("{}::{name}", test_fn.scope.join("::")),
        (None, false) => format!("{}::<anonymous>", test_fn.scope.join("::")),
        (None, true) => "<anonymous>".to_owned(),
    }
}
