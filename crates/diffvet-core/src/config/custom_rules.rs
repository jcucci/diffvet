//! `[[custom_rules]]` configuration for declarative user-defined Tree-sitter `.scm` smell rules.
//!
//! Custom rules may be defined in either `~/.config/diffvet/config.toml` or repository
//! `.diffvet.toml` files (with repo rules able to add new rules or override lower-layer rules
//! sharing the same `id`). Repository `query_file` paths are strictly confined to the repository
//! root: absolute paths, `..` traversal segments, and symlinks escaping the repository root are
//! rejected with structured [`ConfigError`] diagnostics.

use std::collections::HashSet;
use std::fmt;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use diffvet_langs::{LanguageRegistry, compile_custom_query};
use serde::{Deserialize, Serialize};

use crate::rules::RuleCategory;

use super::error::{ConfigError, ConfigSource};
use super::glob::validate_glob_pattern;
use super::rules::{RuleId, RuleSeverity, RulesConfig};

/// Maximum permitted size in bytes for a custom Tree-sitter `.scm` query file (1 MiB).
pub const MAX_CUSTOM_QUERY_FILE_BYTES: u64 = 1_048_576;

/// Hunk-scoping mode controlling which `@match` AST captures emit findings for a custom rule.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomRuleMatchMode {
    /// Emit a finding only when the `@match` AST span overlaps at least one newly added (`+`) line.
    #[default]
    Added,
    /// Emit a finding when the `@match` AST span overlaps any changed hunk range in the file.
    ChangedHunk,
}

impl CustomRuleMatchMode {
    /// Canonical lowercase string form used in `.diffvet.toml`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::ChangedHunk => "changed_hunk",
        }
    }

    fn parse_with_context(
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

impl FromStr for CustomRuleMatchMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "added" => Ok(Self::Added),
            "changed_hunk" | "changed-hunk" => Ok(Self::ChangedHunk),
            _ => Err(format!(
                "invalid match_mode `{s}`; expected `added` or `changed_hunk`"
            )),
        }
    }
}

