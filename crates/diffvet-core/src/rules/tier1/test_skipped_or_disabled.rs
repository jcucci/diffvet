//! Tier 1 rule `test.skipped-or-disabled`: detects newly added test skip/ignore markers.

use crate::config::RuleId;
use crate::diff::{DiffLineKind, FileStatus};
use crate::rules::helpers::{
    consume_removed_match, is_doc_file, is_ident_byte, removed_line_counts, single_quote_mode,
    split_line_code_and_comments, strip_string_literal_contents,
};
use crate::rules::heuristics::{LanguageHeuristics, SyntaxHook};
use crate::rules::{AnalysisContext, Finding, Rule, RuleCategory};

const REMEDIATION_HINT: &str = "Re-enable the skipped or ignored test and fix the underlying failure instead of disabling test coverage.";

/// Detects newly added skip/ignore test markers defined by registered
/// [`LanguageHeuristics`] profiles (`Skip =`, `[Ignore]`, `.skip(`, `xit`, `#[ignore]`,
/// `@pytest.mark.skip`, `t.Skip`, `@Disabled`, etc.).
#[derive(Debug, Default, Clone, Copy)]
pub struct TestSkippedOrDisabledRule;

impl Rule for TestSkippedOrDisabledRule {
    fn id(&self) -> RuleId {
        RuleId::TestSkippedOrDisabled
    }

