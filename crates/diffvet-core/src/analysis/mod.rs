//! Risk-based review lane classification, mechanical churn detection, and Review Budget metrics.
//!
//! Combines deterministic agent-smell findings, Tree-sitter AST equivalence/API analysis, and
//! mechanical noise classifiers into an [`AnalysisReport`] consumed directly by both CLI
//! (`diffvet check`) and interactive TUI (`diffvet review`) workflows.

pub(crate) mod lanes;
pub(crate) mod mechanical;

use std::fmt;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::analyzer::{AnalyzerDiagnostic, AnalyzerMetadata};
use crate::config::RuleSeverity;
use crate::diff::{FileStatus, HunkId};
use crate::rules::Finding;

pub use lanes::{build_analysis_report, build_analysis_report_with_analyzers};

/// Risk-ordered review lane assigned to every file and hunk in a diff.
///
/// Variants are ordered from highest review priority to lowest (`Flagged < CoreLogic < Mechanical`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewLane {
    /// High-risk hunks/files with active smell findings, security/secret touches, test
    /// modifications, or public API changes.
    Flagged,
    /// Substantive source edits ordered cleanly by module/directory proximity.
    CoreLogic,
    /// Low-signal churn auto-collapsible unless overridden by a higher-priority signal.
    Mechanical,
}

impl ReviewLane {
    /// Human-readable display label for CLI reports and TUI headers.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Flagged => "Flagged",
            Self::CoreLogic => "Core Logic",
            Self::Mechanical => "Mechanical",
        }
    }
}

impl fmt::Display for ReviewLane {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Reason a hunk or file was classified as low-signal mechanical churn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MechanicalReason {
    /// Configured manifest hunk where only version fields or version specs changed.
    VersionBump,
    /// Dependency lockfile diff paired with a matching manifest edit.
    PairedLockfile,
    /// Zero semantic AST difference (whitespace, indentation, wrapping, or trailing commas only).
    FormattingOnly,
    /// Only non-exported import/using/use declarations changed semantically.
    ImportOnly,
    /// File matched configured `[mechanical].generated_globs`.
    GeneratedFile,
}

impl MechanicalReason {
    /// Human-readable display label for CLI reports and TUI badges.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VersionBump => "version bump",
            Self::PairedLockfile => "paired lockfile",
            Self::FormattingOnly => "formatting only",
            Self::ImportOnly => "imports only",
            Self::GeneratedFile => "generated file",
        }
    }
}

impl fmt::Display for MechanicalReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Reason a hunk or file was promoted into the [`ReviewLane::Flagged`] lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlagReason {
    /// One or more active agent-smell findings anchored to this hunk or file.
    SmellFinding,
    /// Touches a sensitive environment, private key, credential, or security-flagged target.
    SecurityTouch,
    /// Modifies a test file or inline test function/module.
    TestModification,
    /// Adds, removes, changes visibility of, or alters the signature of a public API symbol.
    PublicApiChange,
}

impl FlagReason {
    /// Human-readable display label for CLI reports and TUI badges.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SmellFinding => "smell finding",
            Self::SecurityTouch => "security touch",
            Self::TestModification => "test modification",
            Self::PublicApiChange => "public API change",
        }
    }
}

