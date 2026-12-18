//! Layered TOML configuration discovery, parsing, validation, merging, and scaffolding.
//!
//! Configuration layers are resolved from lowest to highest precedence:
//! 1. Built-in defaults
//! 2. User config (`$XDG_CONFIG_HOME/diffvet/config.toml` or `~/.config/diffvet/config.toml`)
//! 3. Repo config (`.diffvet.toml` discovered by walking up to the repository root)
//! 4. CLI flag overrides

pub mod aidlc;
pub mod analyzer_presets;
pub mod analyzers;
pub mod custom_rules;
pub mod diff;
pub mod error;
pub(crate) mod glob;
pub mod keybindings;
pub mod languages;
pub mod mechanical;
pub mod output;
pub mod rules;
pub mod theme;
pub mod ui;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use aidlc::AidlcConfig;
pub use analyzer_presets::{AnalyzerPreset, install_hint_for_command};
pub use analyzers::{
    AnalyzerConfig, AnalyzerConfigLayer, AnalyzerTrustStatus, DEFAULT_ANALYZER_TIMEOUT_MS,
};
pub use custom_rules::{CustomRuleConfig, CustomRuleMatchMode, MAX_CUSTOM_QUERY_FILE_BYTES};
pub use diff::{
    DEFAULT_STRUCTURAL_GRAPH_LIMIT, DEFAULT_STRUCTURAL_MAX_FILE_BYTES,
    DEFAULT_STRUCTURAL_PARSE_ERROR_LIMIT, DiffAlgorithm, DiffConfig,
};
pub use error::{ConfigError, ConfigSource, KeyConflictKind};
pub use keybindings::{KeyAction, KeyChord, KeyCode, KeyModifiers, KeyStroke, KeybindingsConfig};
pub use languages::{CompiledLanguageOverrides, LanguagesConfig, suggest_language_id};
pub use mechanical::{
    DEFAULT_MOVE_SIMILARITY_THRESHOLD_BPS, MAX_MOVE_SIMILARITY_THRESHOLD_BPS,
    MIN_MOVE_SIMILARITY_THRESHOLD_BPS, MechanicalConfig,
};
pub use output::{OutputConfig, OutputTarget};
pub use rules::{
    ExternalRuleConfig, FindingRuleId, RuleConfig, RuleId, RuleSeverity, RuleThresholds,
    RulesConfig,
};
pub use theme::{AnsiColor, ColorSpec, ThemeConfig, ThemePreset, ThemeToken};
pub use ui::{
    BorderStyle, DEFAULT_SIDE_BY_SIDE_MIN_WIDTH, DiffLayout, EditorMode, LineNumberMode,
    MIN_SIDE_BY_SIDE_MIN_WIDTH, MIN_SIDEBAR_WIDTH, UiConfig,
};

use aidlc::RawAidlcConfig;
use analyzers::{RawAnalyzerConfig, merge_raw_analyzers};
use custom_rules::{CustomRulePathContext, RawCustomRuleConfig, merge_raw_custom_rules};
use diff::RawDiffConfig;
use keybindings::KeybindingsBuilder;
use languages::RawLanguagesConfig;
use mechanical::RawMechanicalConfig;
use output::RawOutputConfig;
use rules::RawRuleEntry;
use theme::RawThemeConfig;
use ui::RawUiConfig;

/// File name of the repository-level configuration file.
pub const REPO_CONFIG_FILE_NAME: &str = ".diffvet.toml";

/// Relative path under `$XDG_CONFIG_HOME` (or `~/.config`) for the user-level configuration file.
pub const USER_CONFIG_SUBPATH: &str = "diffvet/config.toml";

/// Complete resolved `diffvet` configuration after merging all active layers.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Config {
    /// Git diff ingestion algorithm and formatting preferences.
    pub diff: DiffConfig,
    /// Deterministic agent-smell rule severities, thresholds, and ignore globs.
    pub rules: RulesConfig,
    /// Auto-collapsible mechanical churn classifier configuration.
    pub mechanical: MechanicalConfig,
    /// AIDLC review gate prompt templates and optional command hook.
    pub aidlc: AidlcConfig,
    /// Default delivery destination for compiled gate prompts.
    pub output: OutputConfig,
    /// Interactive TUI editor, line-number, and syntax-highlighting preferences.
    pub ui: UiConfig,
    /// Terminal theme preset and per-token color overrides.
    pub theme: ThemeConfig,
    /// Remappable TUI navigation and triage keybindings.
    pub keybindings: KeybindingsConfig,
    /// Optional out-of-process Deep Analyzer sidecars (`[[analyzers]]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub analyzers: Vec<AnalyzerConfig>,
    /// Optional user-defined deterministic Tree-sitter `.scm` smell rules (`[[custom_rules]]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_rules: Vec<CustomRuleConfig>,
    /// Glob-to-language-ID detection overrides (`[languages.overrides]`).
    #[serde(default, skip_serializing_if = "LanguagesConfig::is_empty")]
    pub languages: LanguagesConfig,
}

