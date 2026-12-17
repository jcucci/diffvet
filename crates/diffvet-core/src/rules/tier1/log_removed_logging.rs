//! Tier 1 rule `log.removed-logging`: detects deleted structured/logger calls in modified production hunks.

use crate::config::RuleId;
use crate::diff::{DiffLineKind, FileStatus};
use crate::rules::helpers::{
    anchor_line_for_removed_index, hunk_line_starts_cfg_test_mod, is_doc_file, is_ident_byte,
    is_rust_test_line, is_test_file, rust_cfg_test_start_line, single_quote_mode,
    split_line_code_and_comments,
};
use crate::rules::heuristics::LanguageHeuristics;
use crate::rules::{AnalysisContext, Finding, Rule, RuleCategory};

const REMEDIATION_HINT: &str = "Restore the removed production logging or replace it with equivalent structured observability so failures remain diagnosable.";

/// Detects structured or production logger calls deleted in modified production hunks
/// without a replacement logger call in the same hunk.
#[derive(Debug, Default, Clone, Copy)]
pub struct LogRemovedLoggingRule;

impl Rule for LogRemovedLoggingRule {
    fn id(&self) -> RuleId {
        RuleId::LogRemovedLogging
    }

    fn category(&self) -> RuleCategory {
        RuleCategory::Observability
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

            let profile = ctx.language_for_path(&file.path);
            if is_test_file(&file.path, profile) {
                continue;
            }

            let cfg_test_line = rust_cfg_test_start_line(file, profile);

            for hunk in &file.hunks {
                let mut saw_cfg_test_in_hunk = false;
                let mut removed_log_indices: Vec<usize> = Vec::new();
                let mut added_log_count: usize = 0;

                for (idx, line) in hunk.lines.iter().enumerate() {
                    if hunk_line_starts_cfg_test_mod(profile, hunk, idx) {
                        saw_cfg_test_in_hunk = true;
                    }

                    // Always compare against `cfg_test_line` in new-file coordinates.
                    let new_coord = line
                        .new_line_no
                        .or_else(|| Some(anchor_line_for_removed_index(hunk, idx)));
                    if is_rust_test_line(
                        profile,
                        hunk,
                        cfg_test_line,
                        new_coord,
                        saw_cfg_test_in_hunk,
                    ) {
                        continue;
                    }

                    match line.kind {
                        DiffLineKind::Removed => {
                            if is_structured_logger_call(&line.content, profile) {
                                removed_log_indices.push(idx);
                            }
                        }
                        DiffLineKind::Added => {
                            if is_structured_logger_call(&line.content, profile) {
                                added_log_count += 1;
                            }
                        }
                        DiffLineKind::Context => {}
                    }
                }

                if removed_log_indices.is_empty() || added_log_count > 0 {
                    continue;
                }

                let first_removed_idx = removed_log_indices[0];
                let last_removed_idx = *removed_log_indices.last().unwrap_or(&first_removed_idx);
                let line_start = anchor_line_for_removed_index(hunk, first_removed_idx);
                let line_end =
                    anchor_line_for_removed_index(hunk, last_removed_idx).max(line_start);
                let count = removed_log_indices.len();
                let sample = hunk.lines[first_removed_idx].content.trim();

                findings.push(Finding {
                    rule_id: self.id().into(),
                    severity,
                    path: file.path.clone(),
                    line_start,
                    line_end,
                    title: "Structured logging removed without replacement".to_owned(),
                    explanation: if count == 1 {
                        format!(
                            "Removed logger call `{sample}` in `{}` without adding replacement logging in this hunk.",
                            file.path.display()
                        )
                    } else {
                        format!(
                            "Removed {count} logger calls (starting with `{sample}`) in `{}` without adding replacement logging in this hunk.",
                            file.path.display()
                        )
                    },
                    remediation_hint: REMEDIATION_HINT.to_owned(),
                    hunk_id: Some(hunk.id.clone()),
                    analyzer: None,
                    category: None,
                });
            }
        }

        findings
    }
}

