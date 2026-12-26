//! CLI handlers and formatters for `diffvet analyzer` (`list`, `doctor`) and
//! `diffvet init --analyzer <preset>`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use diffvet_core::{
    AnalyzerConfig, AnalyzerConfigLayer, AnalyzerDoctorCheck, AnalyzerDoctorReport, AnalyzerPreset,
    AnalyzerTrustStatus, Config, ConfigError, ConfigLoadOptions, ConfigSource, DoctorCheckStatus,
    ExternalRuleConfig, LoadedConfig, doctor_analyzers, find_repo_root,
    write_starter_config_with_analyzers,
};
use serde::Serialize;

use crate::cli::{
    AnalyzerAction, AnalyzerArgs, AnalyzerDoctorArgs, AnalyzerListArgs, AnalyzerOutputFormat,
    AnalyzerPresetArg, InitArgs,
};
use crate::{EXIT_THRESHOLD_EXCEEDED, write_stdout_ignoring_broken_pipe};

/// Version identifier stamped onto `diffvet analyzer {list,doctor} --format json` payloads.
pub const ANALYZER_CLI_JSON_SCHEMA_VERSION: u32 = 1;

/// Executes `diffvet init [--force] [--analyzer <preset>...]`.
///
/// # Errors
/// Returns [`diffvet_core::Error::Config`] if `.diffvet.toml` already exists without `--force` or
/// cannot be written, or [`diffvet_core::Error::Io`] on stdout write failures.
pub(crate) fn run_init(args: &InitArgs, start_dir: &Path) -> diffvet_core::Result<ExitCode> {
    let presets: Vec<AnalyzerPreset> = args
        .analyzers
        .iter()
        .copied()
        .map(AnalyzerPresetArg::to_core_preset)
        .collect();

    let path = write_starter_config_with_analyzers(start_dir, args.force, &presets)?;
    let mut out = format!("Created {}\n", path.display());

    if !presets.is_empty() {
        let mut unique_names: Vec<&str> = Vec::with_capacity(presets.len());
        for preset in &presets {
            let name = preset.as_str();
            if !unique_names.contains(&name) {
                unique_names.push(name);
            }
        }
        let _ = writeln!(
            out,
            "Included Deep Analyzer preset(s): {}",
            unique_names.join(", ")
        );
        out.push_str(
            "Next steps:\n  \
             1. Install the sidecar binary on PATH (see `docs/DEEP_ANALYZERS.md`).\n  \
             2. For repo-defined commands, run `diffvet analyzer doctor --trust-analyzers` to verify\n     \
                (or declare `command` once in `~/.config/diffvet/config.toml` so it is user-trusted).\n",
        );
    }

    write_stdout_ignoring_broken_pipe(out.as_bytes())?;
    Ok(ExitCode::SUCCESS)
}

/// Executes `diffvet analyzer <list|doctor>`.
///
/// # Errors
/// Returns [`diffvet_core::Error::Config`] if configuration fails to load or an unknown analyzer
/// name is passed to `doctor`, or [`diffvet_core::Error::Io`] on serialization/stdout errors.
pub(crate) fn run_analyzer(
    args: &AnalyzerArgs,
    start_dir: &Path,
    skip_user_config: bool,
) -> diffvet_core::Result<ExitCode> {
    match &args.action {
        AnalyzerAction::List(list_args) => {
            run_analyzer_list(list_args, start_dir, skip_user_config)
        }
        AnalyzerAction::Doctor(doctor_args) => {
            run_analyzer_doctor(doctor_args, start_dir, skip_user_config)
        }
    }
}

fn run_analyzer_list(
    args: &AnalyzerListArgs,
    start_dir: &Path,
    skip_user_config: bool,
) -> diffvet_core::Result<ExitCode> {
    let mut options = ConfigLoadOptions::for_dir(start_dir);
    options.skip_user_config = skip_user_config;
    options.cli_overrides.trust_repo_analyzers = args.trust_analyzers;
    let loaded = Config::load_with_options(&options)?;

    let rendered = match args.format {
        AnalyzerOutputFormat::Human => format_analyzer_list_human(&loaded),
        AnalyzerOutputFormat::Json => format_analyzer_list_json(&loaded)?,
    };

    write_stdout_ignoring_broken_pipe(rendered.as_bytes())?;
    Ok(ExitCode::SUCCESS)
}

