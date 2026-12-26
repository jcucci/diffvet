//! AIDLC review gate prompt compiler, local prompt persistence, and output delivery targets.
//!
//! Compiles confirmed automated smell findings and human reviewer comments into deterministic,
//! line-anchored Markdown prompts (`REQUEST_CHANGES`) or configured proceed prompts (`APPROVE`),
//! persists the last compiled prompt locally for `diffvet prompt`, and delivers prompts to
//! `clipboard`, `stdout`, `file:<path>`, `none`, and optional `[aidlc].command_hook` commands.

pub mod compiler;
pub mod delivery;
pub mod storage;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::analysis::AnalysisReport;
use crate::config::RuleId;
use crate::diff::{DiffSet, HunkId};
use crate::rules::Finding;

pub use compiler::compile_prompt;
pub use delivery::{
    ClipboardProvider, DeliveryOptions, DeliveryReport, SystemClipboard, deliver_prompt,
    deliver_prompt_with,
};
pub use storage::{LAST_PROMPT_JSON_FILE, LAST_PROMPT_MARKDOWN_FILE, PromptStore};

/// Review gate decision emitted at the end of a human-in-the-loop review session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GateVerdict {
    /// Request follow-up fixes from the coding agent using compiled findings and comments.
    RequestChanges,
    /// Approve the reviewed diff and emit the configured next-stage AIDLC prompt.
    Approve,
}

impl GateVerdict {
    /// Canonical uppercase string label (`REQUEST_CHANGES` or `APPROVE`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RequestChanges => "REQUEST_CHANGES",
            Self::Approve => "APPROVE",
        }
    }
}

impl fmt::Display for GateVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Summary metrics describing the diff scope included in a compiled prompt header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffScopeSummary {
    /// Total changed files in the reviewed diff.
    pub files_changed: usize,
    /// Total added lines across the reviewed diff.
    pub lines_added: usize,
    /// Total removed lines across the reviewed diff.
    pub lines_removed: usize,
}

impl DiffScopeSummary {
    /// Constructs a [`DiffScopeSummary`] from a normalized [`DiffSet`].
    #[must_use]
    pub fn from_diff(diff: &DiffSet) -> Self {
        Self {
            files_changed: diff.file_count(),
            lines_added: diff.total_additions(),
            lines_removed: diff.total_deletions(),
        }
    }

    /// Constructs a [`DiffScopeSummary`] from an [`AnalysisReport`].
    #[must_use]
    pub const fn from_report(report: &AnalysisReport) -> Self {
        Self {
            files_changed: report.budget.total_files,
            lines_added: report.budget.lines_added,
            lines_removed: report.budget.lines_removed,
        }
    }
}

/// Target coordinate anchoring a reviewer-authored comment inside a diff.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CommentAnchor {
    /// Review-wide overall note not tied to a single file.
    Overall,
    /// File-level comment tied to a repository-relative path.
    File {
        /// Repository-relative file path.
        path: PathBuf,
    },
    /// Hunk-level comment anchored to a specific diff hunk and its 1-based line span.
    Hunk {
        /// Repository-relative file path.
        path: PathBuf,
        /// 1-based starting line number in the file.
        line_start: u32,
        /// 1-based ending line number (inclusive) in the file.
        line_end: u32,
        /// Optional stable [`HunkId`] identifying the anchored hunk.
        hunk_id: Option<HunkId>,
    },
    /// Line or line-range comment anchored to exact `path:Lstart-Lend` coordinates.
    LineRange {
        /// Repository-relative file path.
        path: PathBuf,
        /// 1-based starting line number in the file.
        line_start: u32,
        /// 1-based ending line number (inclusive) in the file.
        line_end: u32,
    },
}

impl CommentAnchor {
    /// Returns the repository-relative path associated with this anchor, or `None` for overall notes.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Overall => None,
            Self::File { path } | Self::Hunk { path, .. } | Self::LineRange { path, .. } => {
                Some(path.as_path())
            }
        }
    }

    /// Returns the normalized 1-based `(line_start, line_end)` span for line/hunk anchors.
    #[must_use]
    pub fn line_span(&self) -> Option<(u32, u32)> {
        match self {
            Self::Overall | Self::File { .. } => None,
            Self::Hunk {
                line_start,
                line_end,
                ..
            }
            | Self::LineRange {
                line_start,
                line_end,
                ..
            } => Some(normalize_line_span(*line_start, *line_end)),
        }
    }

    /// Formats this anchor as `path:Lstart-Lend` (for line/hunk anchors), `path` (for file
    /// anchors), or `None` (for overall review notes).
    #[must_use]
    pub fn format_location(&self) -> Option<String> {
        match self {
            Self::Overall => None,
            Self::File { path } => Some(normalize_display_path(path)),
            Self::Hunk {
                path,
                line_start,
                line_end,
                ..
            }
            | Self::LineRange {
                path,
                line_start,
                line_end,
            } => Some(format_line_anchor(path, *line_start, *line_end)),
        }
    }
}

/// Human reviewer note anchored to a line range, hunk, file, or the overall review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewComment {
    /// Target location of the comment.
    pub anchor: CommentAnchor,
    /// Reviewer-authored feedback body.
    pub body: String,
    /// Optional minimal surrounding code snippet for extra agent context.
    pub snippet: Option<String>,
}

impl ReviewComment {
    /// Creates an overall review-wide comment.
    #[must_use]
    pub fn overall(body: impl Into<String>) -> Self {
        Self {
            anchor: CommentAnchor::Overall,
            body: body.into(),
            snippet: None,
        }
    }

