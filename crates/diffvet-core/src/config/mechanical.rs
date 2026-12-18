//! `[mechanical]` configuration for auto-collapsible low-signal churn classifiers.

use serde::{Deserialize, Serialize};

use super::error::{ConfigError, ConfigSource};
use super::glob::validate_glob_pattern;

/// Default manifest file patterns eligible for version-bump sweep classification.
pub const DEFAULT_VERSION_BUMP_FILES: &[&str] = &[
    "*.csproj",
    "Directory.Build.props",
    "package.json",
    "Cargo.toml",
    "pyproject.toml",
];

/// Default generated and snapshot file glob patterns classified as mechanical churn.
pub const DEFAULT_GENERATED_GLOBS: &[&str] = &[
    "**/*.g.cs",
    "**/*.Designer.cs",
    "**/*.generated.*",
    "**/dist/**",
];

/// Resolved `[mechanical]` configuration section.
#[expect(
    clippy::struct_excessive_bools,
    reason = "Flat `[mechanical]` TOML config exposes independent boolean classifier toggles"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MechanicalConfig {
    /// File name / glob patterns treated as manifests for version-bump sweeps.
    pub version_bump_files: Vec<String>,
    /// Glob patterns for generated or snapshot files auto-classified as mechanical.
    pub generated_globs: Vec<String>,
    /// Whether lockfile diffs paired with a matching manifest edit collapse into the mechanical lane.
    pub collapse_paired_lockfiles: bool,
    /// Whether AST-detected orphan-delimiter hunks (`}`, `)`, `]`, `end`) group with their enclosing parent hunk.
    pub group_delimiter_hunks: bool,
    /// Whether semantically unchanged re-indented interior lines inside wrapped blocks collapse in review views.
    pub collapse_reindented_lines: bool,
    /// Whether AST-detected comment-only hunks collapse into the mechanical lane (opt-in; default `false`
    /// so documentation and comment reviews remain visible unless requested via config or `--ignore-comments`).
    pub collapse_comment_only: bool,
    /// Whether key reordering in structured-data objects/mappings/tables (JSON, YAML, TOML) is treated
    /// as formatting-only mechanical churn (opt-in; default `false`). Arrays and sequences remain order-sensitive.
    pub ignore_structured_data_key_order: bool,
}

impl Default for MechanicalConfig {
    fn default() -> Self {
        Self {
            version_bump_files: DEFAULT_VERSION_BUMP_FILES
                .iter()
                .map(|&s| s.to_owned())
                .collect(),
            generated_globs: DEFAULT_GENERATED_GLOBS
                .iter()
                .map(|&s| s.to_owned())
                .collect(),
            collapse_paired_lockfiles: true,
            group_delimiter_hunks: true,
            collapse_reindented_lines: true,
            collapse_comment_only: false,
            ignore_structured_data_key_order: false,
        }
    }
}

impl MechanicalConfig {
    /// Applies a partial `[mechanical]` layer onto this configuration.
    pub(crate) fn merge_raw(
        &mut self,
        raw: RawMechanicalConfig,
        source: &ConfigSource,
    ) -> Result<(), ConfigError> {
        if let Some(files) = raw.version_bump_files {
            for (idx, pattern) in files.iter().enumerate() {
                validate_glob_pattern(
                    pattern,
                    source,
                    &format!("mechanical.version_bump_files[{idx}]"),
                )?;
            }
            self.version_bump_files = files;
        }
        if let Some(globs) = raw.generated_globs {
            for (idx, pattern) in globs.iter().enumerate() {
                validate_glob_pattern(
                    pattern,
                    source,
                    &format!("mechanical.generated_globs[{idx}]"),
                )?;
            }
            self.generated_globs = globs;
        }
        if let Some(collapse) = raw.collapse_paired_lockfiles {
            self.collapse_paired_lockfiles = collapse;
        }
        if let Some(group_delims) = raw.group_delimiter_hunks {
            self.group_delimiter_hunks = group_delims;
        }
        if let Some(collapse_reindent) = raw.collapse_reindented_lines {
            self.collapse_reindented_lines = collapse_reindent;
        }
        if let Some(collapse_comments) = raw.collapse_comment_only {
            self.collapse_comment_only = collapse_comments;
        }
        if let Some(ignore_key_order) = raw.ignore_structured_data_key_order {
            self.ignore_structured_data_key_order = ignore_key_order;
        }
        Ok(())
    }
}

/// Partial TOML representation of `[mechanical]`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawMechanicalConfig {
    pub(crate) version_bump_files: Option<Vec<String>>,
    pub(crate) generated_globs: Option<Vec<String>>,
    pub(crate) collapse_paired_lockfiles: Option<bool>,
    pub(crate) group_delimiter_hunks: Option<bool>,
    pub(crate) collapse_reindented_lines: Option<bool>,
    pub(crate) collapse_comment_only: Option<bool>,
    pub(crate) ignore_structured_data_key_order: Option<bool>,
}
