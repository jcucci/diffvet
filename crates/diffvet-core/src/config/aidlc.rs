//! `[aidlc]` configuration for compiled review gate prompts and optional command hooks.

use serde::{Deserialize, Serialize};

use super::error::{ConfigError, ConfigSource};

/// Default introductory header for compiled `REQUEST_CHANGES` prompts.
pub const DEFAULT_REQUEST_CHANGES_HEADER: &str =
    "Please address the following code review findings from diffvet:";

/// Default closing instruction for compiled `REQUEST_CHANGES` prompts.
pub const DEFAULT_REQUEST_CHANGES_FOOTER: &str =
    "Fix each item cleanly, ensure builds and tests pass, and leave unrelated files untouched.";

/// Default prompt emitted when the reviewer chooses `APPROVE`.
pub const DEFAULT_APPROVE_PROMPT: &str =
    "Code review approved via diffvet. Proceed with committing these changes and opening a PR.";

/// Resolved `[aidlc]` configuration section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AidlcConfig {
    /// Opening line for compiled `REQUEST_CHANGES` feedback prompts.
    pub request_changes_header: String,
    /// Closing instruction for compiled `REQUEST_CHANGES` feedback prompts.
    pub request_changes_footer: String,
    /// Prompt emitted upon human approval for the next AIDLC stage.
    pub approve_prompt: String,
    /// Optional command (`[program, arg1, ...]`) executed to dispatch compiled prompts.
    pub command_hook: Option<Vec<String>>,
}

impl Default for AidlcConfig {
    fn default() -> Self {
        Self {
            request_changes_header: DEFAULT_REQUEST_CHANGES_HEADER.to_owned(),
            request_changes_footer: DEFAULT_REQUEST_CHANGES_FOOTER.to_owned(),
            approve_prompt: DEFAULT_APPROVE_PROMPT.to_owned(),
            command_hook: None,
        }
    }
}

impl AidlcConfig {
    /// Applies a partial `[aidlc]` layer onto this configuration.
    ///
    /// When `allow_command_hook` is `false` (repository `.diffvet.toml` files), setting
    /// `command_hook` is rejected to prevent untrusted repositories from executing arbitrary
    /// commands.
    pub(crate) fn merge_raw(
        &mut self,
        raw: RawAidlcConfig,
        source: &ConfigSource,
        allow_command_hook: bool,
    ) -> Result<(), ConfigError> {
        if let Some(header) = raw.request_changes_header {
            self.request_changes_header = header;
        }
        if let Some(footer) = raw.request_changes_footer {
            self.request_changes_footer = footer;
        }
        if let Some(approve_prompt) = raw.approve_prompt {
            if approve_prompt.trim().is_empty() {
                return Err(ConfigError::InvalidValue {
                    origin: source.clone(),
                    field: "aidlc.approve_prompt".to_owned(),
                    message: "approve_prompt cannot be empty".to_owned(),
                });
            }
            self.approve_prompt = approve_prompt;
        }
        if let Some(hook) = raw.command_hook {
            if !allow_command_hook {
                return Err(ConfigError::InvalidValue {
                    origin: source.clone(),
                    field: "aidlc.command_hook".to_owned(),
                    message: "command_hook is only permitted in user config (`~/.config/diffvet/config.toml`), not in repository `.diffvet.toml` files"
                        .to_owned(),
                });
            }
            validate_command_hook(&hook, source)?;
            self.command_hook = Some(hook);
        }
        Ok(())
    }
}

fn validate_command_hook(hook: &[String], source: &ConfigSource) -> Result<(), ConfigError> {
    let Some(program) = hook.first() else {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: "aidlc.command_hook".to_owned(),
            message: "command_hook must specify at least a program name (e.g. `[\"my-hook\"]`)"
                .to_owned(),
        });
    };

    if program.trim().is_empty() {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: "aidlc.command_hook[0]".to_owned(),
            message: "command_hook program name cannot be empty".to_owned(),
        });
    }

    Ok(())
}

/// Partial TOML representation of `[aidlc]`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawAidlcConfig {
    pub(crate) request_changes_header: Option<String>,
    pub(crate) request_changes_footer: Option<String>,
    pub(crate) approve_prompt: Option<String>,
    pub(crate) command_hook: Option<Vec<String>>,
}
