//! Risk-based review lane classification, mechanical churn detection, and Review Budget metrics.
//!
//! Combines deterministic agent-smell findings, Tree-sitter AST equivalence/API analysis, and
//! mechanical noise classifiers into an [`AnalysisReport`] consumed directly by both CLI
//! (`diffvet check`) and interactive TUI (`diffvet review`) workflows.

pub(crate) mod lanes;
pub(crate) mod mechanical;
pub(crate) mod moved;

use std::fmt;
use std::path::{Path, PathBuf};

use diffvet_langs::{
    GroupingDiffLine, GroupingLineKind, SliderShift, apply_slider_shifts_to_lines,
};
use serde::Serialize;

use crate::analyzer::{AnalyzerDiagnostic, AnalyzerMetadata};
use crate::config::RuleSeverity;
use crate::diff::{DiffLine, DiffLineKind, FileStatus, Hunk, HunkId};
use crate::rules::Finding;

pub use lanes::{build_analysis_report, build_analysis_report_with_analyzers};
pub use moved::{HunkMoveProvenance, MoveDirection, MoveKind, MovedBlockKind, MovedBlockRecord};

/// Risk-ordered review lane assigned to every file and hunk in a diff.
///
/// Variants are ordered from highest review priority to lowest (`Flagged < CoreLogic < Mechanical`).
///
/// For the four-way review grouping that separates clean test changes into a dedicated `Tests`
/// section between `Core Logic` and `Mechanical`, see [`ReviewGroup`] and
/// [`AnalysisReport::file_group`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewLane {
    /// High-risk hunks/files with active smell findings, security/secret touches, or public API
    /// changes.
    Flagged,
    /// Substantive source and test edits ordered cleanly by module/directory proximity.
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

/// Risk-ordered review group separating clean test changes from production logic and flagged risk.
///
/// Variants are ordered from highest review priority to lowest
/// (`Flagged < CoreLogic < Tests < Mechanical`).
///
/// Introduced in `v1.1.0` as a SemVer-compatible refinement of [`ReviewLane`]: clean test files
/// and inline-test-only edits remain [`ReviewLane::CoreLogic`] while classifying into
/// [`ReviewGroup::Tests`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewGroup {
    /// High-risk hunks/files with active smell findings, security/secret touches, or public API
    /// changes (including test files/hunks with active findings or security touches).
    Flagged,
    /// Substantive production code edits ordered cleanly by module/directory proximity.
    CoreLogic,
    /// Substantive, clean test file edits and production files whose only non-mechanical changes
    /// are inside inline test blocks (e.g., Rust `#[cfg(test)]` or AST `@test_fn`).
    Tests,
    /// Low-signal churn auto-collapsible unless overridden by a higher-priority signal.
    Mechanical,
}

impl ReviewGroup {
    /// Complete review-priority ordering of all review groups.
    pub const ALL: &[Self] = &[
        Self::Flagged,
        Self::CoreLogic,
        Self::Tests,
        Self::Mechanical,
    ];

    /// Human-readable display label for CLI reports and TUI headers.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Flagged => "Flagged",
            Self::CoreLogic => "Core Logic",
            Self::Tests => "Tests",
            Self::Mechanical => "Mechanical",
        }
    }

    /// Underlying coarse [`ReviewLane`] corresponding to this group.
    #[must_use]
    pub const fn lane(self) -> ReviewLane {
        match self {
            Self::Flagged => ReviewLane::Flagged,
            Self::CoreLogic | Self::Tests => ReviewLane::CoreLogic,
            Self::Mechanical => ReviewLane::Mechanical,
        }
    }
}

impl From<ReviewLane> for ReviewGroup {
    fn from(lane: ReviewLane) -> Self {
        match lane {
            ReviewLane::Flagged => Self::Flagged,
            ReviewLane::CoreLogic => Self::CoreLogic,
            ReviewLane::Mechanical => Self::Mechanical,
        }
    }
}

impl fmt::Display for ReviewGroup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// File, hunk, and changed-line counts for a single [`ReviewGroup`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct ReviewGroupCounts {
    /// Number of files classified into this group.
    pub files: usize,
    /// Number of hunks classified into this group.
    pub hunks: usize,
    /// Total changed lines (`+` and `-`) belonging to hunks in this group.
    pub loc: usize,
}

