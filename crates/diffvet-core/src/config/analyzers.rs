//! `[[analyzers]]` configuration for out-of-process Deep Analyzer sidecars.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::error::{ConfigError, ConfigSource};
use super::glob::validate_glob_pattern;
use super::rules::{ExternalRuleConfig, RawExternalRuleEntry, apply_external_rule_entry};

/// Default per-analyzer execution timeout in milliseconds (15 seconds).
pub const DEFAULT_ANALYZER_TIMEOUT_MS: u64 = 15_000;

/// Default warm-session idle auto-shutdown TTL in seconds (5 minutes).
pub const DEFAULT_ANALYZER_IDLE_TTL_SECS: u64 = 300;

/// Transport / session lifecycle mode for an out-of-process Deep Analyzer sidecar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalyzerSessionMode {
    /// Protocol `v1`: spawn a fresh one-shot sidecar process per run over `stdin`/`stdout`.
    #[default]
    Oneshot,
    /// Protocol `v2`: connect to (or start) a persistent local IPC warm session (Unix domain
    /// socket on Unix, Windows named pipe on Windows) with idle TTL auto-shutdown, falling back
    /// cleanly to `v1` one-shot stdio when the sidecar does not support `v2`.
    Warm,
}

impl AnalyzerSessionMode {
    /// Canonical `snake_case` label (`"oneshot"` or `"warm"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Oneshot => "oneshot",
            Self::Warm => "warm",
        }
    }

    /// Returns `true` when persistent Protocol `v2` warm sessions are enabled.
    #[must_use]
    pub const fn is_warm(self) -> bool {
        matches!(self, Self::Warm)
    }

    fn parse_with_context(
        raw: &str,
        source: &ConfigSource,
        field: &str,
    ) -> Result<Self, ConfigError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "oneshot" => Ok(Self::Oneshot),
            "warm" => Ok(Self::Warm),
            other => Err(ConfigError::InvalidValue {
                origin: source.clone(),
                field: field.to_owned(),
                message: format!(
                    "invalid session mode `{other}`; expected \"oneshot\" or \"warm\""
                ),
            }),
        }
    }
}

impl fmt::Display for AnalyzerSessionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Trust provenance for a configured analyzer's `command`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalyzerTrustStatus {
    /// Command was declared in trusted user configuration (`~/.config/diffvet/config.toml`).
    UserTrusted,
    /// Command was declared or overridden in repository `.diffvet.toml` and requires
    /// `--trust-analyzers` (or moving `command` to user config) before execution.
    RepoUntrusted,
    /// Command was declared in repository `.diffvet.toml` and explicitly opted in via
    /// `--trust-analyzers` for this invocation.
    CliTrusted,
}

impl AnalyzerTrustStatus {
    /// Canonical `snake_case` label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UserTrusted => "user_trusted",
            Self::RepoUntrusted => "repo_untrusted",
            Self::CliTrusted => "cli_trusted",
        }
    }

    /// Returns `true` when this analyzer is permitted to spawn under the current trust state.
    #[must_use]
    pub const fn is_trusted(self) -> bool {
        !matches!(self, Self::RepoUntrusted)
    }

    /// Returns `true` when this analyzer requires `--trust-analyzers` before it can execute.
    #[must_use]
    pub const fn requires_trust_flag(self) -> bool {
        matches!(self, Self::RepoUntrusted)
    }
}

impl fmt::Display for AnalyzerTrustStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Configuration layer(s) that contributed to an [`AnalyzerConfig`] entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalyzerConfigLayer {
    /// Defined only in user configuration (`~/.config/diffvet/config.toml`).
    User,
    /// Defined only in repository configuration (`.diffvet.toml`).
    Repo,
    /// Defined in user configuration and tuned or overridden in repository `.diffvet.toml`.
    UserAndRepo,
}

