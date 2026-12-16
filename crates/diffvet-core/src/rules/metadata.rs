//! Authoritative descriptive metadata for all built-in agent-smell rules.
//!
//! Centralizes rule names, categories, default severities, descriptions, remediation
//! guidance, and SARIF/CI classification tags so formatters (such as SARIF 2.1.0) and
//! documentation remain consistent with the rule engine.

use crate::config::{RuleId, RuleSeverity};
use crate::rules::RuleCategory;

/// Base documentation URL for the built-in rule catalog.
pub const RULE_CATALOG_HELP_URI: &str = "https://github.com/jcucci/diffvet/blob/main/PRD.md#43-agent-smell-engine--mechanical-classifiers";

/// Static descriptive metadata for a built-in [`RuleId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuleMetadata {
    /// Canonical rule identifier (e.g. `sec.env-or-secret`).
    pub id: RuleId,
    /// Stable `PascalCase` rule identifier suitable for SARIF `reportingDescriptor.name`.
    pub name: &'static str,
    /// High-level category per `PRD.md` section 4.3.
    pub category: RuleCategory,
    /// Built-in default severity when not overridden in configuration.
    pub default_severity: RuleSeverity,
    /// Concise single-sentence summary of what the rule detects.
    pub short_description: &'static str,
    /// Detailed explanation of the agent failure mode targeted by this rule.
    pub full_description: &'static str,
    /// Actionable default remediation instruction.
    pub default_remediation_hint: &'static str,
    /// Classification tags for SARIF and CI code-scanning consumers.
    pub tags: &'static [&'static str],
    /// Detection precision rating for GitHub Code Scanning (`very-high`, `high`, `medium`, `low`).
    pub precision: &'static str,
    /// Optional CVSS-like `security-severity` score (`"0.0"`–`"10.0"`) for security rules.
    pub security_severity: Option<&'static str>,
}

const SEC_ENV_OR_SECRET: RuleMetadata = RuleMetadata {
    id: RuleId::SecEnvOrSecret,
    name: "SecEnvOrSecret",
    category: RuleCategory::Security,
    default_severity: RuleId::SecEnvOrSecret.default_severity(),
    short_description: "Edits to sensitive .env files or added secret/credential patterns",
    full_description: "Detects edits to sensitive .env* files and newly added lines matching common secret, API token, private-key, connection-string, or hardcoded credential patterns.",
    default_remediation_hint: "Remove sensitive values and environment files from the diff, load secrets from environment variables or a secret manager, and rotate any exposed credentials.",
    tags: &["diffvet", "agent-smell", "security"],
    precision: "high",
    security_severity: Some("8.0"),
};

const DEPS_UNEXPECTED_LOCKFILE: RuleMetadata = RuleMetadata {
    id: RuleId::DepsUnexpectedLockfile,
    name: "DepsUnexpectedLockfile",
    category: RuleCategory::Scope,
    default_severity: RuleId::DepsUnexpectedLockfile.default_severity(),
    short_description: "Lockfile modified without a corresponding dependency manifest edit",
    full_description: "Detects edits to dependency lockfiles (such as Cargo.lock, package-lock.json, pnpm-lock.yaml, packages.lock.json, poetry.lock, or go.sum) when no corresponding dependency manifest was modified in the same diff.",
    default_remediation_hint: "Revert unintended lockfile changes or include the corresponding dependency manifest update if the dependency change is intentional.",
    tags: &["diffvet", "agent-smell", "scope", "dependencies"],
    precision: "high",
    security_severity: None,
};

const LOG_REMOVED_LOGGING: RuleMetadata = RuleMetadata {
    id: RuleId::LogRemovedLogging,
    name: "LogRemovedLogging",
    category: RuleCategory::Observability,
    default_severity: RuleId::LogRemovedLogging.default_severity(),
    short_description: "Structured or production logging calls removed without replacement",
    full_description: "Detects existing structured or production logger calls deleted in modified production hunks without a replacement logger call in the same hunk.",
    default_remediation_hint: "Restore the removed production logging or replace it with equivalent structured observability so failures remain diagnosable.",
    tags: &["diffvet", "agent-smell", "observability"],
    precision: "medium",
    security_severity: None,
};

const LOG_VERBOSE_DEBUG: RuleMetadata = RuleMetadata {
    id: RuleId::LogVerboseDebug,
    name: "LogVerboseDebug",
    category: RuleCategory::Noise,
    default_severity: RuleId::LogVerboseDebug.default_severity(),
    short_description: "Burst of newly added debug or console logging in production code",
    full_description: "Detects bursts of newly added debug or console logging statements (such as console.log, Debug.WriteLine, dbg!, println!, or print) left in production code.",
    default_remediation_hint: "Remove temporary debug print statements or replace essential diagnostics with structured, level-appropriate logging.",
    tags: &["diffvet", "agent-smell", "noise", "logging"],
    precision: "medium",
    security_severity: None,
};

