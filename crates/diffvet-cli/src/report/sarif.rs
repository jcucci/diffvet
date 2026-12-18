//! SARIF 2.1.0 report formatter compatible with GitHub Code Scanning and CI security tools.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use diffvet_core::{
    AnalysisReport, AnalyzerDiagnostic, AnalyzerDiagnosticLevel, CheckpointResolution, Finding,
    HunkId, RULE_CATALOG_HELP_URI, RuleMetadata, RuleSeverity, all_rule_metadata,
    normalize_display_path, normalize_line_span,
};
use serde::Serialize;

/// Official SARIF 2.1.0 JSON Schema URI.
pub const SARIF_SCHEMA_URI: &str = "https://json.schemastore.org/sarif-2.1.0.json";

/// SARIF specification version emitted by `diffvet check --format sarif`.
pub const SARIF_VERSION: &str = "2.1.0";

/// URI base ID representing the repository root in GitHub Code Scanning.
pub const SARIF_URI_BASE_ID: &str = "%SRCROOT%";

/// Information URI for the `diffvet` tool driver.
pub const TOOL_INFORMATION_URI: &str = "https://github.com/jcucci/diffvet";

/// Renders `report` as a deterministic, pretty-printed SARIF 2.1.0 JSON document compatible with
/// GitHub Code Scanning.
///
/// # Errors
/// Returns [`diffvet_core::Error::Io`] if JSON serialization unexpectedly fails.
pub fn format_sarif(
    report: &AnalysisReport,
    resolution: Option<&CheckpointResolution>,
) -> diffvet_core::Result<String> {
    let all_meta = all_rule_metadata();
    let mut rule_indices: BTreeMap<String, usize> = BTreeMap::new();
    let mut used_names: BTreeSet<String> = BTreeSet::new();
    let mut rules: Vec<SarifReportingDescriptor> = Vec::with_capacity(all_meta.len());

    for meta in &all_meta {
        rule_indices.insert(meta.id.as_str().to_owned(), rules.len());
        used_names.insert(meta.name.to_owned());
        rules.push(build_rule_descriptor(meta));
    }

    for finding in &report.findings {
        let id = finding.rule_id.as_str();
        if !rule_indices.contains_key(id) {
            rule_indices.insert(id.to_owned(), rules.len());
            rules.push(build_external_rule_descriptor(finding, &mut used_names));
        }
    }

    let results: Vec<SarifResult<'_>> = report
        .findings
        .iter()
        .map(|finding| build_result(finding, &rule_indices))
        .collect();

    let tool_execution_notifications: Vec<SarifNotification> = report
        .analyzer_diagnostics
        .iter()
        .map(build_execution_notification)
        .collect();

    let mut original_uri_base_ids = BTreeMap::new();
    original_uri_base_ids.insert(
        SARIF_URI_BASE_ID,
        SarifUriBaseDescription {
            description: SarifMessage {
                text: "The repository root directory.".to_owned(),
            },
        },
    );

    let log = SarifLog {
        schema: SARIF_SCHEMA_URI,
        version: SARIF_VERSION,
        runs: vec![SarifRun {
            tool: SarifTool {
                driver: SarifToolDriver {
                    name: "diffvet",
                    version: env!("CARGO_PKG_VERSION"),
                    semantic_version: env!("CARGO_PKG_VERSION"),
                    information_uri: TOOL_INFORMATION_URI,
                    rules,
                },
            },
            original_uri_base_ids,
            invocations: vec![SarifInvocation {
                execution_successful: true,
                tool_execution_notifications,
            }],
            results,
            properties: SarifRunProperties {
                source_label: &report.source_label,
                checkpoint_id: resolution.map(|res| res.checkpoint_id.as_str()),
            },
        }],
    };

    let mut json = serde_json::to_string_pretty(&log)
        .map_err(|err| diffvet_core::Error::Io(std::io::Error::other(err.to_string())))?;
    json.push('\n');
    Ok(json)
}

/// Maps a [`RuleSeverity`] to the corresponding SARIF 2.1.0 result/defaultConfiguration level.
#[must_use]
pub const fn severity_to_sarif_level(severity: RuleSeverity) -> &'static str {
    match severity {
        RuleSeverity::Error => "error",
        RuleSeverity::Warn => "warning",
        RuleSeverity::Info => "note",
        RuleSeverity::Off => "none",
    }
}

