//! GitHub Actions workflow command annotation formatter (`::error`, `::warning`, `::notice`).

use std::fmt::Write as _;
use std::path::Path;

use diffvet_core::{
    AnalysisReport, AnalyzerDiagnosticLevel, Finding, RuleSeverity, normalize_display_path,
    normalize_line_span,
};

use super::ordered_finding_groups;

/// Renders `report` as properly escaped GitHub Actions workflow annotation commands.
///
/// Findings are emitted in risk-priority order (`Flagged` files first) so high-severity issues
/// surface before GitHub's per-step annotation cap. Returns an empty string when there are no
/// active findings.
#[must_use]
pub fn format_github(report: &AnalysisReport) -> String {
    if report.findings.is_empty() && report.analyzer_diagnostics.is_empty() {
        return String::new();
    }

    let mut out = String::new();
    for group in ordered_finding_groups(report) {
        for finding in group.findings {
            let Some(command) = severity_to_github_command(finding.severity) else {
                continue;
            };
            let file_path = normalize_github_file_path(&finding.path);
            let (start_line, end_line) = normalize_line_span(finding.line_start, finding.line_end);
            let title = format_annotation_title(finding);
            let message = format_annotation_message(finding);

            let esc_file = escape_github_property(&file_path);
            let esc_title = escape_github_property(&title);
            let esc_message = escape_github_data(&message);

            if end_line > start_line {
                let _ = writeln!(
                    out,
                    "::{command} file={esc_file},line={start_line},endLine={end_line},title={esc_title}::{esc_message}"
                );
            } else {
                let _ = writeln!(
                    out,
                    "::{command} file={esc_file},line={start_line},title={esc_title}::{esc_message}"
                );
            }
        }
    }

    for diag in &report.analyzer_diagnostics {
        let command = match diag.level {
            AnalyzerDiagnosticLevel::Warn => "warning",
            AnalyzerDiagnosticLevel::Info => "notice",
        };
        let title = escape_github_property(&format!("[analyzer:{}]", diag.analyzer));
        let message = escape_github_data(&diag.message);
        let _ = writeln!(out, "::{command} title={title}::{message}");
    }

    out
}

/// Maps a [`RuleSeverity`] to its GitHub Actions workflow annotation command name.
#[must_use]
pub const fn severity_to_github_command(severity: RuleSeverity) -> Option<&'static str> {
    match severity {
        RuleSeverity::Error => Some("error"),
        RuleSeverity::Warn => Some("warning"),
        RuleSeverity::Info => Some("notice"),
        RuleSeverity::Off => None,
    }
}

/// Escapes a GitHub Actions workflow command property value (`file`, `title`, etc.) per
/// `actions/toolkit`: `%` -> `%25`, `\r` -> `%0D`, `\n` -> `%0A`, `:` -> `%3A`, `,` -> `%2C`.
#[must_use]
pub fn escape_github_property(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '%' => escaped.push_str("%25"),
            '\r' => escaped.push_str("%0D"),
            '\n' => escaped.push_str("%0A"),
            ':' => escaped.push_str("%3A"),
            ',' => escaped.push_str("%2C"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// Escapes a GitHub Actions workflow command message payload per `actions/toolkit`:
/// `%` -> `%25`, `\r` -> `%0D`, `\n` -> `%0A`.
#[must_use]
pub fn escape_github_data(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '%' => escaped.push_str("%25"),
            '\r' => escaped.push_str("%0D"),
            '\n' => escaped.push_str("%0A"),
            other => escaped.push(other),
        }
    }
    escaped
}

fn normalize_github_file_path(path: &Path) -> String {
    let normalized = normalize_display_path(path);
    let mut trimmed = normalized.as_str();
    while let Some(rest) = trimmed.strip_prefix("./") {
        trimmed = rest;
    }
    trimmed.to_owned()
}

fn format_annotation_title(finding: &Finding) -> String {
    let title = finding.title.trim();
    if title.is_empty() {
        format!("[{}]", finding.rule_id)
    } else {
        format!("[{}] {title}", finding.rule_id)
    }
}