/// Resolved [`Config`] paired with the config file paths that contributed to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedConfig {
    /// Final merged and validated configuration.
    pub config: Config,
    /// User-level config file path loaded, if one existed.
    pub user_config_path: Option<PathBuf>,
    /// Repository-level config file path loaded, if one existed.
    pub repo_config_path: Option<PathBuf>,
}

/// Highest-precedence command-line flag overrides merged after user and repo TOML layers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CliOverrides {
    /// Override for `[output].default_target` (e.g. `diffvet review --output stdout`).
    pub output_target: Option<String>,
    /// Override for `[theme].preset`.
    pub theme_preset: Option<String>,
    /// Override for `[ui].editor_mode`.
    pub editor_mode: Option<String>,
    /// Override for `[ui].line_numbers`.
    pub line_numbers: Option<String>,
    /// Override for `[ui].syntax_highlighting`.
    pub syntax_highlighting: Option<bool>,
    /// Override for `[ui].border_style`.
    pub border_style: Option<String>,
    /// Override for `[mechanical].collapse_paired_lockfiles`.
    pub collapse_paired_lockfiles: Option<bool>,
    /// Override for `[mechanical].collapse_comment_only` (e.g. `--ignore-comments`).
    pub collapse_comment_only: Option<bool>,
    /// Override for `[mechanical].ignore_structured_data_key_order`.
    pub ignore_structured_data_key_order: Option<bool>,
    /// Per-rule severity overrides (`rule_id -> severity`).
    pub rules: BTreeMap<String, String>,
    /// Explicitly trust `[[analyzers]]` commands declared in repository `.diffvet.toml` files.
    pub trust_repo_analyzers: bool,
}

/// Explicit configuration discovery and loading options (useful for tests and custom callers).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigLoadOptions {
    /// Starting directory for repository `.diffvet.toml` upward discovery.
    pub start_dir: PathBuf,
    /// Explicit user config path overriding `$XDG_CONFIG_HOME` / `~/.config` auto-discovery.
    ///
    /// When set, the file must exist and be readable; use `skip_user_config` to disable the user
    /// config layer instead.
    pub user_config_path: Option<PathBuf>,
    /// Explicit repo config path overriding `.diffvet.toml` upward auto-discovery.
    ///
    /// When set, the file must exist and be readable; use `skip_repo_config` to disable the repo
    /// config layer instead.
    pub repo_config_path: Option<PathBuf>,
    /// When `true`, skips loading the user-level config layer.
    pub skip_user_config: bool,
    /// When `true`, skips loading the repository-level config layer.
    pub skip_repo_config: bool,
    /// Highest-precedence CLI flag overrides.
    pub cli_overrides: CliOverrides,
}

impl ConfigLoadOptions {
    /// Creates default load options starting repo discovery at `start_dir`.
    #[must_use]
    pub fn for_dir(start_dir: impl Into<PathBuf>) -> Self {
        Self {
            start_dir: start_dir.into(),
            user_config_path: None,
            repo_config_path: None,
            skip_user_config: false,
            skip_repo_config: false,
            cli_overrides: CliOverrides::default(),
        }
    }
}

/// Partial TOML document deserialized from either a user or repository config file.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    diff: Option<RawDiffConfig>,
    #[serde(default)]
    rules: Option<BTreeMap<String, RawRuleEntry>>,
    #[serde(default)]
    mechanical: Option<RawMechanicalConfig>,
    #[serde(default)]
    aidlc: Option<RawAidlcConfig>,
    #[serde(default)]
    output: Option<RawOutputConfig>,
    #[serde(default)]
    ui: Option<RawUiConfig>,
    #[serde(default)]
    theme: Option<RawThemeConfig>,
    #[serde(default)]
    keybindings: Option<BTreeMap<String, String>>,
    #[serde(default)]
    analyzers: Option<Vec<RawAnalyzerConfig>>,
    #[serde(default)]
    custom_rules: Option<Vec<RawCustomRuleConfig>>,
    #[serde(default)]
    languages: Option<RawLanguagesConfig>,
}