impl fmt::Display for FlagReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Risk-lane classification and metadata for a single [`crate::Hunk`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HunkAnalysis {
    /// Index of this hunk in the original [`crate::FileDiff::hunks`].
    pub hunk_index: usize,
    /// Stable deterministic [`HunkId`].
    pub hunk_id: HunkId,
    /// Assigned review lane (`Flagged`, `CoreLogic`, or `Mechanical`).
    pub lane: ReviewLane,
    /// Deduplicated, priority-ordered reasons this hunk was promoted to `Flagged`
    /// (empty unless `lane == ReviewLane::Flagged`).
    pub flag_reasons: Vec<FlagReason>,
    /// Mechanical classifier matched by this hunk, if any.
    ///
    /// Retained even when `lane == ReviewLane::Flagged` (for example, a generated file or
    /// version-bump hunk promoted due to an active secret-leak finding) so consumers can
    /// explain why the mechanical hunk was surfaced.
    pub mechanical_reason: Option<MechanicalReason>,
    /// Indices into [`AnalysisReport::findings`] anchored to this hunk.
    pub finding_indices: Vec<usize>,
    /// Highest active finding severity anchored to this hunk, if any.
    pub max_severity: Option<RuleSeverity>,
    /// Number of added lines in this hunk.
    pub additions: usize,
    /// Number of removed lines in this hunk.
    pub deletions: usize,
}

/// Risk-lane classification and metadata for a single [`crate::FileDiff`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileAnalysis {
    /// Index of this file in the original [`crate::DiffSet::files`].
    pub file_index: usize,
    /// Repository-relative current path of the file.
    pub path: PathBuf,
    /// Previous repository-relative path when renamed.
    pub old_path: Option<PathBuf>,
    /// File change status (`Added`, `Modified`, `Deleted`, `Renamed`, `Binary`).
    pub status: FileStatus,
    /// Assigned review lane (`Flagged` > `CoreLogic` > `Mechanical`).
    pub lane: ReviewLane,
    /// Deduplicated, priority-ordered reasons this file was promoted to `Flagged`
    /// (empty unless `lane == ReviewLane::Flagged`).
    pub flag_reasons: Vec<FlagReason>,
    /// Primary mechanical reason when this file matched a file-level mechanical classifier
    /// or all of its hunks were classified as mechanical.
    pub mechanical_reason: Option<MechanicalReason>,
    /// Indices into [`AnalysisReport::findings`] belonging to this file (both hunk-anchored
    /// and file-level findings).
    pub finding_indices: Vec<usize>,
    /// Highest active finding severity across this file, if any.
    pub max_severity: Option<RuleSeverity>,
    /// Total added lines across all hunks in this file.
    pub additions: usize,
    /// Total removed lines across all hunks in this file.
    pub deletions: usize,
    /// Per-hunk classifications in original source order within the file.
    pub hunks: Vec<HunkAnalysis>,
}

/// Review Budget summary metrics framing the size and signal-to-noise ratio of a diff.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReviewBudget {
    /// Total number of changed files in the diff.
    pub total_files: usize,
    /// Number of files classified into [`ReviewLane::Flagged`].
    pub flagged_files: usize,
    /// Number of files classified into [`ReviewLane::CoreLogic`].
    pub core_logic_files: usize,
    /// Number of files classified into [`ReviewLane::Mechanical`].
    pub mechanical_files: usize,
    /// Total added lines (`+`) across all files.
    pub lines_added: usize,
    /// Total removed lines (`-`) across all files.
    pub lines_removed: usize,
    /// Total changed lines (`lines_added + lines_removed`).
    pub total_loc_delta: usize,
    /// Changed lines (`+` and `-`) belonging to `Flagged` hunks.
    pub flagged_loc: usize,
    /// Changed lines (`+` and `-`) belonging to `CoreLogic` hunks.
    pub core_logic_loc: usize,
    /// Changed lines (`+` and `-`) belonging to `Mechanical` hunks.
    pub mechanical_loc: usize,
    /// Total number of hunks across all files.
    pub total_hunks: usize,
    /// Number of hunks classified into [`ReviewLane::Flagged`].
    pub flagged_hunks: usize,
    /// Number of hunks classified into [`ReviewLane::CoreLogic`].
    pub core_logic_hunks: usize,
    /// Number of hunks classified into [`ReviewLane::Mechanical`].
    pub mechanical_hunks: usize,
    /// Number of substantive hunks requiring human review (`flagged_hunks + core_logic_hunks`).
    pub reviewable_hunks: usize,
    /// Percentage (`0.0..=100.0`) of changed lines (or hunks/files when LOC is 0) classified as `Mechanical`.
    pub mechanical_pct: f64,
    /// Percentage (`0.0..=100.0`) of changed lines (or hunks/files when LOC is 0) classified as `CoreLogic`.
    pub core_logic_pct: f64,
    /// Percentage (`0.0..=100.0`) of changed lines (or hunks/files when LOC is 0) classified as `Flagged`.
    pub flagged_pct: f64,
    /// Total active agent-smell findings across the diff.
    pub total_findings: usize,
    /// Count of active findings with severity [`RuleSeverity::Error`].
    pub error_findings: usize,
    /// Count of active findings with severity [`RuleSeverity::Warn`].
    pub warn_findings: usize,
    /// Count of active findings with severity [`RuleSeverity::Info`].
    pub info_findings: usize,
}