/// Encodes a repository-relative file path as a normalized RFC 3986 relative URI reference for
/// SARIF `artifactLocation.uri`.
#[must_use]
pub fn encode_sarif_artifact_uri(path: &Path) -> String {
    let display = normalize_display_path(path);
    let mut trimmed = display.as_str();
    while let Some(rest) = trimmed
        .strip_prefix("./")
        .or_else(|| trimmed.strip_prefix('/'))
    {
        trimmed = rest;
    }

    let mut encoded = String::with_capacity(trimmed.len());
    for byte in trimmed.bytes() {
        if is_sarif_uri_path_byte(byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

const fn is_sarif_uri_path_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~')
}

fn build_rule_descriptor(meta: &RuleMetadata) -> SarifReportingDescriptor {
    let help_text = format!(
        "{} Remediation: {}",
        meta.full_description, meta.default_remediation_hint
    );
    let help_markdown = format!(
        "**Category:** {}\n\n{}\n\n**Remediation:** {}",
        meta.category, meta.full_description, meta.default_remediation_hint
    );

    SarifReportingDescriptor {
        id: meta.id.as_str().to_owned(),
        name: meta.name.to_owned(),
        short_description: SarifMultiformatMessage {
            text: meta.short_description.to_owned(),
            markdown: None,
        },
        full_description: SarifMultiformatMessage {
            text: meta.full_description.to_owned(),
            markdown: None,
        },
        help_uri: RULE_CATALOG_HELP_URI,
        help: SarifMultiformatMessage {
            text: help_text,
            markdown: Some(help_markdown),
        },
        default_configuration: SarifReportingConfiguration {
            level: severity_to_sarif_level(meta.default_severity),
        },
        properties: SarifRuleProperties {
            category: meta.category.as_str(),
            tags: meta.tags.iter().map(|t| (*t).to_owned()).collect(),
            precision: meta.precision,
            security_severity: meta.security_severity,
        },
    }
}

/// Maximum length for SARIF `shortDescription.text` per GitHub Code Scanning limits.
const MAX_SARIF_SHORT_DESCRIPTION_CHARS: usize = 1024;

fn build_external_rule_descriptor(
    finding: &Finding,
    used_names: &mut BTreeSet<String>,
) -> SarifReportingDescriptor {
    let id = finding.rule_id.as_str().to_owned();
    let name = unique_external_rule_sarif_name(&id, used_names);
    let analyzer_label = finding.analyzer.as_deref();
    let default_category = if analyzer_label.is_some() {
        "Deep Analysis"
    } else {
        "Custom Rule"
    };
    let category = finding
        .effective_category()
        .map_or(default_category, |cat| cat.as_str());
    let raw_short_desc = if finding.title.trim().is_empty() {
        match analyzer_label {
            Some(label) => format!("Deep analyzer rule `{id}` from `{label}`"),
            None => format!("Custom Tree-sitter rule `{id}`"),
        }
    } else {
        finding.title.trim().to_owned()
    };
    let short_desc = truncate_sarif_text(&raw_short_desc, MAX_SARIF_SHORT_DESCRIPTION_CHARS);
    // Keep custom rule descriptors rule-scoped (avoid leaking the first finding's per-line
    // auto-generated snippet into `tool.driver.rules[].fullDescription` / `help`).
    let full_desc = if analyzer_label.is_some() && !finding.explanation.trim().is_empty() {
        finding.explanation.trim().to_owned()
    } else {
        raw_short_desc
    };
    let hint = finding.remediation_hint.trim();
    let help_text = if hint.is_empty() {
        full_desc.clone()
    } else {
        format!("{full_desc} Remediation: {hint}")
    };
    let header_line = match analyzer_label {
        Some(label) => format!("**Analyzer:** `{label}`"),
        None => format!("**Category:** {category}"),
    };
    let help_markdown = if hint.is_empty() {
        format!("{header_line}\n\n{full_desc}")
    } else {
        format!("{header_line}\n\n{full_desc}\n\n**Remediation:** {hint}")
    };

    let mut tags = vec!["diffvet".to_owned()];
    match analyzer_label {
        Some(label) => {
            tags.push("deep-analyzer".to_owned());
            tags.push(label.to_owned());
        }
        None => {
            tags.push("custom-rule".to_owned());
        }
    }
    if let Some(cat) = finding.effective_category() {
        tags.push(cat.as_str().to_ascii_lowercase().replace(' ', "-"));
    }

    SarifReportingDescriptor {
        id,
        name,
        short_description: SarifMultiformatMessage {
            text: short_desc,
            markdown: None,
        },
        full_description: SarifMultiformatMessage {
            text: full_desc,
            markdown: None,
        },
        help_uri: TOOL_INFORMATION_URI,
        help: SarifMultiformatMessage {
            text: help_text,
            markdown: Some(help_markdown),
        },
        default_configuration: SarifReportingConfiguration {
            level: severity_to_sarif_level(finding.severity),
        },
        properties: SarifRuleProperties {
            category,
            tags,
            precision: "high",
            security_severity: None,
        },
    }
}

fn unique_external_rule_sarif_name(rule_id: &str, used_names: &mut BTreeSet<String>) -> String {
    let base = external_rule_sarif_name(rule_id);
    if used_names.insert(base.clone()) {
        return base;
    }

    let mut suffix: usize = 2;
    loop {
        let candidate = format!("{base}{suffix}");
        if used_names.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn truncate_sarif_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = text.chars().take(keep).collect();
    out.push_str("...");
    out
}

fn external_rule_sarif_name(rule_id: &str) -> String {
    let mut name = String::new();
    for part in rule_id.split(|c: char| !c.is_ascii_alphanumeric()) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            name.push(first.to_ascii_uppercase());
            for ch in chars {
                name.push(ch);
            }
        }
    }
    if name.is_empty() {
        "DeepAnalyzerRule".to_owned()
    } else {
        name
    }
}

fn build_execution_notification(diag: &AnalyzerDiagnostic) -> SarifNotification {
    let level = match diag.level {
        AnalyzerDiagnosticLevel::Warn => "warning",
        AnalyzerDiagnosticLevel::Info => "note",
    };
    SarifNotification {
        level,
        message: SarifMessage {
            text: format!("[{}] {}", diag.analyzer, diag.message),
        },
    }
}

fn build_result<'a>(
    finding: &'a Finding,
    rule_indices: &BTreeMap<String, usize>,
) -> SarifResult<'a> {
    let (start_line, end_line) = normalize_line_span(finding.line_start, finding.line_end);
    let default_category = if finding.analyzer.is_some() {
        "Deep Analysis"
    } else {
        "Custom Rule"
    };
    let category = finding
        .effective_category()
        .map_or(default_category, |cat| cat.as_str());

    SarifResult {
        rule_id: finding.rule_id.as_str(),
        rule_index: rule_indices.get(finding.rule_id.as_str()).copied(),
        level: severity_to_sarif_level(finding.severity),
        message: SarifMessage {
            text: format_result_message(finding),
        },
        locations: vec![SarifLocation {
            physical_location: SarifPhysicalLocation {
                artifact_location: SarifArtifactLocation {
                    uri: encode_sarif_artifact_uri(&finding.path),
                    uri_base_id: SARIF_URI_BASE_ID,
                },
                region: SarifRegion {
                    start_line,
                    end_line,
                },
            },
        }],
        properties: SarifResultProperties {
            category,
            hunk_id: finding.hunk_id.as_ref(),
            analyzer: finding.analyzer.as_deref(),
        },
    }
}

