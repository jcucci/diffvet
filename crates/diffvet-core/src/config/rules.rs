//! `[rules]` configuration for deterministic Tier 1 and Tier 2 agent-smell rules.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use super::error::{ConfigError, ConfigSource};
use super::glob::validate_glob_pattern;

/// Default maximum function line count for `code.complexity-spike`.
pub const DEFAULT_COMPLEXITY_MAX_LINES: usize = 80;
/// Default maximum block nesting depth for `code.complexity-spike`.
pub const DEFAULT_COMPLEXITY_MAX_NESTING: usize = 4;
/// Default maximum cyclomatic complexity for `code.complexity-spike`.
pub const DEFAULT_COMPLEXITY_MAX_CYCLOMATIC: usize = 15;
/// Default minimum newly added debug log calls for `log.verbose-debug`.
pub const DEFAULT_VERBOSE_DEBUG_MIN_CALLS: usize = 3;
/// Default minimum duplicate block line count for `code.duplicate-block`.
pub const DEFAULT_DUPLICATE_MIN_LINES: usize = 6;
/// Default minimum duplicate block token count for `code.duplicate-block`.
pub const DEFAULT_DUPLICATE_MIN_TOKENS: usize = 40;

/// Built-in agent-smell rule identifiers from `PRD.md` section 4.3.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuleId {
    /// Tier 1: Edits to `.env*` files or added secret/token/private-key patterns.
    SecEnvOrSecret,
    /// Tier 1: Lockfile modified without a corresponding manifest change.
    DepsUnexpectedLockfile,
    /// Tier 1: Existing structured/logger calls deleted in production hunks without replacement.
    LogRemovedLogging,
    /// Tier 1: Burst of newly added debug/console logging in production code.
    LogVerboseDebug,
    /// Tier 1: New compiler/linter suppressions added.
    LintSuppressionAdded,
    /// Tier 1: Newly added `TODO`/`FIXME`/stub or hardcoded sleep/delay calls.
    CodeStubOrSleep,
    /// Tier 1: Newly added test skip/ignore markers.
    TestSkippedOrDisabled,
    /// Tier 2: Modified test function where total assertion calls decreased.
    TestAssertionDrop,
    /// Tier 2: Newly introduced empty or silent-default `catch`/`except` block.
    ErrSwallowedCatch,
    /// Tier 2: Symbol visibility widened alongside test changes.
    ApiVisibilityWidened,
    /// Tier 2: Newly added function exceeding complexity/line/nesting thresholds.
    CodeComplexitySpike,
    /// Tier 2: Newly added function/block duplicating an existing block.
    CodeDuplicateBlock,
}

impl RuleId {
    /// Complete ordered list of all built-in v0.1 rule IDs.
    pub const ALL: &[Self] = &[
        Self::SecEnvOrSecret,
        Self::DepsUnexpectedLockfile,
        Self::LogRemovedLogging,
        Self::LogVerboseDebug,
        Self::LintSuppressionAdded,
        Self::CodeStubOrSleep,
        Self::TestSkippedOrDisabled,
        Self::TestAssertionDrop,
        Self::ErrSwallowedCatch,
        Self::ApiVisibilityWidened,
        Self::CodeComplexitySpike,
        Self::CodeDuplicateBlock,
    ];