fn format_annotation_message(finding: &Finding) -> String {
    let explanation = finding.explanation.trim();
    let hint = finding.remediation_hint.trim();
    let title = finding.title.trim();

    match (explanation.is_empty(), hint.is_empty()) {
        (false, false) => format!("{explanation}\nHint: {hint}"),
        (false, true) => explanation.to_owned(),
        (true, false) => {
            if title.is_empty() {
                hint.to_owned()
            } else {
                format!("{title}\nHint: {hint}")
            }
        }
        (true, true) => {
            if title.is_empty() {
                finding.rule_id.as_builtin().map_or_else(
                    || finding.rule_id.as_str().to_owned(),
                    |id| id.metadata().short_description.to_owned(),
                )
            } else {
                title.to_owned()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use diffvet_core::{AnalysisReport, Finding, RuleId, RuleSeverity};

    use crate::report::test_helpers::empty_budget;

    use super::{
        escape_github_data, escape_github_property, format_github, severity_to_github_command,
    };

    #[test]
    fn maps_severities_to_github_commands() {
        assert_eq!(
            severity_to_github_command(RuleSeverity::Error),
            Some("error")
        );
        assert_eq!(
            severity_to_github_command(RuleSeverity::Warn),
            Some("warning")
        );
        assert_eq!(
            severity_to_github_command(RuleSeverity::Info),
            Some("notice")
        );
        assert_eq!(severity_to_github_command(RuleSeverity::Off), None);
    }

    #[test]
    fn escapes_github_properties_and_data_without_double_escaping() {
        assert_eq!(
            escape_github_property("100% done: a,b\r\nc"),
            "100%25 done%3A a%2Cb%0D%0Ac"
        );
        assert_eq!(
            escape_github_data("100% done: a,b\r\nc"),
            "100%25 done: a,b%0D%0Ac"
        );
        // Existing `%0A` sequences must escape `%` first to `%250A`.
        assert_eq!(escape_github_property("%0A"), "%250A");
        assert_eq!(escape_github_data("%0A"), "%250A");
    }

    #[test]
    fn emits_empty_output_when_no_findings_exist() {
        let report = AnalysisReport {
            source_label: "origin/main...HEAD".to_owned(),
            findings: Vec::new(),
            files: Vec::new(),
            budget: empty_budget(0, 0, 0, 0),
            analyzer_metadata: Vec::new(),
            analyzer_diagnostics: Vec::new(),
            moved_blocks: Vec::new(),
        };
        assert_eq!(format_github(&report), "");
    }

    #[test]
    fn emits_properly_escaped_single_and_multiline_annotations_for_all_levels() {
        let report = AnalysisReport {
            source_label: "origin/main...HEAD".to_owned(),
            findings: vec![
                Finding {
                    rule_id: RuleId::SecEnvOrSecret.into(),
                    severity: RuleSeverity::Error,
                    path: PathBuf::from(r".\src\a,b:c%1.rs"),
                    line_start: 10,
                    line_end: 10,
                    title: "Secret: key, 100%\nleak".to_owned(),
                    explanation: "Line 10 has 100% real key:\r\nredact it.".to_owned(),
                    remediation_hint: "Rotate key, then remove.".to_owned(),
                    hunk_id: None,
                    analyzer: None,
                    category: None,
                },
                Finding {
                    rule_id: RuleId::ErrSwallowedCatch.into(),
                    severity: RuleSeverity::Warn,
                    path: PathBuf::from("src/worker.ts"),
                    line_start: 4,
                    line_end: 7,
                    title: "Swallowed catch".to_owned(),
                    explanation: "Empty catch block.".to_owned(),
                    remediation_hint: String::new(),
                    hunk_id: None,
                    analyzer: None,
                    category: None,
                },
                Finding {
                    rule_id: RuleId::CodeComplexitySpike.into(),
                    severity: RuleSeverity::Info,
                    path: PathBuf::from("src/complex.rs"),
                    line_start: 20,
                    line_end: 15,
                    title: "Complex function".to_owned(),
                    explanation: String::new(),
                    remediation_hint: "Split helper.".to_owned(),
                    hunk_id: None,
                    analyzer: None,
                    category: None,
                },
                Finding {
                    rule_id: RuleId::CodeDuplicateBlock.into(),
                    severity: RuleSeverity::Off,
                    path: PathBuf::from("src/dup.rs"),
                    line_start: 1,
                    line_end: 5,
                    title: "Disabled".to_owned(),
                    explanation: "Should be skipped".to_owned(),
                    remediation_hint: String::new(),
                    hunk_id: None,
                    analyzer: None,
                    category: None,
                },
            ],
            files: Vec::new(),
            budget: empty_budget(3, 1, 1, 1),
            analyzer_metadata: Vec::new(),
            analyzer_diagnostics: Vec::new(),
            moved_blocks: Vec::new(),
        };

        let out = format_github(&report);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3);

        // Ungrouped findings are ordered alphabetically by normalized path.
        // 1. ./src/a,b:c%1.rs (error, single-line -> no endLine, full property/data escaping)
        assert_eq!(
            lines[0],
            "::error file=src/a%2Cb%3Ac%251.rs,line=10,title=[sec.env-or-secret] Secret%3A key%2C 100%25%0Aleak::Line 10 has 100%25 real key:%0D%0Aredact it.%0AHint: Rotate key, then remove."
        );
        // 2. src/complex.rs (notice, normalized 15..=20 -> line=15,endLine=20)
        assert_eq!(
            lines[1],
            "::notice file=src/complex.rs,line=15,endLine=20,title=[code.complexity-spike] Complex function::Complex function%0AHint: Split helper."
        );
        // 3. src/worker.ts (warning, multi-line -> endLine=7)
        assert_eq!(
            lines[2],
            "::warning file=src/worker.ts,line=4,endLine=7,title=[err.swallowed-catch] Swallowed catch::Empty catch block."
        );
    }
}