fn run_analyzer_doctor(
    args: &AnalyzerDoctorArgs,
    start_dir: &Path,
    skip_user_config: bool,
) -> diffvet_core::Result<ExitCode> {
    let mut options = ConfigLoadOptions::for_dir(start_dir);
    options.skip_user_config = skip_user_config;
    options.cli_overrides.trust_repo_analyzers = args.trust_analyzers;
    let loaded = Config::load_with_options(&options)?;

    let selected: Vec<AnalyzerConfig> = if let Some(filter_name) = &args.name {
        let matched: Vec<AnalyzerConfig> = loaded
            .config
            .analyzers
            .iter()
            .filter(|a| a.name == *filter_name)
            .cloned()
            .collect();
        if matched.is_empty() {
            let configured = if loaded.config.analyzers.is_empty() {
                "none".to_owned()
            } else {
                loaded
                    .config
                    .analyzers
                    .iter()
                    .map(|a| a.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            return Err(ConfigError::InvalidValue {
                origin: ConfigSource::Cli,
                field: "analyzer".to_owned(),
                message: format!(
                    "no configured analyzer named `{filter_name}` (configured: {configured})"
                ),
            }
            .into());
        }
        matched
    } else {
        loaded.config.analyzers.clone()
    };

    let repo_root = find_repo_root(start_dir).unwrap_or_else(|| resolve_absolute_dir(start_dir));
    let report = doctor_analyzers(&selected, &repo_root);

    let rendered = match args.format {
        AnalyzerOutputFormat::Human => format_analyzer_doctor_human(&report),
        AnalyzerOutputFormat::Json => format_analyzer_doctor_json(&report)?,
    };

    write_stdout_ignoring_broken_pipe(rendered.as_bytes())?;

    if report.healthy {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(EXIT_THRESHOLD_EXCEEDED))
    }
}

#[derive(Debug, Serialize)]
struct AnalyzerListJson {
    schema_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_config_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repo_config_path: Option<PathBuf>,
    analyzers: Vec<AnalyzerListEntryJson>,
}

#[derive(Debug, Serialize)]
struct AnalyzerListEntryJson {
    name: String,
    command: Vec<String>,
    extensions: Vec<String>,
    enabled: bool,
    trusted: bool,
    trust_status: AnalyzerTrustStatus,
    requires_trust_flag: bool,
    source_layer: AnalyzerConfigLayer,
    timeout_ms: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    ignore: Vec<String>,
    #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
    options: serde_json::Map<String, serde_json::Value>,
    rule_overrides: BTreeMap<String, ExternalRuleConfig>,
}

/// Renders configured `[[analyzers]]` as a machine-readable JSON document.
///
/// # Errors
/// Returns [`diffvet_core::Error::Io`] if JSON serialization fails.
pub fn format_analyzer_list_json(loaded: &LoadedConfig) -> diffvet_core::Result<String> {
    let entries = loaded
        .config
        .analyzers
        .iter()
        .map(|analyzer| AnalyzerListEntryJson {
            name: analyzer.name.clone(),
            command: analyzer.command.clone(),
            extensions: analyzer.extensions.clone(),
            enabled: analyzer.enabled,
            trusted: analyzer.trusted,
            trust_status: analyzer.trust_status,
            requires_trust_flag: analyzer.trust_status.requires_trust_flag(),
            source_layer: analyzer.source_layer,
            timeout_ms: analyzer.timeout_ms,
            ignore: analyzer.ignore.clone(),
            options: analyzer.options.clone(),
            rule_overrides: loaded.config.effective_analyzer_rules(analyzer),
        })
        .collect();

    let payload = AnalyzerListJson {
        schema_version: ANALYZER_CLI_JSON_SCHEMA_VERSION,
        user_config_path: loaded.user_config_path.clone(),
        repo_config_path: loaded.repo_config_path.clone(),
        analyzers: entries,
    };

    let mut json = serde_json::to_string_pretty(&payload).map_err(|err| {
        std::io::Error::other(format!("failed to serialize analyzer list JSON: {err}"))
    })?;
    json.push('\n');
    Ok(json)
}

/// Renders configured `[[analyzers]]` as human-readable terminal output.
#[must_use]
pub fn format_analyzer_list_human(loaded: &LoadedConfig) -> String {
    let analyzers = &loaded.config.analyzers;
    let mut out = String::new();

    let _ = writeln!(out, "Configured deep analyzers ({}):", analyzers.len());
    if let Some(user_path) = &loaded.user_config_path {
        let _ = writeln!(out, "  user config: {}", user_path.display());
    }
    if let Some(repo_path) = &loaded.repo_config_path {
        let _ = writeln!(out, "  repo config: {}", repo_path.display());
    }

    if analyzers.is_empty() {
        out.push_str(
            "\n  No `[[analyzers]]` configured.\n  \
             Tip: run `diffvet init --analyzer roslyn` (or ts, rust, python, go, lsp) to scaffold a starter configuration.\n",
        );
        return out;
    }

    for analyzer in analyzers {
        let enabled_label = if analyzer.enabled {
            "enabled"
        } else {
            "disabled"
        };
        let trust_label = trust_status_human(analyzer.trust_status);
        let extensions = analyzer
            .extensions
            .iter()
            .map(|ext| format!(".{ext}"))
            .collect::<Vec<_>>()
            .join(", ");
        let rule_overrides = loaded.config.effective_analyzer_rules(analyzer);

        out.push('\n');
        let _ = writeln!(
            out,
            "  {}  [{enabled_label}]  [{trust_label}]",
            analyzer.name
        );
        let _ = writeln!(out, "    command:    {}", format_command(&analyzer.command));
        let _ = writeln!(out, "    extensions: {extensions}");
        let _ = writeln!(
            out,
            "    source:     {}",
            analyzer.source_layer.display_label()
        );
        let _ = writeln!(out, "    timeout:    {}ms", analyzer.timeout_ms);
        if !analyzer.ignore.is_empty() {
            let _ = writeln!(out, "    ignore:     {}", analyzer.ignore.join(", "));
        }
        let _ = writeln!(
            out,
            "    rules:      {}",
            format_rule_overrides(&rule_overrides)
        );
    }

    out
}

#[derive(Debug, Serialize)]
struct AnalyzerDoctorJson<'a> {
    schema_version: u32,
    #[serde(flatten)]
    report: &'a AnalyzerDoctorReport,
}