    /// Creates a file-level comment anchored to `path`.
    #[must_use]
    pub fn file(path: impl Into<PathBuf>, body: impl Into<String>) -> Self {
        Self {
            anchor: CommentAnchor::File { path: path.into() },
            body: body.into(),
            snippet: None,
        }
    }

    /// Creates a single-line comment anchored to `path:L<line>-L<line>`.
    #[must_use]
    pub fn line(path: impl Into<PathBuf>, line: u32, body: impl Into<String>) -> Self {
        Self::line_range(path, line, line, body)
    }

    /// Creates a line-range comment anchored to `path:L<line_start>-L<line_end>`.
    #[must_use]
    pub fn line_range(
        path: impl Into<PathBuf>,
        line_start: u32,
        line_end: u32,
        body: impl Into<String>,
    ) -> Self {
        Self {
            anchor: CommentAnchor::LineRange {
                path: path.into(),
                line_start,
                line_end,
            },
            body: body.into(),
            snippet: None,
        }
    }

    /// Creates a hunk-level comment anchored to `path:L<line_start>-L<line_end>` and an optional [`HunkId`].
    #[must_use]
    pub fn hunk(
        path: impl Into<PathBuf>,
        line_start: u32,
        line_end: u32,
        hunk_id: Option<HunkId>,
        body: impl Into<String>,
    ) -> Self {
        Self {
            anchor: CommentAnchor::Hunk {
                path: path.into(),
                line_start,
                line_end,
                hunk_id,
            },
            body: body.into(),
            snippet: None,
        }
    }

    /// Attaches an optional surrounding code snippet to this comment.
    #[must_use]
    pub fn with_snippet(mut self, snippet: impl Into<String>) -> Self {
        self.snippet = Some(snippet.into());
        self
    }
}

/// Structured input consumed by [`compile_prompt`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptInput {
    /// Gate decision (`REQUEST_CHANGES` or `APPROVE`).
    pub verdict: GateVerdict,
    /// Human-readable diff scope label (e.g. `"working tree"`, `"staged"`, `"origin/main...HEAD"`).
    pub scope_label: String,
    /// Optional diff size summary included in the prompt header.
    pub diff_summary: Option<DiffScopeSummary>,
    /// Confirmed/kept automated smell findings to include when requesting changes.
    pub findings: Vec<Finding>,
    /// Reviewer-authored comments to include when requesting changes.
    pub comments: Vec<ReviewComment>,
    /// Optional per-rule remediation overrides (`RuleId -> custom guidance`).
    pub remediation_overrides: BTreeMap<RuleId, String>,
}

impl PromptInput {
    /// Creates a new `REQUEST_CHANGES` compilation input for `scope_label`.
    #[must_use]
    pub fn request_changes(scope_label: impl Into<String>) -> Self {
        Self {
            verdict: GateVerdict::RequestChanges,
            scope_label: scope_label.into(),
            diff_summary: None,
            findings: Vec::new(),
            comments: Vec::new(),
            remediation_overrides: BTreeMap::new(),
        }
    }

    /// Creates a new `APPROVE` compilation input for `scope_label`.
    #[must_use]
    pub fn approve(scope_label: impl Into<String>) -> Self {
        Self {
            verdict: GateVerdict::Approve,
            scope_label: scope_label.into(),
            diff_summary: None,
            findings: Vec::new(),
            comments: Vec::new(),
            remediation_overrides: BTreeMap::new(),
        }
    }

    /// Attaches a [`DiffScopeSummary`] to this prompt input.
    #[must_use]
    pub const fn with_diff_summary(mut self, summary: DiffScopeSummary) -> Self {
        self.diff_summary = Some(summary);
        self
    }

    /// Sets the confirmed/kept automated findings to compile.
    #[must_use]
    pub fn with_findings(mut self, findings: Vec<Finding>) -> Self {
        self.findings = findings;
        self
    }

    /// Sets the reviewer comments to compile.
    #[must_use]
    pub fn with_comments(mut self, comments: Vec<ReviewComment>) -> Self {
        self.comments = comments;
        self
    }

    /// Adds a custom remediation instruction override for `rule_id`.
    #[must_use]
    pub fn with_remediation_override(
        mut self,
        rule_id: RuleId,
        guidance: impl Into<String>,
    ) -> Self {
        self.remediation_overrides.insert(rule_id, guidance.into());
        self
    }
}

/// Deterministic compiled AIDLC review gate prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompiledPrompt {
    /// Verdict that produced this prompt (`REQUEST_CHANGES` or `APPROVE`).
    pub verdict: GateVerdict,
    /// Human-readable diff scope label captured when the prompt was compiled.
    pub scope_label: String,
    /// Rendered Markdown prompt ready for direct agent consumption.
    pub markdown: String,
    /// Count of deduplicated automated findings included in `markdown`.
    pub finding_count: usize,
    /// Count of deduplicated reviewer comments included in `markdown`.
    pub comment_count: usize,
}

/// Normalizes a repository-relative path to use forward slashes (`/`) for deterministic output.
#[must_use]
pub fn normalize_display_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Normalizes a 1-based inclusive line span so `start <= end` and both are at least `1`.
#[must_use]
pub fn normalize_line_span(line_start: u32, line_end: u32) -> (u32, u32) {
    let start = line_start.min(line_end).max(1);
    let end = line_start.max(line_end).max(1);
    (start, end)
}

/// Formats an exact line-range anchor using `path:Lstart-Lend` with `/` path separators.
#[must_use]
pub fn format_line_anchor(path: &Path, line_start: u32, line_end: u32) -> String {
    let (start, end) = normalize_line_span(line_start, line_end);
    format!("{}:L{start}-L{end}", normalize_display_path(path))
}
