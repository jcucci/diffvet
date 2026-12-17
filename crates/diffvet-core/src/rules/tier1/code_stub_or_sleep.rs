//! Tier 1 rule `code.stub-or-sleep`: detects newly added stubs and hardcoded sleep/delay hacks.

use crate::config::RuleId;
use crate::diff::{DiffLineKind, FileStatus};
use crate::rules::helpers::{
    consume_removed_match, contains_word, is_doc_file, removed_line_counts, single_quote_mode,
    split_line_code_and_comments,
};
use crate::rules::heuristics::LanguageHeuristics;
use crate::rules::{AnalysisContext, Finding, Rule, RuleCategory};

const DEFAULT_REMEDIATION_HINT: &str = "Complete stubbed implementations and replace hardcoded sleeps or delays with deterministic synchronization.";
const STUB_REMEDIATION_HINT: &str = "Complete the stubbed implementation or track deferred work in an issue rather than leaving placeholder code in the diff.";
const SLEEP_REMEDIATION_HINT: &str = "Replace hardcoded sleeps or delays with deterministic synchronization, bounded polling, or virtual/fake clocks.";

/// Detects newly added `TODO`/`FIXME`/stub markers or hardcoded sleep/delay calls using
/// universal comment heuristics plus registered [`LanguageHeuristics`] profiles.
#[derive(Debug, Default, Clone, Copy)]
pub struct CodeStubOrSleepRule;

impl Rule for CodeStubOrSleepRule {
    fn id(&self) -> RuleId {
        RuleId::CodeStubOrSleep
    }

    fn category(&self) -> RuleCategory {
        RuleCategory::Shortcut
    }

    fn default_remediation_hint(&self) -> &'static str {
        DEFAULT_REMEDIATION_HINT
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Vec<Finding> {
        let mut findings = Vec::new();
        let severity = self.default_severity();

        for file in ctx.files_for_rule(self.id()) {
            if file.status == FileStatus::Deleted || is_doc_file(&file.path) {
                continue;
            }

            let profile = ctx.language_for_path(&file.path);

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
                    let Some(hit) = detect_stub_or_sleep(&line.content, profile) else {
                        continue;
                    };

                    let line_no = line.new_line_no.unwrap_or_else(|| hunk.new_start.max(1));
                    let (title, explanation, remediation_hint) = match hit {
                        Hit::Stub(marker) => (
                            format!("Stub or placeholder `{marker}` added"),
                            format!(
                                "Added incomplete stub/marker `{marker}` at line {line_no} in `{}`.",
                                file.path.display()
                            ),
                            STUB_REMEDIATION_HINT,
                        ),
                        Hit::Sleep(call) => (
                            format!("Hardcoded sleep/delay `{call}` added"),
                            format!(
                                "Added hardcoded sleep/delay `{call}` at line {line_no} in `{}`.",
                                file.path.display()
                            ),
                            SLEEP_REMEDIATION_HINT,
                        ),
                    };

                    findings.push(Finding {
                        rule_id: self.id().into(),
                        severity,
                        path: file.path.clone(),
                        line_start: line_no,
                        line_end: line_no,
                        title,
                        explanation,
                        remediation_hint: remediation_hint.to_owned(),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    Stub(&'static str),
    Sleep(&'static str),
}

fn detect_stub_or_sleep(line: &str, profile: Option<&LanguageHeuristics>) -> Option<Hit> {
    if line.trim().is_empty() {
        return None;
    }

    let parts = split_line_code_and_comments(line, single_quote_mode(profile));
    let code = parts.code.trim();

    if !code.is_empty() {
        if let Some(lang) = profile {
            for pat in lang.stubs {
                if pat.matches(code) {
                    return Some(Hit::Stub(pat.label));
                }
            }
            for pat in lang.sleeps {
                if pat.matches(code) {
                    return Some(Hit::Sleep(pat.label));
                }
            }
        }
    }

    // Universal comment-level `TODO` / `FIXME` markers (uppercase word boundary inside comments).
    for comment in &parts.comments {
        if contains_word(comment, "TODO") {
            return Some(Hit::Stub("TODO"));
        }
        if contains_word(comment, "FIXME") {
            return Some(Hit::Stub("FIXME"));
        }
    }

    None
}
