//! Structured configuration errors with file-path and field diagnostics.

use std::fmt;
use std::path::PathBuf;

use super::keybindings::KeyAction;

/// Origin of a configuration layer for actionable diagnostic messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigSource {
    /// Built-in default values.
    Defaults,
    /// A TOML configuration file on disk.
    File(PathBuf),
    /// Command-line flag overrides.
    Cli,
}

impl fmt::Display for ConfigSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Defaults => f.write_str("built-in defaults"),
            Self::File(path) => write!(f, "`{}`", path.display()),
            Self::Cli => f.write_str("CLI arguments"),
        }
    }
}

/// Nature of a conflict between two keybindings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyConflictKind {
    /// Both actions are bound to the exact same key chord.
    Duplicate,
    /// This action's chord is a strict prefix of another action's chord.
    PrefixOfOther,
    /// Another action's chord is a strict prefix of this action's chord.
    PrefixedByOther,
}

/// Errors produced when discovering, parsing, validating, or scaffolding configuration.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// Failed to read a configuration file from disk.
    #[error("failed to read config file `{}`: {source}", path.display())]
    ReadFile {
        /// Path of the config file that could not be read.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },

    /// Failed to write a configuration file to disk.
    #[error("failed to write config file `{}`: {source}", path.display())]
    WriteFile {
        /// Path of the config file that could not be written.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },

    /// Refused to overwrite an existing `.diffvet.toml` without `--force`.
    #[error(
        "config file `{}` already exists (pass `--force` to overwrite)",
        path.display()
    )]
    AlreadyExists {
        /// Path to the existing configuration file.
        path: PathBuf,
    },

    /// TOML syntax or schema deserialization failure.
    #[error("invalid TOML in `{}`: {message}", path.display())]
    ParseToml {
        /// Path of the malformed TOML file.
        path: PathBuf,
        /// Detailed TOML parse error including line/column context.
        message: String,
    },

    /// A configuration field contained a syntactically valid TOML value that failed validation.
    #[error("invalid config value in {origin} at `{field}`: {message}")]
    InvalidValue {
        /// Layer or file where the invalid value appeared.
        origin: ConfigSource,
        /// Dotted configuration field path (e.g. `theme.smell_error`).
        field: String,
        /// Explanation of why the value is invalid and what is expected.
        message: String,
    },

    /// An unrecognized smell rule ID was configured under `[rules]`.
    #[error("{}", format_unknown_rule(origin, rule_id, suggestion.as_deref()))]
    UnknownRule {
        /// Layer or file containing the unknown rule ID.
        origin: ConfigSource,
        /// Unrecognized rule identifier.
        rule_id: String,
        /// Optional closest valid rule identifier.
        suggestion: Option<String>,
    },

    /// An unrecognized language pack ID was configured under `[languages.overrides]`.
    #[error("{}", format_unknown_language(origin, glob, language_id, suggestion.as_deref()))]
    UnknownLanguage {
        /// Layer or file containing the unknown language ID.
        origin: ConfigSource,
        /// Glob pattern key mapped to the unrecognized language ID.
        glob: String,
        /// Unrecognized language pack identifier.
        language_id: String,
        /// Optional closest valid language pack identifier.
        suggestion: Option<String>,
    },

    /// An unrecognized color token key was configured under `[theme]`.
    #[error(
        "unknown theme token `{token}` in {origin} at `theme.{token}` (expected a valid theme color token such as `diff_add_fg`, `diff_del_fg`, `smell_error`, `smell_warn`, or `accent`)"
    )]
    UnknownThemeToken {
        /// Layer or file containing the unknown token name.
        origin: ConfigSource,
        /// Unrecognized theme token key.
        token: String,
    },

    /// An unrecognized TUI action was configured under `[keybindings]`.
    #[error(
        "unknown keybinding action `{action}` in {origin} at `keybindings.{action}` (expected a known action such as `next_hunk`, `approve_hunk`, `comment`, or `gate_verdict`)"
    )]
    UnknownKeyAction {
        /// Layer or file containing the unknown action name.
        origin: ConfigSource,
        /// Unrecognized action key.
        action: String,
    },

    /// Two keybindings collide either identically or as ambiguous chord prefixes.
    #[error("{}", format_keybinding_conflict(origin, *action, binding, *conflicts_with, other_binding, *kind))]
    KeybindingConflict {
        /// Layer or file that introduced the conflicting binding.
        origin: ConfigSource,
        /// Action whose binding triggered the conflict.
        action: KeyAction,
        /// Canonical key chord string for `action`.
        binding: String,
        /// Existing action that collides with `action`.
        conflicts_with: KeyAction,
        /// Canonical key chord string for `conflicts_with`.
        other_binding: String,
        /// Whether this is an identical binding or prefix collision.
        kind: KeyConflictKind,
    },
}

fn format_unknown_rule(source: &ConfigSource, rule_id: &str, suggestion: Option<&str>) -> String {
    match suggestion {
        Some(hint) => format!(
            "unknown rule `{rule_id}` in {source} at `rules.{rule_id}`; did you mean `{hint}`?"
        ),
        None => format!(
            "unknown rule `{rule_id}` in {source} at `rules.{rule_id}`; run `diffvet init` to see all supported v0.1 rule IDs"
        ),
    }
}

fn format_unknown_language(
    source: &ConfigSource,
    glob: &str,
    language_id: &str,
    suggestion: Option<&str>,
) -> String {
    match suggestion {
        Some(hint) => format!(
            "unknown language `{language_id}` in {source} at `languages.overrides.\"{glob}\"`; did you mean `{hint}`? (run `diffvet languages` to see all available language packs)"
        ),
        None => format!(
            "unknown language `{language_id}` in {source} at `languages.overrides.\"{glob}\"`; run `diffvet languages` to see all available language packs"
        ),
    }
}

fn format_keybinding_conflict(
    source: &ConfigSource,
    action: KeyAction,
    binding: &str,
    conflicts_with: KeyAction,
    other_binding: &str,
    kind: KeyConflictKind,
) -> String {
    match kind {
        KeyConflictKind::Duplicate => format!(
            "conflicting keybinding in {source} at `keybindings.{action}`: `{binding}` is already bound to `{conflicts_with}`"
        ),
        KeyConflictKind::PrefixOfOther => format!(
            "conflicting keybinding in {source} at `keybindings.{action}`: `{binding}` is a prefix of `{conflicts_with}` (`{other_binding}`)"
        ),
        KeyConflictKind::PrefixedByOther => format!(
            "conflicting keybinding in {source} at `keybindings.{action}`: `{binding}` is shadowed by prefix binding `{conflicts_with}` (`{other_binding}`)"
        ),
    }
}