impl Config {
    /// Discovers and loads layered configuration starting from `start_dir` with `cli_overrides`.
    ///
    /// Precedence (lowest to highest):
    /// 1. Built-in defaults
    /// 2. User config (`$XDG_CONFIG_HOME/diffvet/config.toml` or `~/.config/diffvet/config.toml`)
    /// 3. Repo config (`.diffvet.toml` discovered by walking up to repo root)
    /// 4. `cli_overrides`
    ///
    /// # Errors
    /// Returns [`crate::Error::Config`] if any discovered config file cannot be read, contains
    /// invalid TOML, or fails semantic validation (unknown rule IDs, invalid colors, invalid globs,
    /// or conflicting keybindings).
    pub fn load(start_dir: &Path, cli_overrides: &CliOverrides) -> crate::Result<LoadedConfig> {
        let mut options = ConfigLoadOptions::for_dir(start_dir);
        options.cli_overrides = cli_overrides.clone();
        Self::load_with_options(&options)
    }

    /// Loads layered configuration using explicit [`ConfigLoadOptions`].
    ///
    /// # Errors
    /// Returns [`crate::Error::Config`] on I/O, TOML syntax, or validation failures.
    pub fn load_with_options(options: &ConfigLoadOptions) -> crate::Result<LoadedConfig> {
        let mut config = Self::default();
        let mut keybindings = KeybindingsBuilder::new();

        let user_config_path = if options.skip_user_config {
            None
        } else if let Some(explicit) = &options.user_config_path {
            Some(explicit.clone())
        } else {
            discover_user_config()
        };

        if let Some(path) = &user_config_path {
            apply_toml_file(&mut config, &mut keybindings, path, ConfigLayer::User)?;
        }

        let repo_config_path = if options.skip_repo_config {
            None
        } else if let Some(explicit) = &options.repo_config_path {
            Some(explicit.clone())
        } else {
            discover_repo_config(&options.start_dir)
        };

        if let Some(path) = &repo_config_path {
            apply_toml_file(&mut config, &mut keybindings, path, ConfigLayer::Repo)?;
        }

        apply_cli_overrides(&mut config, &options.cli_overrides)?;
        config.keybindings = keybindings.build()?;

        Ok(LoadedConfig {
            config,
            user_config_path,
            repo_config_path,
        })
    }

    /// Parses and validates a single TOML configuration string layered over built-in defaults.
    ///
    /// `path` is used only for diagnostic error messages.
    ///
    /// # Errors
    /// Returns [`crate::Error::Config`] if `content` contains invalid TOML or fails validation.
    pub fn from_toml_str(content: &str, path: &Path) -> crate::Result<Self> {
        let mut config = Self::default();
        let mut keybindings = KeybindingsBuilder::new();
        apply_toml_str(
            &mut config,
            &mut keybindings,
            content,
            path,
            ConfigLayer::User,
        )?;
        config.keybindings = keybindings.build()?;
        Ok(config)
    }

    /// Returns the effective rule overrides applicable to `analyzer`, merging global `[rules]`
    /// entries prefixed with `<analyzer.name>.` with analyzer-scoped `[[analyzers]].rules`
    /// overrides (analyzer-scoped entries take precedence).
    #[must_use]
    pub fn effective_analyzer_rules(
        &self,
        analyzer: &AnalyzerConfig,
    ) -> BTreeMap<String, ExternalRuleConfig> {
        let prefix = format!("{}.", analyzer.name);
        let mut merged: BTreeMap<String, ExternalRuleConfig> = self
            .rules
            .external_entries()
            .iter()
            .filter(|(rule_id, _)| rule_id.starts_with(&prefix))
            .map(|(rule_id, cfg)| (rule_id.clone(), cfg.clone()))
            .collect();

        for (rule_id, analyzer_cfg) in &analyzer.rules {
            merged
                .entry(rule_id.clone())
                .and_modify(|existing| {
                    if let Some(sev) = analyzer_cfg.severity {
                        existing.severity = Some(sev);
                    }
                    for glob in &analyzer_cfg.ignore {
                        if !existing.ignore.contains(glob) {
                            existing.ignore.push(glob.clone());
                        }
                    }
                })
                .or_insert_with(|| analyzer_cfg.clone());
        }

        merged
    }
}

