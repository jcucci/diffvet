//! Tier 1 rule `log.verbose-debug`: detects bursts of newly added debug/console logging in production code.

use crate::config::rules::DEFAULT_VERBOSE_DEBUG_MIN_CALLS;
use crate::config::{RuleId, RuleThresholds};
use crate::diff::{DiffLineKind, FileStatus, HunkId};
use crate::rules::helpers::{
    consume_removed_match, hunk_line_starts_cfg_test_mod, is_doc_file, is_ident_byte,
    is_rust_test_line, is_test_file, removed_line_counts, rust_cfg_test_start_line,
    single_quote_mode, split_line_code_and_comments, strip_string_literal_contents,
};
use crate::rules::heuristics::{LanguageHeuristics, SyntaxHook};
use crate::rules::{AnalysisContext, Finding, Rule, RuleCategory};

const REMEDIATION_HINT: &str = "Remove temporary debug print statements or replace essential diagnostics with structured, level-appropriate logging.";

/// Detects bursts of newly added debug/console logging (`console.log`, `Debug.WriteLine`,
/// `dbg!`, `println!`, `print(`, etc.) in production code exceeding the configured
/// `min_added_calls` threshold (default `3`).
#[derive(Debug, Default, Clone, Copy)]
pub struct LogVerboseDebugRule;

impl Rule for LogVerboseDebugRule {
    fn id(&self) -> RuleId {
        RuleId::LogVerboseDebug
    }

    fn category(&self) -> RuleCategory {
        RuleCategory::Noise
    }

    fn default_remediation_hint(&self) -> &'static str {
        REMEDIATION_HINT
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Vec<Finding> {
        let mut findings = Vec::new();
        let severity = self.default_severity();
        let min_added_calls = match ctx.rule_config(self.id()).thresholds {
            RuleThresholds::VerboseDebug { min_added_calls } => min_added_calls,
            _ => DEFAULT_VERBOSE_DEBUG_MIN_CALLS,
        };

        for file in ctx.files_for_rule(self.id()) {
            if file.status == FileStatus::Deleted || is_doc_file(&file.path) {
                continue;
            }

            let Some(profile) = ctx.language_for_path(&file.path) else {
                continue;
            };
            if is_test_file(&file.path, Some(profile)) {
                continue;
            }

            let cfg_test_line = rust_cfg_test_start_line(file, Some(profile));
            let mut file_hits: Vec<(u32, HunkId)> = Vec::new();
            let mut emitted_hunk_finding = false;

            for hunk in &file.hunks {
                let mut removed_counts = removed_line_counts(hunk);
                let mut saw_cfg_test_in_hunk = false;
                let mut hunk_hit_lines: Vec<u32> = Vec::new();

                for (idx, line) in hunk.lines.iter().enumerate() {
                    if hunk_line_starts_cfg_test_mod(Some(profile), hunk, idx) {
                        saw_cfg_test_in_hunk = true;
                    }

                    if line.kind != DiffLineKind::Added {
                        continue;
                    }
                    if is_rust_test_line(
                        Some(profile),
                        hunk,
                        cfg_test_line,
                        line.new_line_no,
                        saw_cfg_test_in_hunk,
                    ) {
                        continue;
                    }
                    let trimmed = line.content.trim();
                    if consume_removed_match(&mut removed_counts, trimmed) {
                        continue;
                    }
                    if is_debug_log_call(&line.content, profile) {
                        let line_no = line.new_line_no.unwrap_or_else(|| hunk.new_start.max(1));
                        hunk_hit_lines.push(line_no);
                        file_hits.push((line_no, hunk.id.clone()));
                    }
                }

                if hunk_hit_lines.len() >= min_added_calls {
                    emitted_hunk_finding = true;
                    let line_start = hunk_hit_lines[0];
                    let line_end = *hunk_hit_lines.last().unwrap_or(&line_start);
                    let count = hunk_hit_lines.len();
                    findings.push(Finding {
                        rule_id: self.id().into(),
                        severity,
                        path: file.path.clone(),
                        line_start,
                        line_end,
                        title: format!("Burst of {count} debug log calls added"),
                        explanation: format!(
                            "Added {count} debug/console print calls in `{}` (threshold: {min_added_calls}).",
                            file.path.display()
                        ),
                        remediation_hint: REMEDIATION_HINT.to_owned(),
                        hunk_id: Some(hunk.id.clone()),
                        analyzer: None,
                        category: None,
                    });
                }
            }

            // If no single hunk crossed the threshold, emit one finding when scattered hunks in
            // the same production file collectively meet `min_added_calls`.
            if !emitted_hunk_finding && file_hits.len() >= min_added_calls {
                let (line_start, first_hunk_id) = file_hits[0].clone();
                let line_end = file_hits.last().map_or(line_start, |(line, _)| *line);
                let count = file_hits.len();
                findings.push(Finding {
                    rule_id: self.id().into(),
                    severity,
                    path: file.path.clone(),
                    line_start,
                    line_end,
                    title: format!("Burst of {count} debug log calls added"),
                    explanation: format!(
                        "Added {count} debug/console print calls across `{}` (threshold: {min_added_calls}).",
                        file.path.display()
                    ),
                    remediation_hint: REMEDIATION_HINT.to_owned(),
                    hunk_id: Some(first_hunk_id),
                    analyzer: None,
                    category: None,
                });
            }
        }

        findings
    }
}