/// Renders an [`AnalyzerDoctorReport`] as a machine-readable JSON document.
///
/// # Errors
/// Returns [`diffvet_core::Error::Io`] if JSON serialization fails.
pub fn format_analyzer_doctor_json(report: &AnalyzerDoctorReport) -> diffvet_core::Result<String> {
    let payload = AnalyzerDoctorJson {
        schema_version: ANALYZER_CLI_JSON_SCHEMA_VERSION,
        report,
    };
    let mut json = serde_json::to_string_pretty(&payload).map_err(|err| {
        std::io::Error::other(format!("failed to serialize analyzer doctor JSON: {err}"))
    })?;
    json.push('\n');
    Ok(json)
}

/// Renders an [`AnalyzerDoctorReport`] as human-readable terminal output.
#[must_use]
pub fn format_analyzer_doctor_human(report: &AnalyzerDoctorReport) -> String {
    let mut out = String::new();
    let s = &report.summary;
    let issue_word = if s.unhealthy == 1 { "issue" } else { "issues" };

    let _ = writeln!(
        out,
        "diffvet analyzer doctor ({} configured: {} healthy, {} {issue_word}, {} disabled)",
        s.total, s.healthy, s.unhealthy, s.disabled
    );

    if report.checks.is_empty() {
        out.push_str(
            "\n  No `[[analyzers]]` configured.\n  \
             Tip: run `diffvet init --analyzer roslyn` (or ts, rust, python, go, lsp) to scaffold a starter configuration.\n",
        );
        return out;
    }

    for check in &report.checks {
        out.push('\n');
        write_doctor_check_human(&mut out, check);
    }

    out
}