/// Trust boundary for a TOML configuration layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfigLayer {
    /// Trusted user-level configuration (`~/.config/diffvet/config.toml`).
    User,
    /// Repository-level configuration (`.diffvet.toml`), which cannot configure shell/command hooks.
    Repo,
}

fn apply_toml_file(
    config: &mut Config,
    keybindings: &mut KeybindingsBuilder,
    path: &Path,
    layer: ConfigLayer,
) -> Result<(), ConfigError> {
    let content = std::fs::read_to_string(path).map_err(|source| ConfigError::ReadFile {
        path: path.to_path_buf(),
        source,
    })?;
    apply_toml_str(config, keybindings, &content, path, layer)
}

fn apply_toml_str(
    config: &mut Config,
    keybindings: &mut KeybindingsBuilder,
    content: &str,
    path: &Path,
    layer: ConfigLayer,
) -> Result<(), ConfigError> {
    let raw: RawConfig = toml::from_str(content).map_err(|err| ConfigError::ParseToml {
        path: path.to_path_buf(),
        message: err.to_string(),
    })?;

    let source = ConfigSource::File(path.to_path_buf());
    if let Some(diff) = raw.diff {
        config.diff.merge_raw(diff, &source)?;
    }
    // Merge `[[analyzers]]` and `[[custom_rules]]` before `[rules]` so `<analyzer>.*` and
    // custom rule overrides in `[rules]` recognize rules declared in this file or lower layers.
    if let Some(analyzers) = raw.analyzers {
        let trust_commands = matches!(layer, ConfigLayer::User);
        merge_raw_analyzers(&mut config.analyzers, analyzers, &source, trust_commands)?;
    }
    if let Some(custom_rules) = raw.custom_rules {
        let config_dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| resolve_start_dir(Path::new(".")), resolve_start_dir);
        let confinement_root = match layer {
            ConfigLayer::Repo => {
                Some(find_repo_root(&config_dir).unwrap_or_else(|| config_dir.clone()))
            }
            ConfigLayer::User => None,
        };
        let path_ctx = CustomRulePathContext {
            config_dir: &config_dir,
            confinement_root: confinement_root.as_deref(),
        };
        merge_raw_custom_rules(
            &mut config.custom_rules,
            &mut config.rules,
            custom_rules,
            &path_ctx,
            &source,
        )?;
    }
    if let Some(rules) = raw.rules {
        let analyzer_names: Vec<&str> = config.analyzers.iter().map(|a| a.name.as_str()).collect();
        let custom_rule_ids: Vec<&str> =
            config.custom_rules.iter().map(|r| r.id.as_str()).collect();
        config
            .rules
            .merge_raw(rules, &analyzer_names, &custom_rule_ids, &source)?;
    }
    if let Some(mechanical) = raw.mechanical {
        config.mechanical.merge_raw(mechanical, &source)?;
    }
    if let Some(aidlc) = raw.aidlc {
        let allow_command_hook = matches!(layer, ConfigLayer::User);
        config.aidlc.merge_raw(aidlc, &source, allow_command_hook)?;
    }
    if let Some(output) = raw.output {
        config.output.merge_raw(output, &source)?;
    }
    if let Some(ui) = raw.ui {
        config.ui.merge_raw(ui, &source)?;
    }
    if let Some(theme) = raw.theme {
        config.theme.merge_raw(theme, &source)?;
    }
    if let Some(raw_kb) = raw.keybindings {
        keybindings.merge_raw(raw_kb, &source)?;
    }
    if let Some(languages) = raw.languages {
        let is_repo_layer = matches!(layer, ConfigLayer::Repo);
        config
            .languages
            .merge_raw(languages, &source, is_repo_layer)?;
    }

    Ok(())
}