impl ReviewBudget {
    /// Percentage (`0.0..=100.0`) of non-mechanical (substantive) changes (`flagged_pct + core_logic_pct`).
    #[must_use]
    pub fn substantive_pct(&self) -> f64 {
        (self.flagged_pct + self.core_logic_pct).min(100.0)
    }
}

/// Complete deterministic analysis report combining smell findings, risk-ordered review lanes,
/// mechanical classifications, [`ReviewBudget`] summary metrics, and optional Deep Analyzer
/// metadata/diagnostics.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AnalysisReport {
    /// Human-readable description of the diff origin (copied from [`crate::DiffSet::source_label`]).
    pub source_label: String,
    /// All active smell findings sorted deterministically.
    pub findings: Vec<Finding>,
    /// Per-file lane and hunk classifications ordered by review priority:
    /// `Flagged` -> `CoreLogic` (module/directory proximity) -> `Mechanical`.
    pub files: Vec<FileAnalysis>,
    /// Review Budget summary metrics for CLI reports and TUI headers/recaps.
    pub budget: ReviewBudget,
    /// Optional symbol/impact metadata records emitted by configured Deep Analyzer sidecars.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub analyzer_metadata: Vec<AnalyzerMetadata>,
    /// Non-fatal warnings and notices emitted by Deep Analyzer sidecars or graceful degradation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub analyzer_diagnostics: Vec<AnalyzerDiagnostic>,
}

impl AnalysisReport {
    /// Iterates over all analyzed files assigned to `lane` in prioritized review order.
    pub fn files_in_lane(&self, lane: ReviewLane) -> impl Iterator<Item = &FileAnalysis> {
        self.files.iter().filter(move |file| file.lane == lane)
    }

    /// Looks up the [`FileAnalysis`] for repository-relative `path`, if present.
    #[must_use]
    pub fn file_by_path(&self, path: &Path) -> Option<&FileAnalysis> {
        self.files.iter().find(|file| file.path == path)
    }

    /// Looks up a hunk classification by its stable [`HunkId`].
    #[must_use]
    pub fn hunk_by_id(&self, id: &HunkId) -> Option<(&FileAnalysis, &HunkAnalysis)> {
        for file in &self.files {
            if let Some(hunk) = file.hunks.iter().find(|hunk| &hunk.hunk_id == id) {
                return Some((file, hunk));
            }
        }
        None
    }

    /// Iterates over all active findings belonging to `file`.
    pub fn findings_for_file<'a>(
        &'a self,
        file: &'a FileAnalysis,
    ) -> impl Iterator<Item = &'a Finding> {
        file.finding_indices
            .iter()
            .filter_map(|&idx| self.findings.get(idx))
    }

    /// Iterates over all active findings anchored to `hunk`.
    pub fn findings_for_hunk<'a>(
        &'a self,
        hunk: &'a HunkAnalysis,
    ) -> impl Iterator<Item = &'a Finding> {
        hunk.finding_indices
            .iter()
            .filter_map(|&idx| self.findings.get(idx))
    }

    /// Returns all hunks across the diff ordered as a risk-prioritized review queue:
    /// `Flagged` hunks first, then `CoreLogic` hunks, then `Mechanical` hunks, preserving
    /// file priority order and top-to-bottom source order within each file.
    #[must_use]
    pub fn review_queue(&self) -> Vec<(&FileAnalysis, &HunkAnalysis)> {
        let mut queue: Vec<(&FileAnalysis, &HunkAnalysis)> = self
            .files
            .iter()
            .flat_map(|file| file.hunks.iter().map(move |hunk| (file, hunk)))
            .collect();
        queue.sort_by_key(|&(_, hunk)| hunk.lane);
        queue
    }
}