impl fmt::Display for CustomRuleMatchMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Resolved configuration for a single user-defined Tree-sitter smell rule (`[[custom_rules]]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CustomRuleConfig {
    /// Unique canonical rule identifier (e.g. `"custom.no-raw-sql"`).
    pub id: String,
    /// Target Tree-sitter language pack identifiers (e.g. `["csharp", "typescript"]`).
    pub languages: Vec<String>,
    /// Default severity level (`off`, `info`, `warn`, or `error`).
    pub severity: RuleSeverity,
    /// Optional high-level rule category used for lane promotion and SARIF metadata.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<RuleCategory>,
    /// Concise single-line summary shown inline in the TUI and reports.
    pub title: String,
    /// Optional custom explanation text shown alongside findings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
    /// Actionable remediation hint consumed by `diffvet check` and `diffvet prompt`.
    pub remediation_hint: String,
    /// Resolved Tree-sitter `.scm` query source text (loaded from `query_file` or inline `query`).
    pub query: String,
    /// Original `query_file` path as configured, when the query was loaded from disk.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query_file: Option<PathBuf>,
    /// Hunk-scoping mode (`added` or `changed_hunk`).
    pub match_mode: CustomRuleMatchMode,
    /// Optional per-rule path ignore globs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore: Vec<String>,
}

/// Partial TOML table representation of one `[[custom_rules]]` entry.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawCustomRuleConfig {
    pub(crate) id: Option<String>,
    pub(crate) languages: Option<Vec<String>>,
    pub(crate) severity: Option<String>,
    pub(crate) category: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) explanation: Option<String>,
    pub(crate) remediation_hint: Option<String>,
    pub(crate) query_file: Option<String>,
    pub(crate) query: Option<String>,
    pub(crate) match_mode: Option<String>,
    pub(crate) ignore: Option<Vec<String>>,
}

/// Path resolution and security confinement context for `[[custom_rules]].query_file`.
pub(crate) struct CustomRulePathContext<'a> {
    /// Directory containing the config file currently being loaded.
    pub(crate) config_dir: &'a Path,
    /// Strict confinement root (`repo_root`) enforced for repository `.diffvet.toml` files.
    pub(crate) confinement_root: Option<&'a Path>,
}

/// Merges a layer's `[[custom_rules]]` entries into `custom_rules`, matching existing entries by
/// `id`, loading any `query_file` with strict repository confinement, and validating all `.scm`
/// queries against the registered Tree-sitter language packs.
pub(crate) fn merge_raw_custom_rules(
    custom_rules: &mut Vec<CustomRuleConfig>,
    rules: &mut RulesConfig,
    raw_list: Vec<RawCustomRuleConfig>,
    path_ctx: &CustomRulePathContext<'_>,
    source: &ConfigSource,
) -> Result<(), ConfigError> {
    let mut seen_in_layer: HashSet<String> = HashSet::with_capacity(raw_list.len());
    let registry =
        LanguageRegistry::shared_defaults().map_err(|err| ConfigError::InvalidValue {
            origin: source.clone(),
            field: "custom_rules".to_owned(),
            message: format!("failed to initialize built-in Tree-sitter language registry: {err}"),
        })?;

    for (idx, raw) in raw_list.into_iter().enumerate() {
        let base_field = format!("custom_rules[{idx}]");
        let id = validate_custom_rule_id(raw.id.as_deref(), source, &format!("{base_field}.id"))?;

        if !seen_in_layer.insert(id.clone()) {
            return Err(ConfigError::InvalidValue {
                origin: source.clone(),
                field: format!("{base_field}.id"),
                message: format!("duplicate custom rule id `{id}` within the same config file"),
            });
        }

        if let Some(existing) = custom_rules.iter_mut().find(|rule| rule.id == id) {
            apply_custom_rule_updates(
                existing,
                rules,
                raw,
                path_ctx,
                registry,
                source,
                &base_field,
            )?;
        } else {
            let created = build_new_custom_rule(id, raw, path_ctx, registry, source, &base_field)?;
            custom_rules.push(created);
        }
    }

    Ok(())
}

fn validate_custom_rule_id(
    raw_id: Option<&str>,
    source: &ConfigSource,
    field: &str,
) -> Result<String, ConfigError> {
    let Some(id) = raw_id else {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: "custom rule entry must specify a non-empty `id` (e.g. `custom.no-raw-sql`)"
                .to_owned(),
        });
    };

    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: "custom rule `id` cannot be empty".to_owned(),
        });
    }

    let valid_chars = trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    let starts_alnum = trimmed
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric());
    let bad_dots = trimmed.ends_with('.') || trimmed.contains("..");
    if !valid_chars || !starts_alnum || bad_dots {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!(
                "custom rule id `{trimmed}` must start with an ASCII letter or digit, contain only ASCII letters, digits, `.`, `-`, and `_`, and not end with `.` or contain `..`"
            ),
        });
    }

    if trimmed.parse::<RuleId>().is_ok() {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!(
                "custom rule id `{trimmed}` collides with a built-in rule ID; choose a distinct identifier such as `custom.{trimmed}`"
            ),
        });
    }

    Ok(trimmed.to_owned())
}

fn build_new_custom_rule(
    id: String,
    raw: RawCustomRuleConfig,
    path_ctx: &CustomRulePathContext<'_>,
    registry: &LanguageRegistry,
    source: &ConfigSource,
    base_field: &str,
) -> Result<CustomRuleConfig, ConfigError> {
    let Some(raw_languages) = raw.languages else {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: format!("{base_field}.languages"),
            message: format!(
                "custom rule `{id}` must specify at least one target language in `languages` (e.g. `[\"rust\"]`)"
            ),
        });
    };
    let languages = validate_languages(
        raw_languages,
        registry,
        source,
        &format!("{base_field}.languages"),
    )?;

    let severity = match raw.severity {
        Some(raw_sev) => {
            RuleSeverity::parse_with_context(&raw_sev, source, &format!("{base_field}.severity"))?
        }
        None => RuleSeverity::Warn,
    };

    let category = match raw.category {
        Some(raw_cat) => Some(parse_rule_category(
            &raw_cat,
            source,
            &format!("{base_field}.category"),
        )?),
        None => None,
    };

    let title = validate_title(
        raw.title.as_deref(),
        &id,
        source,
        &format!("{base_field}.title"),
    )?;

    let explanation = raw
        .explanation
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());

    let remediation_hint = raw
        .remediation_hint
        .map(|text| text.trim().to_owned())
        .unwrap_or_default();

    let (query, query_file, query_field) = resolve_query_source(
        &id,
        raw.query.as_deref(),
        raw.query_file.as_deref(),
        path_ctx,
        source,
        base_field,
        true,
    )?
    .unwrap_or_else(|| unreachable!("required query resolution always returns Some"));

    validate_query_for_languages(&id, &languages, &query, registry, source, &query_field)?;

    let match_mode = match raw.match_mode {
        Some(raw_mode) => CustomRuleMatchMode::parse_with_context(
            &raw_mode,
            source,
            &format!("{base_field}.match_mode"),
        )?,
        None => CustomRuleMatchMode::default(),
    };

    let ignore = match raw.ignore {
        Some(patterns) => {
            validate_ignore_globs(&patterns, source, &format!("{base_field}.ignore"))?;
            patterns
        }
        None => Vec::new(),
    };

    Ok(CustomRuleConfig {
        id,
        languages,
        severity,
        category,
        title,
        explanation,
        remediation_hint,
        query,
        query_file,
        match_mode,
        ignore,
    })
}

