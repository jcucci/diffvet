//! `[diff]` configuration for git diff ingestion algorithm selection and structural tree-diff limits.

use std::fmt;
use std::str::FromStr;

use diffvet_langs::{
    DEFAULT_STRUCTURAL_GRAPH_LIMIT as LANG_DEFAULT_STRUCTURAL_GRAPH_LIMIT,
    DEFAULT_STRUCTURAL_MAX_FILE_BYTES as LANG_DEFAULT_STRUCTURAL_MAX_FILE_BYTES,
    DEFAULT_STRUCTURAL_PARSE_ERROR_LIMIT as LANG_DEFAULT_STRUCTURAL_PARSE_ERROR_LIMIT,
    StructuralDiffOptions,
};
use serde::{Deserialize, Serialize};

use super::error::{ConfigError, ConfigSource};

/// Default maximum settled graph vertices for opt-in structural tree-diff mode.
pub const DEFAULT_STRUCTURAL_GRAPH_LIMIT: usize = LANG_DEFAULT_STRUCTURAL_GRAPH_LIMIT;

/// Default maximum Tree-sitter parse errors per file side for opt-in structural tree-diff mode.
pub const DEFAULT_STRUCTURAL_PARSE_ERROR_LIMIT: usize = LANG_DEFAULT_STRUCTURAL_PARSE_ERROR_LIMIT;

/// Default maximum file size in bytes (1 MiB) for opt-in structural tree-diff mode.
pub const DEFAULT_STRUCTURAL_MAX_FILE_BYTES: usize = LANG_DEFAULT_STRUCTURAL_MAX_FILE_BYTES;

/// Git diff algorithm passed to `git diff --diff-algorithm=<algorithm>`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DiffAlgorithm {
    /// Histogram algorithm (`--diff-algorithm=histogram`): extends patience diff to handle
    /// low-occurrence common lines and aligns block edits and closing braces cleanly.
    #[default]
    Histogram,
    /// Patience algorithm (`--diff-algorithm=patience`): anchors matches on unique lines.
    Patience,
    /// Classic Myers algorithm (`--diff-algorithm=myers`): git's traditional default.
    Myers,
}

impl DiffAlgorithm {
    /// Returns the canonical lowercase algorithm name used in configuration files.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Histogram => "histogram",
            Self::Patience => "patience",
            Self::Myers => "myers",
        }
    }

    /// Returns the `git diff` CLI flag for this algorithm.
    #[must_use]
    pub const fn as_git_flag(self) -> &'static str {
        match self {
            Self::Histogram => "--diff-algorithm=histogram",
            Self::Patience => "--diff-algorithm=patience",
            Self::Myers => "--diff-algorithm=myers",
        }
    }

    /// Parses a diff algorithm string with structured config error context.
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

impl FromStr for DiffAlgorithm {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "histogram" => Ok(Self::Histogram),
            "patience" => Ok(Self::Patience),
            "myers" => Ok(Self::Myers),
            _ => Err(format!(
                "invalid diff algorithm `{s}`; expected `histogram`, `patience`, or `myers`"
            )),
        }
    }
}

impl fmt::Display for DiffAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Resolved `[diff]` configuration section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffConfig {
    /// Git diff algorithm used by all git-backed diff sources.
    pub algorithm: DiffAlgorithm,
    /// Maximum settled graph vertices permitted during opt-in structural tree-diff search.
    pub structural_graph_limit: usize,
    /// Maximum Tree-sitter `ERROR` / `MISSING` nodes permitted per side in structural tree-diff mode.
    pub structural_parse_error_limit: usize,
    /// Maximum source byte size eligible for opt-in structural tree-diff mode.
    pub structural_max_file_bytes: usize,
}

impl Default for DiffConfig {
    fn default() -> Self {
        Self {
            algorithm: DiffAlgorithm::default(),
            structural_graph_limit: DEFAULT_STRUCTURAL_GRAPH_LIMIT,
            structural_parse_error_limit: DEFAULT_STRUCTURAL_PARSE_ERROR_LIMIT,
            structural_max_file_bytes: DEFAULT_STRUCTURAL_MAX_FILE_BYTES,
        }
    }
}

impl DiffConfig {
    /// Converts the configured structural safety limits into [`StructuralDiffOptions`].
    #[must_use]
    pub const fn structural_options(&self) -> StructuralDiffOptions {
        StructuralDiffOptions {
            graph_limit: self.structural_graph_limit,
            parse_error_limit: self.structural_parse_error_limit,
            max_file_bytes: self.structural_max_file_bytes,
        }
    }

    /// Applies a partial `[diff]` layer onto this configuration.
    pub(crate) fn merge_raw(
        &mut self,
        raw: RawDiffConfig,
        source: &ConfigSource,
    ) -> Result<(), ConfigError> {
        if let Some(algorithm) = raw.algorithm {
            self.algorithm =
                DiffAlgorithm::parse_with_context(&algorithm, source, "diff.algorithm")?;
        }
        if let Some(limit) = raw.structural_graph_limit {
            if limit == 0 {
                return Err(ConfigError::InvalidValue {
                    origin: source.clone(),
                    field: "diff.structural_graph_limit".to_owned(),
                    message: "must be >= 1".to_owned(),
                });
            }
            self.structural_graph_limit = limit;
        }
        if let Some(limit) = raw.structural_parse_error_limit {
            self.structural_parse_error_limit = limit;
        }
        if let Some(limit) = raw.structural_max_file_bytes {
            if limit == 0 {
                return Err(ConfigError::InvalidValue {
                    origin: source.clone(),
                    field: "diff.structural_max_file_bytes".to_owned(),
                    message: "must be >= 1".to_owned(),
                });
            }
            self.structural_max_file_bytes = limit;
        }
        Ok(())
    }
}