fn format_result_message(finding: &Finding) -> String {
    let title = finding.title.trim();
    let explanation = finding.explanation.trim();
    let hint = finding.remediation_hint.trim();

    let mut message = if !title.is_empty() && !explanation.is_empty() {
        if title.ends_with(['.', '!', '?', ':']) {
            format!("{title} {explanation}")
        } else {
            format!("{title}: {explanation}")
        }
    } else if !title.is_empty() {
        title.to_owned()
    } else if !explanation.is_empty() {
        explanation.to_owned()
    } else if let Some(builtin) = finding.rule_id.as_builtin() {
        builtin.metadata().short_description.to_owned()
    } else {
        finding.rule_id.as_str().to_owned()
    };

    if !hint.is_empty() {
        if message.ends_with(['.', '!', '?']) {
            let _ = write!(message, " Remediation: {hint}");
        } else {
            let _ = write!(message, ". Remediation: {hint}");
        }
    }

    message
}

#[derive(Debug, Serialize)]
struct SarifLog<'a> {
    #[serde(rename = "$schema")]
    schema: &'static str,
    version: &'static str,
    runs: Vec<SarifRun<'a>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifRun<'a> {
    tool: SarifTool,
    original_uri_base_ids: BTreeMap<&'static str, SarifUriBaseDescription>,
    invocations: Vec<SarifInvocation>,
    results: Vec<SarifResult<'a>>,
    properties: SarifRunProperties<'a>,
}