/// Aggregated file, hunk, and changed-line counts across all four [`ReviewGroup`] buckets.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct ReviewGroupSummary {
    /// Counts for [`ReviewGroup::Flagged`].
    pub flagged: ReviewGroupCounts,
    /// Counts for [`ReviewGroup::CoreLogic`] (excluding [`ReviewGroup::Tests`]).
    pub core_logic: ReviewGroupCounts,
    /// Counts for [`ReviewGroup::Tests`].
    pub tests: ReviewGroupCounts,
    /// Counts for [`ReviewGroup::Mechanical`].
    pub mechanical: ReviewGroupCounts,
}

impl ReviewGroupSummary {
    /// Returns the [`ReviewGroupCounts`] for `group`.
    #[must_use]
    pub const fn counts(&self, group: ReviewGroup) -> ReviewGroupCounts {
        match group {
            ReviewGroup::Flagged => self.flagged,
            ReviewGroup::CoreLogic => self.core_logic,
            ReviewGroup::Tests => self.tests,
            ReviewGroup::Mechanical => self.mechanical,
        }
    }
}

/// Reason a hunk or file was classified as low-signal mechanical churn.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MechanicalReason {
    /// Configured manifest hunk where only version fields or version specs changed.
    VersionBump,
    /// Dependency lockfile diff paired with a matching manifest edit.
    PairedLockfile,
    /// Zero semantic AST difference (whitespace, indentation, wrapping, trailing commas, or
    /// formatter-equivalent syntax transformations).
    FormattingOnly,
    /// Only comments changed (opt-in via `[mechanical].collapse_comment_only` or `--ignore-comments`).
    CommentOnly,
    /// Only non-exported import/using/use declarations changed semantically.
    ImportOnly,
    /// Pure unmodified intra-file or cross-file moved code block.
    MovedCode,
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
            Self::CommentOnly => "comments only",
            Self::ImportOnly => "imports only",
            Self::MovedCode => "moved code",
            Self::GeneratedFile => "generated file",
        }
    }
}

impl fmt::Display for MechanicalReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Classification signal explaining why a hunk or file was promoted into [`ReviewLane::Flagged`]
/// or classified into [`ReviewGroup::Tests`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlagReason {
    /// One or more active agent-smell findings anchored to this hunk or file.
    SmellFinding,
    /// Touches a sensitive environment, private key, credential, or security-flagged target.
    SecurityTouch,
    /// Modifies a test file or inline test function/module.
    ///
    /// Clean test modifications route into [`ReviewGroup::Tests`] (with
    /// [`ReviewLane::CoreLogic`]) rather than auto-promoting into [`ReviewLane::Flagged`].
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

    /// Returns `true` when this signal promotes a hunk or file into [`ReviewLane::Flagged`].
    #[must_use]
    pub const fn promotes_to_flagged(self) -> bool {
        !matches!(self, Self::TestModification)
    }
}

impl fmt::Display for FlagReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// AST-guided boundary shift applied to a pure-insertion or pure-deletion run inside a [`Hunk`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub struct HunkSliderShift {
    /// Original inclusive start index of the shifted run in [`Hunk::lines`].
    pub original_start: usize,
    /// Original exclusive end index of the shifted run in [`Hunk::lines`].
    pub original_end: usize,
    /// Signed line shift within [`Hunk::lines`] (`< 0` slides up, `> 0` slides down).
    pub delta: isize,
}

/// A single semantically unchanged re-indented (or bridging blank) line inside a [`ReindentedBlock`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub struct ReindentedLinePair {
    /// Index in the slider-refined hunk lines for the removed side (`None` for a bridging blank context line).
    pub removed_line_index: Option<usize>,
    /// Index in the slider-refined hunk lines for the added (or bridging blank context) side.
    pub added_line_index: usize,
    /// Exact 1-based line number in the before-file.
    pub old_line_no: Option<u32>,
    /// Exact 1-based line number in the after-file.
    pub new_line_no: Option<u32>,
}

/// Contiguous run of semantically unchanged re-indented interior lines inside a [`Hunk`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReindentedBlock {
    /// Ordered line pairs belonging to this collapsible interior block.
    pub lines: Vec<ReindentedLinePair>,
    /// 1-based inclusive before-file line span covered by this block, if available.
    pub old_line_span: Option<(u32, u32)>,
    /// 1-based inclusive after-file line span covered by this block, if available.
    pub new_line_span: Option<(u32, u32)>,
}