fn apply_custom_rule_updates(
    existing: &mut CustomRuleConfig,
    rules: &mut RulesConfig,
    raw: RawCustomRuleConfig,
    path_ctx: &CustomRulePathContext<'_>,
    registry: &LanguageRegistry,
    source: &ConfigSource,
    base_field: &str,
) -> Result<(), ConfigError> {
    let mut revalidate_query = false;
    let mut query_field = format!("{base_field}.query");

    if let Some(raw_languages) = raw.languages {
        existing.languages = validate_languages(
            raw_languages,
            registry,
            source,
            &format!("{base_field}.languages"),
        )?;
        revalidate_query = true;
    }

    if let Some(raw_sev) = raw.severity {
        existing.severity =
            RuleSeverity::parse_with_context(&raw_sev, source, &format!("{base_field}.severity"))?;
        if let Some(ext) = rules.external_mut(&existing.id) {
            ext.severity = None;
        }
    }

    if let Some(raw_cat) = raw.category {
        existing.category = Some(parse_rule_category(
            &raw_cat,
            source,
            &format!("{base_field}.category"),
        )?);
    }

    if let Some(raw_title) = raw.title {
        existing.title = validate_title(
            Some(&raw_title),
            &existing.id,
            source,
            &format!("{base_field}.title"),
        )?;
    }

    if let Some(raw_explanation) = raw.explanation {
        let trimmed = raw_explanation.trim().to_owned();
        existing.explanation = (!trimmed.is_empty()).then_some(trimmed);
    }

    if let Some(raw_hint) = raw.remediation_hint {
        raw_hint.trim().clone_into(&mut existing.remediation_hint);
    }

    if let Some((query, query_file, resolved_field)) = resolve_query_source(
        &existing.id,
        raw.query.as_deref(),
        raw.query_file.as_deref(),
        path_ctx,
        source,
        base_field,
        false,
    )? {
        existing.query = query;
        existing.query_file = query_file;
        query_field = resolved_field;
        revalidate_query = true;
    }

    if let Some(raw_mode) = raw.match_mode {
        existing.match_mode = CustomRuleMatchMode::parse_with_context(
            &raw_mode,
            source,
            &format!("{base_field}.match_mode"),
        )?;
    }

    if let Some(ignore) = raw.ignore {
        validate_ignore_globs(&ignore, source, &format!("{base_field}.ignore"))?;
        existing.ignore = ignore;
        if let Some(ext) = rules.external_mut(&existing.id) {
            ext.ignore.clear();
        }
    }

    if revalidate_query {
        validate_query_for_languages(
            &existing.id,
            &existing.languages,
            &existing.query,
            registry,
            source,
            &query_field,
        )?;
    }

    Ok(())
}