    fn category(&self) -> RuleCategory {
        RuleCategory::Tests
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
                    let Some(marker) = detect_test_skip_marker(&line.content, profile) else {
                        continue;
                    };

                    let line_no = line.new_line_no.unwrap_or_else(|| hunk.new_start.max(1));
                    findings.push(Finding {
                        rule_id: self.id().into(),
                        severity,
                        path: file.path.clone(),
                        line_start: line_no,
                        line_end: line_no,
                        title: format!("Test skipped or disabled via `{marker}`"),
                        explanation: format!(
                            "Added test skip/ignore marker `{marker}` at line {line_no} in `{}`.",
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

/// Detects a test skip/ignore marker on `line` using `profile`.
fn detect_test_skip_marker(line: &str, profile: &LanguageHeuristics) -> Option<&'static str> {
    if line.trim().is_empty() {
        return None;
    }

    let parts = split_line_code_and_comments(line, single_quote_mode(Some(profile)));
    let code = parts.code.trim();
    if code.is_empty() {
        return None;
    }

    if profile.has_hook(SyntaxHook::RustIgnoreAttr) && has_rust_ignore_attr(code) {
        return Some("#[ignore]");
    }

    if profile.has_hook(SyntaxHook::CSharpSkipAndIgnoreAttr) {
        if has_csharp_ignore_attr(code) {
            return Some("[Ignore]");
        }
        if has_csharp_skip_attribute_arg(code) {
            return Some("Skip =");
        }
    }

    if profile.has_hook(SyntaxHook::JsDotSkipCall) && has_js_test_skip_call(code) {
        return Some(".skip(");
    }

    if profile.has_hook(SyntaxHook::RubyTestSkip)
        && has_ruby_skip_call(&strip_string_literal_contents(
            code,
            single_quote_mode(Some(profile)),
        ))
    {
        return Some("skip");
    }

    if profile.has_hook(SyntaxHook::CppGTestDisabled) && has_cpp_gtest_disabled(code) {
        return Some("DISABLED_");
    }

    for pat in profile.test_skips {
        if pat.matches(code) {
            return Some(pat.label);
        }
    }

    None
}

fn has_rust_ignore_attr(code: &str) -> bool {
    let mut start = 0;
    while let Some(rel) = code[start..].find("#[") {
        let idx = start + rel;
        let after_prefix = &code[idx + 2..];
        let body = after_prefix
            .split_once(']')
            .map_or(after_prefix, |(inner, _)| inner);
        for item in body.split(',') {
            let trimmed = item.trim();
            if let Some(tail) = trimmed.strip_prefix("ignore") {
                if tail.is_empty()
                    || tail.starts_with('=')
                    || tail.starts_with('(')
                    || tail.starts_with(char::is_whitespace)
                {
                    return true;
                }
            }
        }
        start = idx + 2;
    }
    false
}

fn has_csharp_ignore_attr(code: &str) -> bool {
    if !code.starts_with('[') {
        return false;
    }
    let mut rest = code;
    while let Some(open_rel) = rest.find('[') {
        let after_open = &rest[open_rel + 1..];
        let Some((body, tail)) = after_open.split_once(']') else {
            break;
        };
        for item in body.split(',') {
            let trimmed = item.trim();
            if let Some(after_ignore) = trimmed.strip_prefix("Ignore") {
                if after_ignore.is_empty()
                    || after_ignore.starts_with('(')
                    || after_ignore.starts_with("Attribute")
                {
                    return true;
                }
            }
        }
        rest = tail;
    }
    false
}

fn has_csharp_skip_attribute_arg(code: &str) -> bool {
    let bytes = code.as_bytes();
    let mut start = 0;
    while let Some(rel) = code[start..].find("Skip") {
        let idx = start + rel;
        let before_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        if before_ok {
            let after_skip = code[idx + "Skip".len()..].trim_start();
            if let Some(after_eq) = after_skip.strip_prefix('=') {
                if after_eq.starts_with('=') {
                    start = idx + 1;
                    continue;
                }
                let val = after_eq.trim_start();
                let is_string_reason = val.starts_with('"')
                    || val.starts_with("@\"")
                    || val.starts_with("$\"")
                    || val.starts_with("$@\"")
                    || val.starts_with("@$\"");
                let in_test_attr = code.starts_with('[')
                    && (code.contains("Fact")
                        || code.contains("Theory")
                        || code.contains("InlineData")
                        || code.contains("MemberData")
                        || code.contains("ClassData")
                        || code.contains("Test"));
                if is_string_reason || in_test_attr {
                    return true;
                }
            }
        }
        start = idx + 1;
    }
    false
}

fn has_js_test_skip_call(code: &str) -> bool {
    let bytes = code.as_bytes();
    let mut start = 0;
    while let Some(rel) = code[start..].find(".skip(") {
        let idx = start + rel;

        // Extract receiver identifier before `.skip(`.
        let mut recv_start = idx;
        while recv_start > 0 && is_ident_byte(bytes[recv_start - 1]) {
            recv_start -= 1;
        }
        let receiver = &code[recv_start..idx];
        let receiver_is_test_runner = matches!(
            receiver,
            "it" | "test"
                | "describe"
                | "context"
                | "suite"
                | "specify"
                | "bench"
                | "fixture"
                | "step"
                | "scenario"
        );

        let after_paren = code[idx + ".skip(".len()..].trim_start();
        let arg_is_string_literal = after_paren.starts_with('\'')
            || after_paren.starts_with('"')
            || after_paren.starts_with('`');

        // Matches known test runners (e.g. `test.skip(...)`, `it.skip(...)`, `test.skip()`),
        // or custom runner helpers whose first argument is a test name string literal
        // (while ignoring iterator/LINQ/stream `.skip(10)`).
        if receiver_is_test_runner || arg_is_string_literal {
            return true;
        }

        start = idx + 1;
    }
    false
}

fn has_ruby_skip_call(code: &str) -> bool {
    if code.trim() == "skip" {
        return true;
    }
    let bytes = code.as_bytes();
    let mut start = 0;
    while let Some(rel) = code[start..].find("skip") {
        let idx = start + rel;
        start = idx + 1;
        let before_ok = idx == 0
            || (!is_ident_byte(bytes[idx - 1]) && bytes[idx - 1] != b'.' && bytes[idx - 1] != b':');
        let prev_word = code[..idx]
            .trim_end()
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
            .unwrap_or("");
        if !before_ok || prev_word == "def" {
            continue;
        }
        if ruby_skip_tail_is_call(&code[idx + "skip".len()..]) {
            return true;
        }
    }
    false
}

fn ruby_skip_tail_is_call(after: &str) -> bool {
    if after.starts_with('(') || after.trim_start().starts_with(';') {
        return true;
    }
    let Some(rest) = after.strip_prefix(' ').or_else(|| after.strip_prefix('\t')) else {
        return false;
    };
    let arg = rest.trim_start();
    arg.starts_with('"') || arg.starts_with('\'') || arg.starts_with("if ")
}

const GTEST_MACRO_NAMES: &[&str] = &[
    "TEST",
    "TEST_F",
    "TEST_P",
    "TYPED_TEST",
    "TYPED_TEST_P",
    "INSTANTIATE_TEST_SUITE_P",
    "INSTANTIATE_TEST_CASE_P",
];

fn has_cpp_gtest_disabled(code: &str) -> bool {
    let bytes = code.as_bytes();
    for macro_name in GTEST_MACRO_NAMES {
        let mut start = 0;
        while let Some(rel) = code[start..].find(macro_name) {
            let idx = start + rel;
            start = idx + 1;
            let before_ok = idx == 0
                || (!is_ident_byte(bytes[idx - 1])
                    && bytes[idx - 1] != b'.'
                    && bytes[idx - 1] != b':');
            if !before_ok {
                continue;
            }
            let after_name = code[idx + macro_name.len()..].trim_start();
            let Some(after_open) = after_name.strip_prefix('(') else {
                continue;
            };
            let args = after_open
                .split_once(')')
                .map_or(after_open, |(inner, _)| inner);
            if contains_leading_ident_prefix(args, "DISABLED_") {
                return true;
            }
        }
    }
    false
}

fn contains_leading_ident_prefix(haystack: &str, prefix: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(prefix) {
        let idx = start + rel;
        if idx == 0 || !is_ident_byte(bytes[idx - 1]) {
            return true;
        }
        start = idx + 1;
    }
    false
}