fn write_doctor_check_human(out: &mut String, check: &AnalyzerDoctorCheck) {
    let badge = match check.status {
        DoctorCheckStatus::Healthy => "[OK]",
        DoctorCheckStatus::Disabled => "[DISABLED]",
        DoctorCheckStatus::Untrusted => "[UNTRUSTED]",
        DoctorCheckStatus::MissingBinary
        | DoctorCheckStatus::IncompatibleProtocol
        | DoctorCheckStatus::Timeout
        | DoctorCheckStatus::NonZeroExit
        | DoctorCheckStatus::MalformedOutput
        | DoctorCheckStatus::SpawnFailed
        | _ => "[FAIL]",
    };

    let _ = writeln!(out, "  {badge:<11} {}", check.name);
    let _ = writeln!(
        out,
        "              command:     {}",
        format_command(&check.command)
    );

    if let Some(bin) = &check.resolved_binary {
        let _ = writeln!(out, "              binary:      {}", bin.display());
    } else {
        let _ = writeln!(out, "              binary:      not found on PATH");
    }

    let _ = writeln!(
        out,
        "              trust:       {}",
        trust_status_human(check.trust_status)
    );

    if let Some(proto) = check.protocol_version {
        let identity = match (&check.sidecar_name, &check.sidecar_version) {
            (Some(name), Some(ver)) => format!(" ({name} {ver})"),
            (Some(name), None) => format!(" ({name})"),
            _ => String::new(),
        };
        let _ = writeln!(out, "              protocol:    v{proto}{identity}");
    }

    if let Some(latency_ms) = check.latency_ms {
        let _ = writeln!(out, "              latency:     {latency_ms}ms");
    }

    if let Some(kind) = check.diagnostic_kind {
        let _ = writeln!(out, "              reason:      {kind}");
    }

    let _ = writeln!(out, "              status:      {}", check.message);

    if let Some(remediation) = &check.remediation {
        let _ = writeln!(out, "              remediation: {remediation}");
    }

    for note in &check.notes {
        let _ = writeln!(out, "              note:        {note}");
    }
}

fn resolve_absolute_dir(dir: &Path) -> PathBuf {
    if dir.is_absolute() {
        dir.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(dir)
    } else {
        dir.to_path_buf()
    }
}

fn trust_status_human(status: AnalyzerTrustStatus) -> &'static str {
    match status {
        AnalyzerTrustStatus::UserTrusted => "user-trusted",
        AnalyzerTrustStatus::RepoUntrusted => "repo-defined (requires --trust-analyzers)",
        AnalyzerTrustStatus::CliTrusted => "repo-defined (trusted via --trust-analyzers)",
    }
}