impl AnalyzerConfigLayer {
    /// Canonical `snake_case` label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Repo => "repo",
            Self::UserAndRepo => "user_and_repo",
        }
    }

    /// Concise human-readable label for CLI tables.
    #[must_use]
    pub const fn display_label(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Repo => "repo",
            Self::UserAndRepo => "user + repo",
        }
    }
}

impl fmt::Display for AnalyzerConfigLayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Resolved configuration for a single out-of-process Deep Analyzer sidecar (`[[analyzers]]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AnalyzerConfig {
    /// Unique analyzer name (e.g. `"roslyn"`, `"mypy"`, `"tsserver"`).
    ///
    /// Also acts as the rule-ID prefix for global `[rules]` overrides (e.g. `"roslyn.CS0168"`).
    pub name: String,
    /// Command and arguments executed directly without a shell (`[program, arg1, ...]`).
    pub command: Vec<String>,
    /// Lowercase file extensions (without leading `.`) that trigger this analyzer (e.g. `["cs"]`).
    pub extensions: Vec<String>,
    /// Whether this analyzer is active. Set `enabled = false` in a higher config layer to disable.
    pub enabled: bool,
    /// Maximum wall-clock execution timeout in milliseconds before the sidecar is killed.
    pub timeout_ms: u64,
    /// Transport / session lifecycle mode (`oneshot` v1 stdio default, or `warm` v2 local IPC).
    pub session: AnalyzerSessionMode,
    /// Idle auto-shutdown TTL in seconds for `session = "warm"` sidecars (default: `300`).
    pub idle_ttl_secs: u64,
    /// Optional analyzer-level path ignore globs (matched paths are omitted from findings).
    pub ignore: Vec<String>,
    /// Optional free-form analyzer options serialized verbatim into the protocol request `options`.
    pub options: serde_json::Map<String, serde_json::Value>,
    /// Optional analyzer-scoped rule severity overrides and per-rule path ignore globs.
    pub rules: BTreeMap<String, ExternalRuleConfig>,
    /// Whether this analyzer's `command` originated from a trusted source (user config or explicit
    /// CLI `--trust-analyzers` opt-in). Untrusted repository-defined commands are never spawned.
    pub trusted: bool,
    /// Detailed trust provenance of [`Self::command`].
    pub trust_status: AnalyzerTrustStatus,
    /// Configuration layer(s) that contributed to this analyzer entry.
    pub source_layer: AnalyzerConfigLayer,
}

impl AnalyzerConfig {
    /// Returns the configured execution timeout as a [`Duration`].
    #[must_use]
    pub const fn timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms)
    }

    /// Returns the configured warm-session idle TTL as a [`Duration`].
    #[must_use]
    pub const fn idle_ttl(&self) -> Duration {
        Duration::from_secs(self.idle_ttl_secs)
    }

    /// Returns `true` when `path` has a file extension matching [`Self::extensions`]
    /// (case-insensitive ASCII comparison).
    #[must_use]
    pub fn matches_path(&self, path: &Path) -> bool {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            return false;
        };
        self.extensions
            .iter()
            .any(|configured| configured.eq_ignore_ascii_case(ext))
    }
}

/// Partial TOML table representation of one `[[analyzers]]` entry.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawAnalyzerConfig {
    pub(crate) name: Option<String>,
    pub(crate) command: Option<Vec<String>>,
    pub(crate) extensions: Option<Vec<String>>,
    pub(crate) enabled: Option<bool>,
    pub(crate) timeout_ms: Option<u64>,
    pub(crate) session: Option<String>,
    pub(crate) idle_ttl_secs: Option<u64>,
    pub(crate) ignore: Option<Vec<String>>,
    pub(crate) options: Option<toml::Table>,
    pub(crate) rules: Option<BTreeMap<String, RawExternalRuleEntry>>,
}

/// Merges a layer's `[[analyzers]]` entries into `analyzers`, matching existing entries by `name`.
///
/// When `trust_commands` is `false` (repository `.diffvet.toml`), defining a new analyzer or
/// overriding an existing analyzer's `command` marks the entry untrusted until explicitly opted
/// in (e.g. via `--trust-analyzers`), while tuning non-command fields (`enabled`, `timeout_ms`,
/// `ignore`, `options`, `rules`, `extensions`) on a user-trusted analyzer preserves trust.
pub(crate) fn merge_raw_analyzers(
    analyzers: &mut Vec<AnalyzerConfig>,
    raw_list: Vec<RawAnalyzerConfig>,
    source: &ConfigSource,
    trust_commands: bool,
) -> Result<(), ConfigError> {
    let mut seen_in_layer: HashSet<String> = HashSet::with_capacity(raw_list.len());

    for (idx, raw) in raw_list.into_iter().enumerate() {
        let base_field = format!("analyzers[{idx}]");
        let name =
            validate_analyzer_name(raw.name.as_deref(), source, &format!("{base_field}.name"))?;

        if !seen_in_layer.insert(name.clone()) {
            return Err(ConfigError::InvalidValue {
                origin: source.clone(),
                field: format!("{base_field}.name"),
                message: format!("duplicate analyzer name `{name}` within the same config file"),
            });
        }

        if let Some(existing) = analyzers.iter_mut().find(|a| a.name == name) {
            apply_analyzer_updates(existing, raw, source, &base_field, trust_commands)?;
        } else {
            let created = build_new_analyzer(name, raw, source, &base_field, trust_commands)?;
            analyzers.push(created);
        }
    }

    Ok(())
}

fn validate_analyzer_name(
    raw_name: Option<&str>,
    source: &ConfigSource,
    field: &str,
) -> Result<String, ConfigError> {
    let Some(name) = raw_name else {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: "analyzer entry must specify a non-empty `name`".to_owned(),
        });
    };

    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: "analyzer `name` cannot be empty".to_owned(),
        });
    }

    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!(
                "analyzer name `{trimmed}` may only contain ASCII letters, digits, `-`, and `_`"
            ),
        });
    }

    Ok(trimmed.to_owned())
}

fn build_new_analyzer(
    name: String,
    raw: RawAnalyzerConfig,
    source: &ConfigSource,
    base_field: &str,
    trust_commands: bool,
) -> Result<AnalyzerConfig, ConfigError> {
    let Some(command) = raw.command else {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: format!("{base_field}.command"),
            message: format!(
                "analyzer `{name}` must specify a non-empty `command` (e.g. `[\"diffvet-roslyn\", \"--stdio\"]`)"
            ),
        });
    };
    validate_command(&command, source, &format!("{base_field}.command"))?;

    let Some(raw_extensions) = raw.extensions else {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: format!("{base_field}.extensions"),
            message: format!(
                "analyzer `{name}` must specify at least one file extension (e.g. `[\"cs\"]`)"
            ),
        });
    };
    let extensions =
        validate_extensions(raw_extensions, source, &format!("{base_field}.extensions"))?;

    let timeout_ms = match raw.timeout_ms {
        Some(ms) => {
            validate_positive_u64(
                ms,
                "timeout_ms",
                source,
                &format!("{base_field}.timeout_ms"),
            )?;
            ms
        }
        None => DEFAULT_ANALYZER_TIMEOUT_MS,
    };

    let session = match raw.session.as_deref() {
        Some(mode) => {
            AnalyzerSessionMode::parse_with_context(mode, source, &format!("{base_field}.session"))?
        }
        None => AnalyzerSessionMode::Oneshot,
    };

    let idle_ttl_secs = match raw.idle_ttl_secs {
        Some(secs) => {
            validate_positive_u64(
                secs,
                "idle_ttl_secs",
                source,
                &format!("{base_field}.idle_ttl_secs"),
            )?;
            secs
        }
        None => DEFAULT_ANALYZER_IDLE_TTL_SECS,
    };

    let ignore = match raw.ignore {
        Some(patterns) => {
            validate_ignore_globs(&patterns, source, &format!("{base_field}.ignore"))?;
            patterns
        }
        None => Vec::new(),
    };

    let options = match raw.options {
        Some(table) => toml_table_to_json_map(table),
        None => serde_json::Map::new(),
    };

    let mut rules = BTreeMap::new();
    if let Some(raw_rules) = raw.rules {
        merge_analyzer_rules(
            &mut rules,
            raw_rules,
            source,
            &format!("{base_field}.rules"),
        )?;
    }

    Ok(AnalyzerConfig {
        name,
        command,
        extensions,
        enabled: raw.enabled.unwrap_or(true),
        timeout_ms,
        session,
        idle_ttl_secs,
        ignore,
        options,
        rules,
        trusted: trust_commands,
        trust_status: if trust_commands {
            AnalyzerTrustStatus::UserTrusted
        } else {
            AnalyzerTrustStatus::RepoUntrusted
        },
        source_layer: if trust_commands {
            AnalyzerConfigLayer::User
        } else {
            AnalyzerConfigLayer::Repo
        },
    })
}

