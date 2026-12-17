//! Tier 2 rule: `api.visibility-widened` — symbol visibility widened to public alongside test edits.

use diffvet_langs::{SymbolVisibility, VisibilityLevel};

use crate::config::RuleId;
use crate::rules::ast_diff::AstFileDiff;
use crate::rules::helpers::is_test_file;
use crate::rules::{AnalysisContext, Finding, Rule, RuleCategory};

/// Detects production symbols whose visibility widened to `public`/`pub`/`export` in a diff
/// that also modifies tests.
#[derive(Debug, Default, Clone, Copy)]
pub struct ApiVisibilityWidenedRule;

impl Rule for ApiVisibilityWidenedRule {
    fn id(&self) -> RuleId {
        RuleId::ApiVisibilityWidened
    }

    fn category(&self) -> RuleCategory {
        RuleCategory::Contract
    }

    fn requires_ast(&self) -> bool {
        true
    }

    fn default_remediation_hint(&self) -> &'static str {
        "Keep internal helpers non-public and test behavior through the public API (or use crate/assembly-internal visibility) unless this symbol is intentionally part of the public contract."
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Vec<Finding> {
        let Some(ast) = ctx.ast() else {
            return Vec::new();
        };
        if !ast.diff_modifies_tests(ctx.diff(), ctx.heuristics()) {
            return Vec::new();
        }

        let mut findings = Vec::new();
        let severity = ctx.rule_config(self.id()).severity;

        for ast_file in ctx.ast_files_for_rule(self.id()) {
            if is_test_file(&ast_file.path, ctx.language_for_path(&ast_file.path)) {
                continue;
            }
            let Some(before) = &ast_file.before else {
                continue;
            };
            analyze_file(
                ast_file,
                &before.symbol_visibilities,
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
    before_syms: &[SymbolVisibility],
    rule: ApiVisibilityWidenedRule,
    severity: crate::config::RuleSeverity,
    findings: &mut Vec<Finding>,
) {
    let after_syms = &ast_file.after.symbol_visibilities;
    if before_syms.is_empty() || after_syms.is_empty() {
        return;
    }

    let pairs = match_symbols(ast_file, before_syms, after_syms);

    for (before_idx, after_idx) in pairs {
        let before_sym = &before_syms[before_idx];
        let after_sym = &after_syms[after_idx];

        if before_sym.has_errors
            || after_sym.has_errors
            || before_sym.in_test_scope
            || after_sym.in_test_scope
        {
            continue;
        }
        if !(before_sym.visibility < VisibilityLevel::Public
            && after_sym.visibility == VisibilityLevel::Public)
        {
            continue;
        }

        let label = format_symbol_label(after_sym);
        let hunk_id = ast_file
            .hunks
            .hunk_for_change(Some(before_sym.span), after_sym.span);

        findings.push(Finding {
            rule_id: rule.id().into(),
            severity,
            path: ast_file.path.clone(),
            line_start: after_sym.span.start_line,
            line_end: after_sym.span.start_line,
            title: format!(
                "Visibility of `{label}` widened ({} -> {}) alongside test changes",
                before_sym.visibility, after_sym.visibility,
            ),
            explanation: format!(
                "Symbol `{label}` changed visibility from `{}` to `{}` in a diff that also modifies tests, which may be an unintended public API expansion for test access.",
                before_sym.visibility, after_sym.visibility,
            ),
            remediation_hint: rule.default_remediation_hint().to_owned(),
            hunk_id,
            analyzer: None,
            category: None,
        });
    }
}

pub(crate) fn match_symbols(
    ast_file: &AstFileDiff,
    before_syms: &[SymbolVisibility],
    after_syms: &[SymbolVisibility],
) -> Vec<(usize, usize)> {
    let mut matched_before = vec![false; before_syms.len()];
    let mut matched_after = vec![false; after_syms.len()];
    let mut pairs = Vec::new();

    // Pass 1a: exact `(kind, scope, name)` pairs that also correspond by hunk line mapping,
    // ensuring existing overloads pair with themselves before newly added overloads above them.
    for (after_idx, after_sym) in after_syms.iter().enumerate() {
        if let Some((before_idx, _)) = before_syms.iter().enumerate().find(|&(idx, bs)| {
            !matched_before[idx]
                && bs.kind == after_sym.kind
                && bs.scope == after_sym.scope
                && bs.name == after_sym.name
                && ast_file.hunks.spans_correspond(bs.span, after_sym.span)
        }) {
            matched_before[before_idx] = true;
            matched_after[after_idx] = true;
            pairs.push((before_idx, after_idx));
        }
    }

    // Pass 1b: remaining exact `(kind, scope, name)` matches (handles relocated symbols).
    for (after_idx, after_sym) in after_syms.iter().enumerate() {
        if matched_after[after_idx] {
            continue;
        }
        if let Some((before_idx, _)) = before_syms.iter().enumerate().find(|&(idx, bs)| {
            !matched_before[idx]
                && bs.kind == after_sym.kind
                && bs.scope == after_sym.scope
                && bs.name == after_sym.name
        }) {
            matched_before[before_idx] = true;
            matched_after[after_idx] = true;
            pairs.push((before_idx, after_idx));
        }
    }

    // Pass 2: visibility-rename match (e.g., Go `helper` -> `Helper`, Python `_helper` -> `helper`)
    // when both symbols share normalized name, kind, scope, and overlapping mapped spans.
    for (after_idx, after_sym) in after_syms.iter().enumerate() {
        if matched_after[after_idx] {
            continue;
        }
        let after_norm = normalize_visibility_name(&after_sym.name);
        if after_norm.is_empty() {
            continue;
        }

        if let Some((before_idx, _)) = before_syms.iter().enumerate().find(|&(idx, bs)| {
            !matched_before[idx]
                && bs.kind == after_sym.kind
                && bs.scope == after_sym.scope
                && normalize_visibility_name(&bs.name) == after_norm
                && ast_file.hunks.spans_correspond(bs.span, after_sym.span)
        }) {
            matched_before[before_idx] = true;
            matched_after[after_idx] = true;
            pairs.push((before_idx, after_idx));
        }
    }

    pairs
}

fn normalize_visibility_name(name: &str) -> String {
    name.trim_start_matches('_').to_ascii_lowercase()
}

fn format_symbol_label(sym: &SymbolVisibility) -> String {
    if sym.scope.is_empty() {
        sym.name.clone()
    } else {
        format!("{}::{}", sym.scope.join("::"), sym.name)
    }
}