fn apply_cli_overrides(config: &mut Config, cli: &CliOverrides) -> Result<(), ConfigError> {
    let source = ConfigSource::Cli;
    if let Some(target) = &cli.output_target {
        config.output.default_target =
            OutputTarget::parse_with_context(target, &source, "output.default_target")?;
    }
    if let Some(preset) = &cli.theme_preset {
        config.theme.preset = ThemePreset::parse_with_context(preset, &source, "theme.preset")?;
    }
    if let Some(mode) = &cli.editor_mode {
        config.ui.editor_mode = EditorMode::parse_with_context(mode, &source, "ui.editor_mode")?;
    }
    if let Some(line_numbers) = &cli.line_numbers {
        config.ui.line_numbers =
            LineNumberMode::parse_with_context(line_numbers, &source, "ui.line_numbers")?;
    }
    if let Some(syntax_highlighting) = cli.syntax_highlighting {
        config.ui.syntax_highlighting = syntax_highlighting;
    }
    if let Some(border_style) = &cli.border_style {
        config.ui.border_style =
            BorderStyle::parse_with_context(border_style, &source, "ui.border_style")?;
    }
    if let Some(collapse) = cli.collapse_paired_lockfiles {
        config.mechanical.collapse_paired_lockfiles = collapse;
    }
    if let Some(collapse_comments) = cli.collapse_comment_only {
        config.mechanical.collapse_comment_only = collapse_comments;
    }
    if let Some(ignore_key_order) = cli.ignore_structured_data_key_order {
        config.mechanical.ignore_structured_data_key_order = ignore_key_order;
    }
    if cli.trust_repo_analyzers {
        for analyzer in &mut config.analyzers {
            if !analyzer.trusted {
                analyzer.trusted = true;
                analyzer.trust_status = AnalyzerTrustStatus::CliTrusted;
            }
        }
    }
    let analyzer_names: Vec<&str> = config.analyzers.iter().map(|a| a.name.as_str()).collect();
    let custom_rule_ids: Vec<&str> = config.custom_rules.iter().map(|r| r.id.as_str()).collect();
    for (rule_id, severity) in &cli.rules {
        config.rules.apply_severity_override(
            rule_id,
            severity,
            &analyzer_names,
            &custom_rule_ids,
            &source,
        )?;
    }
    Ok(())
}

/// Resolves the candidate user config file path from `XDG_CONFIG_HOME` or `HOME`.
///
/// If `xdg_config_home` is set and non-empty, returns `<xdg_config_home>/diffvet/config.toml`.
/// Otherwise, if `home` is set and non-empty, returns `<home>/.config/diffvet/config.toml`.
#[must_use]
pub fn resolve_user_config_path(
    xdg_config_home: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(xdg) = xdg_config_home {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join(USER_CONFIG_SUBPATH));
        }
    }

    if let Some(home_dir) = home {
        if !home_dir.is_empty() {
            return Some(
                PathBuf::from(home_dir)
                    .join(".config")
                    .join(USER_CONFIG_SUBPATH),
            );
        }
    }

    None
}

/// Discovers an existing user-level config file from environment variables (`XDG_CONFIG_HOME` / `HOME`).
#[must_use]
pub fn discover_user_config() -> Option<PathBuf> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME");
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    let candidate = resolve_user_config_path(xdg.as_deref(), home.as_deref())?;
    candidate.is_file().then_some(candidate)
}

fn resolve_start_dir(start_dir: &Path) -> PathBuf {
    let joined = if start_dir.is_absolute() {
        start_dir.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(start_dir)
    } else {
        start_dir.to_path_buf()
    };
    normalize_lexical_path(&joined)
}

fn normalize_lexical_path(path: &Path) -> PathBuf {
    use std::path::Component;

    let mut components: Vec<Component<'_>> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match components.last() {
                Some(Component::Normal(_)) => {
                    components.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                Some(Component::ParentDir | Component::CurDir) | None => {
                    components.push(component);
                }
            },
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                components.push(component);
            }
        }
    }

    let mut normalized = PathBuf::new();
    for component in components {
        normalized.push(component.as_os_str());
    }
    normalized
}

/// Walks upward from `start_dir` to locate the enclosing git repository root (directory containing `.git`).
#[must_use]
pub fn find_repo_root(start_dir: &Path) -> Option<PathBuf> {
    let start = resolve_start_dir(start_dir);
    for dir in start.ancestors() {
        if dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
    }
    None
}