/// Partial TOML representation of `[diff]`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawDiffConfig {
    pub(crate) algorithm: Option<String>,
    pub(crate) structural_graph_limit: Option<usize>,
    pub(crate) structural_parse_error_limit: Option<usize>,
    pub(crate) structural_max_file_bytes: Option<usize>,
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{DiffAlgorithm, DiffConfig, RawDiffConfig};
    use crate::config::error::{ConfigError, ConfigSource};

    #[test]
    fn default_algorithm_is_histogram() {
        assert_eq!(DiffAlgorithm::default(), DiffAlgorithm::Histogram);
        assert_eq!(DiffConfig::default().algorithm, DiffAlgorithm::Histogram);
    }

    #[test]
    fn parses_all_valid_diff_algorithms() {
        assert_eq!(
            "histogram".parse::<DiffAlgorithm>().unwrap(),
            DiffAlgorithm::Histogram
        );
        assert_eq!(
            "patience".parse::<DiffAlgorithm>().unwrap(),
            DiffAlgorithm::Patience
        );
        assert_eq!(
            "myers".parse::<DiffAlgorithm>().unwrap(),
            DiffAlgorithm::Myers
        );
        assert_eq!(
            "  patience  ".parse::<DiffAlgorithm>().unwrap(),
            DiffAlgorithm::Patience
        );
    }

    #[test]
    fn maps_algorithms_to_display_strings_and_git_flags() {
        assert_eq!(DiffAlgorithm::Histogram.as_str(), "histogram");
        assert_eq!(DiffAlgorithm::Histogram.to_string(), "histogram");
        assert_eq!(
            DiffAlgorithm::Histogram.as_git_flag(),
            "--diff-algorithm=histogram"
        );

        assert_eq!(DiffAlgorithm::Patience.as_str(), "patience");
        assert_eq!(DiffAlgorithm::Patience.to_string(), "patience");
        assert_eq!(
            DiffAlgorithm::Patience.as_git_flag(),
            "--diff-algorithm=patience"
        );

        assert_eq!(DiffAlgorithm::Myers.as_str(), "myers");
        assert_eq!(DiffAlgorithm::Myers.to_string(), "myers");
        assert_eq!(DiffAlgorithm::Myers.as_git_flag(), "--diff-algorithm=myers");
    }

    #[test]
    fn rejects_invalid_diff_algorithms() {
        for bad in ["", "   ", "minimal", "default", "HISTOGRAM", "myers-fast"] {
            let err = bad.parse::<DiffAlgorithm>().unwrap_err();
            assert!(
                err.contains("expected `histogram`, `patience`, or `myers`"),
                "unexpected error for `{bad}`: {err}"
            );
        }
    }

    #[test]
    fn merge_raw_preserves_existing_value_and_reports_invalid_field() {
        let mut config = DiffConfig {
            algorithm: DiffAlgorithm::Patience,
            ..DiffConfig::default()
        };
        let source = ConfigSource::File(PathBuf::from(".diffvet.toml"));

        config.merge_raw(RawDiffConfig::default(), &source).unwrap();
        assert_eq!(config.algorithm, DiffAlgorithm::Patience);
        assert_eq!(
            config.structural_graph_limit,
            super::DEFAULT_STRUCTURAL_GRAPH_LIMIT
        );
        assert_eq!(
            config.structural_parse_error_limit,
            super::DEFAULT_STRUCTURAL_PARSE_ERROR_LIMIT
        );
        assert_eq!(
            config.structural_max_file_bytes,
            super::DEFAULT_STRUCTURAL_MAX_FILE_BYTES
        );

        config
            .merge_raw(
                RawDiffConfig {
                    algorithm: Some("myers".to_owned()),
                    structural_graph_limit: Some(100_000),
                    structural_parse_error_limit: Some(0),
                    structural_max_file_bytes: Some(262_144),
                },
                &source,
            )
            .unwrap();
        assert_eq!(config.algorithm, DiffAlgorithm::Myers);
        assert_eq!(config.structural_graph_limit, 100_000);
        assert_eq!(config.structural_parse_error_limit, 0);
        assert_eq!(config.structural_max_file_bytes, 262_144);

        let err = config
            .merge_raw(
                RawDiffConfig {
                    algorithm: Some("minimal".to_owned()),
                    ..RawDiffConfig::default()
                },
                &source,
            )
            .unwrap_err();
        assert!(matches!(
            err,
            ConfigError::InvalidValue {
                ref origin,
                ref field,
                ..
            } if origin == &source && field == "diff.algorithm"
        ));

        let bad_graph = config
            .merge_raw(
                RawDiffConfig {
                    structural_graph_limit: Some(0),
                    ..RawDiffConfig::default()
                },
                &source,
            )
            .unwrap_err();
        assert!(matches!(
            bad_graph,
            ConfigError::InvalidValue { ref field, .. } if field == "diff.structural_graph_limit"
        ));

        let bad_bytes = config
            .merge_raw(
                RawDiffConfig {
                    structural_max_file_bytes: Some(0),
                    ..RawDiffConfig::default()
                },
                &source,
            )
            .unwrap_err();
        assert!(matches!(
            bad_bytes,
            ConfigError::InvalidValue { ref field, .. } if field == "diff.structural_max_file_bytes"
        ));
    }
}