/// Applies AST-guided [`HunkSliderShift`]s to `hunk.lines`, returning slider-aligned [`DiffLine`]s
/// while preserving exact 1-based `old_line_no` and `new_line_no` coordinates.
///
/// When `shifts` is empty, returns a clone of `hunk.lines`.
#[must_use]
pub fn apply_slider_shifts(hunk: &Hunk, shifts: &[HunkSliderShift]) -> Vec<DiffLine> {
    if shifts.is_empty() {
        return hunk.lines.clone();
    }

    let borrowed: Vec<GroupingDiffLine<'_>> = hunk
        .lines
        .iter()
        .map(|line| GroupingDiffLine {
            kind: match line.kind {
                DiffLineKind::Context => GroupingLineKind::Context,
                DiffLineKind::Added => GroupingLineKind::Added,
                DiffLineKind::Removed => GroupingLineKind::Removed,
            },
            old_line_no: line.old_line_no,
            new_line_no: line.new_line_no,
            content: line.content.as_str(),
        })
        .collect();
    let lang_shifts: Vec<SliderShift> = shifts
        .iter()
        .map(|s| SliderShift {
            original_start: s.original_start,
            original_end: s.original_end,
            delta: s.delta,
        })
        .collect();

    apply_slider_shifts_to_lines(&borrowed, &lang_shifts)
        .into_iter()
        .map(|line| DiffLine {
            kind: match line.kind {
                GroupingLineKind::Context => DiffLineKind::Context,
                GroupingLineKind::Added => DiffLineKind::Added,
                GroupingLineKind::Removed => DiffLineKind::Removed,
            },
            old_line_no: line.old_line_no,
            new_line_no: line.new_line_no,
            content: line.content.to_owned(),
        })
        .collect()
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
    /// Deduplicated, priority-ordered classification reasons for this hunk.
    ///
    /// Includes flagging signals (`SmellFinding`, `SecurityTouch`, `PublicApiChange`) when
    /// `lane == ReviewLane::Flagged`, and [`FlagReason::TestModification`] on substantive test
    /// hunks (which classify into [`ReviewGroup::Tests`] unless also flagged).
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
    /// Primary hunk index when this hunk is an orphan-delimiter / wrapped-continuation hunk
    /// grouped into an earlier enclosing hunk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grouped_with_hunk_index: Option<usize>,
    /// Ordered orphan-delimiter member hunk indices grouped into this primary hunk.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grouped_member_hunk_indices: Vec<usize>,
    /// Enclosing Tree-sitter AST node kind linking a grouped wrapper hunk pair (e.g., `"if_statement"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_enclosing_kind: Option<String>,
    /// AST-guided slider boundary refinements computed for pure-insertion/deletion runs in this hunk.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slider_shifts: Vec<HunkSliderShift>,
    /// Semantically unchanged re-indented interior blocks collapsible inside this hunk.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reindented_blocks: Vec<ReindentedBlock>,
    /// Detected intra-file or cross-file move provenance overlapping this hunk.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub move_provenance: Vec<HunkMoveProvenance>,
}

impl HunkAnalysis {
    /// Returns the four-way [`ReviewGroup`] (`Flagged`, `CoreLogic`, `Tests`, or `Mechanical`)
    /// assigned to this hunk.
    #[must_use]
    pub fn review_group(&self) -> ReviewGroup {
        match self.lane {
            ReviewLane::Flagged => ReviewGroup::Flagged,
            ReviewLane::Mechanical => ReviewGroup::Mechanical,
            ReviewLane::CoreLogic => {
                if self.flag_reasons.contains(&FlagReason::TestModification) {
                    ReviewGroup::Tests
                } else {
                    ReviewGroup::CoreLogic
                }
            }
        }
    }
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
    /// Deduplicated, priority-ordered classification reasons for this file.
    ///
    /// Includes flagging signals (`SmellFinding`, `SecurityTouch`, `PublicApiChange`) when
    /// `lane == ReviewLane::Flagged`, and [`FlagReason::TestModification`] when the file is
    /// classified as a test-only change.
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

impl FileAnalysis {
    /// Returns the four-way [`ReviewGroup`] (`Flagged`, `CoreLogic`, `Tests`, or `Mechanical`)
    /// assigned to this file.
    ///
    /// - Files in [`ReviewLane::Flagged`] always classify as [`ReviewGroup::Flagged`].
    /// - Files in [`ReviewLane::Mechanical`] always classify as [`ReviewGroup::Mechanical`].
    /// - Files in [`ReviewLane::CoreLogic`] classify as [`ReviewGroup::Tests`] when every
    ///   non-mechanical hunk is a test modification (or, for 0-hunk files, when the file carries
    ///   [`FlagReason::TestModification`]); mixed production + inline-test files stay in
    ///   [`ReviewGroup::CoreLogic`].
    #[must_use]
    pub fn review_group(&self) -> ReviewGroup {
        match self.lane {
            ReviewLane::Flagged => ReviewGroup::Flagged,
            ReviewLane::Mechanical => ReviewGroup::Mechanical,
            ReviewLane::CoreLogic => {
                let mut saw_substantive_hunk = false;
                let mut all_substantive_are_tests = true;
                for hunk in &self.hunks {
                    if hunk.lane != ReviewLane::Mechanical {
                        saw_substantive_hunk = true;
                        if !hunk.flag_reasons.contains(&FlagReason::TestModification) {
                            all_substantive_are_tests = false;
                            break;
                        }
                    }
                }
                if saw_substantive_hunk {
                    if all_substantive_are_tests {
                        ReviewGroup::Tests
                    } else {
                        ReviewGroup::CoreLogic
                    }
                } else if self.flag_reasons.contains(&FlagReason::TestModification) {
                    ReviewGroup::Tests
                } else {
                    ReviewGroup::CoreLogic
                }
            }
        }
    }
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
    /// `Flagged` -> `CoreLogic` -> `Tests` -> `Mechanical`.
    pub files: Vec<FileAnalysis>,
    /// Review Budget summary metrics for CLI reports and TUI headers/recaps.
    pub budget: ReviewBudget,
    /// Optional symbol/impact metadata records emitted by configured Deep Analyzer sidecars.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub analyzer_metadata: Vec<AnalyzerMetadata>,
    /// Non-fatal warnings and notices emitted by Deep Analyzer sidecars or graceful degradation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub analyzer_diagnostics: Vec<AnalyzerDiagnostic>,
    /// Detected intra-file and cross-file moved/extracted code blocks across the diff.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved_blocks: Vec<MovedBlockRecord>,
}

impl AnalysisReport {
    /// Iterates over all analyzed files assigned to `lane` in prioritized review order.
    pub fn files_in_lane(&self, lane: ReviewLane) -> impl Iterator<Item = &FileAnalysis> {
        self.files.iter().filter(move |file| file.lane == lane)
    }