/// Discovers `.diffvet.toml` by walking upward from `start_dir`, stopping at the repository root.
///
/// If `start_dir` is inside a git repository (identified by a `.git` entry), discovery never
/// ascends past the repository root so stray config files outside the repo are ignored.
/// If `start_dir` is not inside a git repository, only `start_dir/.diffvet.toml` is checked so
/// discovery never walks upward into shared parent directories such as `/tmp` or `$HOME`.
#[must_use]
pub fn discover_repo_config(start_dir: &Path) -> Option<PathBuf> {
    let start = resolve_start_dir(start_dir);
    let Some(repo_root) = find_repo_root(&start) else {
        let candidate = start.join(REPO_CONFIG_FILE_NAME);
        return candidate.is_file().then_some(candidate);
    };

    for dir in start.ancestors() {
        let candidate = dir.join(REPO_CONFIG_FILE_NAME);
        if candidate.is_file() {
            return Some(candidate);
        }
        if dir == repo_root {
            break;
        }
    }
    None
}

/// Returns the well-commented starter `.diffvet.toml` template generated by `diffvet init`.
#[must_use]
pub const fn starter_repo_config() -> &'static str {
    STARTER_REPO_CONFIG
}

/// Returns a starter `.diffvet.toml` template populated with the requested curated
/// [`AnalyzerPreset`] `[[analyzers]]` blocks (deduplicated while preserving order).
///
/// When `presets` is empty, returns the exact [`starter_repo_config`] template.
#[must_use]
pub fn starter_repo_config_with_analyzers(presets: &[AnalyzerPreset]) -> String {
    if presets.is_empty() {
        return STARTER_REPO_CONFIG.to_owned();
    }

    let mut unique: Vec<AnalyzerPreset> = Vec::with_capacity(presets.len());
    for &preset in presets {
        if !unique.contains(&preset) {
            unique.push(preset);
        }
    }

    let mut analyzer_section = String::from(
        "# Out-of-process Deep Analyzer sidecars (see docs/DEEP_ANALYZERS.md).\n\
         # Security note: commands declared in repository `.diffvet.toml` require `--trust-analyzers`\n\
         # unless you declare the trusted `command` once in `~/.config/diffvet/config.toml`.\n\
         # Verify setup and protocol v1 handshake with: `diffvet analyzer doctor --trust-analyzers`\n\n",
    );
    for (idx, preset) in unique.iter().enumerate() {
        if idx > 0 {
            analyzer_section.push('\n');
        }
        analyzer_section.push_str(preset.toml_snippet());
    }

    if let Some(pos) = STARTER_REPO_CONFIG.find(STARTER_ANALYZER_PLACEHOLDER) {
        let mut rendered =
            String::with_capacity(STARTER_REPO_CONFIG.len() + analyzer_section.len());
        rendered.push_str(&STARTER_REPO_CONFIG[..pos]);
        rendered.push_str(analyzer_section.trim_end());
        rendered.push_str(&STARTER_REPO_CONFIG[pos + STARTER_ANALYZER_PLACEHOLDER.len()..]);
        rendered
    } else {
        format!("{STARTER_REPO_CONFIG}\n{analyzer_section}")
    }
}

/// Scaffolds a starter `.diffvet.toml` in the repository root (or `start_dir` if not in a git repo).
///
/// Refuses to overwrite an existing file unless `force` is `true`.
///
/// # Errors
/// Returns [`crate::Error::Config`] with [`ConfigError::AlreadyExists`] if the target file already
/// exists and `force` is `false`, or [`ConfigError::WriteFile`] on filesystem write failure.
pub fn write_starter_config(start_dir: &Path, force: bool) -> crate::Result<PathBuf> {
    write_starter_config_with_analyzers(start_dir, force, &[])
}

/// Scaffolds a starter `.diffvet.toml` in the repository root (or `start_dir` if not in a git
/// repo), optionally including curated [`AnalyzerPreset`] `[[analyzers]]` blocks.
///
/// Refuses to overwrite an existing file unless `force` is `true`.
///
/// # Errors
/// Returns [`crate::Error::Config`] with [`ConfigError::AlreadyExists`] if the target file already
/// exists and `force` is `false`, or [`ConfigError::WriteFile`] on filesystem write failure.
pub fn write_starter_config_with_analyzers(
    start_dir: &Path,
    force: bool,
    presets: &[AnalyzerPreset],
) -> crate::Result<PathBuf> {
    let target_dir = find_repo_root(start_dir).unwrap_or_else(|| resolve_start_dir(start_dir));
    let path = target_dir.join(REPO_CONFIG_FILE_NAME);
    let content = starter_repo_config_with_analyzers(presets);

    if force {
        std::fs::write(&path, &content).map_err(|source| ConfigError::WriteFile {
            path: path.clone(),
            source,
        })?;
        return Ok(path);
    }

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|source| {
            if source.kind() == std::io::ErrorKind::AlreadyExists {
                ConfigError::AlreadyExists { path: path.clone() }
            } else {
                ConfigError::WriteFile {
                    path: path.clone(),
                    source,
                }
            }
        })?;

    file.write_all(content.as_bytes())
        .map_err(|source| ConfigError::WriteFile {
            path: path.clone(),
            source,
        })?;

    Ok(path)
}

