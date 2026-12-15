//! Local review checkpoints and `--since-last` round-2 delta review.
//!
//! Captures lightweight local git tree snapshots alongside kept smell findings and reviewer
//! comments under `<git-dir>/diffvet/checkpoints/` (worktree-aware, outside the tracked working
//! tree), computes round-2 deltas via [`CheckpointDelta`] (implementing [`DiffSource`](crate::DiffSource)),
//! and tracks [`ResolutionStatus`] (`Resolved`, `Modified`, `Unchanged`) for previously flagged
//! smells and commented lines against the current working tree.

pub mod delta;
pub mod store;

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::prompt::ReviewComment;
use crate::rules::Finding;

pub use delta::{
    CheckpointDelta, evaluate_checkpoint_resolution,
    evaluate_checkpoint_resolution_with_delta_findings,
};
pub use store::CheckpointStore;

/// Schema version stamped onto persisted checkpoint JSON files.
pub const CHECKPOINT_SCHEMA_VERSION: u32 = 1;

/// Subdirectory under `<git-dir>/diffvet/` holding persisted checkpoint files.
pub const CHECKPOINTS_SUBDIR: &str = "checkpoints";

/// Input payload captured when saving a new local review checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointInput {
    /// Human-readable diff scope label active during the review (e.g. `"working tree"`).
    pub scope_label: String,
    /// Confirmed/kept automated smell findings from the review gate.
    pub kept_findings: Vec<Finding>,
    /// Reviewer-authored comments anchored to lines, hunks, files, or the overall review.
    pub comments: Vec<ReviewComment>,
}

impl Default for CheckpointInput {
    fn default() -> Self {
        Self::new("working tree")
    }
}

impl CheckpointInput {
    /// Creates a new [`CheckpointInput`] for `scope_label` with empty findings and comments.
    #[must_use]
    pub fn new(scope_label: impl Into<String>) -> Self {
        Self {
            scope_label: scope_label.into(),
            kept_findings: Vec::new(),
            comments: Vec::new(),
        }
    }

    /// Sets the kept automated smell findings recorded in the checkpoint.
    #[must_use]
    pub fn with_findings(mut self, findings: Vec<Finding>) -> Self {
        self.kept_findings = findings;
        self
    }

    /// Sets the reviewer comments recorded in the checkpoint.
    #[must_use]
    pub fn with_comments(mut self, comments: Vec<ReviewComment>) -> Self {
        self.comments = comments;
        self
    }
}

/// Persisted local review checkpoint capturing a working-tree snapshot and review state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    /// Schema version of this serialized checkpoint record.
    pub schema_version: u32,
    /// Unique, filesystem-safe identifier for this checkpoint.
    pub id: String,
    /// UTC ISO-8601 creation timestamp (e.g. `2026-12-14T21:43:27Z`).
    pub created_at: String,
    /// Monotonic Unix epoch timestamp in milliseconds used for deterministic ordering.
    pub created_at_unix_ms: u64,
    /// Git tree SHA snapshotting the full working tree at checkpoint time.
    pub tree_sha: String,
    /// Active git branch name when the checkpoint was saved (`None` on detached `HEAD`).
    pub branch: Option<String>,
    /// `HEAD` commit SHA when the checkpoint was saved (`None` on unborn repositories).
    pub head_sha: Option<String>,
    /// Human-readable scope label recorded when the checkpoint was saved.
    pub scope_label: String,
    /// Automated smell findings kept during the review gate.
    pub kept_findings: Vec<Finding>,
    /// Reviewer comments recorded during the review gate.
    pub comments: Vec<ReviewComment>,
}

impl Checkpoint {
    /// Returns a 7-character abbreviated prefix of [`Self::tree_sha`] for display.
    #[must_use]
    pub fn short_tree_sha(&self) -> &str {
        self.tree_sha.get(..7).unwrap_or(&self.tree_sha)
    }

    /// Returns a 7-character abbreviated prefix of [`Self::head_sha`], if present.
    #[must_use]
    pub fn short_head_sha(&self) -> Option<&str> {
        self.head_sha
            .as_deref()
            .map(|sha| sha.get(..7).unwrap_or(sha))
    }
}

