//! `[mechanical]` configuration for auto-collapsible low-signal churn classifiers.

use diffvet_langs::{DEFAULT_MOVE_MIN_LINES, DEFAULT_MOVE_MIN_TOKENS};
use serde::{Deserialize, Serialize, Serializer};

use super::error::{ConfigError, ConfigSource};
use super::glob::validate_glob_pattern;

/// Default move-similarity threshold in basis points (`7500` = `0.75`).
pub const DEFAULT_MOVE_SIMILARITY_THRESHOLD_BPS: u16 = 7500;
/// Minimum allowed move-similarity threshold in basis points (`5000` = `0.50`).
pub const MIN_MOVE_SIMILARITY_THRESHOLD_BPS: u16 = 5000;
/// Maximum allowed move-similarity threshold in basis points (`10000` = `1.00`).
pub const MAX_MOVE_SIMILARITY_THRESHOLD_BPS: u16 = 10_000;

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
    /// Whether pure unmodified intra-file and cross-file moved code blocks collapse into the
    /// `Mechanical` lane (`MechanicalReason::MovedCode`; default `true`).
    pub collapse_moved_code: bool,
    /// Minimum normalized token similarity in basis points (`5000..=10000`, representing
    /// `0.50..=1.00`; default `7500` = `0.75`) required to detect a modified move/extraction.
    #[serde(
        rename = "move_similarity_threshold",
        serialize_with = "serialize_similarity_bps"
    )]
    pub move_similarity_threshold_bps: u16,
    /// Minimum spanned lines required for an AST block to participate in move detection (default `4`).
    pub move_min_lines: usize,
    /// Minimum normalized non-comment AST leaf tokens required for move detection (default `20`).
    pub move_min_tokens: usize,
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
            collapse_moved_code: true,
            move_similarity_threshold_bps: DEFAULT_MOVE_SIMILARITY_THRESHOLD_BPS,
            move_min_lines: DEFAULT_MOVE_MIN_LINES,
            move_min_tokens: DEFAULT_MOVE_MIN_TOKENS,
        }
    }
}

impl MechanicalConfig {
    /// Returns the configured modified-move similarity threshold as a normalized ratio in `0.50..=1.00`.
    #[must_use]
    pub fn move_similarity_threshold(&self) -> f64 {
        f64::from(self.move_similarity_threshold_bps) / 10_000.0
    }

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
        if let Some(collapse_moved) = raw.collapse_moved_code {
            self.collapse_moved_code = collapse_moved;
        }
        if let Some(threshold) = raw.move_similarity_threshold {
            self.move_similarity_threshold_bps = parse_similarity_threshold_bps(threshold, source)?;
        }
        if let Some(min_lines) = raw.move_min_lines {
            if min_lines == 0 {
                return Err(ConfigError::InvalidValue {
                    origin: source.clone(),
                    field: "mechanical.move_min_lines".to_owned(),
                    message: "expected a positive integer (>= 1)".to_owned(),
                });
            }
            self.move_min_lines = min_lines;
        }
        if let Some(min_tokens) = raw.move_min_tokens {
            if min_tokens == 0 {
                return Err(ConfigError::InvalidValue {
                    origin: source.clone(),
                    field: "mechanical.move_min_tokens".to_owned(),
                    message: "expected a positive integer (>= 1)".to_owned(),
                });
            }
            self.move_min_tokens = min_tokens;
        }
        Ok(())
    }
}

fn parse_similarity_threshold_bps(value: f64, source: &ConfigSource) -> Result<u16, ConfigError> {
    if !value.is_finite() || !(0.5..=1.0).contains(&value) {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: "mechanical.move_similarity_threshold".to_owned(),
            message: format!(
                "expected a finite ratio between 0.5 and 1.0 (e.g., 0.75), got `{value}`"
            ),
        });
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "value is validated finite and within 0.5..=1.0 so (value * 10_000.0).round() is always in 5000..=10000"
    )]
    let bps = (value * 10_000.0).round() as u16;
    Ok(bps.clamp(
        MIN_MOVE_SIMILARITY_THRESHOLD_BPS,
        MAX_MOVE_SIMILARITY_THRESHOLD_BPS,
    ))
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde `serialize_with` requires taking the field by shared reference"
)]
fn serialize_similarity_bps<S>(bps: &u16, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    serializer.serialize_f64(f64::from(*bps) / 10_000.0)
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
    pub(crate) collapse_moved_code: Option<bool>,
    pub(crate) move_similarity_threshold: Option<f64>,
    pub(crate) move_min_lines: Option<usize>,
    pub(crate) move_min_tokens: Option<usize>,
}
