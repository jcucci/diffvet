//! `[output]` configuration for gate prompt delivery targets.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::error::{ConfigError, ConfigSource};

/// Delivery destination for compiled AIDLC review gate prompts.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum OutputTarget {
    /// Copy the compiled prompt to the system clipboard.
    #[default]
    Clipboard,
    /// Emit the compiled prompt to standard output.
    Stdout,
    /// Write the compiled prompt to a file path (`file:<path>`).
    File(PathBuf),
    /// Do not dispatch the prompt anywhere.
    None,
}

impl OutputTarget {
    /// Parses a target string (`clipboard`, `stdout`, `file:<path>`, or `none`), returning a
    /// [`ConfigError::InvalidValue`] annotated with `source` and `field` on failure.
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

impl FromStr for OutputTarget {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        match trimmed {
            "clipboard" => Ok(Self::Clipboard),
            "stdout" => Ok(Self::Stdout),
            "none" => Ok(Self::None),
            _ => {
                if let Some(path) = trimmed.strip_prefix("file:") {
                    let path = path.trim();
                    if path.is_empty() {
                        return Err(
                            "output target `file:` requires a non-empty path (e.g. `file:.diffvet/last-prompt.md`)"
                                .to_owned(),
                        );
                    }
                    return Ok(Self::File(PathBuf::from(path)));
                }
                Err(format!(
                    "invalid output target `{s}`; expected `clipboard`, `stdout`, `file:<path>`, or `none`"
                ))
            }
        }
    }
}

impl fmt::Display for OutputTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Clipboard => f.write_str("clipboard"),
            Self::Stdout => f.write_str("stdout"),
            Self::File(path) => write!(f, "file:{}", path.display()),
            Self::None => f.write_str("none"),
        }
    }
}

impl Serialize for OutputTarget {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

/// Resolved `[output]` configuration section.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct OutputConfig {
    /// Default delivery destination for compiled gate prompts.
    pub default_target: OutputTarget,
}

impl OutputConfig {
    /// Applies a partial `[output]` layer onto this configuration.
    pub(crate) fn merge_raw(
        &mut self,
        raw: RawOutputConfig,
        source: &ConfigSource,
    ) -> Result<(), ConfigError> {
        if let Some(target) = raw.default_target {
            self.default_target =
                OutputTarget::parse_with_context(&target, source, "output.default_target")?;
        }
        Ok(())
    }
}

/// Partial TOML representation of `[output]`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawOutputConfig {
    pub(crate) default_target: Option<String>,
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::OutputTarget;

    #[test]
    fn parses_all_valid_output_targets() {
        assert_eq!(
            "clipboard".parse::<OutputTarget>().unwrap(),
            OutputTarget::Clipboard
        );
        assert_eq!(
            "stdout".parse::<OutputTarget>().unwrap(),
            OutputTarget::Stdout
        );
        assert_eq!("none".parse::<OutputTarget>().unwrap(), OutputTarget::None);
        assert_eq!(
            "file:.diffvet/prompt.md".parse::<OutputTarget>().unwrap(),
            OutputTarget::File(PathBuf::from(".diffvet/prompt.md"))
        );
        assert_eq!(
            OutputTarget::File(PathBuf::from("out.md")).to_string(),
            "file:out.md"
        );
    }

    #[test]
    fn rejects_invalid_output_targets() {
        assert!("file:".parse::<OutputTarget>().is_err());
        assert!("file:   ".parse::<OutputTarget>().is_err());
        assert!("stderr".parse::<OutputTarget>().is_err());
        assert!("".parse::<OutputTarget>().is_err());
    }
}