    /// Canonical string identifier used in TOML configuration and CLI output.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SecEnvOrSecret => "sec.env-or-secret",
            Self::DepsUnexpectedLockfile => "deps.unexpected-lockfile",
            Self::LogRemovedLogging => "log.removed-logging",
            Self::LogVerboseDebug => "log.verbose-debug",
            Self::LintSuppressionAdded => "lint.suppression-added",
            Self::CodeStubOrSleep => "code.stub-or-sleep",
            Self::TestSkippedOrDisabled => "test.skipped-or-disabled",
            Self::TestAssertionDrop => "test.assertion-drop",
            Self::ErrSwallowedCatch => "err.swallowed-catch",
            Self::ApiVisibilityWidened => "api.visibility-widened",
            Self::CodeComplexitySpike => "code.complexity-spike",
            Self::CodeDuplicateBlock => "code.duplicate-block",
        }
    }

    /// Built-in default severity for this rule per `PRD.md` section 4.3.
    #[must_use]
    pub const fn default_severity(self) -> RuleSeverity {
        match self {
            Self::SecEnvOrSecret | Self::TestSkippedOrDisabled | Self::TestAssertionDrop => {
                RuleSeverity::Error
            }
            Self::DepsUnexpectedLockfile
            | Self::LogRemovedLogging
            | Self::LogVerboseDebug
            | Self::LintSuppressionAdded
            | Self::CodeStubOrSleep
            | Self::ErrSwallowedCatch => RuleSeverity::Warn,
            Self::ApiVisibilityWidened | Self::CodeComplexitySpike | Self::CodeDuplicateBlock => {
                RuleSeverity::Info
            }
        }
    }

    /// Built-in default thresholds for this rule.
    #[must_use]
    pub const fn default_thresholds(self) -> RuleThresholds {
        match self {
            Self::CodeComplexitySpike => RuleThresholds::ComplexitySpike {
                max_lines: DEFAULT_COMPLEXITY_MAX_LINES,
                max_nesting: DEFAULT_COMPLEXITY_MAX_NESTING,
                max_cyclomatic: DEFAULT_COMPLEXITY_MAX_CYCLOMATIC,
            },
            Self::LogVerboseDebug => RuleThresholds::VerboseDebug {
                min_added_calls: DEFAULT_VERBOSE_DEBUG_MIN_CALLS,
            },
            Self::CodeDuplicateBlock => RuleThresholds::DuplicateBlock {
                min_lines: DEFAULT_DUPLICATE_MIN_LINES,
                min_tokens: DEFAULT_DUPLICATE_MIN_TOKENS,
            },
            Self::SecEnvOrSecret
            | Self::DepsUnexpectedLockfile
            | Self::LogRemovedLogging
            | Self::LintSuppressionAdded
            | Self::CodeStubOrSleep
            | Self::TestSkippedOrDisabled
            | Self::TestAssertionDrop
            | Self::ErrSwallowedCatch
            | Self::ApiVisibilityWidened => RuleThresholds::None,
        }
    }
}

impl FromStr for RuleId {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "sec.env-or-secret" => Ok(Self::SecEnvOrSecret),
            "deps.unexpected-lockfile" => Ok(Self::DepsUnexpectedLockfile),
            "log.removed-logging" => Ok(Self::LogRemovedLogging),
            "log.verbose-debug" => Ok(Self::LogVerboseDebug),
            "lint.suppression-added" => Ok(Self::LintSuppressionAdded),
            "code.stub-or-sleep" => Ok(Self::CodeStubOrSleep),
            "test.skipped-or-disabled" => Ok(Self::TestSkippedOrDisabled),
            "test.assertion-drop" => Ok(Self::TestAssertionDrop),
            "err.swallowed-catch" => Ok(Self::ErrSwallowedCatch),
            "api.visibility-widened" => Ok(Self::ApiVisibilityWidened),
            "code.complexity-spike" => Ok(Self::CodeComplexitySpike),
            "code.duplicate-block" => Ok(Self::CodeDuplicateBlock),
            _ => Err(()),
        }
    }
}

impl fmt::Display for RuleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for RuleId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for RuleId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        raw.parse()
            .map_err(|()| de::Error::custom(format!("unknown rule id `{raw}`")))
    }
}

/// Canonical rule identifier attached to a [`crate::Finding`]: either a built-in Tier 1/2
/// [`RuleId`] or an external rule identifier emitted by a Deep Analyzer sidecar (e.g.,
/// `roslyn.CS0168` or `roslyn.api-breaking-change`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FindingRuleId {
    /// Built-in deterministic Tier 1 or Tier 2 rule.
    Builtin(RuleId),
    /// External rule identifier emitted by a configured Deep Analyzer sidecar.
    External(String),
}

impl FindingRuleId {
    /// Parses a rule identifier string into [`Self::Builtin`] when it matches a built-in
    /// [`RuleId`], or [`Self::External`] otherwise.
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw.parse::<RuleId>() {
            Ok(builtin) => Self::Builtin(builtin),
            Err(()) => Self::External(raw.to_owned()),
        }
    }

    /// Returns the canonical string form of this rule identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Builtin(id) => id.as_str(),
            Self::External(id) => id.as_str(),
        }
    }

    /// Returns the built-in [`RuleId`] when this identifier refers to a built-in rule.
    #[must_use]
    pub const fn as_builtin(&self) -> Option<RuleId> {
        match self {
            Self::Builtin(id) => Some(*id),
            Self::External(_) => None,
        }
    }

    /// Returns `true` when this identifier refers to an external sidecar rule.
    #[must_use]
    pub const fn is_external(&self) -> bool {
        matches!(self, Self::External(_))
    }
}