fn apply_analyzer_updates(
    existing: &mut AnalyzerConfig,
    raw: RawAnalyzerConfig,
    source: &ConfigSource,
    base_field: &str,
    trust_commands: bool,
) -> Result<(), ConfigError> {
    let incoming_layer = if trust_commands {
        AnalyzerConfigLayer::User
    } else {
        AnalyzerConfigLayer::Repo
    };
    if existing.source_layer != incoming_layer {
        existing.source_layer = AnalyzerConfigLayer::UserAndRepo;
    }

    if let Some(command) = raw.command {
        validate_command(&command, source, &format!("{base_field}.command"))?;
        existing.command = command;
        existing.trusted = trust_commands;
        existing.trust_status = if trust_commands {
            AnalyzerTrustStatus::UserTrusted
        } else {
            AnalyzerTrustStatus::RepoUntrusted
        };
    }

    if let Some(raw_extensions) = raw.extensions {
        existing.extensions =
            validate_extensions(raw_extensions, source, &format!("{base_field}.extensions"))?;
    }

    if let Some(enabled) = raw.enabled {
        existing.enabled = enabled;
    }

    if let Some(timeout_ms) = raw.timeout_ms {
        validate_positive_u64(
            timeout_ms,
            "timeout_ms",
            source,
            &format!("{base_field}.timeout_ms"),
        )?;
        existing.timeout_ms = timeout_ms;
    }

    if let Some(mode) = raw.session.as_deref() {
        existing.session = AnalyzerSessionMode::parse_with_context(
            mode,
            source,
            &format!("{base_field}.session"),
        )?;
    }

    if let Some(idle_ttl_secs) = raw.idle_ttl_secs {
        validate_positive_u64(
            idle_ttl_secs,
            "idle_ttl_secs",
            source,
            &format!("{base_field}.idle_ttl_secs"),
        )?;
        existing.idle_ttl_secs = idle_ttl_secs;
    }

    if let Some(ignore) = raw.ignore {
        validate_ignore_globs(&ignore, source, &format!("{base_field}.ignore"))?;
        existing.ignore = ignore;
    }

    if let Some(table) = raw.options {
        let converted = toml_table_to_json_map(table);
        for (key, value) in converted {
            // Security boundary: `options.server_command` spawns a subprocess in generic bridges
            // like `diffvet-lsp`. If an untrusted repository `.diffvet.toml` introduces or alters
            // `server_command`, revoke trust unless `--trust-analyzers` is explicitly passed.
            if !trust_commands
                && key == "server_command"
                && existing.options.get(&key) != Some(&value)
            {
                existing.trusted = false;
                existing.trust_status = AnalyzerTrustStatus::RepoUntrusted;
            }
            existing.options.insert(key, value);
        }
    }

    if let Some(raw_rules) = raw.rules {
        merge_analyzer_rules(
            &mut existing.rules,
            raw_rules,
            source,
            &format!("{base_field}.rules"),
        )?;
    }

    Ok(())
}

