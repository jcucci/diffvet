//! `[diff]` configuration for git diff ingestion algorithm selection.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::error::{ConfigError, ConfigSource};

/// Git diff algorithm passed to `git diff --diff-algorithm=<algorithm>`.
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
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct DiffConfig {
    /// Git diff algorithm used by all git-backed diff sources.
    pub algorithm: DiffAlgorithm,
}

impl DiffConfig {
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
        Ok(())
    }
}

/// Partial TOML representation of `[diff]`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawDiffConfig {
    pub(crate) algorithm: Option<String>,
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
        };
        let source = ConfigSource::File(PathBuf::from(".diffvet.toml"));

        config
            .merge_raw(RawDiffConfig { algorithm: None }, &source)
            .unwrap();
        assert_eq!(config.algorithm, DiffAlgorithm::Patience);

        config
            .merge_raw(
                RawDiffConfig {
                    algorithm: Some("myers".to_owned()),
                },
                &source,
            )
            .unwrap();
        assert_eq!(config.algorithm, DiffAlgorithm::Myers);

        let err = config
            .merge_raw(
                RawDiffConfig {
                    algorithm: Some("minimal".to_owned()),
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
    }
}
