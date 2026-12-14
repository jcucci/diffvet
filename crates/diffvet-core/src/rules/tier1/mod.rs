//! Built-in Tier 1 diff and repository heuristic smell rules.

mod code_stub_or_sleep;
mod deps_unexpected_lockfile;
mod lint_suppression_added;
mod log_removed_logging;
mod log_verbose_debug;
mod sec_env_or_secret;
mod test_skipped_or_disabled;

pub use code_stub_or_sleep::CodeStubOrSleepRule;
pub use deps_unexpected_lockfile::DepsUnexpectedLockfileRule;
pub use lint_suppression_added::LintSuppressionAddedRule;
pub use log_removed_logging::LogRemovedLoggingRule;
pub use log_verbose_debug::LogVerboseDebugRule;
pub use sec_env_or_secret::SecEnvOrSecretRule;
pub(crate) use sec_env_or_secret::is_sensitive_env_file;
pub use test_skipped_or_disabled::TestSkippedOrDisabledRule;

use super::Rule;

/// Returns all seven built-in Tier 1 diff & repository smell rules.
#[must_use]
pub fn tier1_rules() -> Vec<Box<dyn Rule>> {
    vec![
        Box::new(SecEnvOrSecretRule),
        Box::new(DepsUnexpectedLockfileRule),
        Box::new(LogRemovedLoggingRule),
        Box::new(LogVerboseDebugRule),
        Box::new(LintSuppressionAddedRule),
        Box::new(CodeStubOrSleepRule),
        Box::new(TestSkippedOrDisabledRule),
    ]
}