impl From<RuleId> for FindingRuleId {
    fn from(id: RuleId) -> Self {
        Self::Builtin(id)
    }
}

impl PartialEq<RuleId> for FindingRuleId {
    fn eq(&self, other: &RuleId) -> bool {
        matches!(self, Self::Builtin(id) if id == other)
    }
}

impl PartialEq<FindingRuleId> for RuleId {
    fn eq(&self, other: &FindingRuleId) -> bool {
        matches!(other, FindingRuleId::Builtin(id) if id == self)
    }
}

impl fmt::Display for FindingRuleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for FindingRuleId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for FindingRuleId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(Self::parse(&raw))
    }
}

/// Configured severity level for a smell rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleSeverity {
    /// Rule is disabled.
    Off,
    /// Informational finding.
    Info,
    /// Warning finding.
    Warn,
    /// High-severity error finding.
    Error,
}

impl RuleSeverity {
    /// Parses a severity string with structured error context.
    pub(crate) fn parse_with_context(
        raw: &str,
        source: &ConfigSource,
        field: &str,
    ) -> Result<Self, ConfigError> {
        raw.parse().map_err(|message| ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message,
        })
    }
}

impl FromStr for RuleSeverity {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "off" => Ok(Self::Off),
            "info" => Ok(Self::Info),
            "warn" => Ok(Self::Warn),
            "error" => Ok(Self::Error),
            _ => Err(format!(
                "invalid rule severity `{s}`; expected `off`, `info`, `warn`, or `error`"
            )),
        }
    }
}

impl fmt::Display for RuleSeverity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Off => f.write_str("off"),
            Self::Info => f.write_str("info"),
            Self::Warn => f.write_str("warn"),
            Self::Error => f.write_str("error"),
        }
    }
}

/// Rule-specific configurable numeric thresholds.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RuleThresholds {
    /// Rule has no extra numeric thresholds.
    None,
    /// Thresholds for `code.complexity-spike`.
    ComplexitySpike {
        /// Maximum allowed lines in a newly added function.
        max_lines: usize,
        /// Maximum allowed block nesting depth.
        max_nesting: usize,
        /// Maximum allowed cyclomatic complexity.
        max_cyclomatic: usize,
    },
    /// Thresholds for `log.verbose-debug`.
    VerboseDebug {
        /// Minimum newly added debug log calls in a hunk/file before firing.
        min_added_calls: usize,
    },
    /// Thresholds for `code.duplicate-block`.
    DuplicateBlock {
        /// Minimum line count for a block to be considered a duplicate.
        min_lines: usize,
        /// Minimum token count for a block to be considered a duplicate.
        min_tokens: usize,
    },
}

/// Resolved configuration for a single smell rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuleConfig {
    /// Effective severity (`off`, `info`, `warn`, or `error`).
    pub severity: RuleSeverity,
    /// Rule-specific threshold settings.
    pub thresholds: RuleThresholds,
    /// Optional per-rule path ignore globs.
    pub ignore: Vec<String>,
}

impl RuleConfig {
    /// Returns the built-in default configuration for `rule_id`.
    #[must_use]
    pub fn default_for(rule_id: RuleId) -> Self {
        Self {
            severity: rule_id.default_severity(),
            thresholds: rule_id.default_thresholds(),
            ignore: Vec::new(),
        }
    }

    /// Returns `true` when this rule is enabled (severity is not [`RuleSeverity::Off`]).
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        !matches!(self.severity, RuleSeverity::Off)
    }
}

/// Resolved severity override and path ignore globs for an external Deep Analyzer rule.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct ExternalRuleConfig {
    /// Optional severity override (`off` disables the external rule; `None` preserves sidecar default).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity: Option<RuleSeverity>,
    /// Optional per-rule path ignore globs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore: Vec<String>,
}