/// Resolution status of a previously flagged smell or reviewer comment in round-2 review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionStatus {
    /// Previously flagged smell no longer triggers after edits, or the anchored file was deleted.
    Resolved,
    /// Anchored lines or file were modified since the checkpoint (for smells, the rule still fires;
    /// for human comments, the edited lines are ready for verification).
    Modified,
    /// Anchored lines/file have not changed since the checkpoint.
    Unchanged,
}

impl ResolutionStatus {
    /// Lowercase canonical string label (`resolved`, `modified`, or `unchanged`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Resolved => "resolved",
            Self::Modified => "modified",
            Self::Unchanged => "unchanged",
        }
    }
}

impl fmt::Display for ResolutionStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Resolution outcome for a single previously kept automated smell finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingResolution {
    /// Original kept finding from the saved checkpoint.
    pub finding: Finding,
    /// Computed resolution status against the current working tree.
    pub status: ResolutionStatus,
    /// Current path of the file in the working tree (`None` if deleted since the checkpoint).
    pub current_path: Option<PathBuf>,
    /// Mapped 1-based `(line_start, line_end)` span in the current working tree, if present.
    pub current_line_span: Option<(u32, u32)>,
    /// Short human-readable explanation of how the status was determined.
    pub detail: String,
}

/// Resolution outcome for a single previously saved reviewer comment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentResolution {
    /// Original reviewer comment from the saved checkpoint.
    pub comment: ReviewComment,
    /// Computed resolution status against the current working tree.
    pub status: ResolutionStatus,
    /// Current path of the anchored file in the working tree (`None` for overall comments or deleted files).
    pub current_path: Option<PathBuf>,
    /// Mapped 1-based `(line_start, line_end)` span in the current working tree for line/hunk anchors.
    pub current_line_span: Option<(u32, u32)>,
    /// Short human-readable explanation of how the status was determined.
    pub detail: String,
}

/// Aggregated counts of tracked checkpoint items by [`ResolutionStatus`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolutionSummary {
    /// Total tracked items evaluated.
    pub total: usize,
    /// Items classified as [`ResolutionStatus::Resolved`].
    pub resolved: usize,
    /// Items classified as [`ResolutionStatus::Modified`].
    pub modified: usize,
    /// Items classified as [`ResolutionStatus::Unchanged`].
    pub unchanged: usize,
}

impl ResolutionSummary {
    /// Builds a [`ResolutionSummary`] by counting an iterator of [`ResolutionStatus`] values.
    #[must_use]
    pub fn from_statuses(statuses: impl IntoIterator<Item = ResolutionStatus>) -> Self {
        let mut summary = Self::default();
        for status in statuses {
            summary.total += 1;
            match status {
                ResolutionStatus::Resolved => summary.resolved += 1,
                ResolutionStatus::Modified => summary.modified += 1,
                ResolutionStatus::Unchanged => summary.unchanged += 1,
            }
        }
        summary
    }
}

/// Complete round-2 resolution checklist comparing a saved [`Checkpoint`] against the current working tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointResolution {
    /// Identifier of the checkpoint used as the round-2 baseline.
    pub checkpoint_id: String,
    /// Git tree SHA recorded by the baseline checkpoint.
    pub checkpoint_tree_sha: String,
    /// UTC ISO-8601 creation timestamp of the baseline checkpoint.
    pub checkpoint_created_at: String,
    /// Branch recorded in the baseline checkpoint, if any.
    pub checkpoint_branch: Option<String>,
    /// `HEAD` commit SHA recorded in the baseline checkpoint, if any.
    pub checkpoint_head_sha: Option<String>,
    /// Per-finding resolution statuses in checkpoint order.
    pub findings: Vec<FindingResolution>,
    /// Per-comment resolution statuses in checkpoint order.
    pub comments: Vec<CommentResolution>,
    /// Combined counts across both findings and comments.
    pub summary: ResolutionSummary,
}

impl CheckpointResolution {
    /// Returns `true` when the baseline checkpoint recorded neither findings nor comments.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.findings.is_empty() && self.comments.is_empty()
    }

    /// Returns aggregated resolution counts for previously flagged findings only.
    #[must_use]
    pub fn finding_summary(&self) -> ResolutionSummary {
        ResolutionSummary::from_statuses(self.findings.iter().map(|item| item.status))
    }

    /// Returns aggregated resolution counts for previously saved reviewer comments only.
    #[must_use]
    pub fn comment_summary(&self) -> ResolutionSummary {
        ResolutionSummary::from_statuses(self.comments.iter().map(|item| item.status))
    }
}