fn validate_languages(
    raw_languages: Vec<String>,
    registry: &LanguageRegistry,
    source: &ConfigSource,
    field: &str,
) -> Result<Vec<String>, ConfigError> {
    if raw_languages.is_empty() {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: "custom rule `languages` cannot be empty".to_owned(),
        });
    }

    let supported = registry.language_ids();
    let mut normalized = Vec::with_capacity(raw_languages.len());
    for (idx, raw) in raw_languages.into_iter().enumerate() {
        let cleaned = raw.trim().to_ascii_lowercase();
        if cleaned.is_empty() || registry.get(&cleaned).is_none() {
            return Err(ConfigError::InvalidValue {
                origin: source.clone(),
                field: format!("{field}[{idx}]"),
                message: format!(
                    "unknown Tree-sitter language `{raw}`; supported languages: {}",
                    supported.join(", ")
                ),
            });
        }
        if !normalized.contains(&cleaned) {
            normalized.push(cleaned);
        }
    }

    Ok(normalized)
}

fn validate_title(
    raw_title: Option<&str>,
    id: &str,
    source: &ConfigSource,
    field: &str,
) -> Result<String, ConfigError> {
    let Some(title) = raw_title else {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!("custom rule `{id}` must specify a non-empty `title`"),
        });
    };

    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!("custom rule `{id}` `title` cannot be empty"),
        });
    }

    Ok(trimmed.to_owned())
}

fn parse_rule_category(
    raw: &str,
    source: &ConfigSource,
    field: &str,
) -> Result<RuleCategory, ConfigError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "security" => Ok(RuleCategory::Security),
        "scope" => Ok(RuleCategory::Scope),
        "observability" => Ok(RuleCategory::Observability),
        "noise" => Ok(RuleCategory::Noise),
        "escape_hatch" | "escape-hatch" | "escape hatch" => Ok(RuleCategory::EscapeHatch),
        "shortcut" => Ok(RuleCategory::Shortcut),
        "tests" => Ok(RuleCategory::Tests),
        "reliability" => Ok(RuleCategory::Reliability),
        "contract" => Ok(RuleCategory::Contract),
        "maintainability" => Ok(RuleCategory::Maintainability),
        "duplication" => Ok(RuleCategory::Duplication),
        _ => Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!(
                "invalid rule category `{raw}`; expected one of `security`, `scope`, `observability`, `noise`, `escape_hatch`, `shortcut`, `tests`, `reliability`, `contract`, `maintainability`, or `duplication`"
            ),
        }),
    }
}

fn resolve_query_source(
    id: &str,
    raw_query: Option<&str>,
    raw_query_file: Option<&str>,
    path_ctx: &CustomRulePathContext<'_>,
    source: &ConfigSource,
    base_field: &str,
    required: bool,
) -> Result<Option<(String, Option<PathBuf>, String)>, ConfigError> {
    match (raw_query, raw_query_file) {
        (Some(_), Some(_)) => Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: base_field.to_owned(),
            message: format!(
                "custom rule `{id}` cannot specify both `query` and `query_file`; choose exactly one"
            ),
        }),
        (None, None) => {
            if required {
                Err(ConfigError::InvalidValue {
                    origin: source.clone(),
                    field: base_field.to_owned(),
                    message: format!(
                        "custom rule `{id}` must specify either inline `query` or `query_file`"
                    ),
                })
            } else {
                Ok(None)
            }
        }
        (Some(inline), None) => {
            let field = format!("{base_field}.query");
            if inline.trim().is_empty() {
                return Err(ConfigError::InvalidValue {
                    origin: source.clone(),
                    field,
                    message: format!("custom rule `{id}` inline `query` cannot be empty"),
                });
            }
            Ok(Some((inline.to_owned(), None, field)))
        }
        (None, Some(file_str)) => {
            let field = format!("{base_field}.query_file");
            let (content, configured_path) = load_query_file(file_str, path_ctx, source, &field)?;
            Ok(Some((content, Some(configured_path), field)))
        }
    }
}