/// Resolved `[rules]` configuration containing all built-in rules plus optional overrides
/// targeting rules emitted by configured `[[analyzers]]` sidecars.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RulesConfig {
    entries: BTreeMap<RuleId, RuleConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    external: BTreeMap<String, ExternalRuleConfig>,
}

impl Default for RulesConfig {
    fn default() -> Self {
        let mut entries = BTreeMap::new();
        for &rule_id in RuleId::ALL {
            entries.insert(rule_id, RuleConfig::default_for(rule_id));
        }
        Self {
            entries,
            external: BTreeMap::new(),
        }
    }
}

impl RulesConfig {
    /// Returns the resolved configuration for `rule_id`.
    #[must_use]
    pub fn get(&self, rule_id: RuleId) -> &RuleConfig {
        self.entries
            .get(&rule_id)
            .unwrap_or_else(|| unreachable!("all RuleId variants are pre-populated"))
    }

    /// Returns the complete map of built-in rule IDs to their resolved configurations.
    #[must_use]
    pub const fn entries(&self) -> &BTreeMap<RuleId, RuleConfig> {
        &self.entries
    }

    /// Returns the optional global `[rules]` override configured for an external sidecar or custom rule ID.
    #[must_use]
    pub fn external(&self, rule_id: &str) -> Option<&ExternalRuleConfig> {
        self.external.get(rule_id)
    }

    /// Returns a mutable reference to an existing global `[rules]` override entry, if present.
    pub(crate) fn external_mut(&mut self, rule_id: &str) -> Option<&mut ExternalRuleConfig> {
        self.external.get_mut(rule_id)
    }

    /// Returns the map of external sidecar rule overrides configured under `[rules]`.
    #[must_use]
    pub const fn external_entries(&self) -> &BTreeMap<String, ExternalRuleConfig> {
        &self.external
    }

    /// Applies a partial `[rules]` TOML table onto this configuration, allowing `<analyzer>.*`
    /// rule overrides for any analyzer listed in `analyzer_names` and overrides for any custom
    /// rule ID listed in `custom_rule_ids`.
    pub(crate) fn merge_raw(
        &mut self,
        raw: BTreeMap<String, RawRuleEntry>,
        analyzer_names: &[&str],
        custom_rule_ids: &[&str],
        source: &ConfigSource,
    ) -> Result<(), ConfigError> {
        for (raw_id, entry) in raw {
            if let Ok(rule_id) = raw_id.parse::<RuleId>() {
                let config = self
                    .entries
                    .entry(rule_id)
                    .or_insert_with(|| RuleConfig::default_for(rule_id));
                apply_rule_entry(rule_id, config, entry, source)?;
            } else if matches_configured_analyzer_prefix(&raw_id, analyzer_names)
                || custom_rule_ids.contains(&raw_id.as_str())
            {
                let field = format!("rules.{raw_id}");
                let config = self.external.entry(raw_id).or_default();
                apply_rule_entry_as_external(config, entry, source, &field)?;
            } else {
                return Err(ConfigError::UnknownRule {
                    origin: source.clone(),
                    rule_id: raw_id.clone(),
                    suggestion: suggest_rule_id(&raw_id).map(str::to_owned),
                });
            }
        }
        Ok(())
    }

    /// Applies a single CLI severity override for a built-in, custom, or configured analyzer rule ID.
    pub(crate) fn apply_severity_override(
        &mut self,
        raw_id: &str,
        raw_severity: &str,
        analyzer_names: &[&str],
        custom_rule_ids: &[&str],
        source: &ConfigSource,
    ) -> Result<(), ConfigError> {
        let field = format!("rules.{raw_id}");
        if let Ok(rule_id) = raw_id.parse::<RuleId>() {
            let severity = RuleSeverity::parse_with_context(raw_severity, source, &field)?;
            let config = self
                .entries
                .entry(rule_id)
                .or_insert_with(|| RuleConfig::default_for(rule_id));
            config.severity = severity;
            Ok(())
        } else if matches_configured_analyzer_prefix(raw_id, analyzer_names)
            || custom_rule_ids.contains(&raw_id)
        {
            let severity = RuleSeverity::parse_with_context(raw_severity, source, &field)?;
            let config = self.external.entry(raw_id.to_owned()).or_default();
            config.severity = Some(severity);
            Ok(())
        } else {
            Err(ConfigError::UnknownRule {
                origin: source.clone(),
                rule_id: raw_id.to_owned(),
                suggestion: suggest_rule_id(raw_id).map(str::to_owned),
            })
        }
    }
}

