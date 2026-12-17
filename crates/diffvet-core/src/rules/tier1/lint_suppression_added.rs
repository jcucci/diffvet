//! Tier 1 rule `lint.suppression-added`: detects newly added compiler/linter suppressions.

use crate::config::RuleId;
use crate::diff::{DiffLineKind, FileStatus};
use crate::rules::helpers::{
    consume_removed_match, is_doc_file, is_ident_byte, removed_line_counts, single_quote_mode,
    split_line_code_and_comments,
};
use crate::rules::heuristics::{LanguageHeuristics, SyntaxHook};
use crate::rules::{AnalysisContext, Finding, Rule, RuleCategory};

const REMEDIATION_HINT: &str = "Fix the underlying compiler or linter warning instead of suppressing it, or document a narrow justification if the override is genuinely required.";

/// Detects newly added compiler, type-checker, and linter suppression directives
/// (`#pragma warning disable`, `[SuppressMessage]`, `@ts-ignore`, `@ts-expect-error`,
/// `eslint-disable`, `#[allow(...)]`, `noqa`, `//nolint`, plus any suppressions defined by
/// registered [`LanguageHeuristics`] profiles).
#[derive(Debug, Default, Clone, Copy)]
pub struct LintSuppressionAddedRule;

impl Rule for LintSuppressionAddedRule {
    fn id(&self) -> RuleId {
        RuleId::LintSuppressionAdded
    }

    fn category(&self) -> RuleCategory {
        RuleCategory::EscapeHatch
    }

    fn default_remediation_hint(&self) -> &'static str {
        REMEDIATION_HINT
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Vec<Finding> {
        let mut findings = Vec::new();
        let severity = self.default_severity();

        for file in ctx.files_for_rule(self.id()) {
            if file.status == FileStatus::Deleted || is_doc_file(&file.path) {
                continue;
            }

            let Some(profile) = ctx.language_for_path(&file.path) else {
                continue;
            };

            for hunk in &file.hunks {
                let mut removed_counts = removed_line_counts(hunk);

                for line in &hunk.lines {
                    if line.kind != DiffLineKind::Added {
                        continue;
                    }
                    let trimmed = line.content.trim();
                    if consume_removed_match(&mut removed_counts, trimmed) {
                        continue;
                    }
                    let Some(directive) = detect_suppression(&line.content, profile) else {
                        continue;
                    };

                    let line_no = line.new_line_no.unwrap_or_else(|| hunk.new_start.max(1));
                    findings.push(Finding {
                        rule_id: self.id().into(),
                        severity,
                        path: file.path.clone(),
                        line_start: line_no,
                        line_end: line_no,
                        title: format!("Linter/compiler suppression `{directive}` added"),
                        explanation: format!(
                            "Added `{directive}` suppression at line {line_no} in `{}`.",
                            file.path.display()
                        ),
                        remediation_hint: REMEDIATION_HINT.to_owned(),
                        hunk_id: Some(hunk.id.clone()),
                        analyzer: None,
                        category: None,
                    });
                }
            }
        }

        findings
    }
}

/// Detects a compiler/linter suppression directive on `line` using `profile`.
fn detect_suppression(line: &str, profile: &LanguageHeuristics) -> Option<&'static str> {
    if line.trim().is_empty() {
        return None;
    }

    let parts = split_line_code_and_comments(line, single_quote_mode(Some(profile)));
    let code = parts.code.trim();

    if !code.is_empty() {
        if profile.has_hook(SyntaxHook::PragmaWarningDisable)
            && starts_with_pragma_warning_disable(code)
        {
            return Some("#pragma warning disable");
        }
        if profile.has_hook(SyntaxHook::CSharpSuppressMessageAttr)
            && has_suppress_message_attr(code)
        {
            return Some("[SuppressMessage]");
        }
        if profile.has_hook(SyntaxHook::RustAllowAttr) && has_rust_allow_attr(code) {
            return Some("#[allow(...)]");
        }
        for pat in profile.code_suppressions {
            if pat.matches(code) {
                return Some(pat.label);
            }
        }
    }

    for comment in &parts.comments {
        for directive in profile.comment_suppressions {
            if directive.matches(comment) {
                return Some(directive.label);
            }
        }
    }

    None
}

fn starts_with_pragma_warning_disable(trimmed: &str) -> bool {
    let lower = trimmed.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("#pragma") else {
        return false;
    };
    let mut words = rest.split_whitespace();
    words.next() == Some("warning") && words.next() == Some("disable")
}

fn has_suppress_message_attr(code: &str) -> bool {
    // Only consider attribute-style lines (`[...]`) so string literals or type names do not fire.
    if !code.starts_with('[') {
        return false;
    }
    let bytes = code.as_bytes();
    let mut start = 0;
    while let Some(rel) = code[start..].find("SuppressMessage") {
        let idx = start + rel;
        let before_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        let after_idx = idx + "SuppressMessage".len();
        let after_ok = bytes.get(after_idx).is_none_or(|&b| {
            matches!(b, b'(' | b']' | b' ' | b'\t') || code[after_idx..].starts_with("Attribute")
        });
        if before_ok && after_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn has_rust_allow_attr(code: &str) -> bool {
    for prefix in ["#![", "#["] {
        let mut start = 0;
        while let Some(rel) = code[start..].find(prefix) {
            let idx = start + rel;
            let after_prefix = &code[idx + prefix.len()..];
            let inner = after_prefix
                .split_once(']')
                .map_or(after_prefix, |(body, _)| body)
                .trim_start();
            if inner.starts_with("allow(")
                || inner.starts_with("allow (")
                || inner.contains(", allow(")
                || inner.contains(",allow(")
            {
                return true;
            }
            start = idx + prefix.len();
        }
    }
    false
}
