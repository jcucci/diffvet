//! Tier 1 rule `deps.unexpected-lockfile`: detects lockfile edits without matching manifest updates.

use std::path::Path;

use crate::config::RuleId;
use crate::rules::helpers::first_hunk_anchor;
use crate::rules::{AnalysisContext, Finding, Rule, RuleCategory};

const REMEDIATION_HINT: &str = "Revert unintended lockfile changes or include the corresponding dependency manifest update if the dependency change is intentional.";

/// Detects edits to registered dependency lockfiles (`Cargo.lock`, `package-lock.json`,
/// `pnpm-lock.yaml`, `packages.lock.json`, `poetry.lock`, `go.sum`, plus any custom
/// [`LockfileSpec`](crate::LockfileSpec) entries registered on
/// [`HeuristicRegistry`](crate::HeuristicRegistry)) when no corresponding manifest was modified
/// in the same diff.
#[derive(Debug, Default, Clone, Copy)]
pub struct DepsUnexpectedLockfileRule;

impl Rule for DepsUnexpectedLockfileRule {
    fn id(&self) -> RuleId {
        RuleId::DepsUnexpectedLockfile
    }

    fn category(&self) -> RuleCategory {
        RuleCategory::Scope
    }

    fn default_remediation_hint(&self) -> &'static str {
        REMEDIATION_HINT
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Vec<Finding> {
        let mut findings = Vec::new();
        let severity = self.default_severity();
        let all_files = &ctx.diff().files;
        let heuristics = ctx.heuristics();

        for file in ctx.files_for_rule(self.id()) {
            let Some(spec) = heuristics.lockfile_for_path(&file.path) else {
                continue;
            };

            let lock_dir = file.path.parent().unwrap_or_else(|| Path::new(""));
            let has_matching_manifest = all_files
                .iter()
                .any(|candidate| spec.matches_manifest(lock_dir, &candidate.path));

            if has_matching_manifest {
                continue;
            }

            let (line_start, line_end, hunk_id) = first_hunk_anchor(file);
            findings.push(Finding {
                rule_id: self.id().into(),
                severity,
                path: file.path.clone(),
                line_start,
                line_end,
                title: format!(
                    "Lockfile `{}` modified without manifest change",
                    spec.lockfile_name
                ),
                explanation: format!(
                    "Lockfile `{}` changed without a corresponding {} edit in this diff.",
                    file.path.display(),
                    spec.expected_manifests_description
                ),
                remediation_hint: REMEDIATION_HINT.to_owned(),
                hunk_id,
                analyzer: None,
                category: None,
            });
        }

        findings
    }
}