fn matches_configured_analyzer_prefix(raw_id: &str, analyzer_names: &[&str]) -> bool {
    analyzer_names.iter().any(|name| {
        raw_id
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('.'))
            .is_some_and(|suffix| !suffix.trim().is_empty())
    })
}

fn apply_rule_entry_as_external(
    config: &mut ExternalRuleConfig,
    entry: RawRuleEntry,
    source: &ConfigSource,
    base_field: &str,
) -> Result<(), ConfigError> {
    match entry {
        RawRuleEntry::Severity(raw_sev) => {
            config.severity = Some(RuleSeverity::parse_with_context(
                &raw_sev, source, base_field,
            )?);
            Ok(())
        }
        RawRuleEntry::Table(table) => {
            for (opt_name, present) in [
                ("max_lines", table.max_lines.is_some()),
                ("max_nesting", table.max_nesting.is_some()),
                ("max_cyclomatic", table.max_cyclomatic.is_some()),
                ("min_added_calls", table.min_added_calls.is_some()),
                ("min_lines", table.min_lines.is_some()),
                ("min_tokens", table.min_tokens.is_some()),
            ] {
                if present {
                    return Err(ConfigError::InvalidValue {
                        origin: source.clone(),
                        field: format!("{base_field}.{opt_name}"),
                        message: format!(
                            "threshold option `{opt_name}` is not supported for custom or external rule `{base_field}`"
                        ),
                    });
                }
            }
            if let Some(raw_sev) = table.severity {
                config.severity = Some(RuleSeverity::parse_with_context(
                    &raw_sev,
                    source,
                    &format!("{base_field}.severity"),
                )?);
            }
            if let Some(ignore) = table.ignore {
                for (idx, pattern) in ignore.iter().enumerate() {
                    validate_glob_pattern(pattern, source, &format!("{base_field}.ignore[{idx}]"))?;
                }
                config.ignore = ignore;
            }
            Ok(())
        }
    }
}

/// Raw TOML value under `[[analyzers]].rules`: either a severity string or `{ severity, ignore }`.
#[derive(Debug)]
pub(crate) enum RawExternalRuleEntry {
    Severity(String),
    Table(RawExternalRuleTable),
}

impl<'de> Deserialize<'de> for RawExternalRuleEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RawExternalRuleEntryVisitor;

        impl<'de> Visitor<'de> for RawExternalRuleEntryVisitor {
            type Value = RawExternalRuleEntry;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(
                    "a severity string (`off`, `info`, `warn`, `error`) or a `{ severity, ignore }` table",
                )
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(RawExternalRuleEntry::Severity(value.to_owned()))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(RawExternalRuleEntry::Severity(value))
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                let table =
                    RawExternalRuleTable::deserialize(de::value::MapAccessDeserializer::new(map))?;
                Ok(RawExternalRuleEntry::Table(table))
            }
        }

        deserializer.deserialize_any(RawExternalRuleEntryVisitor)
    }
}

/// Partial TOML table for an analyzer-scoped rule override.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawExternalRuleTable {
    pub(crate) severity: Option<String>,
    pub(crate) ignore: Option<Vec<String>>,
}

pub(crate) fn apply_external_rule_entry(
    config: &mut ExternalRuleConfig,
    entry: RawExternalRuleEntry,
    source: &ConfigSource,
    base_field: &str,
) -> Result<(), ConfigError> {
    match entry {
        RawExternalRuleEntry::Severity(raw_sev) => {
            config.severity = Some(RuleSeverity::parse_with_context(
                &raw_sev, source, base_field,
            )?);
            Ok(())
        }
        RawExternalRuleEntry::Table(table) => {
            if let Some(raw_sev) = table.severity {
                config.severity = Some(RuleSeverity::parse_with_context(
                    &raw_sev,
                    source,
                    &format!("{base_field}.severity"),
                )?);
            }
            if let Some(ignore) = table.ignore {
                for (idx, pattern) in ignore.iter().enumerate() {
                    validate_glob_pattern(pattern, source, &format!("{base_field}.ignore[{idx}]"))?;
                }
                config.ignore = ignore;
            }
            Ok(())
        }
    }
}