const STARTER_ANALYZER_PLACEHOLDER: &str = r#"# Optional out-of-process Deep Analyzer sidecars (see docs/DEEP_ANALYZERS.md):
# [[analyzers]]
# name = "roslyn"
# command = ["diffvet-roslyn", "--stdio"]
# extensions = ["cs"]
# timeout_ms = 15000
# ignore = ["**/Generated/**"]
# [analyzers.rules]
# "roslyn.CS0168" = "off""#;

const STARTER_REPO_CONFIG: &str = r##"# diffvet repository configuration (.diffvet.toml)
#
# Configuration precedence (lowest -> highest):
#   1. Built-in defaults
#   2. User config (~/.config/diffvet/config.toml or $XDG_CONFIG_HOME/diffvet/config.toml)
#   3. This repository config (.diffvet.toml)
#   4. CLI flags

# Deterministic agent-smell rules.
# Each rule accepts either a severity string ("off" | "info" | "warn" | "error")
# or an inline table with optional thresholds and per-rule path ignore globs:
#   "log.verbose-debug" = { severity = "warn", min_added_calls = 3, ignore = ["scripts/**"] }
[rules]
# Tier 1: Diff & repository heuristics
"sec.env-or-secret" = "error"
"deps.unexpected-lockfile" = "warn"
"log.removed-logging" = "warn"
"log.verbose-debug" = "warn"
"lint.suppression-added" = "warn"
"code.stub-or-sleep" = "warn"
"test.skipped-or-disabled" = "error"

# Tier 2: Tree-sitter AST diff rules
"test.assertion-drop" = "error"
"err.swallowed-catch" = "warn"
"api.visibility-widened" = "info"
"code.complexity-spike" = { severity = "info", max_lines = 80, max_nesting = 4, max_cyclomatic = 15 }
"code.duplicate-block" = { severity = "info", min_lines = 6, min_tokens = 40 }

# Auto-collapsible mechanical churn classifiers
[mechanical]
version_bump_files = [
  "*.csproj",
  "Directory.Build.props",
  "package.json",
  "Cargo.toml",
  "pyproject.toml",
]
generated_globs = [
  "**/*.g.cs",
  "**/*.Designer.cs",
  "**/*.generated.*",
  "**/dist/**",
]
collapse_paired_lockfiles = true
group_delimiter_hunks = true
collapse_reindented_lines = true
collapse_comment_only = false
ignore_structured_data_key_order = false
collapse_moved_code = true
move_similarity_threshold = 0.75

# AIDLC review gate prompt templates
[aidlc]
request_changes_header = "Please address the following code review findings from diffvet:"
request_changes_footer = "Fix each item cleanly, ensure builds and tests pass, and leave unrelated files untouched."
approve_prompt = "Code review approved via diffvet. Proceed with committing these changes and opening a PR."

# Optional custom Tree-sitter `.scm` smell rules (capture findings with `@match`):
# [[custom_rules]]
# id = "custom.no-raw-sql"
# languages = ["csharp"]
# severity = "error"
# category = "security"
# title = "Raw SQL invocation detected"
# remediation_hint = "Use parameterized queries instead of raw SQL strings."
# query_file = ".diffvet/rules/no-raw-sql.scm"
# match_mode = "added"         # added | changed_hunk

# Optional out-of-process Deep Analyzer sidecars (see docs/DEEP_ANALYZERS.md):
# [[analyzers]]
# name = "roslyn"
# command = ["diffvet-roslyn", "--stdio"]
# extensions = ["cs"]
# timeout_ms = 15000
# ignore = ["**/Generated/**"]
# [analyzers.rules]
# "roslyn.CS0168" = "off"