/// Returns `true` if `line` contains a debug/console print call for `profile`.
fn is_debug_log_call(line: &str, profile: &LanguageHeuristics) -> bool {
    let parts = split_line_code_and_comments(line, single_quote_mode(Some(profile)));
    let code = parts.code.trim();
    if code.is_empty() {
        return false;
    }

    if profile.debug_logs.iter().any(|pat| pat.matches(code)) {
        return true;
    }

    if profile.has_hook(SyntaxHook::BarePrintCall) && has_bare_print_call(code) {
        return true;
    }

    profile.has_hook(SyntaxHook::RubyDebugPrint)
        && has_ruby_p_debug_call(&strip_string_literal_contents(
            code,
            single_quote_mode(Some(profile)),
        ))
}

fn has_ruby_p_debug_call(code: &str) -> bool {
    let bytes = code.as_bytes();
    let mut start = 0;
    while let Some(rel) = code[start..].find('p') {
        let idx = start + rel;
        start = idx + 1;
        let before_ok = idx == 0
            || (!is_ident_byte(bytes[idx - 1]) && bytes[idx - 1] != b'.' && bytes[idx - 1] != b':');
        if !before_ok || preceding_word(&code[..idx]) == "def" {
            continue;
        }
        if ruby_p_tail_looks_like_debug_call(&code[idx + 1..]) {
            return true;
        }
    }
    false
}

fn preceding_word(prefix: &str) -> &str {
    prefix
        .trim_end()
        .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .next()
        .unwrap_or("")
}

fn ruby_p_tail_looks_like_debug_call(after: &str) -> bool {
    if after.starts_with('(') {
        return true;
    }
    let Some(rest) = after.strip_prefix(' ').or_else(|| after.strip_prefix('\t')) else {
        return false;
    };
    let arg = rest.trim_start();
    // Ignore assignments (`p = 1`), binary ops (`p + 1`, `p == 2`), and trailing keywords (`p if ...`).
    if arg.is_empty()
        || arg.starts_with([
            '=', '+', '-', '*', '/', '%', '<', '>', '!', '&', '|', '^', '?', ',', ')', ']', '}',
            ';',
        ])
    {
        return false;
    }
    let first_word = arg
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .next()
        .unwrap_or("");
    !matches!(
        first_word,
        "if" | "unless"
            | "while"
            | "until"
            | "and"
            | "or"
            | "in"
            | "do"
            | "then"
            | "end"
            | "rescue"
    )
}

fn has_bare_print_call(code: &str) -> bool {
    let bytes = code.as_bytes();
    let mut start = 0;
    while let Some(rel) = code[start..].find("print(") {
        let idx = start + rel;
        let before_ok = idx == 0
            || (!is_ident_byte(bytes[idx - 1]) && bytes[idx - 1] != b'.' && bytes[idx - 1] != b':');
        if before_ok {
            let prefix = code[..idx].trim_end();
            let prev_word = prefix
                .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
                .unwrap_or("");
            if !matches!(prev_word, "def" | "fn" | "func" | "function" | "async") {
                return true;
            }
        }
        start = idx + 1;
    }
    false
}