fn apply_rule_entry(
    rule_id: RuleId,
    config: &mut RuleConfig,
    entry: RawRuleEntry,
    source: &ConfigSource,
) -> Result<(), ConfigError> {
    let base_field = format!("rules.{rule_id}");
    match entry {
        RawRuleEntry::Severity(raw_sev) => {
            config.severity = RuleSeverity::parse_with_context(&raw_sev, source, &base_field)?;
            Ok(())
        }
        RawRuleEntry::Table(table) => apply_rule_table(rule_id, config, table, source, &base_field),
    }
}

fn apply_rule_table(
    rule_id: RuleId,
    config: &mut RuleConfig,
    table: RawRuleTable,
    source: &ConfigSource,
    base_field: &str,
) -> Result<(), ConfigError> {
    if let Some(raw_sev) = table.severity {
        config.severity =
            RuleSeverity::parse_with_context(&raw_sev, source, &format!("{base_field}.severity"))?;
    }

    if let Some(ignore) = table.ignore {
        for (idx, pattern) in ignore.iter().enumerate() {
            validate_glob_pattern(pattern, source, &format!("{base_field}.ignore[{idx}]"))?;
        }
        config.ignore = ignore;
    }

    apply_threshold_field(
        rule_id,
        table.max_lines,
        "max_lines",
        RuleId::CodeComplexitySpike,
        source,
        base_field,
        |value| {
            if let RuleThresholds::ComplexitySpike { max_lines, .. } = &mut config.thresholds {
                *max_lines = value;
            }
        },
    )?;

    apply_threshold_field(
        rule_id,
        table.max_nesting,
        "max_nesting",
        RuleId::CodeComplexitySpike,
        source,
        base_field,
        |value| {
            if let RuleThresholds::ComplexitySpike { max_nesting, .. } = &mut config.thresholds {
                *max_nesting = value;
            }
        },
    )?;

    apply_threshold_field(
        rule_id,
        table.max_cyclomatic,
        "max_cyclomatic",
        RuleId::CodeComplexitySpike,
        source,
        base_field,
        |value| {
            if let RuleThresholds::ComplexitySpike { max_cyclomatic, .. } = &mut config.thresholds {
                *max_cyclomatic = value;
            }
        },
    )?;

    apply_threshold_field(
        rule_id,
        table.min_added_calls,
        "min_added_calls",
        RuleId::LogVerboseDebug,
        source,
        base_field,
        |value| {
            if let RuleThresholds::VerboseDebug { min_added_calls } = &mut config.thresholds {
                *min_added_calls = value;
            }
        },
    )?;

    apply_threshold_field(
        rule_id,
        table.min_lines,
        "min_lines",
        RuleId::CodeDuplicateBlock,
        source,
        base_field,
        |value| {
            if let RuleThresholds::DuplicateBlock { min_lines, .. } = &mut config.thresholds {
                *min_lines = value;
            }
        },
    )?;

    apply_threshold_field(
        rule_id,
        table.min_tokens,
        "min_tokens",
        RuleId::CodeDuplicateBlock,
        source,
        base_field,
        |value| {
            if let RuleThresholds::DuplicateBlock { min_tokens, .. } = &mut config.thresholds {
                *min_tokens = value;
            }
        },
    )?;

    Ok(())
}

fn apply_threshold_field<F>(
    rule_id: RuleId,
    value: Option<usize>,
    key: &str,
    expected_rule: RuleId,
    source: &ConfigSource,
    base_field: &str,
    apply: F,
) -> Result<(), ConfigError>
where
    F: FnOnce(usize),
{
    let Some(val) = value else {
        return Ok(());
    };
    let field = format!("{base_field}.{key}");
    if rule_id != expected_rule {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field,
            message: format!(
                "option `{key}` is only supported by rule `{expected_rule}`, not `{rule_id}`"
            ),
        });
    }
    if val == 0 {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field,
            message: format!("`{key}` must be greater than 0"),
        });
    }
    apply(val);
    Ok(())
}