# Optional language detection glob overrides (run `diffvet languages` to see valid IDs):
# [languages.overrides]
# "*.csx" = "csharp"
# "scripts/*" = "python"

# Personal defaults (configured in ~/.config/diffvet/config.toml):
#
# [diff]
# algorithm = "histogram"      # histogram | patience | myers
# structural_graph_limit = 300000
# structural_parse_error_limit = 5
# structural_max_file_bytes = 1048576
#
# [aidlc]
# Optional command hook executed with the compiled prompt on stdin (user config only):
# command_hook = ["pbcopy"]
#
# [output]
# default_target = "clipboard" # clipboard | stdout | file:<path> | none
#
# [ui]
# editor_mode = "vim"          # vim | standard
# line_numbers = "hybrid"      # absolute | relative | hybrid | off
# syntax_highlighting = true
# border_style = "rounded"     # rounded | plain | double | thick
# show_sidebar = true
# sidebar_width = 30           # optional fixed initial sidebar width (>= 16 cols)
# diff_layout = "unified"      # unified | side-by-side | auto
# side_by_side_min_width = 120 # min terminal columns for diff_layout = "auto" (>= 60 cols)
#
# [theme]
# preset = "ansi"              # ansi | dark | light | catppuccin | tokyo-night
# diff_add_fg = "green"        # ANSI name, 0-255 index, or #RRGGBB hex
# diff_del_fg = "red"
# smell_error = "#f38ba8"
# smell_warn = "#f9e2af"
# accent = "cyan"
#
# [keybindings]
# next_hunk = "]h"
# prev_hunk = "[h"
# approve_hunk = "a"
# toggle_sidebar = "s"
# sidebar_grow = ">"
# sidebar_shrink = "<"
# toggle_line_numbers = "#"
# toggle_raw_diff = "R"
# gate_verdict = "v"
"##;

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};

    use super::{Config, resolve_user_config_path, starter_repo_config};

    #[test]
    fn starter_repo_config_parses_cleanly_and_matches_defaults() {
        let parsed = Config::from_toml_str(starter_repo_config(), Path::new(".diffvet.toml"))
            .expect("starter config must parse cleanly");
        assert_eq!(parsed, Config::default());
    }

    #[test]
    fn resolves_xdg_and_home_user_config_paths() {
        assert_eq!(
            resolve_user_config_path(Some(OsStr::new("/xdg")), Some(OsStr::new("/home/dev"))),
            Some(PathBuf::from("/xdg/diffvet/config.toml"))
        );
        assert_eq!(
            resolve_user_config_path(Some(OsStr::new("")), Some(OsStr::new("/home/dev"))),
            Some(PathBuf::from("/home/dev/.config/diffvet/config.toml"))
        );
        assert_eq!(
            resolve_user_config_path(None, Some(OsStr::new("/home/dev"))),
            Some(PathBuf::from("/home/dev/.config/diffvet/config.toml"))
        );
        assert_eq!(resolve_user_config_path(None, None), None);
    }

    #[test]
    fn merges_global_and_analyzer_scoped_rule_overrides_with_analyzer_precedence() {
        let cfg = Config::from_toml_str(
            r#"
[[analyzers]]
name = "roslyn"
command = ["diffvet-roslyn", "--stdio"]
extensions = ["cs"]

[analyzers.rules]
"roslyn.CS8602" = { severity = "error", ignore = ["src/Legacy/**"] }
"roslyn.CS0168" = "off"

[rules]
"roslyn.CS8602" = { severity = "warn", ignore = ["tests/**"] }
"roslyn.CS8603" = "warn"
"#,
            Path::new("config.toml"),
        )
        .expect("config must parse");

        let effective = cfg.effective_analyzer_rules(&cfg.analyzers[0]);
        assert_eq!(effective.len(), 3);
        assert_eq!(
            effective["roslyn.CS8602"].severity,
            Some(crate::config::RuleSeverity::Error)
        );
        assert_eq!(
            effective["roslyn.CS8602"].ignore,
            vec!["tests/**".to_owned(), "src/Legacy/**".to_owned()]
        );
        assert_eq!(
            effective["roslyn.CS0168"].severity,
            Some(crate::config::RuleSeverity::Off)
        );
        assert_eq!(
            effective["roslyn.CS8603"].severity,
            Some(crate::config::RuleSeverity::Warn)
        );
    }
}