fn validate_command(
    command: &[String],
    source: &ConfigSource,
    field: &str,
) -> Result<(), ConfigError> {
    let Some(program) = command.first() else {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: "analyzer `command` must specify at least a program name".to_owned(),
        });
    };

    if program.trim().is_empty() {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: format!("{field}[0]"),
            message: "analyzer command program name cannot be empty".to_owned(),
        });
    }

    Ok(())
}

fn validate_extensions(
    raw_extensions: Vec<String>,
    source: &ConfigSource,
    field: &str,
) -> Result<Vec<String>, ConfigError> {
    if raw_extensions.is_empty() {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: "analyzer `extensions` cannot be empty".to_owned(),
        });
    }

    let mut normalized = Vec::with_capacity(raw_extensions.len());
    for (idx, raw) in raw_extensions.into_iter().enumerate() {
        let cleaned = raw.trim().trim_start_matches('.').to_ascii_lowercase();
        if cleaned.is_empty() || cleaned.contains(['/', '\\', '*']) {
            return Err(ConfigError::InvalidValue {
                origin: source.clone(),
                field: format!("{field}[{idx}]"),
                message: format!(
                    "invalid extension `{raw}`; expected a plain file extension such as `cs`, `ts`, or `py`"
                ),
            });
        }
        if !normalized.contains(&cleaned) {
            normalized.push(cleaned);
        }
    }

    Ok(normalized)
}