const LINT_SUPPRESSION_ADDED: RuleMetadata = RuleMetadata {
    id: RuleId::LintSuppressionAdded,
    name: "LintSuppressionAdded",
    category: RuleCategory::EscapeHatch,
    default_severity: RuleId::LintSuppressionAdded.default_severity(),
    short_description: "New compiler, type-checker, or linter suppression directive added",
    full_description: "Detects newly added compiler, type-checker, or linter suppression directives (such as C# warning-disable pragmas, SuppressMessage attributes, TypeScript ts-ignore/ts-expect-error comments, eslint-disable comments, Rust allow attributes, Python noqa comments, or Go nolint directives).",
    default_remediation_hint: "Fix the underlying compiler or linter warning instead of suppressing it, or document a narrow justification if the override is genuinely required.",
    tags: &["diffvet", "agent-smell", "escape-hatch", "lint"],
    precision: "high",
    security_severity: None,
};

const CODE_STUB_OR_SLEEP: RuleMetadata = RuleMetadata {
    id: RuleId::CodeStubOrSleep,
    name: "CodeStubOrSleep",
    category: RuleCategory::Shortcut,
    default_severity: RuleId::CodeStubOrSleep.default_severity(),
    short_description: "Newly added TODO/stub placeholder or hardcoded sleep/delay call",
    full_description: "Detects newly added TODO/FIXME/unimplemented stubs or hardcoded sleep/delay workarounds (such as Task.Delay, Thread.Sleep, time.sleep, or setTimeout) introduced in the diff.",
    default_remediation_hint: "Complete stubbed implementations and replace hardcoded sleeps or delays with deterministic synchronization.",
    tags: &["diffvet", "agent-smell", "shortcut", "maintainability"],
    precision: "high",
    security_severity: None,
};

const TEST_SKIPPED_OR_DISABLED: RuleMetadata = RuleMetadata {
    id: RuleId::TestSkippedOrDisabled,
    name: "TestSkippedOrDisabled",
    category: RuleCategory::Tests,
    default_severity: RuleId::TestSkippedOrDisabled.default_severity(),
    short_description: "Newly added test skip or ignore marker disabling test coverage",
    full_description: "Detects newly added test skip or ignore markers (such as xUnit Skip properties, NUnit/MSTest Ignore attributes, Jest/Vitest skip calls, Rust ignore attributes, pytest skip markers, or Go t.Skip calls) that disable automated test coverage.",
    default_remediation_hint: "Re-enable the skipped or ignored test and fix the underlying failure instead of disabling test coverage.",
    tags: &["diffvet", "agent-smell", "tests", "reliability"],
    precision: "high",
    security_severity: None,
};

const TEST_ASSERTION_DROP: RuleMetadata = RuleMetadata {
    id: RuleId::TestAssertionDrop,
    name: "TestAssertionDrop",
    category: RuleCategory::Tests,
    default_severity: RuleId::TestAssertionDrop.default_severity(),
    short_description: "Modified test function has fewer assertions than before",
    full_description: "Compares before and after Tree-sitter ASTs to detect modified test functions whose total assertion call count decreased.",
    default_remediation_hint: "Restore the removed assertions or explain why the behavioral invariant is verified elsewhere.",
    tags: &["diffvet", "agent-smell", "tests", "reliability"],
    precision: "high",
    security_severity: None,
};

const ERR_SWALLOWED_CATCH: RuleMetadata = RuleMetadata {
    id: RuleId::ErrSwallowedCatch,
    name: "ErrSwallowedCatch",
    category: RuleCategory::Reliability,
    default_severity: RuleId::ErrSwallowedCatch.default_severity(),
    short_description: "Newly introduced empty or silent-default error handler block",
    full_description: "Uses before and after Tree-sitter AST comparison to detect newly introduced empty catch/except blocks or broad error handlers returning a silent default without logging or rethrowing.",
    default_remediation_hint: "Log the error with context, handle a specific expected failure case, or rethrow/propagate the error instead of swallowing it silently.",
    tags: &["diffvet", "agent-smell", "reliability", "error-handling"],
    precision: "high",
    security_severity: None,
};

const API_VISIBILITY_WIDENED: RuleMetadata = RuleMetadata {
    id: RuleId::ApiVisibilityWidened,
    name: "ApiVisibilityWidened",
    category: RuleCategory::Contract,
    default_severity: RuleId::ApiVisibilityWidened.default_severity(),
    short_description: "Production symbol visibility widened to public alongside test edits",
    full_description: "Detects production symbols whose visibility widened (e.g., private/internal to public/pub/export) in a diff that also modifies tests.",
    default_remediation_hint: "Keep internal helpers non-public and test behavior through the public API (or use crate/assembly-internal visibility) unless this symbol is intentionally part of the public contract.",
    tags: &["diffvet", "agent-smell", "contract", "api"],
    precision: "medium",
    security_severity: None,
};