    /// Returns the four-way [`ReviewGroup`] assigned to `file`.
    #[must_use]
    pub fn file_group(&self, file: &FileAnalysis) -> ReviewGroup {
        file.review_group()
    }

    /// Returns the four-way [`ReviewGroup`] assigned to `hunk`.
    #[must_use]
    pub fn hunk_group(&self, hunk: &HunkAnalysis) -> ReviewGroup {
        hunk.review_group()
    }

    /// Iterates over all analyzed files assigned to `group` in prioritized review order.
    pub fn files_in_group(&self, group: ReviewGroup) -> impl Iterator<Item = &FileAnalysis> {
        self.files
            .iter()
            .filter(move |file| self.file_group(file) == group)
    }

    /// Computes file, hunk, and changed-line summary counts across all four [`ReviewGroup`]s.
    #[must_use]
    pub fn group_summary(&self) -> ReviewGroupSummary {
        let mut summary = ReviewGroupSummary::default();
        for file in &self.files {
            match self.file_group(file) {
                ReviewGroup::Flagged => summary.flagged.files += 1,
                ReviewGroup::CoreLogic => summary.core_logic.files += 1,
                ReviewGroup::Tests => summary.tests.files += 1,
                ReviewGroup::Mechanical => summary.mechanical.files += 1,
            }
            for hunk in &file.hunks {
                let loc = hunk.additions + hunk.deletions;
                match self.hunk_group(hunk) {
                    ReviewGroup::Flagged => {
                        summary.flagged.hunks += 1;
                        summary.flagged.loc += loc;
                    }
                    ReviewGroup::CoreLogic => {
                        summary.core_logic.hunks += 1;
                        summary.core_logic.loc += loc;
                    }
                    ReviewGroup::Tests => {
                        summary.tests.hunks += 1;
                        summary.tests.loc += loc;
                    }
                    ReviewGroup::Mechanical => {
                        summary.mechanical.hunks += 1;
                        summary.mechanical.loc += loc;
                    }
                }
            }
        }
        summary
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
    /// `Flagged` hunks first, then `CoreLogic` hunks, then `Tests` hunks, then `Mechanical`
    /// hunks, preserving file priority order and top-to-bottom source order within each file.
    #[must_use]
    pub fn review_queue(&self) -> Vec<(&FileAnalysis, &HunkAnalysis)> {
        let mut queue: Vec<(&FileAnalysis, &HunkAnalysis)> = self
            .files
            .iter()
            .flat_map(|file| file.hunks.iter().map(move |hunk| (file, hunk)))
            .collect();
        queue.sort_by_key(|&(_, hunk)| self.hunk_group(hunk));
        queue
    }
}