fn validate_positive_u64(
    value: u64,
    key: &str,
    source: &ConfigSource,
    field: &str,
) -> Result<(), ConfigError> {
    if value == 0 {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!("`{key}` must be greater than 0"),
        });
    }
    Ok(())
}

fn validate_ignore_globs(
    patterns: &[String],
    source: &ConfigSource,
    field: &str,
) -> Result<(), ConfigError> {
    for (idx, pattern) in patterns.iter().enumerate() {
        validate_glob_pattern(pattern, source, &format!("{field}[{idx}]"))?;
    }
    Ok(())
}

fn merge_analyzer_rules(
    rules: &mut BTreeMap<String, ExternalRuleConfig>,
    raw_rules: BTreeMap<String, RawExternalRuleEntry>,
    source: &ConfigSource,
    base_field: &str,
) -> Result<(), ConfigError> {
    for (raw_id, entry) in raw_rules {
        let trimmed = raw_id.trim();
        if trimmed.is_empty() {
            return Err(ConfigError::InvalidValue {
                origin: source.clone(),
                field: base_field.to_owned(),
                message: "analyzer rule ID cannot be empty".to_owned(),
            });
        }
        let field = format!("{base_field}.{trimmed}");
        let config = rules.entry(trimmed.to_owned()).or_default();
        apply_external_rule_entry(config, entry, source, &field)?;
    }
    Ok(())
}

fn toml_table_to_json_map(table: toml::Table) -> serde_json::Map<String, serde_json::Value> {
    table
        .into_iter()
        .map(|(k, v)| (k, toml_value_to_json(v)))
        .collect()
}

fn toml_value_to_json(value: toml::Value) -> serde_json::Value {
    match value {
        toml::Value::String(s) => serde_json::Value::String(s),
        toml::Value::Integer(i) => serde_json::Value::Number(i.into()),
        toml::Value::Float(f) => serde_json::Number::from_f64(f)
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        toml::Value::Boolean(b) => serde_json::Value::Bool(b),
        toml::Value::Datetime(dt) => serde_json::Value::String(dt.to_string()),
        toml::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(toml_value_to_json).collect())
        }
        toml::Value::Table(table) => serde_json::Value::Object(toml_table_to_json_map(table)),
    }
}