#[derive(Debug, Serialize)]
struct SarifUriBaseDescription {
    description: SarifMessage,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifRunProperties<'a> {
    source_label: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    checkpoint_id: Option<&'a str>,
}

#[derive(Debug, Serialize)]
struct SarifTool {
    driver: SarifToolDriver,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifToolDriver {
    name: &'static str,
    version: &'static str,
    semantic_version: &'static str,
    information_uri: &'static str,
    rules: Vec<SarifReportingDescriptor>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifReportingDescriptor {
    id: String,
    name: String,
    short_description: SarifMultiformatMessage,
    full_description: SarifMultiformatMessage,
    help_uri: &'static str,
    help: SarifMultiformatMessage,
    default_configuration: SarifReportingConfiguration,
    properties: SarifRuleProperties,
}

#[derive(Debug, Serialize)]
struct SarifMultiformatMessage {
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    markdown: Option<String>,
}

#[derive(Debug, Serialize)]
struct SarifReportingConfiguration {
    level: &'static str,
}

#[derive(Debug, Serialize)]
struct SarifRuleProperties {
    category: &'static str,
    tags: Vec<String>,
    precision: &'static str,
    #[serde(rename = "security-severity", skip_serializing_if = "Option::is_none")]
    security_severity: Option<&'static str>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifInvocation {
    execution_successful: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_execution_notifications: Vec<SarifNotification>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifNotification {
    level: &'static str,
    message: SarifMessage,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifResult<'a> {
    rule_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    rule_index: Option<usize>,
    level: &'static str,
    message: SarifMessage,
    locations: Vec<SarifLocation>,
    properties: SarifResultProperties<'a>,
}

#[derive(Debug, Serialize)]
struct SarifMessage {
    text: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifLocation {
    physical_location: SarifPhysicalLocation,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifPhysicalLocation {
    artifact_location: SarifArtifactLocation,
    region: SarifRegion,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifArtifactLocation {
    uri: String,
    uri_base_id: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifRegion {
    start_line: u32,
    end_line: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifResultProperties<'a> {
    category: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    hunk_id: Option<&'a HunkId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    analyzer: Option<&'a str>,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    use diffvet_core::{
        AnalysisReport, CheckpointResolution, Finding, HunkId, ResolutionSummary, RuleId,
        RuleSeverity,
    };
    use serde_json::Value;

    use crate::report::test_helpers::empty_budget;

    use super::{
        SARIF_SCHEMA_URI, SARIF_URI_BASE_ID, SARIF_VERSION, encode_sarif_artifact_uri,
        format_sarif, severity_to_sarif_level,
    };

    /// Validates a parsed JSON value against the OASIS SARIF 2.1.0 schema structure and
    /// GitHub Code Scanning requirements.
    fn assert_valid_sarif_2_1_0(doc: &Value) {
        let root = doc.as_object().expect("SARIF root must be an object");
        assert_allowed_keys(root, &["$schema", "version", "runs"], "sarifLog");
        assert_eq!(
            root.get("$schema").and_then(Value::as_str),
            Some(SARIF_SCHEMA_URI)
        );
        assert_eq!(
            root.get("version").and_then(Value::as_str),
            Some(SARIF_VERSION)
        );

        let runs = root
            .get("runs")
            .and_then(Value::as_array)
            .expect("runs must be an array");
        assert_eq!(runs.len(), 1);

        let run = runs[0].as_object().expect("run must be an object");
        assert_allowed_keys(
            run,
            &[
                "tool",
                "originalUriBaseIds",
                "invocations",
                "results",
                "properties",
            ],
            "run",
        );

        let uri_bases = run
            .get("originalUriBaseIds")
            .and_then(Value::as_object)
            .expect("run.originalUriBaseIds must be an object");
        let srcroot = uri_bases
            .get(SARIF_URI_BASE_ID)
            .and_then(Value::as_object)
            .expect("originalUriBaseIds must define %SRCROOT%");
        assert_ne!(
            srcroot["description"]["text"]
                .as_str()
                .expect("%SRCROOT% description.text"),
            ""
        );

        let rule_id_by_index = assert_valid_sarif_driver(run);

        let invocations = run
            .get("invocations")
            .and_then(Value::as_array)
            .expect("invocations must be an array");
        assert_eq!(invocations.len(), 1);
        assert_eq!(
            invocations[0]
                .get("executionSuccessful")
                .and_then(Value::as_bool),
            Some(true)
        );

        assert_valid_sarif_results(run, &rule_id_by_index);
    }

    fn assert_valid_sarif_driver(run: &serde_json::Map<String, Value>) -> Vec<String> {
        let tool = run
            .get("tool")
            .and_then(Value::as_object)
            .expect("run.tool must be an object");
        assert_allowed_keys(tool, &["driver"], "tool");

        let driver = tool
            .get("driver")
            .and_then(Value::as_object)
            .expect("tool.driver must be an object");
        assert_allowed_keys(
            driver,
            &[
                "name",
                "version",
                "semanticVersion",
                "informationUri",
                "rules",
            ],
            "toolComponent",
        );
        assert_eq!(driver.get("name").and_then(Value::as_str), Some("diffvet"));
        let version = driver
            .get("version")
            .and_then(Value::as_str)
            .expect("driver.version must be a string");
        assert_ne!(version, "");
        let semver = driver
            .get("semanticVersion")
            .and_then(Value::as_str)
            .expect("driver.semanticVersion must be a string");
        assert_eq!(semver, version);
        assert!(
            semver.split('.').count() >= 3,
            "semanticVersion must follow SemVer: {semver}"
        );
        let info_uri = driver
            .get("informationUri")
            .and_then(Value::as_str)
            .expect("driver.informationUri must be a string");
        assert!(info_uri.starts_with("https://"));

        let rules = driver
            .get("rules")
            .and_then(Value::as_array)
            .expect("driver.rules must be an array");
        assert_valid_sarif_rules(rules)
    }

    fn assert_valid_sarif_rules(rules: &[Value]) -> Vec<String> {
        assert_eq!(rules.len(), RuleId::ALL.len());

        let mut seen_rule_ids = BTreeSet::new();
        let mut rule_id_by_index = Vec::with_capacity(rules.len());
        for rule in rules {
            let id = assert_valid_sarif_rule(rule);
            assert!(seen_rule_ids.insert(id.clone()), "duplicate rule id {id}");
            rule_id_by_index.push(id);
        }
        rule_id_by_index
    }

    fn assert_valid_sarif_rule(rule: &Value) -> String {
        let obj = rule.as_object().expect("rule must be an object");
        assert_allowed_keys(
            obj,
            &[
                "id",
                "name",
                "shortDescription",
                "fullDescription",
                "helpUri",
                "help",
                "defaultConfiguration",
                "properties",
            ],
            "reportingDescriptor",
        );

        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .expect("rule.id must be a string");
        assert_ne!(id, "");

        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .expect("rule.name must be a string");
        assert!(
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric()),
            "invalid rule name: {name}"
        );

        let short_text = obj["shortDescription"]["text"]
            .as_str()
            .expect("shortDescription.text");
        assert!(!short_text.is_empty() && short_text.len() <= 1024);
        assert_ne!(
            obj["fullDescription"]["text"]
                .as_str()
                .expect("fullDescription.text"),
            ""
        );
        assert!(
            obj["helpUri"]
                .as_str()
                .expect("helpUri")
                .starts_with("https://")
        );
        assert_ne!(obj["help"]["text"].as_str().expect("help.text"), "");
        assert_ne!(obj["help"]["markdown"].as_str().expect("help.markdown"), "");

        let default_level = obj["defaultConfiguration"]["level"]
            .as_str()
            .expect("defaultConfiguration.level");
        assert!(
            matches!(default_level, "error" | "warning" | "note" | "none"),
            "invalid defaultConfiguration.level: {default_level}"
        );

        assert_valid_sarif_rule_properties(&obj["properties"]);
        id.to_owned()
    }

    fn assert_valid_sarif_rule_properties(properties: &Value) {
        let props = properties
            .as_object()
            .expect("rule.properties must be an object");
        let tags = props
            .get("tags")
            .and_then(Value::as_array)
            .expect("rule.properties.tags must be an array");
        assert_ne!(tags.len(), 0);
        for tag in tags {
            assert!(tag.as_str().is_some_and(|s| !s.is_empty()));
        }
        if let Some(sec_sev) = props.get("security-severity") {
            let score: f64 = sec_sev
                .as_str()
                .expect("security-severity must be a string")
                .parse()
                .expect("security-severity must parse as f64");
            assert!((0.0..=10.0).contains(&score));
        }
    }

    fn assert_valid_sarif_results(
        run: &serde_json::Map<String, Value>,
        rule_id_by_index: &[String],
    ) {
        let results = run
            .get("results")
            .and_then(Value::as_array)
            .expect("results must be an array");

        for result in results {
            let obj = result.as_object().expect("result must be an object");
            assert_allowed_keys(
                obj,
                &[
                    "ruleId",
                    "ruleIndex",
                    "level",
                    "message",
                    "locations",
                    "properties",
                ],
                "result",
            );

            let rule_id = obj
                .get("ruleId")
                .and_then(Value::as_str)
                .expect("result.ruleId must be a string");
            let rule_index = usize::try_from(
                obj.get("ruleIndex")
                    .and_then(Value::as_u64)
                    .expect("result.ruleIndex must be a non-negative integer"),
            )
            .expect("ruleIndex fits in usize");
            assert_eq!(
                rule_id_by_index.get(rule_index).map(String::as_str),
                Some(rule_id),
                "ruleIndex {rule_index} must match ruleId {rule_id}"
            );

            let level = obj
                .get("level")
                .and_then(Value::as_str)
                .expect("result.level must be a string");
            assert!(
                matches!(level, "error" | "warning" | "note" | "none"),
                "invalid result.level: {level}"
            );

            let msg = obj
                .get("message")
                .and_then(Value::as_object)
                .expect("result.message must be an object");
            assert_allowed_keys(msg, &["text"], "message");
            assert!(
                msg.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty()),
                "result.message.text must be non-empty"
            );

            let locations = obj
                .get("locations")
                .and_then(Value::as_array)
                .expect("result.locations must be an array");
            assert_ne!(locations.len(), 0);
            for loc in locations {
                assert_valid_sarif_location(loc);
            }
        }
    }

    fn assert_valid_sarif_location(loc: &Value) {
        let loc_obj = loc.as_object().expect("location must be an object");
        assert_allowed_keys(loc_obj, &["physicalLocation"], "location");
        let phys = loc_obj["physicalLocation"]
            .as_object()
            .expect("physicalLocation must be an object");
        assert_allowed_keys(phys, &["artifactLocation", "region"], "physicalLocation");

        let artifact = phys["artifactLocation"]
            .as_object()
            .expect("artifactLocation must be an object");
        assert_allowed_keys(artifact, &["uri", "uriBaseId"], "artifactLocation");
        let uri = artifact["uri"].as_str().expect("artifactLocation.uri");
        assert_ne!(uri, "");
        assert!(
            !uri.contains('\\'),
            "URI must not contain backslashes: {uri}"
        );
        assert!(
            !uri.starts_with('/'),
            "relative URI must not start with /: {uri}"
        );
        assert!(
            !uri.contains([' ', '#', '?']),
            "URI must percent-encode reserved characters: {uri}"
        );
        assert_eq!(artifact["uriBaseId"].as_str(), Some(SARIF_URI_BASE_ID));

        let region = phys["region"]
            .as_object()
            .expect("region must be an object");
        assert_allowed_keys(region, &["startLine", "endLine"], "region");
        let start_line = region["startLine"].as_u64().expect("region.startLine");
        let end_line = region["endLine"].as_u64().expect("region.endLine");
        assert!(start_line >= 1, "SARIF startLine must be >= 1");
        assert!(end_line >= start_line, "SARIF endLine must be >= startLine");
    }

    fn assert_allowed_keys(obj: &serde_json::Map<String, Value>, allowed: &[&str], context: &str) {
        for key in obj.keys() {
            assert!(
                allowed.contains(&key.as_str()),
                "unexpected key `{key}` in SARIF {context}"
            );
        }
    }

    #[test]
    fn maps_all_rule_severities_to_sarif_levels() {
        assert_eq!(severity_to_sarif_level(RuleSeverity::Error), "error");
        assert_eq!(severity_to_sarif_level(RuleSeverity::Warn), "warning");
        assert_eq!(severity_to_sarif_level(RuleSeverity::Info), "note");
        assert_eq!(severity_to_sarif_level(RuleSeverity::Off), "none");
    }

    #[test]
    fn encodes_relative_uris_with_rfc3986_percent_encoding() {
        assert_eq!(
            encode_sarif_artifact_uri(Path::new("src/service.rs")),
            "src/service.rs"
        );
        assert_eq!(
            encode_sarif_artifact_uri(Path::new(r".\src\my file#1?v=100%.rs")),
            "src/my%20file%231%3Fv%3D100%25.rs"
        );
        assert_eq!(
            encode_sarif_artifact_uri(Path::new("././.env.local")),
            ".env.local"
        );
    }

    #[test]
    fn formats_empty_diff_as_valid_sarif_with_full_rule_catalog() {
        let report = AnalysisReport {
            source_label: "origin/main...HEAD".to_owned(),
            findings: Vec::new(),
            files: Vec::new(),
            budget: empty_budget(0, 0, 0, 0),
            analyzer_metadata: Vec::new(),
            analyzer_diagnostics: Vec::new(),
            moved_blocks: Vec::new(),
        };

        let raw = format_sarif(&report, None).unwrap();
        assert!(raw.ends_with('\n'));
        let parsed: Value = serde_json::from_str(&raw).expect("valid JSON");
        assert_valid_sarif_2_1_0(&parsed);
        assert_eq!(parsed["runs"][0]["results"].as_array().unwrap().len(), 0);
        assert_eq!(
            parsed["runs"][0]["properties"]["sourceLabel"],
            "origin/main...HEAD"
        );
        assert!(
            parsed["runs"][0]["properties"]
                .get("checkpointId")
                .is_none()
        );
    }

    fn build_override_fixture_report(
        sample_hunk_id: HunkId,
    ) -> (AnalysisReport, CheckpointResolution) {
        let report = AnalysisReport {
            source_label: "checkpoint delta".to_owned(),
            findings: vec![
                Finding {
                    // Effective severity overridden from default `error` to `info` -> `note`
                    rule_id: RuleId::SecEnvOrSecret.into(),
                    severity: RuleSeverity::Info,
                    path: PathBuf::from(r"config\my secrets #1.env"),
                    line_start: 0,
                    line_end: 0,
                    title: "Secret \"key\" detected".to_owned(),
                    explanation: "Matched key pattern with 100% confidence.".to_owned(),
                    remediation_hint: "Rotate credentials.".to_owned(),
                    hunk_id: Some(sample_hunk_id),
                    analyzer: None,
                    category: None,
                },
                Finding {
                    // Inverted line range normalizes to 8..=12; empty explanation/hint falls back cleanly
                    rule_id: RuleId::ErrSwallowedCatch.into(),
                    severity: RuleSeverity::Warn,
                    path: PathBuf::from("src/worker.ts"),
                    line_start: 12,
                    line_end: 8,
                    title: "Swallowed catch".to_owned(),
                    explanation: String::new(),
                    remediation_hint: String::new(),
                    hunk_id: None,
                    analyzer: None,
                    category: None,
                },
            ],
            files: Vec::new(),
            budget: empty_budget(2, 0, 1, 1),
            analyzer_metadata: Vec::new(),
            analyzer_diagnostics: Vec::new(),
            moved_blocks: Vec::new(),
        };

        let resolution = CheckpointResolution {
            checkpoint_id: "cp-12345".to_owned(),
            checkpoint_tree_sha: "abcdef1234567890".to_owned(),
            checkpoint_created_at: "2026-01-01T00:00:00Z".to_owned(),
            checkpoint_branch: Some("feat/test".to_owned()),
            checkpoint_head_sha: None,
            findings: Vec::new(),
            comments: Vec::new(),
            summary: ResolutionSummary {
                total: 0,
                resolved: 0,
                modified: 0,
                unchanged: 0,
            },
        };

        (report, resolution)
    }

    #[test]
    fn formats_findings_with_overrides_special_chars_and_checkpoint_metadata() {
        let sample_hunk_id =
            HunkId::compute(Path::new("config/my secrets #1.env"), 0, 0, 1, 1, &[]);
        let (report, resolution) = build_override_fixture_report(sample_hunk_id.clone());

        let raw = format_sarif(&report, Some(&resolution)).unwrap();
        let parsed: Value = serde_json::from_str(&raw).expect("valid JSON");
        assert_valid_sarif_2_1_0(&parsed);

        // Rule defaultConfiguration remains `error`, while result.level reflects override `note`.
        assert_eq!(
            parsed["runs"][0]["tool"]["driver"]["rules"][0]["defaultConfiguration"]["level"],
            "error"
        );
        let first = &parsed["runs"][0]["results"][0];
        assert_eq!(first["ruleId"], "sec.env-or-secret");
        assert_eq!(first["ruleIndex"], 0);
        assert_eq!(first["level"], "note");
        assert_eq!(
            first["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
            "config/my%20secrets%20%231.env"
        );
        assert_eq!(
            first["locations"][0]["physicalLocation"]["region"]["startLine"],
            1
        );
        assert_eq!(
            first["locations"][0]["physicalLocation"]["region"]["endLine"],
            1
        );
        assert_eq!(first["properties"]["hunkId"], sample_hunk_id.as_str());

        let second = &parsed["runs"][0]["results"][1];
        assert_eq!(second["ruleId"], "err.swallowed-catch");
        assert_eq!(second["level"], "warning");
        assert_eq!(
            second["locations"][0]["physicalLocation"]["region"]["startLine"],
            8
        );
        assert_eq!(
            second["locations"][0]["physicalLocation"]["region"]["endLine"],
            12
        );
        assert_eq!(second["message"]["text"], "Swallowed catch");
        assert!(second["properties"].get("hunkId").is_none());
        assert_eq!(parsed["runs"][0]["properties"]["checkpointId"], "cp-12345");
    }

    #[test]
    fn deduplicates_colliding_external_rule_names_and_truncates_long_short_descriptions() {
        let long_title = "x".repeat(1200);
        let report = AnalysisReport {
            source_label: "working tree".to_owned(),
            findings: vec![
                Finding {
                    rule_id: diffvet_core::FindingRuleId::External("foo.bar-baz".to_owned()),
                    severity: RuleSeverity::Warn,
                    path: PathBuf::from("src/A.cs"),
                    line_start: 1,
                    line_end: 1,
                    title: long_title,
                    explanation: "Full explanation.".to_owned(),
                    remediation_hint: String::new(),
                    hunk_id: None,
                    analyzer: Some("foo".to_owned()),
                    category: None,
                },
                Finding {
                    rule_id: diffvet_core::FindingRuleId::External("foo_bar.baz".to_owned()),
                    severity: RuleSeverity::Warn,
                    path: PathBuf::from("src/A.cs"),
                    line_start: 2,
                    line_end: 2,
                    title: "Second colliding rule".to_owned(),
                    explanation: String::new(),
                    remediation_hint: String::new(),
                    hunk_id: None,
                    analyzer: Some("foo".to_owned()),
                    category: None,
                },
            ],
            files: Vec::new(),
            budget: empty_budget(2, 0, 2, 0),
            analyzer_metadata: Vec::new(),
            analyzer_diagnostics: Vec::new(),
            moved_blocks: Vec::new(),
        };

        let raw = format_sarif(&report, None).unwrap();
        let parsed: Value = serde_json::from_str(&raw).expect("valid JSON");
        let rules = parsed["runs"][0]["tool"]["driver"]["rules"]
            .as_array()
            .expect("rules array");
        assert_eq!(rules.len(), RuleId::ALL.len() + 2);

        let first_ext = &rules[RuleId::ALL.len()];
        let second_ext = &rules[RuleId::ALL.len() + 1];
        assert_eq!(first_ext["name"], "FooBarBaz");
        assert_eq!(second_ext["name"], "FooBarBaz2");
        assert!(
            first_ext["shortDescription"]["text"]
                .as_str()
                .unwrap()
                .chars()
                .count()
                <= 1024
        );
    }
}