const CODE_COMPLEXITY_SPIKE: RuleMetadata = RuleMetadata {
    id: RuleId::CodeComplexitySpike,
    name: "CodeComplexitySpike",
    category: RuleCategory::Maintainability,
    default_severity: RuleId::CodeComplexitySpike.default_severity(),
    short_description: "Newly added function exceeds size, nesting, or complexity thresholds",
    full_description: "Detects newly added functions whose line count, block nesting depth, or cyclomatic complexity exceeds configured thresholds.",
    default_remediation_hint: "Decompose this newly added function into smaller, focused helper functions and use early returns to reduce nesting.",
    tags: &["diffvet", "agent-smell", "maintainability", "complexity"],
    precision: "medium",
    security_severity: None,
};

const CODE_DUPLICATE_BLOCK: RuleMetadata = RuleMetadata {
    id: RuleId::CodeDuplicateBlock,
    name: "CodeDuplicateBlock",
    category: RuleCategory::Duplication,
    default_severity: RuleId::CodeDuplicateBlock.default_severity(),
    short_description: "Newly added function or block duplicates an existing code block",
    full_description: "Detects newly added functions or compound code blocks whose normalized AST/token fingerprint matches an existing block in the diff or modified files.",
    default_remediation_hint: "Extract the duplicated logic into a shared helper function to avoid diverging copies.",
    tags: &["diffvet", "agent-smell", "duplication", "maintainability"],
    precision: "medium",
    security_severity: None,
};

/// Returns the authoritative [`RuleMetadata`] for a built-in [`RuleId`].
#[must_use]
pub const fn rule_metadata(rule_id: RuleId) -> RuleMetadata {
    match rule_id {
        RuleId::SecEnvOrSecret => SEC_ENV_OR_SECRET,
        RuleId::DepsUnexpectedLockfile => DEPS_UNEXPECTED_LOCKFILE,
        RuleId::LogRemovedLogging => LOG_REMOVED_LOGGING,
        RuleId::LogVerboseDebug => LOG_VERBOSE_DEBUG,
        RuleId::LintSuppressionAdded => LINT_SUPPRESSION_ADDED,
        RuleId::CodeStubOrSleep => CODE_STUB_OR_SLEEP,
        RuleId::TestSkippedOrDisabled => TEST_SKIPPED_OR_DISABLED,
        RuleId::TestAssertionDrop => TEST_ASSERTION_DROP,
        RuleId::ErrSwallowedCatch => ERR_SWALLOWED_CATCH,
        RuleId::ApiVisibilityWidened => API_VISIBILITY_WIDENED,
        RuleId::CodeComplexitySpike => CODE_COMPLEXITY_SPIKE,
        RuleId::CodeDuplicateBlock => CODE_DUPLICATE_BLOCK,
    }
}

/// Returns [`RuleMetadata`] for all built-in rules in canonical [`RuleId::ALL`] order.
#[must_use]
pub fn all_rule_metadata() -> Vec<RuleMetadata> {
    RuleId::ALL.iter().copied().map(rule_metadata).collect()
}

impl RuleId {
    /// Returns the authoritative static [`RuleMetadata`] for this built-in rule.
    #[must_use]
    pub const fn metadata(self) -> RuleMetadata {
        rule_metadata(self)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use crate::config::RuleId;
    use crate::rules::{RuleCategory, all_rules};

    use super::{RULE_CATALOG_HELP_URI, all_rule_metadata, rule_metadata};

    #[test]
    fn metadata_matches_all_registered_rules_and_is_unique() {
        let all_meta = all_rule_metadata();
        assert_eq!(all_meta.len(), RuleId::ALL.len());

        let mut names = BTreeSet::new();
        for meta in &all_meta {
            assert!(
                names.insert(meta.name),
                "duplicate rule metadata name: {}",
                meta.name
            );
            assert!(
                meta.name.chars().all(|c| c.is_ascii_alphanumeric()),
                "SARIF rule name must be alphanumeric PascalCase: {}",
                meta.name
            );
            assert_ne!(meta.short_description.trim(), "");
            assert!(meta.short_description.len() <= 1024);
            assert_ne!(meta.full_description.trim(), "");
            assert_ne!(meta.default_remediation_hint.trim(), "");
            assert_ne!(meta.tags, &[] as &[&str]);
            assert!(matches!(
                meta.precision,
                "very-high" | "high" | "medium" | "low"
            ));
            if meta.category == RuleCategory::Security {
                assert!(meta.tags.contains(&"security"));
                let score: f64 = meta
                    .security_severity
                    .expect("security rule must declare security_severity")
                    .parse()
                    .expect("numeric security_severity");
                assert!((0.0..=10.0).contains(&score));
            }
        }

        assert!(RULE_CATALOG_HELP_URI.starts_with("https://"));

        for rule in all_rules() {
            let meta = rule.id().metadata();
            assert_eq!(meta, rule_metadata(rule.id()));
            assert_eq!(
                meta.category,
                rule.category(),
                "category mismatch for {}",
                rule.id()
            );
            assert_eq!(
                meta.default_severity,
                rule.default_severity(),
                "default_severity mismatch for {}",
                rule.id()
            );
            assert_eq!(
                meta.default_remediation_hint,
                rule.default_remediation_hint(),
                "default_remediation_hint mismatch for {}",
                rule.id()
            );
        }
    }
}