fn load_query_file(
    raw_path: &str,
    path_ctx: &CustomRulePathContext<'_>,
    source: &ConfigSource,
    field: &str,
) -> Result<(String, PathBuf), ConfigError> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: "custom rule `query_file` cannot be empty".to_owned(),
        });
    }
    if trimmed.contains('\0') {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: "custom rule `query_file` must not contain NUL bytes".to_owned(),
        });
    }

    let configured_path = PathBuf::from(trimmed);
    let resolved_path = if let Some(confinement_root) = path_ctx.confinement_root {
        resolve_confined_repo_query_path(
            trimmed,
            &configured_path,
            path_ctx.config_dir,
            confinement_root,
            source,
            field,
        )?
    } else if configured_path.is_absolute() {
        configured_path.clone()
    } else {
        path_ctx.config_dir.join(&configured_path)
    };

    let file = std::fs::File::open(&resolved_path).map_err(|err| ConfigError::InvalidValue {
        origin: source.clone(),
        field: field.to_owned(),
        message: format!("failed to open custom rule `query_file` `{trimmed}`: {err}"),
    })?;
    let metadata = file.metadata().map_err(|err| ConfigError::InvalidValue {
        origin: source.clone(),
        field: field.to_owned(),
        message: format!("failed to inspect custom rule `query_file` `{trimmed}`: {err}"),
    })?;
    if !metadata.is_file() {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!("custom rule `query_file` `{trimmed}` must refer to a regular file"),
        });
    }
    if metadata.len() > MAX_CUSTOM_QUERY_FILE_BYTES {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!(
                "custom rule `query_file` `{trimmed}` exceeds maximum allowed size ({MAX_CUSTOM_QUERY_FILE_BYTES} bytes)"
            ),
        });
    }

    let mut bytes = Vec::new();
    file.take(MAX_CUSTOM_QUERY_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!("failed to read custom rule `query_file` `{trimmed}`: {err}"),
        })?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_CUSTOM_QUERY_FILE_BYTES {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!(
                "custom rule `query_file` `{trimmed}` exceeds maximum allowed size ({MAX_CUSTOM_QUERY_FILE_BYTES} bytes)"
            ),
        });
    }

    let content = String::from_utf8(bytes).map_err(|err| ConfigError::InvalidValue {
        origin: source.clone(),
        field: field.to_owned(),
        message: format!("custom rule `query_file` `{trimmed}` is not valid UTF-8: {err}"),
    })?;
    if content.trim().is_empty() {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!("custom rule `query_file` `{trimmed}` is empty"),
        });
    }

    Ok((content, configured_path))
}

fn resolve_confined_repo_query_path(
    trimmed: &str,
    configured_path: &Path,
    config_dir: &Path,
    confinement_root: &Path,
    source: &ConfigSource,
    field: &str,
) -> Result<PathBuf, ConfigError> {
    if configured_path.is_absolute()
        || trimmed.starts_with(['/', '\\'])
        || configured_path
            .components()
            .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
    {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!(
                "repository custom rule `query_file` `{trimmed}` must be a relative path inside the repository root"
            ),
        });
    }

    if trimmed.split(['/', '\\']).any(|segment| segment == "..")
        || configured_path
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!(
                "repository custom rule `query_file` `{trimmed}` must not contain `..` path traversal"
            ),
        });
    }

    let canonical_root =
        std::fs::canonicalize(confinement_root).map_err(|err| ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!(
                "failed to resolve repository root `{}` while validating `query_file`: {err}",
                confinement_root.display()
            ),
        })?;

    let candidate = config_dir.join(configured_path);
    let canonical_target =
        std::fs::canonicalize(&candidate).map_err(|err| ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!("failed to resolve custom rule `query_file` `{trimmed}`: {err}"),
        })?;

    if !canonical_target.starts_with(&canonical_root) {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!(
                "repository custom rule `query_file` `{trimmed}` resolves outside the repository root (path/symlink escape blocked)"
            ),
        });
    }

    Ok(canonical_target)
}

fn validate_query_for_languages(
    id: &str,
    languages: &[String],
    query: &str,
    registry: &LanguageRegistry,
    source: &ConfigSource,
    field: &str,
) -> Result<(), ConfigError> {
    for lang in languages {
        compile_custom_query(registry, lang, query).map_err(|err| ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!("invalid Tree-sitter query for custom rule `{id}` ({lang}): {err}"),
        })?;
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