fn format_command(command: &[String]) -> String {
    command
        .iter()
        .map(|arg| {
            if arg.contains(' ') || arg.is_empty() {
                format!("{arg:?}")
            } else {
                arg.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn format_rule_overrides(overrides: &BTreeMap<String, ExternalRuleConfig>) -> String {
    if overrides.is_empty() {
        return "(none)".to_owned();
    }

    overrides
        .iter()
        .map(|(rule_id, cfg)| {
            let sev = cfg
                .severity
                .map_or_else(|| "default".to_owned(), |s| s.to_string());
            if cfg.ignore.is_empty() {
                format!("{rule_id}={sev}")
            } else {
                format!("{rule_id}={sev} (ignore: {})", cfg.ignore.join(", "))
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use diffvet_core::{
        AnalyzerConfigLayer, AnalyzerDiagnosticKind, AnalyzerDoctorCheck, AnalyzerDoctorReport,
        AnalyzerTrustStatus, Config, DoctorCheckStatus, DoctorSummary, LoadedConfig,
    };
    use serde_json::Value;

    use super::{
        ANALYZER_CLI_JSON_SCHEMA_VERSION, format_analyzer_doctor_human,
        format_analyzer_doctor_json, format_analyzer_list_human, format_analyzer_list_json,
    };

    #[test]
    fn formats_empty_analyzer_list_human_and_json() {
        let loaded = LoadedConfig {
            config: Config::default(),
            user_config_path: None,
            repo_config_path: None,
        };

        let human = format_analyzer_list_human(&loaded);
        assert!(human.contains("Configured deep analyzers (0):"));
        assert!(human.contains("diffvet init --analyzer roslyn"));

        let json = format_analyzer_list_json(&loaded).unwrap();
        let parsed: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["schema_version"], ANALYZER_CLI_JSON_SCHEMA_VERSION);
        assert_eq!(parsed["analyzers"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn formats_doctor_report_with_healthy_untrusted_and_failed_checks() {
        let report = AnalyzerDoctorReport {
            expected_protocol_version: 1,
            healthy: false,
            summary: DoctorSummary {
                total: 3,
                healthy: 1,
                unhealthy: 2,
                disabled: 0,
            },
            checks: vec![
                AnalyzerDoctorCheck {
                    name: "roslyn".to_owned(),
                    enabled: true,
                    trusted: true,
                    trust_status: AnalyzerTrustStatus::UserTrusted,
                    source_layer: AnalyzerConfigLayer::User,
                    command: vec!["diffvet-roslyn".to_owned(), "--stdio".to_owned()],
                    binary_found: true,
                    resolved_binary: Some(PathBuf::from("/usr/local/bin/diffvet-roslyn")),
                    executed: true,
                    status: DoctorCheckStatus::Healthy,
                    protocol_version: Some(1),
                    sidecar_name: Some("diffvet-roslyn".to_owned()),
                    sidecar_version: Some("0.1.0".to_owned()),
                    latency_ms: Some(25),
                    diagnostic_kind: None,
                    message: "Protocol v1 handshake succeeded (diffvet-roslyn 0.1.0).".to_owned(),
                    remediation: None,
                    notes: Vec::new(),
                },
                AnalyzerDoctorCheck {
                    name: "repo-ts".to_owned(),
                    enabled: true,
                    trusted: false,
                    trust_status: AnalyzerTrustStatus::RepoUntrusted,
                    source_layer: AnalyzerConfigLayer::Repo,
                    command: vec!["diffvet-ts".to_owned(), "--stdio".to_owned()],
                    binary_found: false,
                    resolved_binary: None,
                    executed: false,
                    status: DoctorCheckStatus::Untrusted,
                    protocol_version: None,
                    sidecar_name: None,
                    sidecar_version: None,
                    latency_ms: None,
                    diagnostic_kind: Some(AnalyzerDiagnosticKind::UntrustedCommand),
                    message: "Skipped untrusted repo command.".to_owned(),
                    remediation: Some("Pass --trust-analyzers.".to_owned()),
                    notes: Vec::new(),
                },
                AnalyzerDoctorCheck {
                    name: "missing-py".to_owned(),
                    enabled: true,
                    trusted: true,
                    trust_status: AnalyzerTrustStatus::UserTrusted,
                    source_layer: AnalyzerConfigLayer::User,
                    command: vec!["diffvet-python".to_owned(), "--stdio".to_owned()],
                    binary_found: false,
                    resolved_binary: None,
                    executed: false,
                    status: DoctorCheckStatus::MissingBinary,
                    protocol_version: None,
                    sidecar_name: None,
                    sidecar_version: None,
                    latency_ms: None,
                    diagnostic_kind: Some(AnalyzerDiagnosticKind::MissingBinary),
                    message: "Binary `diffvet-python` was not found on PATH.".to_owned(),
                    remediation: Some("Install diffvet-python.".to_owned()),
                    notes: Vec::new(),
                },
            ],
        };

        let human = format_analyzer_doctor_human(&report);
        assert!(human.contains("3 configured: 1 healthy, 2 issues, 0 disabled"));
        assert!(human.contains("[OK]"));
        assert!(human.contains("protocol:    v1 (diffvet-roslyn 0.1.0)"));
        assert!(human.contains("latency:     25ms"));
        assert!(human.contains("[UNTRUSTED]"));
        assert!(human.contains("reason:      untrusted_command"));
        assert!(human.contains("[FAIL]"));
        assert!(human.contains("reason:      missing_binary"));

        let json = format_analyzer_doctor_json(&report).unwrap();
        let parsed: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["schema_version"], ANALYZER_CLI_JSON_SCHEMA_VERSION);
        assert_eq!(parsed["healthy"], false);
        assert_eq!(parsed["checks"][0]["protocol_version"], 1);
        assert_eq!(parsed["checks"][0]["latency_ms"], 25);
        assert_eq!(parsed["checks"][1]["executed"], false);
        assert_eq!(parsed["checks"][1]["diagnostic_kind"], "untrusted_command");
        assert_eq!(parsed["checks"][2]["diagnostic_kind"], "missing_binary");
    }
}