/// Raw TOML value under `[rules]`: either a severity string or a rule configuration table.
#[derive(Debug)]
pub(crate) enum RawRuleEntry {
    Severity(String),
    Table(RawRuleTable),
}

impl<'de> Deserialize<'de> for RawRuleEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RawRuleEntryVisitor;

        impl<'de> Visitor<'de> for RawRuleEntryVisitor {
            type Value = RawRuleEntry;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(
                    "a severity string (`off`, `info`, `warn`, `error`) or a rule configuration table",
                )
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(RawRuleEntry::Severity(value.to_owned()))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(RawRuleEntry::Severity(value))
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                let table = RawRuleTable::deserialize(de::value::MapAccessDeserializer::new(map))?;
                Ok(RawRuleEntry::Table(table))
            }
        }

        deserializer.deserialize_any(RawRuleEntryVisitor)
    }
}

/// Partial TOML table representation of a single rule under `[rules]`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawRuleTable {
    pub(crate) severity: Option<String>,
    pub(crate) ignore: Option<Vec<String>>,
    pub(crate) max_lines: Option<usize>,
    pub(crate) max_nesting: Option<usize>,
    pub(crate) max_cyclomatic: Option<usize>,
    pub(crate) min_added_calls: Option<usize>,
    pub(crate) min_lines: Option<usize>,
    pub(crate) min_tokens: Option<usize>,
}

/// Finds the closest valid rule ID for typo suggestions using Levenshtein distance.
fn suggest_rule_id(input: &str) -> Option<&'static str> {
    const MAX_SUGGESTION_DISTANCE: usize = 4;
    // All built-in RuleId strings are ASCII with length <= 24; any input longer than 128 UTF-8
    // bytes cannot be within edit distance 4 of any rule ID.
    if input.len() > 128 {
        return None;
    }

    let input_len = input.chars().count();
    let mut best: Option<(&'static str, usize)> = None;
    for &rule in RuleId::ALL {
        let candidate = rule.as_str();
        if input_len.abs_diff(candidate.len()) > MAX_SUGGESTION_DISTANCE {
            continue;
        }
        let dist = levenshtein(input, candidate);
        if dist <= MAX_SUGGESTION_DISTANCE {
            match best {
                Some((_, best_dist)) if dist >= best_dist => {}
                _ => best = Some((candidate, dist)),
            }
        }
    }
    best.map(|(name, _)| name)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0; b_chars.len() + 1];

    for (i, ca) in a.chars().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b_chars.iter().enumerate() {
            let cost = usize::from(ca != cb);
            let deletion = prev[j + 1] + 1;
            let insertion = curr[j] + 1;
            let substitution = prev[j] + cost;
            curr[j + 1] = deletion.min(insertion).min(substitution);
        }
        std::mem::swap(&mut prev, &mut curr);
    }

    prev[b_chars.len()]
}

#[cfg(test)]
mod tests {
    use super::{RuleId, RuleSeverity, RulesConfig, suggest_rule_id};

    #[test]
    fn default_rules_include_all_twelve_v01_rules_with_prd_severities() {
        let rules = RulesConfig::default();
        assert_eq!(rules.entries().len(), 12);
        assert_eq!(
            rules.get(RuleId::SecEnvOrSecret).severity,
            RuleSeverity::Error
        );
        assert_eq!(
            rules.get(RuleId::TestSkippedOrDisabled).severity,
            RuleSeverity::Error
        );
        assert_eq!(
            rules.get(RuleId::TestAssertionDrop).severity,
            RuleSeverity::Error
        );
        assert_eq!(
            rules.get(RuleId::DepsUnexpectedLockfile).severity,
            RuleSeverity::Warn
        );
        assert_eq!(
            rules.get(RuleId::CodeComplexitySpike).severity,
            RuleSeverity::Info
        );
    }

    #[test]
    fn suggests_close_rule_ids_for_typos() {
        assert_eq!(
            suggest_rule_id("sec.env-or-secrets"),
            Some("sec.env-or-secret")
        );
        assert_eq!(
            suggest_rule_id("code.complexity-spke"),
            Some("code.complexity-spike")
        );
        assert_eq!(suggest_rule_id("completely.unrelated.rule"), None);
        assert_eq!(suggest_rule_id(&"a".repeat(10_000)), None);
    }
}