/// Returns `true` if `line` invokes a structured/production logger call (language-specific
/// patterns from `profile` plus universal receiver-based `logger.*` / `log.*` calls).
fn is_structured_logger_call(line: &str, profile: Option<&LanguageHeuristics>) -> bool {
    let parts = split_line_code_and_comments(line, single_quote_mode(profile));
    let code = parts.code.trim();
    if code.is_empty() {
        return false;
    }

    if let Some(lang) = profile {
        if lang.structured_logs.iter().any(|pat| pat.matches(code)) {
            return true;
        }
    }

    // Universal receiver-based structured logger calls (`logger.info(`, `logging.error(`, `slog.Warn(`, `log.Errorf(`, `Rails.logger.warn(`, etc.).
    has_receiver_logger_call(code)
}

fn has_receiver_logger_call(code: &str) -> bool {
    let bytes = code.as_bytes();
    for (dot_idx, &b) in bytes.iter().enumerate() {
        if b != b'.' || dot_idx == 0 {
            continue;
        }

        // Extract identifier immediately before `.` (or before `().` like `zap.L().Info(`).
        let mut recv_end = dot_idx;
        if recv_end >= 2 && bytes[recv_end - 1] == b')' && bytes[recv_end - 2] == b'(' {
            recv_end -= 2;
        }
        let mut recv_start = recv_end;
        while recv_start > 0 && is_ident_byte(bytes[recv_start - 1]) {
            recv_start -= 1;
        }
        let receiver = &code[recv_start..recv_end];

        // Extract method name immediately after `.` up to `(` or `<`.
        let mut method_end = dot_idx + 1;
        while method_end < bytes.len() && is_ident_byte(bytes[method_end]) {
            method_end += 1;
        }
        if method_end == dot_idx + 1 {
            continue;
        }
        let next_non_ws = code[method_end..].trim_start().as_bytes().first().copied();
        if !matches!(next_non_ws, Some(b'(' | b'<')) {
            continue;
        }
        let method = &code[dot_idx + 1..method_end];

        if !is_logger_receiver(receiver, &code[..recv_start]) {
            continue;
        }

        if is_logger_method(method) {
            return true;
        }
    }
    false
}

fn ends_with_ignore_ascii_case(haystack: &str, suffix: &str) -> bool {
    if haystack.len() < suffix.len() {
        return false;
    }
    let split = haystack.len() - suffix.len();
    haystack.is_char_boundary(split) && haystack[split..].eq_ignore_ascii_case(suffix)
}

fn is_logger_receiver(receiver: &str, before_receiver: &str) -> bool {
    const EXACT_RECEIVERS: &[&str] = &[
        "log",
        "logger",
        "logging",
        "slog",
        "zap",
        "pino",
        "winston",
        "bunyan",
        "zerolog",
        "logrus",
        "structlog",
        "serilog",
        "telemetry",
    ];
    EXACT_RECEIVERS
        .iter()
        .any(|&cand| receiver.eq_ignore_ascii_case(cand))
        || ends_with_ignore_ascii_case(receiver, "logger")
        || ends_with_ignore_ascii_case(receiver, "_log")
        || (receiver.eq_ignore_ascii_case("l")
            && ends_with_ignore_ascii_case(before_receiver, "zap."))
}

fn is_logger_method(method: &str) -> bool {
    const LOGGER_METHODS: &[&str] = &[
        "trace",
        "debug",
        "info",
        "information",
        "warn",
        "warning",
        "error",
        "err",
        "fatal",
        "critical",
        "crit",
        "exception",
        "verbose",
        "audit",
        "event",
        "log",
        "print",
        "printf",
        "println",
        "infof",
        "warnf",
        "warningf",
        "errorf",
        "debugf",
        "fatalf",
        "fatalln",
        "panic",
        "panicf",
        "panicln",
        "infocontext",
        "warncontext",
        "errorcontext",
        "debugcontext",
    ];
    LOGGER_METHODS
        .iter()
        .any(|&cand| method.eq_ignore_ascii_case(cand))
}
