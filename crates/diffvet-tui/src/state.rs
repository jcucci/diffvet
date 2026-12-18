//! Pure, testable Ratatui TUI state machine for `diffvet review`.
//!
//! Decouples navigation, lane filtering, Inbox-Zero hunk clearing, inline smell triage,
//! fast comment composition, on-demand Tree-sitter context expansion, round-2 checkpoint
//! checklists, and Gate Verdict compilation from terminal I/O so every transition can be
//! verified deterministically in unit and `TestBackend` rendering tests.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use crossterm::event::{KeyEvent, KeyEventKind};
use diffvet_core::{
    AnalysisReport, CheckpointResolution, CommentAnchor, CompiledLanguageOverrides, Config,
    DiffLineKind, DiffScopeSummary, DiffSet, FileAnalysis, FileDiff, FileStatus, Finding,
    GateVerdict, Hunk, HunkId, KeyAction, KeyCode, KeyStroke, LineNumberMode, MechanicalReason,
    ReviewComment, ReviewLane,
};

use crate::composer::{CommentComposer, CommentEntry, ComposerEvent, format_anchor_badge};
use crate::context::{
    ContextExpansionOutcome, HunkContextExpansion,
    next_hunk_context_expansion_with_compiled_overrides,
};
use crate::editor_handoff::{EditorHandoffError, EditorHandoffOutcome, EditorHandoffRequest};
use crate::highlight::{FileHighlights, build_file_highlights_with_compiled_overrides};
use crate::intraline::{FileIntralineDiff, build_file_intraline_diff};
use crate::keymap::{DispatchOutcome, KeyDispatcher, Keymap, key_event_to_stroke};
use crate::search::{SearchDirection, SearchInputEvent, SearchMatch, SearchState};
use crate::theme::ResolvedTheme;
use crate::ui::char_display_width;
use crate::verdict::{GateVerdictState, SessionSummary, VerdictSubmission};

/// Number of terminal columns shifted per `h` / `l` horizontal scroll step.
pub const HORIZONTAL_SCROLL_STEP: usize = 4;

/// Number of terminal columns adjusted per `>` / `<` sidebar resize step.
pub const SIDEBAR_RESIZE_STEP: u16 = 2;

/// Minimum allowed width (in terminal columns) for the file sidebar pane.
pub const SIDEBAR_MIN_WIDTH: u16 = diffvet_core::MIN_SIDEBAR_WIDTH;

/// Minimum width (in terminal columns) always reserved for the diff pane in split view.
pub const SIDEBAR_MIN_DIFF_WIDTH: u16 = 24;

/// Minimum total body width (in terminal columns) required to display the sidebar and diff
/// pane side-by-side. Below this threshold, the layout falls back to showing only the focused pane.
pub const SIDEBAR_MIN_SPLIT_WIDTH: u16 = 46;

/// Returns the horizontal gap (in terminal columns) placed between the sidebar and diff pane.
#[must_use]
pub const fn sidebar_pane_gap(total_width: u16) -> u16 {
    if total_width >= 85 { 2 } else { 1 }
}

/// Returns the safe `(min, max)` sidebar width bounds for a terminal body of `total_width` columns,
/// or `None` when the terminal is too narrow (`< SIDEBAR_MIN_SPLIT_WIDTH`) for side-by-side panes.
#[must_use]
pub fn sidebar_width_bounds(total_width: u16) -> Option<(u16, u16)> {
    if total_width < SIDEBAR_MIN_SPLIT_WIDTH {
        return None;
    }
    let gap = sidebar_pane_gap(total_width);
    let max_width = total_width
        .saturating_sub(gap)
        .saturating_sub(SIDEBAR_MIN_DIFF_WIDTH);
    let min_width = SIDEBAR_MIN_WIDTH.min(max_width);
    Some((min_width, max_width))
}

/// Computes the default responsive sidebar width for `total_width` columns (`24` cols at `80w`,
/// capped at `36` cols on wide terminals, and `0` in ultra-narrow mode).
#[must_use]
pub fn default_sidebar_width(total_width: u16) -> u16 {
    let Some((min_width, max_width)) = sidebar_width_bounds(total_width) else {
        return 0;
    };
    let proportional = total_width.saturating_mul(30) / 100;
    proportional.clamp(22, 36).clamp(min_width, max_width)
}

/// Computes the rendered sidebar width for `total_width`, honoring visibility and optional
/// user-adjusted width while clamping cleanly to safe terminal bounds.
#[must_use]
pub fn compute_sidebar_width(
    total_width: u16,
    show_sidebar: bool,
    preferred_width: Option<u16>,
) -> u16 {
    if !show_sidebar {
        return 0;
    }
    let Some((min_width, max_width)) = sidebar_width_bounds(total_width) else {
        return 0;
    };
    match preferred_width {
        Some(width) => width.clamp(min_width, max_width),
        None => default_sidebar_width(total_width),
    }
}

/// Inputs required to launch an interactive `diffvet review` TUI session.
#[derive(Debug, Clone)]
pub struct ReviewSessionInput {
    /// Normalized diff set loaded from working tree, staged index, commit range, or checkpoint delta.
    pub diff: DiffSet,
    /// Deterministic analysis report containing smell findings, risk lanes, and Review Budget metrics.
    pub report: AnalysisReport,
    /// Layered resolved configuration (`[ui]`, `[theme]`, `[keybindings]`, `[output]`, etc.).
    pub config: Config,
    /// Optional round-2 checkpoint resolution checklist when launched with `--since-last`.
    pub checkpoint_resolution: Option<CheckpointResolution>,
}

impl ReviewSessionInput {
    /// Creates a new [`ReviewSessionInput`] without checkpoint resolution metadata.
    #[must_use]
    pub const fn new(diff: DiffSet, report: AnalysisReport, config: Config) -> Self {
        Self {
            diff,
            report,
            config,
            checkpoint_resolution: None,
        }
    }

    /// Attaches round-2 [`CheckpointResolution`] metadata for `--since-last` sessions.
    #[must_use]
    pub fn with_checkpoint_resolution(mut self, resolution: CheckpointResolution) -> Self {
        self.checkpoint_resolution = Some(resolution);
        self
    }
}

/// Exit outcome returned when an interactive review TUI session ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewOutcome {
    /// Reviewer exited the session without emitting a gate verdict.
    Quit,
    /// Reviewer confirmed a gate verdict (`REQUEST_CHANGES` or `APPROVE`) ready for dispatch.
    Submitted(Box<VerdictSubmission>),
}

/// Active focus pane in the two-column review layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusPane {
    /// Risk-grouped file sidebar on the left.
    Sidebar,
    /// Line-numbered diff viewer on the right.
    Diff,
}

/// Modal overlay currently displayed on top of the main review layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveOverlay {
    /// No modal overlay is active.
    None,
    /// Dynamic `?` keybindings help overlay.
    Help {
        /// Vertical line scroll offset inside the help overlay.
        scroll: usize,
    },
    /// Lightweight inline/modal comment composer (`c`).
    Comment,
    /// Scrollable Round-2 `--since-last` checkpoint resolution checklist (`r`).
    Round2Checklist {
        /// Top visible row index inside the checklist list.
        scroll: usize,
        /// Highlighted checklist item index (`0..total_items`).
        selected: usize,
    },
    /// Gate Verdict review summary & compiled prompt preview modal (`v`).
    GateVerdict,
}

/// Lightweight per-hunk review progress state shared across the header, sidebar, and diff pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HunkReviewState {
    /// Hunk has not yet been reviewed.
    #[default]
    Unreviewed,
    /// Hunk was approved/cleared.
    Approved,
    /// Hunk has reviewer comments or kept/flagged smells attached.
    Commented,
}

/// Reviewer triage state for an automated smell [`Finding`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SmellTriageState {
    /// Not yet triaged by the reviewer (excluded from agent prompt unless explicitly kept).
    #[default]
    Pending,
    /// Kept / flagged (`f`) — included in compiled `REQUEST_CHANGES` agent feedback.
    Kept,
    /// Dismissed (`d`) as intentional or false positive — rendered faded/collapsed inline.
    Dismissed,
}

/// Visual entry in the risk-grouped sidebar list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarRow {
    /// Section header for a [`ReviewLane`] (`Flagged`, `Core Logic`, or `Mechanical`).
    LaneHeader {
        /// Lane represented by this section.
        lane: ReviewLane,
        /// Number of files belonging to this lane.
        file_count: usize,
        /// Whether files in this lane are currently hidden (e.g., Mechanical toggled off).
        collapsed: bool,
    },
    /// Selectable file entry pointing to an index in [`AnalysisReport::files`].
    File {
        /// Index into [`AnalysisReport::files`].
        analysis_index: usize,
    },
}

/// A single rendered row inside the diff pane.
///
/// Structured explicitly so future issues (#17 syntax highlighting & gutter, #18 Vim navigation
/// & search) can attach styled spans or markers per row cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffRow {
    /// Unified diff hunk header (`@@ -a,b +c,d @@ section`) with lane, progress, and fold state.
    HunkHeader {
        /// Index into [`FileDiff::hunks`] / [`FileAnalysis::hunks`].
        hunk_index: usize,
        /// Stable deterministic [`HunkId`].
        hunk_id: HunkId,
        /// Risk lane assigned to this hunk.
        lane: ReviewLane,
        /// Full unified diff hunk header line.
        header: String,
        /// Number of added lines in this hunk.
        additions: usize,
        /// Number of removed lines in this hunk.
        deletions: usize,
        /// Mechanical reason if this hunk matched a mechanical classifier.
        mechanical_reason: Option<MechanicalReason>,
        /// Number of active findings anchored to this hunk.
        finding_count: usize,
        /// Number of human comments anchored to this hunk.
        comment_count: usize,
        /// Whether this hunk body is currently folded/collapsed.
        collapsed: bool,
        /// Number of diff lines hidden while `collapsed` is `true`.
        hidden_line_count: usize,
        /// Active on-demand context expansion label, if expanded (`e`).
        expanded_label: Option<String>,
    },
    /// Surrounding source line expanded on-demand (`e`) outside the original diff hunk.
    ExpandedContext {
        /// Enclosing hunk index.
        hunk_index: usize,
        /// 1-based line number in the old file, if applicable.
        old_line_no: Option<u32>,
        /// 1-based line number in the new file, if applicable.
        new_line_no: Option<u32>,
        /// Raw source line text without trailing newline.
        content: String,
    },
    /// Individual diff line with exact old/new line coordinates.
    DiffLine {
        /// Enclosing hunk index.
        hunk_index: usize,
        /// Index into [`diffvet_core::Hunk::lines`].
        line_index: usize,
        /// Line kind (`Context`, `Added`, or `Removed`).
        kind: DiffLineKind,
        /// 1-based line number in the old file, if present.
        old_line_no: Option<u32>,
        /// 1-based line number in the new file, if present.
        new_line_no: Option<u32>,
        /// Raw line content without diff prefix or trailing newline.
        content: String,
    },
    /// Compact inline smell finding banner anchored to a line or hunk.
    InlineFinding {
        /// Enclosing hunk index, if anchored to a specific hunk.
        hunk_index: Option<usize>,
        /// Index into [`AnalysisReport::findings`].
        finding_index: usize,
    },
    /// Reviewer-authored inline comment anchored to a line, hunk, or file.
    InlineComment {
        /// Enclosing hunk index, if anchored inside a specific hunk.
        hunk_index: Option<usize>,
        /// Stable comment ID matching [`CommentEntry::id`].
        comment_id: usize,
    },
    /// Informational row for binary, empty, or pure-rename files with zero hunks.
    Notice(String),
}

/// Scroll, cursor, and row buffer state for the active file in the diff pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffViewState {
    /// Flattened display rows for the currently selected file.
    pub rows: Vec<DiffRow>,
    /// Row indices of every [`DiffRow::HunkHeader`] in `rows`.
    pub hunk_header_rows: Vec<usize>,
    /// Active cursor row index within `rows`.
    pub cursor: usize,
    /// Top visible row index within `rows`.
    pub scroll_offset: usize,
    /// Horizontal scroll column offset (in display cells) for long unwrapped diff lines.
    pub horizontal_scroll: usize,
    /// Last rendered inner viewport height (in rows).
    pub viewport_height: usize,
    /// Last rendered inner code content width (in terminal cells, excluding gutter and signifier).
    pub viewport_content_width: usize,
    /// Maximum sanitized display width across code/context rows in the active file.
    pub max_content_width: usize,
    /// Maximum old-file line number in the active file (for gutter column sizing).
    pub max_old_line_no: u32,
    /// Maximum new-file line number in the active file (for gutter column sizing).
    pub max_new_line_no: u32,
}

impl Default for DiffViewState {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            hunk_header_rows: Vec::new(),
            cursor: 0,
            scroll_offset: 0,
            horizontal_scroll: 0,
            viewport_height: 20,
            viewport_content_width: 60,
            max_content_width: 0,
            max_old_line_no: 0,
            max_new_line_no: 0,
        }
    }
}

impl DiffViewState {
    /// Builds a fresh [`DiffViewState`] for `file_analysis` and its corresponding `file_diff`
    /// with default (uncollapsed, unexpanded, uncommented) display state.
    #[must_use]
    pub fn for_file(
        file_analysis: &FileAnalysis,
        file_diff: &FileDiff,
        findings: &[Finding],
        viewport_height: usize,
    ) -> Self {
        Self::for_file_with_state(
            file_analysis,
            file_diff,
            findings,
            &HashSet::new(),
            &HashMap::new(),
            &[],
            viewport_height,
        )
    }

    /// Builds a [`DiffViewState`] incorporating collapsed hunks, on-demand expanded context,
    /// and inline reviewer comments.
    #[must_use]
    pub fn for_file_with_state(
        file_analysis: &FileAnalysis,
        file_diff: &FileDiff,
        findings: &[Finding],
        collapsed_hunks: &HashSet<HunkId>,
        expanded_contexts: &HashMap<HunkId, HunkContextExpansion>,
        comments: &[CommentEntry],
        viewport_height: usize,
    ) -> Self {
        let mut rows = Vec::new();
        let mut hunk_header_rows = Vec::new();
        let mut max_old_line_no = 0u32;
        let mut max_new_line_no = 0u32;

        // Surface file-level comments at the top of the file diff.
        for entry in comments {
            if matches!(
                &entry.comment.anchor,
                CommentAnchor::File { path } if path == &file_analysis.path
            ) {
                rows.push(DiffRow::InlineComment {
                    hunk_index: None,
                    comment_id: entry.id,
                });
            }
        }

        // Surface file-level findings without a specific HunkId at the top of the diff.
        for &finding_index in &file_analysis.finding_indices {
            if let Some(finding) = findings.get(finding_index) {
                if finding.hunk_id.is_none() {
                    rows.push(DiffRow::InlineFinding {
                        hunk_index: None,
                        finding_index,
                    });
                }
            }
        }

        if file_diff.hunks.is_empty() {
            let notice = match file_diff.status {
                FileStatus::Binary => "Binary file changed — text diff preview unavailable.",
                FileStatus::Renamed => "File renamed without content changes.",
                FileStatus::Added => "New empty file added (0 changed lines).",
                FileStatus::Deleted => "Empty file deleted (0 changed lines).",
                FileStatus::Modified => "Metadata or mode-only change (0 text hunks).",
            };
            rows.push(DiffRow::Notice(notice.to_owned()));
        } else {
            let file_hunk_comments =
                partition_file_comments_by_hunk(&file_analysis.path, &file_diff.hunks, comments);

            for (hunk_idx, hunk) in file_diff.hunks.iter().enumerate() {
                let hunk_analysis = file_analysis.hunks.get(hunk_idx);
                let lane = hunk_analysis.map_or(file_analysis.lane, |h| h.lane);
                let additions = hunk_analysis.map_or_else(|| hunk.additions(), |h| h.additions);
                let deletions = hunk_analysis.map_or_else(|| hunk.deletions(), |h| h.deletions);
                let mechanical_reason = hunk_analysis.and_then(|h| h.mechanical_reason);
                let hunk_finding_indices: &[usize] =
                    hunk_analysis.map_or(&[], |h| h.finding_indices.as_slice());

                let collapsed = collapsed_hunks.contains(&hunk.id);
                let expansion = expanded_contexts.get(&hunk.id);
                let hunk_comments = &file_hunk_comments[hunk_idx];

                // Track line numbers even when collapsed so gutter width never jitters on fold/unfold.
                for line in &hunk.lines {
                    if let Some(old_no) = line.old_line_no {
                        max_old_line_no = max_old_line_no.max(old_no);
                    }
                    if let Some(new_no) = line.new_line_no {
                        max_new_line_no = max_new_line_no.max(new_no);
                    }
                }

                hunk_header_rows.push(rows.len());
                rows.push(DiffRow::HunkHeader {
                    hunk_index: hunk_idx,
                    hunk_id: hunk.id.clone(),
                    lane,
                    header: hunk.header.clone(),
                    additions,
                    deletions,
                    mechanical_reason,
                    finding_count: hunk_finding_indices.len(),
                    comment_count: hunk_comments.total_count(),
                    collapsed,
                    hidden_line_count: hunk.lines.len(),
                    expanded_label: expansion.map(|e| e.label.clone()),
                });

                if !collapsed {
                    append_expanded_hunk_body(
                        hunk_idx,
                        hunk,
                        hunk_finding_indices,
                        findings,
                        hunk_comments,
                        expansion,
                        &mut rows,
                        &mut max_old_line_no,
                        &mut max_new_line_no,
                    );
                }
            }
        }

        let max_content_width = compute_max_content_width(&rows);

        Self {
            rows,
            hunk_header_rows,
            cursor: 0,
            scroll_offset: 0,
            horizontal_scroll: 0,
            viewport_height: viewport_height.max(1),
            viewport_content_width: 60,
            max_content_width,
            max_old_line_no,
            max_new_line_no,
        }
    }

    /// Updates the cached viewport height from the latest layout pass without clobbering
    /// explicit `zz` / `zt` / `zb` viewport alignment when height is unchanged.
    pub fn set_viewport_height(&mut self, height: usize) {
        let next = height.max(1);
        if next == self.viewport_height {
            return;
        }
        self.viewport_height = next;
        self.clamp_scroll_strict();
    }

    /// Updates the cached inner code content width (in cells) and clamps horizontal scroll.
    pub fn set_viewport_content_width(&mut self, width: usize) {
        self.viewport_content_width = width.max(1);
        self.horizontal_scroll = self.horizontal_scroll.min(self.max_horizontal_scroll());
    }

    /// Returns the maximum valid [`Self::horizontal_scroll`] offset for the active file.
    #[must_use]
    pub fn max_horizontal_scroll(&self) -> usize {
        self.max_content_width
            .saturating_sub(self.viewport_content_width)
    }

    /// Scrolls horizontally left by `count * HORIZONTAL_SCROLL_STEP` columns (`h`).
    pub fn scroll_left(&mut self, count: usize) {
        let cols = count.max(1).saturating_mul(HORIZONTAL_SCROLL_STEP);
        self.horizontal_scroll = self.horizontal_scroll.saturating_sub(cols);
    }

    /// Scrolls horizontally right by `count * HORIZONTAL_SCROLL_STEP` columns (`l`).
    pub fn scroll_right(&mut self, count: usize) {
        let cols = count.max(1).saturating_mul(HORIZONTAL_SCROLL_STEP);
        self.horizontal_scroll = self
            .horizontal_scroll
            .saturating_add(cols)
            .min(self.max_horizontal_scroll());
    }

    /// Resets horizontal scroll to column 0 (`0`).
    pub fn scroll_line_start(&mut self) {
        self.horizontal_scroll = 0;
    }

    /// Scrolls horizontally so the end of the cursor line (or longest line if the cursor line
    /// already fits) is visible at the right edge of the viewport (`$`).
    pub fn scroll_line_end(&mut self) {
        let cursor_width = self
            .rows
            .get(self.cursor)
            .and_then(row_code_content)
            .map_or(0, sanitized_display_width);
        let target = if cursor_width > self.viewport_content_width {
            cursor_width.saturating_sub(self.viewport_content_width)
        } else {
            self.max_horizontal_scroll()
        };
        self.horizontal_scroll = target.min(self.max_horizontal_scroll());
    }

    /// Adjusts [`Self::horizontal_scroll`] only if the byte range `start_byte..end_byte` on
    /// `row_index` lies outside the currently visible horizontal window.
    pub fn ensure_byte_span_visible(
        &mut self,
        row_index: usize,
        start_byte: usize,
        end_byte: usize,
    ) {
        let Some(content) = self.rows.get(row_index).and_then(row_code_content) else {
            return;
        };
        let clamped_start = start_byte.min(content.len());
        let clamped_end = end_byte.clamp(clamped_start, content.len());
        if !content.is_char_boundary(clamped_start) || !content.is_char_boundary(clamped_end) {
            return;
        }
        let start_col = sanitized_display_width(&content[..clamped_start]);
        let span_width = sanitized_display_width(&content[clamped_start..clamped_end]).max(1);
        let end_col = start_col.saturating_add(span_width);
        let vw = self.viewport_content_width.max(1);

        let line_width = sanitized_display_width(content);
        let effective_right = if self.horizontal_scroll.saturating_add(vw) < line_width {
            self.horizontal_scroll.saturating_add(vw.saturating_sub(1))
        } else {
            self.horizontal_scroll.saturating_add(vw)
        };

        if start_col < self.horizontal_scroll {
            let fits_from_zero = if line_width > vw {
                end_col <= vw.saturating_sub(1)
            } else {
                end_col <= vw
            };
            self.horizontal_scroll = if fits_from_zero {
                0
            } else {
                start_col.saturating_sub(4)
            };
        } else if end_col > effective_right {
            self.horizontal_scroll = end_col
                .saturating_add(4)
                .saturating_sub(vw)
                .min(self.max_horizontal_scroll());
        }
    }

    /// Centers the viewport vertically around the cursor row (`zz`).
    pub fn center_cursor(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        let vh = self.viewport_height.max(1);
        let max_scroll = self.rows.len().saturating_sub(vh);
        self.scroll_offset = self.cursor.saturating_sub(vh / 2).min(max_scroll);
    }

    /// Aligns the cursor row to the top of the viewport (`zt`).
    pub fn align_cursor_top(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        let vh = self.viewport_height.max(1);
        let max_scroll = self.rows.len().saturating_sub(vh);
        self.scroll_offset = self.cursor.min(max_scroll);
    }

    /// Aligns the cursor row to the bottom of the viewport (`zb`).
    pub fn align_cursor_bottom(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        let vh = self.viewport_height.max(1);
        let max_scroll = self.rows.len().saturating_sub(vh);
        self.scroll_offset = self
            .cursor
            .saturating_add(1)
            .saturating_sub(vh)
            .min(max_scroll);
    }

    /// Scrolls both cursor and viewport down by `step` rows (used by `Ctrl+d` / `Ctrl+f`).
    pub fn page_scroll_down(&mut self, step: usize) {
        if self.rows.is_empty() {
            return;
        }
        let max_idx = self.rows.len().saturating_sub(1);
        let max_scroll = self.rows.len().saturating_sub(self.viewport_height.max(1));
        self.cursor = self.cursor.saturating_add(step).min(max_idx);
        self.scroll_offset = self.scroll_offset.saturating_add(step).min(max_scroll);
        self.ensure_cursor_visible();
    }

    /// Scrolls both cursor and viewport up by `step` rows (used by `Ctrl+u` / `Ctrl+b`).
    pub fn page_scroll_up(&mut self, step: usize) {
        if self.rows.is_empty() {
            return;
        }
        self.cursor = self.cursor.saturating_sub(step);
        self.scroll_offset = self.scroll_offset.saturating_sub(step);
        self.ensure_cursor_visible();
    }

    fn clamp_scroll_strict(&mut self) {
        if self.rows.is_empty() {
            self.cursor = 0;
            self.scroll_offset = 0;
            return;
        }
        let max_idx = self.rows.len().saturating_sub(1);
        self.cursor = self.cursor.min(max_idx);
        let vh = self.viewport_height.max(1);
        let max_scroll = self.rows.len().saturating_sub(vh);
        if self.cursor < self.scroll_offset {
            self.scroll_offset = self.cursor;
        } else if self.cursor >= self.scroll_offset.saturating_add(vh) {
            self.scroll_offset = self.cursor.saturating_add(1).saturating_sub(vh);
        }
        self.scroll_offset = self.scroll_offset.min(max_scroll);
    }

    /// Returns the index of the hunk containing the current cursor row, if any.
    #[must_use]
    pub fn active_hunk_index(&self) -> Option<usize> {
        match self.rows.get(self.cursor)? {
            DiffRow::HunkHeader { hunk_index, .. }
            | DiffRow::DiffLine { hunk_index, .. }
            | DiffRow::ExpandedContext { hunk_index, .. } => Some(*hunk_index),
            DiffRow::InlineFinding { hunk_index, .. }
            | DiffRow::InlineComment { hunk_index, .. } => *hunk_index,
            DiffRow::Notice(_) => None,
        }
    }

    /// Moves the cursor down by `count` rows and adjusts scroll offset smoothly.
    pub fn move_down(&mut self, count: usize) {
        if self.rows.is_empty() {
            return;
        }
        let max_idx = self.rows.len().saturating_sub(1);
        self.cursor = self.cursor.saturating_add(count).min(max_idx);
        self.ensure_cursor_visible();
    }

    /// Moves the cursor up by `count` rows and adjusts scroll offset smoothly.
    pub fn move_up(&mut self, count: usize) {
        if self.rows.is_empty() {
            return;
        }
        self.cursor = self.cursor.saturating_sub(count);
        self.ensure_cursor_visible();
    }

    /// Jumps to the first row of the diff.
    pub fn jump_top(&mut self) {
        self.cursor = 0;
        self.scroll_offset = 0;
    }

    /// Jumps to the final row of the diff.
    pub fn jump_bottom(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        self.cursor = self.rows.len().saturating_sub(1);
        self.ensure_cursor_visible();
    }

    /// Jumps directly to `row_idx`, placing the row cleanly near the top if scrolling is needed.
    pub fn jump_to_row(&mut self, row_idx: usize) {
        if self.rows.is_empty() {
            return;
        }
        let max_idx = self.rows.len().saturating_sub(1);
        self.cursor = row_idx.min(max_idx);
        let vh = self.viewport_height.max(1);
        let max_scroll = self.rows.len().saturating_sub(vh);
        if self.cursor < self.scroll_offset || self.cursor >= self.scroll_offset.saturating_add(vh)
        {
            self.scroll_offset = self.cursor.saturating_sub(1).min(max_scroll);
        } else {
            self.ensure_cursor_visible();
        }
    }

    /// Half-page scroll step derived from the current viewport height.
    #[must_use]
    pub fn half_page_step(&self) -> usize {
        (self.viewport_height / 2).max(1)
    }

    /// Full-page scroll step derived from the current viewport height.
    #[must_use]
    pub fn full_page_step(&self) -> usize {
        self.viewport_height.saturating_sub(2).max(1)
    }

    /// Keeps `cursor` inside the visible viewport with a subtle 2-row scrolloff margin.
    pub fn ensure_cursor_visible(&mut self) {
        if self.rows.is_empty() {
            self.cursor = 0;
            self.scroll_offset = 0;
            return;
        }

        let max_idx = self.rows.len().saturating_sub(1);
        self.cursor = self.cursor.min(max_idx);

        let vh = self.viewport_height.max(1);
        let max_scroll = self.rows.len().saturating_sub(vh);
        let margin = (vh / 4).min(2);

        if self.cursor < self.scroll_offset.saturating_add(margin) {
            self.scroll_offset = self.cursor.saturating_sub(margin);
        } else {
            let bottom_limit = self
                .scroll_offset
                .saturating_add(vh)
                .saturating_sub(margin.saturating_add(1));
            if self.cursor > bottom_limit {
                self.scroll_offset = self
                    .cursor
                    .saturating_add(margin.saturating_add(1))
                    .saturating_sub(vh);
            }
        }

        self.scroll_offset = self.scroll_offset.min(max_scroll);
    }
}

/// Complete interactive TUI state machine for `diffvet review`.
#[derive(Debug)]
pub struct AppState {
    diff: DiffSet,
    report: AnalysisReport,
    config: Config,
    theme: ResolvedTheme,
    keymap: Keymap,
    dispatcher: KeyDispatcher,
    suppress_repeat_stroke: Option<KeyStroke>,
    checkpoint_resolution: Option<CheckpointResolution>,
    focus: FocusPane,
    show_sidebar: bool,
    sidebar_width: Option<u16>,
    layout_body_width: u16,
    show_mechanical: bool,
    line_number_mode: LineNumberMode,
    compiled_language_overrides: CompiledLanguageOverrides,
    highlight_cache: HashMap<usize, FileHighlights>,
    intraline_cache: HashMap<usize, FileIntralineDiff>,
    selected_file_idx: Option<usize>,
    sidebar_rows: Vec<SidebarRow>,
    sidebar_label_specs: Vec<crate::ui::sidebar::FileLabelSpec>,
    sidebar_scroll: usize,
    sidebar_viewport_height: usize,
    hunk_states: HashMap<HunkId, HunkReviewState>,
    collapsed_hunks: HashSet<HunkId>,
    smell_states: Vec<SmellTriageState>,
    comments: Vec<CommentEntry>,
    next_comment_id: usize,
    expanded_contexts: HashMap<HunkId, HunkContextExpansion>,
    visited_files: HashSet<usize>,
    diff_view: DiffViewState,
    search: SearchState,
    overlay: ActiveOverlay,
    composer: Option<CommentComposer>,
    pending_editor_handoff: Option<EditorHandoffRequest>,
    gate_verdict: Option<GateVerdictState>,
    status_message: Option<String>,
    should_quit: bool,
    outcome: Option<ReviewOutcome>,
    started_at: Instant,
    elapsed_override: Option<Duration>,
}

fn summarize_analyzer_warnings(report: &AnalysisReport) -> Option<String> {
    let warnings: Vec<&diffvet_core::AnalyzerDiagnostic> = report
        .analyzer_diagnostics
        .iter()
        .filter(|d| d.level == diffvet_core::AnalyzerDiagnosticLevel::Warn)
        .collect();
    let first = warnings.first()?;
    if warnings.len() == 1 {
        Some(format!("Warning: {}", first.message))
    } else {
        Some(format!(
            "{} analyzer warnings (first: {})",
            warnings.len(),
            first.message
        ))
    }
}

impl AppState {
    /// Initializes a new [`AppState`] from [`ReviewSessionInput`].
    #[must_use]
    pub fn new(input: ReviewSessionInput) -> Self {
        let theme = ResolvedTheme::from_config(&input.config.theme);
        let keymap = Keymap::from_config(&input.config.keybindings);

        let mut hunk_states = HashMap::new();
        for file in &input.report.files {
            for hunk in &file.hunks {
                hunk_states.insert(hunk.hunk_id.clone(), HunkReviewState::Unreviewed);
            }
        }

        let smell_states = vec![SmellTriageState::Pending; input.report.findings.len()];
        let sidebar_rows = build_sidebar_rows(&input.report, true);
        let sidebar_label_specs = crate::ui::sidebar::build_file_label_specs(&input.report.files);
        let line_number_mode = input.config.ui.line_numbers;
        let compiled_language_overrides = input.config.languages.compile_overrides();
        let show_sidebar = input.config.ui.show_sidebar;
        let sidebar_width = input.config.ui.sidebar_width;
        let initial_status_message = summarize_analyzer_warnings(&input.report);
        let mut state = Self {
            diff: input.diff,
            report: input.report,
            config: input.config,
            theme,
            keymap,
            dispatcher: KeyDispatcher::new(),
            suppress_repeat_stroke: None,
            checkpoint_resolution: input.checkpoint_resolution,
            focus: FocusPane::Diff,
            show_sidebar,
            sidebar_width,
            layout_body_width: 80,
            show_mechanical: true,
            line_number_mode,
            compiled_language_overrides,
            highlight_cache: HashMap::new(),
            intraline_cache: HashMap::new(),
            selected_file_idx: None,
            sidebar_rows,
            sidebar_label_specs,
            sidebar_scroll: 0,
            sidebar_viewport_height: 20,
            hunk_states,
            collapsed_hunks: HashSet::new(),
            smell_states,
            comments: Vec::new(),
            next_comment_id: 1,
            expanded_contexts: HashMap::new(),
            visited_files: HashSet::new(),
            diff_view: DiffViewState::default(),
            search: SearchState::new(),
            overlay: ActiveOverlay::None,
            composer: None,
            pending_editor_handoff: None,
            gate_verdict: None,
            status_message: initial_status_message,
            should_quit: false,
            outcome: None,
            started_at: Instant::now(),
            elapsed_override: None,
        };

        if let Some(first_visible) = state.visible_file_indices().first().copied() {
            state.select_file_by_analysis_index(first_visible);
        }

        state
    }

    /// Returns the underlying [`DiffSet`].
    #[must_use]
    pub const fn diff(&self) -> &DiffSet {
        &self.diff
    }

    /// Returns the deterministic [`AnalysisReport`].
    #[must_use]
    pub const fn report(&self) -> &AnalysisReport {
        &self.report
    }

    /// Returns the resolved [`Config`].
    #[must_use]
    pub const fn config(&self) -> &Config {
        &self.config
    }

    /// Returns the active [`ResolvedTheme`].
    #[must_use]
    pub const fn theme(&self) -> &ResolvedTheme {
        &self.theme
    }

    /// Returns the active resolved [`Keymap`].
    #[must_use]
    pub const fn keymap(&self) -> &Keymap {
        &self.keymap
    }

    /// Returns the multi-key chord [`KeyDispatcher`].
    #[must_use]
    pub const fn dispatcher(&self) -> &KeyDispatcher {
        &self.dispatcher
    }

    /// Returns the active in-diff [`SearchState`].
    #[must_use]
    pub const fn search(&self) -> &SearchState {
        &self.search
    }

    /// Returns round-2 [`CheckpointResolution`] metadata when `--since-last` is active.
    #[must_use]
    pub const fn checkpoint_resolution(&self) -> Option<&CheckpointResolution> {
        self.checkpoint_resolution.as_ref()
    }

    /// Returns which pane currently has input focus.
    #[must_use]
    pub const fn focus(&self) -> FocusPane {
        self.focus
    }

    /// Returns whether the file sidebar pane is currently visible.
    #[must_use]
    pub const fn show_sidebar(&self) -> bool {
        self.show_sidebar
    }

    /// Returns the user-adjusted or configured sidebar width in columns, if explicitly set.
    #[must_use]
    pub const fn sidebar_width(&self) -> Option<u16> {
        self.sidebar_width
    }

    /// Returns the last recorded horizontal layout body width (in terminal columns).
    #[must_use]
    pub const fn layout_body_width(&self) -> u16 {
        self.layout_body_width
    }

    /// Updates the cached horizontal layout body width from the latest render pass.
    pub fn set_layout_body_width(&mut self, width: u16) {
        self.layout_body_width = width;
    }

    /// Computes the clamped sidebar width (in columns) for a body area of `total_width` columns.
    #[must_use]
    pub fn effective_sidebar_width(&self, total_width: u16) -> u16 {
        compute_sidebar_width(total_width, self.show_sidebar, self.sidebar_width)
    }

    /// Toggles visibility of the file sidebar pane, moving focus to [`FocusPane::Diff`] when
    /// hiding a focused sidebar and preserving any user-adjusted width across toggles.
    ///
    /// On ultra-narrow terminals (`< SIDEBAR_MIN_SPLIT_WIDTH` columns) where only the focused
    /// pane renders at once, toggling the sidebar on also moves focus to [`FocusPane::Sidebar`]
    /// so the sidebar appears immediately.
    pub fn toggle_sidebar(&mut self) {
        if self.layout_body_width < SIDEBAR_MIN_SPLIT_WIDTH {
            if self.show_sidebar && self.focus == FocusPane::Sidebar {
                self.show_sidebar = false;
                self.focus = FocusPane::Diff;
                let toggle_key = self.keymap.binding_label(KeyAction::ToggleSidebar);
                self.status_message =
                    Some(format!("Sidebar hidden (press `{toggle_key}` to show)"));
            } else {
                self.show_sidebar = true;
                self.focus = FocusPane::Sidebar;
                self.status_message = Some("Sidebar shown".to_owned());
            }
            return;
        }

        self.show_sidebar = !self.show_sidebar;
        if self.show_sidebar {
            self.status_message = Some("Sidebar shown".to_owned());
        } else {
            if self.focus == FocusPane::Sidebar {
                self.focus = FocusPane::Diff;
            }
            let toggle_key = self.keymap.binding_label(KeyAction::ToggleSidebar);
            self.status_message = Some(format!("Sidebar hidden (press `{toggle_key}` to show)"));
        }
    }

    /// Moves input focus to the file sidebar pane, automatically showing it if currently hidden.
    pub fn focus_sidebar(&mut self) {
        if !self.show_sidebar {
            self.show_sidebar = true;
            self.status_message = Some("Sidebar shown".to_owned());
        }
        self.focus = FocusPane::Sidebar;
    }

    /// Widens the file sidebar pane by `steps * SIDEBAR_RESIZE_STEP` columns, clamped to safe bounds.
    pub fn grow_sidebar(&mut self, steps: usize) {
        self.resize_sidebar(steps, true);
    }

    /// Narrows the file sidebar pane by `steps * SIDEBAR_RESIZE_STEP` columns, clamped to safe bounds.
    pub fn shrink_sidebar(&mut self, steps: usize) {
        self.resize_sidebar(steps, false);
    }

    fn resize_sidebar(&mut self, steps: usize, grow: bool) {
        if !self.show_sidebar {
            let toggle_key = self.keymap.binding_label(KeyAction::ToggleSidebar);
            self.status_message = Some(format!("Sidebar hidden (press `{toggle_key}` to show)"));
            return;
        }

        let Some((min_width, max_width)) = sidebar_width_bounds(self.layout_body_width) else {
            self.status_message = Some("Terminal too narrow to resize sidebar".to_owned());
            return;
        };

        let current = self.effective_sidebar_width(self.layout_body_width);
        let delta = u16::try_from(steps.max(1))
            .unwrap_or(u16::MAX)
            .saturating_mul(SIDEBAR_RESIZE_STEP);
        let next = if grow {
            current.saturating_add(delta)
        } else {
            current.saturating_sub(delta)
        }
        .clamp(min_width, max_width);

        if next != current {
            self.sidebar_width = Some(next);
        }
        self.status_message = Some(if grow && next == max_width {
            format!("Sidebar width: {next} cols (max)")
        } else if !grow && next == min_width {
            format!("Sidebar width: {next} cols (min)")
        } else {
            format!("Sidebar width: {next} cols")
        });
    }

    /// Returns whether files in the `Mechanical` lane are currently expanded/visible.
    #[must_use]
    pub const fn show_mechanical(&self) -> bool {
        self.show_mechanical
    }

    /// Returns the active diff pane [`LineNumberMode`] (initialized from `[ui].line_numbers`
    /// and toggleable live via [`KeyAction::ToggleLineNumbers`]).
    #[must_use]
    pub const fn line_number_mode(&self) -> LineNumberMode {
        self.line_number_mode
    }

    /// Sets the active diff pane [`LineNumberMode`].
    pub fn set_line_number_mode(&mut self, mode: LineNumberMode) {
        self.line_number_mode = mode;
    }

    /// Cycles the active diff pane line-number gutter mode (`hybrid` -> `absolute` -> `relative`
    /// -> `off` -> `hybrid`) and reports the new mode in the status bar.
    pub fn cycle_line_number_mode(&mut self) {
        self.line_number_mode = self.line_number_mode.next();
        self.status_message = Some(format!("Line numbers: {}", self.line_number_mode));
    }

    /// Returns cached Tree-sitter syntax highlights for the currently selected file when
    /// `[ui].syntax_highlighting` is enabled.
    #[must_use]
    pub fn selected_file_highlights(&self) -> Option<&FileHighlights> {
        if !self.config.ui.syntax_highlighting {
            return None;
        }
        let analysis = self.selected_file_analysis()?;
        self.highlight_cache.get(&analysis.file_index)
    }

    /// Returns cached intra-line token and delimiter-aware diff spans for the currently selected
    /// file when `[ui].intraline_diff` is enabled.
    #[must_use]
    pub fn selected_file_intraline(&self) -> Option<&FileIntralineDiff> {
        if !self.config.ui.intraline_diff {
            return None;
        }
        let analysis = self.selected_file_analysis()?;
        self.intraline_cache.get(&analysis.file_index)
    }

    /// Returns the active modal overlay state.
    #[must_use]
    pub const fn overlay(&self) -> ActiveOverlay {
        self.overlay
    }

    /// Returns the active [`CommentComposer`] when [`ActiveOverlay::Comment`] is open.
    #[must_use]
    pub const fn comment_composer(&self) -> Option<&CommentComposer> {
        self.composer.as_ref()
    }

    /// Returns `true` when the comment composer has requested an external `$EDITOR` handoff.
    #[must_use]
    pub const fn has_pending_editor_handoff(&self) -> bool {
        self.pending_editor_handoff.is_some()
    }

    /// Takes any pending [`EditorHandoffRequest`] queued by pressing `Ctrl+E` inside the comment
    /// composer so the terminal event loop can suspend the TUI and spawn `$VISUAL` / `$EDITOR`.
    pub fn take_pending_editor_handoff(&mut self) -> Option<EditorHandoffRequest> {
        self.pending_editor_handoff.take()
    }

    /// Applies the outcome of an external `$VISUAL` / `$EDITOR` handoff back into the active
    /// [`CommentComposer`], preserving the draft on errors or unchanged exits.
    pub fn apply_editor_handoff_result(
        &mut self,
        result: Result<EditorHandoffOutcome, EditorHandoffError>,
    ) {
        match result {
            Ok(EditorHandoffOutcome::Updated(body)) => {
                if let Some(composer) = self.composer.as_mut() {
                    composer.replace_body(&body);
                }
                self.status_message = Some("Loaded comment from external editor".to_owned());
            }
            Ok(EditorHandoffOutcome::Unchanged) => {
                self.status_message = Some("External editor closed with no changes".to_owned());
            }
            Err(err) => {
                self.status_message = Some(format!("Editor handoff failed: {err}"));
            }
        }
    }

    /// Returns the active [`GateVerdictState`] when [`ActiveOverlay::GateVerdict`] is open.
    #[must_use]
    pub const fn gate_verdict_state(&self) -> Option<&GateVerdictState> {
        self.gate_verdict.as_ref()
    }

    /// Returns the current transient status message, if any.
    #[must_use]
    pub fn status_message(&self) -> Option<&str> {
        self.status_message.as_deref()
    }

    /// Returns `true` when the user has requested to exit the TUI loop.
    #[must_use]
    pub const fn should_quit(&self) -> bool {
        self.should_quit
    }

    /// Returns a reference to the session [`ReviewOutcome`] once finalized.
    #[must_use]
    pub const fn outcome(&self) -> Option<&ReviewOutcome> {
        self.outcome.as_ref()
    }

    /// Consumes the state machine and returns the final [`ReviewOutcome`].
    #[must_use]
    pub fn into_outcome(self) -> ReviewOutcome {
        self.outcome.unwrap_or(ReviewOutcome::Quit)
    }

    /// Returns the index into [`AnalysisReport::files`] of the currently selected file.
    #[must_use]
    pub const fn selected_file_index(&self) -> Option<usize> {
        self.selected_file_idx
    }

    /// Returns the currently selected [`FileAnalysis`], if any.
    #[must_use]
    pub fn selected_file_analysis(&self) -> Option<&FileAnalysis> {
        self.selected_file_idx
            .and_then(|idx| self.report.files.get(idx))
    }

    /// Returns the currently selected [`FileDiff`], if any.
    #[must_use]
    pub fn selected_file_diff(&self) -> Option<&FileDiff> {
        let analysis = self.selected_file_analysis()?;
        self.diff.files.get(analysis.file_index)
    }

    /// Returns the current diff pane view state.
    #[must_use]
    pub const fn diff_view(&self) -> &DiffViewState {
        &self.diff_view
    }

    /// Returns mutable access to the diff pane view state (for layout viewport updates).
    pub fn diff_view_mut(&mut self) -> &mut DiffViewState {
        &mut self.diff_view
    }

    /// Returns the sidebar vertical scroll offset.
    #[must_use]
    pub const fn sidebar_scroll(&self) -> usize {
        self.sidebar_scroll
    }

    /// Returns cached filename-first / disambiguated-directory label specs indexed by `report.files`.
    #[must_use]
    pub(crate) fn sidebar_label_specs(&self) -> &[crate::ui::sidebar::FileLabelSpec] {
        &self.sidebar_label_specs
    }

    /// Updates the sidebar viewport height and keeps the selected row visible.
    pub fn set_sidebar_viewport_height(&mut self, height: usize) {
        self.sidebar_viewport_height = height.max(1);
        self.ensure_sidebar_selection_visible();
    }

    /// Overrides the elapsed session duration (useful for deterministic rendering tests).
    pub fn set_elapsed_override(&mut self, elapsed: Duration) {
        self.elapsed_override = Some(elapsed);
    }

    /// Returns the elapsed duration since the review session started.
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        self.elapsed_override
            .unwrap_or_else(|| self.started_at.elapsed())
    }

    /// Returns the current [`HunkReviewState`] for `hunk_id`.
    #[must_use]
    pub fn hunk_state(&self, hunk_id: &HunkId) -> HunkReviewState {
        self.hunk_states
            .get(hunk_id)
            .copied()
            .unwrap_or(HunkReviewState::Unreviewed)
    }

    /// Updates the [`HunkReviewState`] for `hunk_id`.
    pub fn set_hunk_state(&mut self, hunk_id: HunkId, state: HunkReviewState) {
        self.hunk_states.insert(hunk_id, state);
    }

    /// Returns `true` when `hunk_id` is currently collapsed/folded in the diff pane.
    #[must_use]
    pub fn is_hunk_collapsed(&self, hunk_id: &HunkId) -> bool {
        self.collapsed_hunks.contains(hunk_id)
    }

    /// Returns the triage disposition for the automated finding at `finding_index`.
    #[must_use]
    pub fn smell_state(&self, finding_index: usize) -> SmellTriageState {
        self.smell_states
            .get(finding_index)
            .copied()
            .unwrap_or(SmellTriageState::Pending)
    }

    /// Returns the count of automated smell findings currently marked [`SmellTriageState::Kept`].
    #[must_use]
    pub fn kept_smell_count(&self) -> usize {
        self.smell_states
            .iter()
            .filter(|&&s| s == SmellTriageState::Kept)
            .count()
    }

    /// Returns the count of automated smell findings currently marked [`SmellTriageState::Dismissed`].
    #[must_use]
    pub fn dismissed_smell_count(&self) -> usize {
        self.smell_states
            .iter()
            .filter(|&&s| s == SmellTriageState::Dismissed)
            .count()
    }

    /// Returns all automated smell findings kept/flagged by the reviewer for prompt compilation.
    #[must_use]
    pub fn kept_findings(&self) -> Vec<Finding> {
        self.report
            .findings
            .iter()
            .enumerate()
            .filter(|(idx, _)| self.smell_state(*idx) == SmellTriageState::Kept)
            .map(|(_, finding)| finding.clone())
            .collect()
    }

    /// Returns all reviewer-authored comments in creation order.
    #[must_use]
    pub fn comments(&self) -> &[CommentEntry] {
        &self.comments
    }

    /// Looks up a reviewer comment by its session [`CommentEntry::id`].
    #[must_use]
    pub fn comment_by_id(&self, id: usize) -> Option<&CommentEntry> {
        self.comments.iter().find(|entry| entry.id == id)
    }

    /// Returns the count of reviewer comments anchored to `path` (file, hunk, or line level).
    #[must_use]
    pub fn comment_count_for_file(&self, path: &Path) -> usize {
        self.comments
            .iter()
            .filter(|entry| entry.comment.anchor.path() == Some(path))
            .count()
    }

    /// Returns the active [`HunkContextExpansion`] for `hunk_id`, if expanded via `e`.
    #[must_use]
    pub fn expanded_context(&self, hunk_id: &HunkId) -> Option<&HunkContextExpansion> {
        self.expanded_contexts.get(hunk_id)
    }

    /// Returns the count of hunks across the diff that remain [`HunkReviewState::Unreviewed`].
    #[must_use]
    pub fn remaining_unreviewed_hunks(&self) -> usize {
        self.report
            .files
            .iter()
            .flat_map(|file| &file.hunks)
            .filter(|hunk| self.hunk_state(&hunk.hunk_id) == HunkReviewState::Unreviewed)
            .count()
    }

    /// Returns `(reviewed_hunks, total_hunks)` for `file`.
    #[must_use]
    pub fn file_progress(&self, file: &FileAnalysis) -> (usize, usize) {
        let total = file.hunks.len();
        let reviewed = file
            .hunks
            .iter()
            .filter(|hunk| self.hunk_state(&hunk.hunk_id) != HunkReviewState::Unreviewed)
            .count();
        (reviewed, total)
    }

    /// Builds a [`SessionSummary`] snapshot for the Gate Verdict summary card.
    #[must_use]
    pub fn session_summary(&self) -> SessionSummary {
        let total_files = self.report.files.len();
        let total_hunks = self.report.budget.total_hunks;
        let remaining = self.remaining_unreviewed_hunks();
        let hunks_reviewed = total_hunks.saturating_sub(remaining);

        let files_reviewed = self
            .report
            .files
            .iter()
            .enumerate()
            .filter(|(idx, file)| {
                if file.hunks.is_empty() {
                    self.visited_files.contains(idx)
                } else {
                    file.hunks
                        .iter()
                        .all(|h| self.hunk_state(&h.hunk_id) != HunkReviewState::Unreviewed)
                }
            })
            .count();

        let mechanical_files_collapsed = self
            .report
            .files
            .iter()
            .filter(|file| {
                file.lane == ReviewLane::Mechanical
                    && (!file.hunks.is_empty()
                        && file
                            .hunks
                            .iter()
                            .all(|h| self.hunk_state(&h.hunk_id) == HunkReviewState::Approved))
            })
            .count();

        let mechanical_hunks_collapsed = self
            .report
            .files
            .iter()
            .flat_map(|file| file.hunks.iter().map(move |h| (file.lane, h)))
            .filter(|&(file_lane, hunk)| {
                (file_lane == ReviewLane::Mechanical || hunk.lane == ReviewLane::Mechanical)
                    && self.hunk_state(&hunk.hunk_id) == HunkReviewState::Approved
            })
            .count();

        SessionSummary {
            files_reviewed,
            total_files,
            hunks_reviewed,
            total_hunks,
            elapsed: self.elapsed(),
            mechanical_files_collapsed,
            mechanical_hunks_collapsed,
            smells_kept: self.kept_smell_count(),
            smells_dismissed: self.dismissed_smell_count(),
            total_smells: self.report.findings.len(),
            comments_added: self.comments.len(),
        }
    }

    /// Returns the ordered list of visible file indices into [`AnalysisReport::files`] in
    /// sidebar display order (`Flagged` -> `Core Logic` -> `Mechanical`).
    #[must_use]
    pub fn visible_file_indices(&self) -> Vec<usize> {
        self.sidebar_rows
            .iter()
            .filter_map(|row| match row {
                SidebarRow::File { analysis_index } => Some(*analysis_index),
                SidebarRow::LaneHeader { .. } => None,
            })
            .collect()
    }

    /// Returns the cached risk-grouped sidebar rows (`Flagged`, `Core Logic`, `Mechanical`).
    #[must_use]
    pub fn sidebar_rows(&self) -> &[SidebarRow] {
        &self.sidebar_rows
    }

    /// Handles a raw Crossterm [`KeyEvent`].
    ///
    /// Ignores key-release events and suppresses OS/terminal key-repeat events on discrete
    /// triage/state-mutating actions (such as `a` approve hunk and `A` bulk approve) while
    /// preserving smooth key repeat for scrolling, navigation, and text editing.
    pub fn handle_key_event(&mut self, event: KeyEvent) {
        let is_repeat = event.kind == KeyEventKind::Repeat;
        if let Some(stroke) = key_event_to_stroke(event) {
            self.handle_key_stroke_with_repeat_at(stroke, is_repeat, Instant::now());
        }
    }

    /// Handles a normalized [`KeyStroke`] through the active overlay, search prompt, or keymap
    /// state machine at [`Instant::now`].
    pub fn handle_key_stroke(&mut self, stroke: KeyStroke) {
        self.handle_key_stroke_at(stroke, Instant::now());
    }

    /// Handles a normalized [`KeyStroke`] at explicit timestamp `now` (deterministic for tests).
    pub fn handle_key_stroke_at(&mut self, stroke: KeyStroke, now: Instant) {
        self.handle_key_stroke_with_repeat_at(stroke, false, now);
    }

    fn handle_key_stroke_with_repeat_at(
        &mut self,
        stroke: KeyStroke,
        is_repeat: bool,
        now: Instant,
    ) {
        if !is_repeat {
            self.suppress_repeat_stroke = None;
        }

        // `Ctrl+C` (without Alt/Shift) cancels inside the comment composer without killing the
        // session, and terminates cleanly everywhere else regardless of overlay or bindings.
        if stroke.modifiers.ctrl
            && !stroke.modifiers.alt
            && !stroke.modifiers.shift
            && stroke.code == KeyCode::Char('c')
            && self.overlay != ActiveOverlay::Comment
        {
            if !is_repeat {
                self.should_quit = true;
            }
            return;
        }

        match self.overlay {
            ActiveOverlay::Help { .. } => self.handle_help_overlay_stroke(stroke, is_repeat, now),
            ActiveOverlay::Comment => self.handle_comment_overlay_stroke(stroke),
            ActiveOverlay::Round2Checklist { .. } => {
                self.handle_round2_overlay_stroke(stroke, is_repeat);
            }
            ActiveOverlay::GateVerdict => self.handle_gate_verdict_stroke(stroke, is_repeat),
            ActiveOverlay::None => {
                if self.search.is_editing() {
                    self.handle_search_input_stroke(stroke);
                } else {
                    self.handle_main_stroke_at(stroke, is_repeat, now);
                }
            }
        }
    }

    /// Expires any pending chord or numeric count that has exceeded its timeout at [`Instant::now`],
    /// returning `true` when state changed and the UI should redraw.
    pub fn tick_pending_timeout(&mut self) -> bool {
        self.tick_pending_timeout_at(Instant::now())
    }

    /// Expires any pending chord or numeric count that has exceeded its timeout at `now`,
    /// returning `true` when state changed and the UI should redraw.
    pub fn tick_pending_timeout_at(&mut self, now: Instant) -> bool {
        self.dispatcher.expire_if_timed_out(now)
    }

    fn handle_help_overlay_stroke(&mut self, stroke: KeyStroke, is_repeat: bool, now: Instant) {
        if is_repeat {
            if self.suppress_repeat_stroke == Some(stroke) {
                return;
            }
            let _ = self.dispatcher.expire_if_timed_out(now);
            if self.dispatcher.has_pending() {
                return;
            }
            if let Some(action) = self.keymap.exact_match(&[stroke]) {
                match action {
                    KeyAction::LineDown => self.scroll_help_by(1, true),
                    KeyAction::LineUp => self.scroll_help_by(1, false),
                    KeyAction::HalfPageDown => self.scroll_help_by(6, true),
                    KeyAction::HalfPageUp => self.scroll_help_by(6, false),
                    KeyAction::PageDown => self.scroll_help_by(12, true),
                    KeyAction::PageUp => self.scroll_help_by(12, false),
                    _ => {}
                }
                return;
            }
            if !self.keymap.has_prefix(&[stroke]) && stroke.modifiers.is_empty() {
                match stroke.code {
                    KeyCode::Down => self.scroll_help_by(1, true),
                    KeyCode::Up => self.scroll_help_by(1, false),
                    KeyCode::PageDown => self.scroll_help_by(12, true),
                    KeyCode::PageUp => self.scroll_help_by(12, false),
                    _ => {}
                }
            }
            return;
        }

        if stroke.code == KeyCode::Esc && stroke.modifiers.is_empty() {
            self.dispatcher.clear();
            self.overlay = ActiveOverlay::None;
            return;
        }

        let had_pending_chord = self.dispatcher.has_pending_chord();
        let outcome = self.dispatcher.feed_at(stroke, &self.keymap, now);
        if had_pending_chord && !self.dispatcher.has_pending_chord() {
            self.suppress_repeat_stroke = Some(stroke);
        }

        match outcome {
            DispatchOutcome::Pending | DispatchOutcome::Cancelled => {}
            DispatchOutcome::Action { action, count } => {
                let n = count.unwrap_or(1).max(1);
                match action {
                    KeyAction::Help | KeyAction::Quit => {
                        self.overlay = ActiveOverlay::None;
                    }
                    KeyAction::LineDown => self.scroll_help_by(n, true),
                    KeyAction::LineUp => self.scroll_help_by(n, false),
                    KeyAction::HalfPageDown => self.scroll_help_by(6usize.saturating_mul(n), true),
                    KeyAction::HalfPageUp => self.scroll_help_by(6usize.saturating_mul(n), false),
                    KeyAction::PageDown => self.scroll_help_by(12usize.saturating_mul(n), true),
                    KeyAction::PageUp => self.scroll_help_by(12usize.saturating_mul(n), false),
                    KeyAction::Top => self.set_help_scroll(0),
                    KeyAction::Bottom => self.set_help_scroll(usize::MAX / 2),
                    _ => {}
                }
            }
            DispatchOutcome::Unmatched {
                stroke: unmatched,
                count,
            } => {
                let n = count.unwrap_or(1).max(1);
                if unmatched.modifiers.is_empty() {
                    match unmatched.code {
                        KeyCode::Down => self.scroll_help_by(n, true),
                        KeyCode::Up => self.scroll_help_by(n, false),
                        KeyCode::PageDown => self.scroll_help_by(12usize.saturating_mul(n), true),
                        KeyCode::PageUp => self.scroll_help_by(12usize.saturating_mul(n), false),
                        KeyCode::Home => self.set_help_scroll(0),
                        KeyCode::End => self.set_help_scroll(usize::MAX / 2),
                        _ => {}
                    }
                }
            }
        }
    }

    fn handle_comment_overlay_stroke(&mut self, stroke: KeyStroke) {
        let Some(composer) = self.composer.as_mut() else {
            self.overlay = ActiveOverlay::None;
            return;
        };

        match composer.handle_key_stroke(stroke) {
            ComposerEvent::Continue => {}
            ComposerEvent::Cancel => {
                self.composer = None;
                self.overlay = ActiveOverlay::None;
                self.status_message = Some("Comment cancelled".to_owned());
            }
            ComposerEvent::Submit {
                editing_id,
                anchor,
                body,
            } => {
                let badge = format_anchor_badge(&anchor);
                let affected_hunk = self.resolve_hunk_id_for_anchor(&anchor);

                if let Some(id) = editing_id {
                    let prev_hunk = self
                        .comment_by_id(id)
                        .and_then(|entry| self.resolve_hunk_id_for_anchor(&entry.comment.anchor));
                    if let Some(entry) = self.comments.iter_mut().find(|entry| entry.id == id) {
                        entry.comment.anchor = anchor;
                        entry.comment.body = body;
                    }
                    if let Some(prev) = prev_hunk {
                        if Some(&prev) != affected_hunk.as_ref() {
                            self.recompute_hunk_commented_state(&prev);
                        }
                    }
                    self.status_message = Some(format!("Updated comment on {badge}"));
                } else {
                    let id = self.next_comment_id;
                    self.next_comment_id = self.next_comment_id.saturating_add(1);
                    self.comments.push(CommentEntry {
                        id,
                        comment: ReviewComment {
                            anchor,
                            body,
                            snippet: None,
                        },
                    });
                    self.status_message = Some(format!("Added comment on {badge}"));
                }

                if let Some(hunk_id) = affected_hunk {
                    self.hunk_states
                        .insert(hunk_id.clone(), HunkReviewState::Commented);
                    self.collapsed_hunks.remove(&hunk_id);
                }

                self.composer = None;
                self.overlay = ActiveOverlay::None;
                self.rebuild_current_diff_view_preserving_cursor();
            }
            ComposerEvent::Delete { editing_id } => {
                let removed_hunk = self
                    .comment_by_id(editing_id)
                    .and_then(|entry| self.resolve_hunk_id_for_anchor(&entry.comment.anchor));
                self.comments.retain(|entry| entry.id != editing_id);
                if let Some(hunk_id) = removed_hunk {
                    self.recompute_hunk_commented_state(&hunk_id);
                }
                self.composer = None;
                self.overlay = ActiveOverlay::None;
                self.rebuild_current_diff_view_preserving_cursor();
                self.status_message = Some("Deleted comment".to_owned());
            }
            ComposerEvent::OpenExternalEditor => {
                self.pending_editor_handoff = self.build_editor_handoff_request();
            }
        }
    }

    fn build_editor_handoff_request(&self) -> Option<EditorHandoffRequest> {
        let composer = self.composer.as_ref()?;
        let anchor = composer.anchor();
        let anchor_label = format_anchor_badge(anchor);
        let context_lines = self.collect_editor_context_lines(anchor);
        Some(EditorHandoffRequest {
            current_body: composer.body(),
            anchor_label,
            context_lines,
        })
    }

    fn collect_editor_context_lines(&self, anchor: &CommentAnchor) -> Vec<String> {
        const MAX_CONTEXT_LINES: usize = 12;

        match anchor {
            CommentAnchor::LineRange { .. } | CommentAnchor::Hunk { .. } => {
                let target_hunk = self.diff_view.active_hunk_index();

                // If the cursor is on a collapsed hunk header, read lines directly from `FileDiff`
                // so `$EDITOR` still receives the hunk's code context without bleeding into other hunks.
                if let Some(hunk_idx) = target_hunk {
                    if let Some(hunk) = self
                        .selected_file_diff()
                        .and_then(|fd| fd.hunks.get(hunk_idx))
                    {
                        if self.collapsed_hunks.contains(&hunk.id) {
                            return format_hunk_editor_context(hunk, MAX_CONTEXT_LINES);
                        }
                    }
                }

                let rows = &self.diff_view.rows;
                if rows.is_empty() {
                    return Vec::new();
                }

                let center = self.diff_view.cursor.min(rows.len().saturating_sub(1));
                let (hunk_start, hunk_end) = target_hunk.map_or((0, rows.len()), |hunk_idx| {
                    let mut lo = center;
                    while lo > 0 && row_belongs_to_hunk(&rows[lo - 1], hunk_idx) {
                        lo -= 1;
                    }
                    let mut hi = center.saturating_add(1);
                    while hi < rows.len() && row_belongs_to_hunk(&rows[hi], hunk_idx) {
                        hi += 1;
                    }
                    (lo, hi)
                });

                let start = center.saturating_sub(5).max(hunk_start);
                let end = start.saturating_add(MAX_CONTEXT_LINES).min(hunk_end);
                let mut out = Vec::with_capacity(end.saturating_sub(start));
                for row in &rows[start..end] {
                    if let Some(formatted) = format_diff_row_for_editor(row) {
                        out.push(formatted);
                    }
                }
                out
            }
            CommentAnchor::File { path } => self
                .report
                .files
                .iter()
                .find(|f| &f.path == path)
                .map_or_else(Vec::new, |file| {
                    vec![format!(
                        "{} (+{} -{}, {} hunks)",
                        file.path.display(),
                        file.additions,
                        file.deletions,
                        file.hunks.len()
                    )]
                }),
            CommentAnchor::Overall => vec![format!(
                "{} ({} files, +{} -{}, {} hunks)",
                self.diff.source_label,
                self.report.budget.total_files,
                self.report.budget.lines_added,
                self.report.budget.lines_removed,
                self.report.budget.total_hunks,
            )],
        }
    }

    fn handle_round2_overlay_stroke(&mut self, stroke: KeyStroke, is_repeat: bool) {
        let total = self.round2_item_count();
        if !stroke.modifiers.is_empty() {
            return;
        }
        match stroke.code {
            KeyCode::Esc | KeyCode::Char('r' | 'q') if !is_repeat => {
                self.overlay = ActiveOverlay::None;
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if let ActiveOverlay::Round2Checklist { selected, .. } = &mut self.overlay {
                    if total > 0 {
                        *selected = (*selected + 1).min(total - 1);
                    }
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                if let ActiveOverlay::Round2Checklist { selected, .. } = &mut self.overlay {
                    *selected = selected.saturating_sub(1);
                }
            }
            KeyCode::Char('g') | KeyCode::Home if !is_repeat => {
                if let ActiveOverlay::Round2Checklist { scroll, selected } = &mut self.overlay {
                    *scroll = 0;
                    *selected = 0;
                }
            }
            KeyCode::Char('G') | KeyCode::End if !is_repeat => {
                if let ActiveOverlay::Round2Checklist { selected, .. } = &mut self.overlay {
                    *selected = total.saturating_sub(1);
                }
            }
            KeyCode::PageDown => {
                if let ActiveOverlay::Round2Checklist { selected, .. } = &mut self.overlay {
                    if total > 0 {
                        *selected = selected.saturating_add(8).min(total - 1);
                    }
                }
            }
            KeyCode::PageUp => {
                if let ActiveOverlay::Round2Checklist { selected, .. } = &mut self.overlay {
                    *selected = selected.saturating_sub(8);
                }
            }
            KeyCode::Enter if !is_repeat => {
                if let ActiveOverlay::Round2Checklist { selected, .. } = self.overlay {
                    self.jump_to_round2_item(selected);
                }
                self.overlay = ActiveOverlay::None;
            }
            _ => {}
        }
    }

    fn handle_gate_verdict_stroke(&mut self, stroke: KeyStroke, is_repeat: bool) {
        // Close on `Esc` or `q` (unmodified) or the user's configured `GateVerdict` key.
        if !is_repeat
            && stroke.modifiers.is_empty()
            && matches!(stroke.code, KeyCode::Esc | KeyCode::Char('q'))
        {
            self.gate_verdict = None;
            self.overlay = ActiveOverlay::None;
            return;
        }

        if stroke.modifiers.ctrl && !stroke.modifiers.alt && !stroke.modifiers.shift {
            match stroke.code {
                KeyCode::Char('d') => {
                    self.scroll_verdict_preview(6, true);
                    return;
                }
                KeyCode::Char('u') => {
                    self.scroll_verdict_preview(6, false);
                    return;
                }
                _ => {}
            }
        }

        if !stroke.modifiers.is_empty() {
            return;
        }

        match stroke.code {
            KeyCode::Tab
            | KeyCode::BackTab
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Char('h' | 'l')
                if !is_repeat =>
            {
                if let Some(gv) = self.gate_verdict.as_mut() {
                    gv.toggle();
                }
            }
            KeyCode::Char('1') if !is_repeat => {
                if let Some(gv) = self.gate_verdict.as_mut() {
                    gv.select(GateVerdict::RequestChanges);
                }
            }
            KeyCode::Char('2') if !is_repeat => {
                if let Some(gv) = self.gate_verdict.as_mut() {
                    gv.select(GateVerdict::Approve);
                }
            }
            KeyCode::Char('j') | KeyCode::Down => self.scroll_verdict_preview(1, true),
            KeyCode::Char('k') | KeyCode::Up => self.scroll_verdict_preview(1, false),
            KeyCode::PageDown => self.scroll_verdict_preview(10, true),
            KeyCode::PageUp => self.scroll_verdict_preview(10, false),
            KeyCode::Home | KeyCode::Char('g') if !is_repeat => self.set_verdict_preview_scroll(0),
            KeyCode::End | KeyCode::Char('G') if !is_repeat => {
                self.set_verdict_preview_scroll(usize::MAX / 2);
            }
            KeyCode::Enter if !is_repeat => {
                if let Some(gv) = self.gate_verdict.take() {
                    let submission = gv.into_submission();
                    self.outcome = Some(ReviewOutcome::Submitted(Box::new(submission)));
                    self.overlay = ActiveOverlay::None;
                    self.should_quit = true;
                }
            }
            _ => {
                // Also allow closing via the configured `GateVerdict` single-key binding (e.g. `v`).
                if !is_repeat && self.keymap.exact_match(&[stroke]) == Some(KeyAction::GateVerdict)
                {
                    self.gate_verdict = None;
                    self.overlay = ActiveOverlay::None;
                }
            }
        }
    }

    fn scroll_verdict_preview(&mut self, delta: usize, down: bool) {
        if let Some(gv) = self.gate_verdict.as_mut() {
            if down {
                gv.preview_scroll = gv.preview_scroll.saturating_add(delta);
            } else {
                gv.preview_scroll = gv.preview_scroll.saturating_sub(delta);
            }
        }
    }

    fn set_verdict_preview_scroll(&mut self, target: usize) {
        if let Some(gv) = self.gate_verdict.as_mut() {
            gv.preview_scroll = target;
        }
    }

    /// Clamps the Gate Verdict preview scroll offset to `max_scroll` during rendering.
    pub fn clamp_verdict_preview_scroll(&mut self, max_scroll: usize) {
        if let Some(gv) = self.gate_verdict.as_mut() {
            gv.preview_scroll = gv.preview_scroll.min(max_scroll);
        }
    }

    /// Keeps the Round-2 checklist overlay scroll offset synchronized with the active selection.
    pub fn sync_round2_overlay_scroll(&mut self, visible_rows: usize) {
        if let ActiveOverlay::Round2Checklist { scroll, selected } = &mut self.overlay {
            let vh = visible_rows.max(1);
            if *selected < *scroll {
                *scroll = *selected;
            } else if *selected >= scroll.saturating_add(vh) {
                *scroll = selected.saturating_add(1).saturating_sub(vh);
            }
        }
    }

    fn round2_item_count(&self) -> usize {
        self.checkpoint_resolution
            .as_ref()
            .map_or(0, |res| res.findings.len() + res.comments.len())
    }

    fn jump_to_round2_item(&mut self, item_idx: usize) {
        let Some(resolution) = self.checkpoint_resolution.as_ref() else {
            return;
        };

        let (target_path, target_line) =
            if let Some(finding_res) = resolution.findings.get(item_idx) {
                let path = finding_res
                    .current_path
                    .clone()
                    .unwrap_or_else(|| finding_res.finding.path.clone());
                let line = finding_res
                    .current_line_span
                    .map_or(finding_res.finding.line_start, |(s, _)| s);
                (Some(path), Some(line))
            } else {
                let comment_idx = item_idx.saturating_sub(resolution.findings.len());
                let Some(comment_res) = resolution.comments.get(comment_idx) else {
                    return;
                };
                let path = comment_res
                    .current_path
                    .clone()
                    .or_else(|| comment_res.comment.anchor.path().map(Path::to_path_buf));
                let line = comment_res
                    .current_line_span
                    .or_else(|| comment_res.comment.anchor.line_span())
                    .map(|(s, _)| s);
                (path, line)
            };

        let Some(path) = target_path else {
            return;
        };

        let Some(analysis_idx) = self.report.files.iter().position(|file| file.path == path) else {
            self.status_message = Some(format!(
                "`{}` has no remaining diff in this round-2 delta",
                path.display()
            ));
            return;
        };

        if self.report.files[analysis_idx].lane == ReviewLane::Mechanical && !self.show_mechanical {
            self.show_mechanical = true;
            self.sidebar_rows = build_sidebar_rows(&self.report, true);
        }

        // Unfold the hunk containing `target_line` if previously collapsed so we can land on it.
        if let Some(line_no) = target_line {
            if let Some(hunk_id) = self.find_hunk_id_for_line(&path, line_no) {
                self.collapsed_hunks.remove(&hunk_id);
            }
        }

        self.select_file_by_analysis_index(analysis_idx);
        if let Some(line_no) = target_line {
            if let Some(row_idx) = self.diff_view.rows.iter().position(|row| match row {
                DiffRow::DiffLine {
                    new_line_no,
                    old_line_no,
                    ..
                } => *new_line_no == Some(line_no) || *old_line_no == Some(line_no),
                _ => false,
            }) {
                self.diff_view.jump_to_row(row_idx);
            }
        }
        self.focus = FocusPane::Diff;
    }

    fn scroll_help_by(&mut self, delta: usize, down: bool) {
        if let ActiveOverlay::Help { scroll } = &mut self.overlay {
            if down {
                *scroll = scroll.saturating_add(delta);
            } else {
                *scroll = scroll.saturating_sub(delta);
            }
        }
    }

    fn set_help_scroll(&mut self, target: usize) {
        if let ActiveOverlay::Help { scroll } = &mut self.overlay {
            *scroll = target;
        }
    }

    /// Clamps the help overlay scroll offset to `max_scroll` during rendering.
    pub fn clamp_help_scroll(&mut self, max_scroll: usize) {
        if let ActiveOverlay::Help { scroll } = &mut self.overlay {
            *scroll = (*scroll).min(max_scroll);
        }
    }

    fn handle_main_stroke_at(&mut self, stroke: KeyStroke, is_repeat: bool, now: Instant) {
        if is_repeat {
            if self.suppress_repeat_stroke == Some(stroke) {
                return;
            }
            let _ = self.dispatcher.expire_if_timed_out(now);
            if self.dispatcher.has_pending() {
                return;
            }
            if let Some(action) = self.keymap.exact_match(&[stroke]) {
                if action_allows_repeat(action) {
                    self.status_message = None;
                    self.apply_action_with_count(action, None);
                }
                return;
            }
            if !self.keymap.has_prefix(&[stroke]) && is_repeatable_builtin_stroke(stroke) {
                self.handle_builtin_unmatched(stroke, None);
            }
            return;
        }

        let had_pending_chord = self.dispatcher.has_pending_chord();
        let outcome = self.dispatcher.feed_at(stroke, &self.keymap, now);
        if had_pending_chord && !self.dispatcher.has_pending_chord() {
            self.suppress_repeat_stroke = Some(stroke);
        }

        match outcome {
            DispatchOutcome::Pending => {}
            DispatchOutcome::Cancelled => {
                self.status_message = None;
            }
            DispatchOutcome::Action { action, count } => {
                self.status_message = None;
                self.apply_action_with_count(action, count);
            }
            DispatchOutcome::Unmatched {
                stroke: unmatched,
                count,
            } => {
                self.handle_builtin_unmatched(unmatched, count);
            }
        }
    }

    fn handle_search_input_stroke(&mut self, stroke: KeyStroke) {
        match self.search.handle_edit_stroke(stroke) {
            SearchInputEvent::Noop => {}
            SearchInputEvent::QueryChanged => {
                if let Some(m) = self.search.recompute_incremental(&self.diff_view.rows) {
                    self.focus_search_match(m);
                } else {
                    self.restore_diff_position(
                        self.search.origin_cursor(),
                        self.search.origin_scroll(),
                        self.search.origin_horizontal_offset(),
                    );
                }
            }
            SearchInputEvent::Confirm => {
                if self.search.query().is_empty() {
                    self.status_message = None;
                } else if let Some(m) = self.search.active_match() {
                    self.focus_search_match(m);
                    self.status_message = None;
                } else {
                    let prefix = self.search.direction().prompt_char();
                    self.status_message = Some(format!(
                        "Pattern not found: {prefix}{}",
                        self.search.query()
                    ));
                }
            }
            SearchInputEvent::Cancel {
                restore_cursor,
                restore_scroll,
                restore_hscroll,
            } => {
                self.restore_diff_position(restore_cursor, restore_scroll, restore_hscroll);
                self.search
                    .refresh_for_rows(&self.diff_view.rows, self.diff_view.cursor);
                self.status_message = None;
            }
        }
    }

    fn begin_search(&mut self, direction: SearchDirection) {
        self.dispatcher.clear();
        self.focus = FocusPane::Diff;
        self.status_message = None;
        self.search.begin(
            direction,
            self.diff_view.cursor,
            self.diff_view.scroll_offset,
            self.diff_view.horizontal_scroll,
        );
    }

    fn jump_search_match(&mut self, same_direction: bool, count: usize) {
        self.focus = FocusPane::Diff;
        if let Some(m) = self
            .search
            .step(same_direction, count, self.diff_view.cursor)
        {
            self.focus_search_match(m);
            if self.search.wrapped() {
                let dir_word = match (self.search.direction(), same_direction) {
                    (SearchDirection::Forward, true) | (SearchDirection::Backward, false) => {
                        "wrapped to top"
                    }
                    (SearchDirection::Forward, false) | (SearchDirection::Backward, true) => {
                        "wrapped to bottom"
                    }
                };
                let idx = self.search.active_match_index().map_or(1, |i| i + 1);
                let total = self.search.matches().len();
                let prefix = self.search.direction().prompt_char();
                self.status_message = Some(format!(
                    "{prefix}{} [{idx}/{total}] ({dir_word})",
                    self.search.query()
                ));
            }
        } else {
            let prefix = self.search.direction().prompt_char();
            self.status_message = Some(format!(
                "Pattern not found: {prefix}{}",
                self.search.query()
            ));
        }
    }

    fn focus_search_match(&mut self, m: SearchMatch) {
        self.diff_view.jump_to_row(m.row_index);
        self.diff_view
            .ensure_byte_span_visible(m.row_index, m.start_byte, m.end_byte);
    }

    fn restore_diff_position(&mut self, cursor: usize, scroll: usize, horizontal_offset: usize) {
        let max_idx = self.diff_view.rows.len().saturating_sub(1);
        let max_scroll = self
            .diff_view
            .rows
            .len()
            .saturating_sub(self.diff_view.viewport_height.max(1));
        self.diff_view.cursor = cursor.min(max_idx);
        self.diff_view.scroll_offset = scroll.min(max_scroll);
        self.diff_view.horizontal_scroll =
            horizontal_offset.min(self.diff_view.max_horizontal_scroll());
    }

    fn handle_builtin_unmatched(&mut self, stroke: KeyStroke, count: Option<usize>) {
        if !stroke.modifiers.is_empty() {
            return;
        }

        match stroke.code {
            KeyCode::Tab | KeyCode::BackTab => match self.focus {
                FocusPane::Sidebar => {
                    self.focus = FocusPane::Diff;
                    self.status_message = None;
                }
                FocusPane::Diff => {
                    self.status_message = None;
                    self.focus_sidebar();
                }
            },
            KeyCode::Left => self.apply_action_with_count(KeyAction::ScrollLeft, count),
            KeyCode::Right => self.apply_action_with_count(KeyAction::ScrollRight, count),
            KeyCode::Enter if self.focus == FocusPane::Sidebar => {
                self.focus = FocusPane::Diff;
                self.status_message = None;
            }
            KeyCode::Enter if self.focus == FocusPane::Diff => {
                self.toggle_fold_active_hunk();
            }
            KeyCode::Char('r') if self.checkpoint_resolution.is_some() => {
                self.dispatcher.clear();
                self.overlay = ActiveOverlay::Round2Checklist {
                    scroll: 0,
                    selected: 0,
                };
                self.status_message = None;
            }
            KeyCode::Down => self.apply_action_with_count(KeyAction::LineDown, count),
            KeyCode::Up => self.apply_action_with_count(KeyAction::LineUp, count),
            KeyCode::PageDown => self.apply_action_with_count(KeyAction::PageDown, count),
            KeyCode::PageUp => self.apply_action_with_count(KeyAction::PageUp, count),
            KeyCode::Home => self.apply_action_with_count(KeyAction::Top, count),
            KeyCode::End => self.apply_action_with_count(KeyAction::Bottom, count),
            // Convenience `p` alias for previous hunk when unbound in `[keybindings]`.
            KeyCode::Char('p') => {
                self.status_message = None;
                self.jump_prev_hunk_n(count.unwrap_or(1).max(1));
            }
            KeyCode::Esc => {
                if self.search.has_highlights() {
                    self.search.clear();
                    self.status_message = Some("Search highlights cleared".to_owned());
                } else {
                    self.status_message = None;
                }
            }
            _ => {}
        }
    }

    /// Executes a resolved [`KeyAction`] against the current application state without a count.
    pub fn apply_action(&mut self, action: KeyAction) {
        self.apply_action_with_count(action, None);
    }

    /// Executes a resolved [`KeyAction`] with an optional Vim numeric count prefix
    /// (e.g., `10j`, `3]h`, `150G`).
    pub fn apply_action_with_count(&mut self, action: KeyAction, count: Option<usize>) {
        let repeat = count.unwrap_or(1).max(1);
        match action {
            KeyAction::LineDown
            | KeyAction::LineUp
            | KeyAction::ScrollLeft
            | KeyAction::ScrollRight
            | KeyAction::ScrollLineStart
            | KeyAction::ScrollLineEnd => self.apply_scroll_motion(action, repeat),
            KeyAction::NextHunk
            | KeyAction::PrevHunk
            | KeyAction::NextFile
            | KeyAction::PrevFile
            | KeyAction::SearchNext
            | KeyAction::SearchPrev => self.apply_jump_motion(action, repeat),
            KeyAction::HalfPageDown
            | KeyAction::HalfPageUp
            | KeyAction::PageDown
            | KeyAction::PageUp
            | KeyAction::Top
            | KeyAction::Bottom
            | KeyAction::CenterView
            | KeyAction::TopView
            | KeyAction::BottomView
            | KeyAction::FocusSidebar
            | KeyAction::FocusDiff => self.apply_viewport_and_jump_action(action, count, repeat),
            _ => self.apply_review_and_session_action(action, repeat),
        }
    }

    fn apply_scroll_motion(&mut self, action: KeyAction, repeat: usize) {
        match action {
            KeyAction::LineDown => self.move_vertical(repeat, true),
            KeyAction::LineUp => self.move_vertical(repeat, false),
            KeyAction::ScrollLeft if self.focus == FocusPane::Diff => {
                self.diff_view.scroll_left(repeat);
            }
            KeyAction::ScrollRight => match self.focus {
                FocusPane::Sidebar => self.focus = FocusPane::Diff,
                FocusPane::Diff => self.diff_view.scroll_right(repeat),
            },
            KeyAction::ScrollLineStart if self.focus == FocusPane::Diff => {
                self.diff_view.scroll_line_start();
            }
            KeyAction::ScrollLineEnd if self.focus == FocusPane::Diff => {
                self.diff_view.scroll_line_end();
            }
            _ => {}
        }
    }

    fn move_vertical(&mut self, repeat: usize, down: bool) {
        match self.focus {
            FocusPane::Sidebar => {
                let delta = isize::try_from(repeat).unwrap_or(isize::MAX);
                self.select_adjacent_file(if down { delta } else { -delta });
            }
            FocusPane::Diff if down => self.diff_view.move_down(repeat),
            FocusPane::Diff => self.diff_view.move_up(repeat),
        }
    }

    fn apply_jump_motion(&mut self, action: KeyAction, repeat: usize) {
        match action {
            KeyAction::NextFile => {
                let delta = isize::try_from(repeat).unwrap_or(isize::MAX);
                self.select_adjacent_file(delta);
            }
            KeyAction::PrevFile => {
                let delta = isize::try_from(repeat).unwrap_or(isize::MAX);
                self.select_adjacent_file(-delta);
            }
            KeyAction::SearchNext if self.search.is_active() => {
                self.jump_search_match(true, repeat);
            }
            KeyAction::SearchPrev if self.search.is_active() => {
                self.jump_search_match(false, repeat);
            }
            KeyAction::NextHunk | KeyAction::SearchNext => self.jump_next_hunk_n(repeat),
            KeyAction::PrevHunk | KeyAction::SearchPrev => self.jump_prev_hunk_n(repeat),
            _ => {}
        }
    }

    fn apply_review_and_session_action(&mut self, action: KeyAction, repeat: usize) {
        match action {
            KeyAction::Search => self.begin_search(SearchDirection::Forward),
            KeyAction::SearchBackward => self.begin_search(SearchDirection::Backward),
            KeyAction::NextUnreviewed => self.jump_next_unreviewed_hunk_by(repeat),
            KeyAction::ApproveHunk => self.approve_current_hunk_and_advance(),
            KeyAction::ApproveGroup => self.approve_group(),
            KeyAction::KeepSmell => self.toggle_keep_smell(),
            KeyAction::DismissSmell => self.toggle_dismiss_smell_or_delete_comment(),
            KeyAction::Comment => self.open_comment_composer(),
            KeyAction::ToggleMechanical => self.toggle_mechanical_lane(),
            KeyAction::ToggleSidebar => self.toggle_sidebar(),
            KeyAction::SidebarGrow => self.grow_sidebar(repeat),
            KeyAction::SidebarShrink => self.shrink_sidebar(repeat),
            KeyAction::ToggleLineNumbers => self.cycle_line_number_mode(),
            KeyAction::ExpandContext => self.expand_active_hunk_context(),
            KeyAction::GateVerdict => self.open_gate_verdict(),
            KeyAction::Help => {
                self.dispatcher.clear();
                self.overlay = ActiveOverlay::Help { scroll: 0 };
            }
            KeyAction::Quit => self.should_quit = true,
            _ => {}
        }
    }

    fn apply_viewport_and_jump_action(
        &mut self,
        action: KeyAction,
        count: Option<usize>,
        repeat: usize,
    ) {
        match action {
            KeyAction::HalfPageDown => self.scroll_page(true, true, repeat),
            KeyAction::HalfPageUp => self.scroll_page(true, false, repeat),
            KeyAction::PageDown => self.scroll_page(false, true, repeat),
            KeyAction::PageUp => self.scroll_page(false, false, repeat),
            KeyAction::Top => self.jump_top_or_line(count),
            KeyAction::Bottom => self.jump_bottom_or_line(count),
            KeyAction::CenterView if self.focus == FocusPane::Diff => {
                self.diff_view.center_cursor();
            }
            KeyAction::TopView if self.focus == FocusPane::Diff => {
                self.diff_view.align_cursor_top();
            }
            KeyAction::BottomView if self.focus == FocusPane::Diff => {
                self.diff_view.align_cursor_bottom();
            }
            KeyAction::FocusSidebar => self.focus_sidebar(),
            KeyAction::FocusDiff => self.focus = FocusPane::Diff,
            _ => {}
        }
    }

    fn scroll_page(&mut self, half: bool, down: bool, repeat: usize) {
        match self.focus {
            FocusPane::Sidebar => {
                let base = if half {
                    (self.sidebar_viewport_height / 2).max(1)
                } else {
                    self.sidebar_viewport_height.max(1)
                };
                let delta = isize::try_from(base.saturating_mul(repeat)).unwrap_or(isize::MAX);
                self.select_adjacent_file(if down { delta } else { -delta });
            }
            FocusPane::Diff => {
                let base = if half {
                    self.diff_view.half_page_step()
                } else {
                    self.diff_view.full_page_step()
                };
                let step = base.saturating_mul(repeat);
                if down {
                    self.diff_view.page_scroll_down(step);
                } else {
                    self.diff_view.page_scroll_up(step);
                }
            }
        }
    }

    fn jump_top_or_line(&mut self, count: Option<usize>) {
        match self.focus {
            FocusPane::Sidebar => {
                let visible = self.visible_file_indices();
                let target = count.map_or(0, |c| {
                    c.saturating_sub(1).min(visible.len().saturating_sub(1))
                });
                if let Some(&idx) = visible.get(target) {
                    self.select_file_by_analysis_index(idx);
                }
            }
            FocusPane::Diff => {
                if let Some(target_1based) = count {
                    self.diff_view.jump_to_row(target_1based.saturating_sub(1));
                } else {
                    self.diff_view.jump_top();
                }
            }
        }
    }

    fn jump_bottom_or_line(&mut self, count: Option<usize>) {
        match self.focus {
            FocusPane::Sidebar => {
                let visible = self.visible_file_indices();
                let target = count.map_or_else(
                    || visible.len().saturating_sub(1),
                    |c| c.saturating_sub(1).min(visible.len().saturating_sub(1)),
                );
                if let Some(&idx) = visible.get(target) {
                    self.select_file_by_analysis_index(idx);
                }
            }
            FocusPane::Diff => {
                if let Some(target_1based) = count {
                    self.diff_view.jump_to_row(target_1based.saturating_sub(1));
                } else {
                    self.diff_view.jump_bottom();
                }
            }
        }
    }

    /// Selects the file at `analysis_index` (an index into [`AnalysisReport::files`]) and rebuilds
    /// the diff pane buffer.
    pub fn select_file_by_analysis_index(&mut self, analysis_index: usize) {
        let Some(file_analysis) = self.report.files.get(analysis_index) else {
            return;
        };
        let Some(file_diff) = self.diff.files.get(file_analysis.file_index) else {
            return;
        };

        let file_index = file_analysis.file_index;
        let prev_content_width = self.diff_view.viewport_content_width;
        self.selected_file_idx = Some(analysis_index);
        self.visited_files.insert(analysis_index);
        self.diff_view = DiffViewState::for_file_with_state(
            file_analysis,
            file_diff,
            &self.report.findings,
            &self.collapsed_hunks,
            &self.expanded_contexts,
            &self.comments,
            self.diff_view.viewport_height,
        );
        self.diff_view
            .set_viewport_content_width(prev_content_width);
        self.search
            .refresh_for_rows(&self.diff_view.rows, self.diff_view.cursor);
        self.ensure_highlights_for_file(file_index);
        self.ensure_intraline_for_file(file_index);
        self.ensure_sidebar_selection_visible();
    }

    fn ensure_highlights_for_file(&mut self, file_index: usize) {
        if !self.config.ui.syntax_highlighting || self.highlight_cache.contains_key(&file_index) {
            return;
        }
        let Some(file_diff) = self.diff.files.get(file_index) else {
            return;
        };
        let highlights = build_file_highlights_with_compiled_overrides(
            file_diff,
            &self.expanded_contexts,
            &self.compiled_language_overrides,
        );
        self.highlight_cache.insert(file_index, highlights);
    }

    fn ensure_intraline_for_file(&mut self, file_index: usize) {
        if !self.config.ui.intraline_diff || self.intraline_cache.contains_key(&file_index) {
            return;
        }
        let Some(file_diff) = self.diff.files.get(file_index) else {
            return;
        };
        let highlights = self
            .config
            .ui
            .syntax_highlighting
            .then(|| self.highlight_cache.get(&file_index))
            .flatten();
        let intraline = build_file_intraline_diff(file_diff, highlights);
        self.intraline_cache.insert(file_index, intraline);
    }

    /// Approves the active hunk, collapses it, and smoothly advances to the next unreviewed hunk.
    pub fn approve_current_hunk_and_advance(&mut self) {
        let Some(file_idx) = self.selected_file_idx else {
            self.status_message = Some("No file selected to approve".to_owned());
            return;
        };
        let Some(file_analysis) = self.report.files.get(file_idx) else {
            return;
        };
        if file_analysis.hunks.is_empty() {
            self.visited_files.insert(file_idx);
            self.jump_next_unreviewed_hunk();
            return;
        }

        let target_hunk_idx = self.diff_view.active_hunk_index().or_else(|| {
            file_analysis
                .hunks
                .iter()
                .position(|h| self.hunk_state(&h.hunk_id) == HunkReviewState::Unreviewed)
                .or(Some(0))
        });

        let Some(hunk_idx) = target_hunk_idx else {
            return;
        };
        let Some(hunk_analysis) = file_analysis.hunks.get(hunk_idx) else {
            return;
        };
        let hunk_id = hunk_analysis.hunk_id.clone();

        self.hunk_states
            .insert(hunk_id.clone(), HunkReviewState::Approved);
        self.collapsed_hunks.insert(hunk_id);
        self.rebuild_current_diff_view_on_hunk(hunk_idx);

        // Advance smoothly to the next unreviewed hunk in sequential file/hunk order.
        if !self.advance_to_next_unreviewed_after(Some((file_idx, Some(hunk_idx)))) {
            self.set_all_reviewed_status_message();
        }
    }

    /// Bulk-approves and collapses either the entire `Mechanical` lane (when on a mechanical
    /// file/hunk, or when the current file is already reviewed and unreviewed mechanical hunks
    /// remain) or all hunks in the currently selected file.
    pub fn approve_group(&mut self) {
        let on_mechanical_file = self
            .selected_file_analysis()
            .is_some_and(|file| file.lane == ReviewLane::Mechanical);
        let on_mechanical_hunk = self
            .selected_file_analysis()
            .zip(self.diff_view.active_hunk_index())
            .and_then(|(file, hunk_idx)| file.hunks.get(hunk_idx))
            .is_some_and(|hunk| hunk.lane == ReviewLane::Mechanical);
        let current_file_done = self.selected_file_analysis().is_some_and(|file| {
            let (reviewed, total) = self.file_progress(file);
            total == 0 || reviewed >= total
        });
        let has_unreviewed_mechanical = self.has_unreviewed_mechanical_hunks();

        if on_mechanical_file
            || on_mechanical_hunk
            || (current_file_done && has_unreviewed_mechanical)
        {
            self.approve_mechanical_lane();
        } else {
            self.approve_current_file();
        }
    }

    /// Bulk-approves and collapses every hunk in the currently selected file, then advances.
    pub fn approve_current_file(&mut self) {
        let Some(file_idx) = self.selected_file_idx else {
            self.status_message = Some("No file selected to approve".to_owned());
            return;
        };
        let Some(file_analysis) = self.report.files.get(file_idx) else {
            return;
        };

        let path_display = file_analysis.path.display().to_string();
        let hunk_ids: Vec<HunkId> = file_analysis
            .hunks
            .iter()
            .map(|h| h.hunk_id.clone())
            .collect();
        let count = hunk_ids.len();

        let mut approved_count = 0usize;
        let mut skipped_commented = 0usize;
        for hunk_id in hunk_ids {
            if self.hunk_state(&hunk_id) == HunkReviewState::Commented {
                skipped_commented += 1;
                continue;
            }
            self.hunk_states
                .insert(hunk_id.clone(), HunkReviewState::Approved);
            self.collapsed_hunks.insert(hunk_id);
            approved_count += 1;
        }
        self.visited_files.insert(file_idx);
        self.rebuild_current_diff_view_on_hunk(0);

        if self.remaining_unreviewed_hunks() == 0 {
            let gate_key = self.keymap.binding_label(KeyAction::GateVerdict);
            self.status_message = Some(format!(
                "Approved {path_display} — all reviewed! Press `{gate_key}` for Gate Verdict"
            ));
        } else {
            let advanced = self.advance_to_next_unreviewed_after(Some((file_idx, Some(count))));
            if advanced {
                if approved_count > 0 {
                    let word = if approved_count == 1 { "hunk" } else { "hunks" };
                    self.status_message = Some(format!(
                        "Approved & collapsed {path_display} ({approved_count} {word})"
                    ));
                } else if skipped_commented > 0 {
                    self.status_message = Some(format!(
                        "Kept commented hunks in {path_display} — jumped to next unreviewed"
                    ));
                } else {
                    self.status_message = Some(format!("Marked {path_display} reviewed"));
                }
            } else {
                self.set_all_reviewed_status_message();
            }
        }
    }

    /// Bulk-approves and collapses the entire `Mechanical` lane (noise vaporization),
    /// immediately updating review progress and collapsing the Mechanical sidebar section.
    pub fn approve_mechanical_lane(&mut self) {
        let mut approved_hunks = 0usize;
        let mut approved_files = 0usize;
        let mut has_commented_mechanical_file = false;

        for (idx, file) in self.report.files.iter().enumerate() {
            let is_mech_file = file.lane == ReviewLane::Mechanical;
            let mut file_touched = false;

            for hunk in &file.hunks {
                if is_mech_file || hunk.lane == ReviewLane::Mechanical {
                    if self.hunk_state(&hunk.hunk_id) == HunkReviewState::Commented {
                        if is_mech_file {
                            has_commented_mechanical_file = true;
                        }
                        continue;
                    }
                    self.hunk_states
                        .insert(hunk.hunk_id.clone(), HunkReviewState::Approved);
                    self.collapsed_hunks.insert(hunk.hunk_id.clone());
                    approved_hunks += 1;
                    file_touched = true;
                }
            }

            if is_mech_file && (file_touched || file.hunks.is_empty()) {
                self.visited_files.insert(idx);
                approved_files += 1;
            }
        }

        if approved_hunks == 0 && approved_files == 0 {
            self.status_message = Some("No Mechanical lane items to collapse".to_owned());
            return;
        }

        // Collapse Mechanical lane in sidebar for instant visual noise vaporization unless a
        // Mechanical file still has a Commented hunk that the reviewer kept open.
        if has_commented_mechanical_file {
            self.rebuild_current_diff_view_preserving_cursor();
        } else {
            self.show_mechanical = false;
            self.sidebar_rows = build_sidebar_rows(&self.report, false);

            let visible = self.visible_file_indices();
            if let Some(sel) = self.selected_file_idx {
                if visible.contains(&sel) {
                    self.rebuild_current_diff_view_preserving_cursor();
                } else if let Some(&first_visible) = visible.first() {
                    self.select_file_by_analysis_index(first_visible);
                } else {
                    self.selected_file_idx = None;
                    self.diff_view = DiffViewState::default();
                }
            }
        }

        let _ = self.advance_to_next_unreviewed_after(None);

        if self.remaining_unreviewed_hunks() == 0 {
            let gate_key = self.keymap.binding_label(KeyAction::GateVerdict);
            self.status_message = Some(format!(
                "Mechanical collapsed ({approved_files}f) — all reviewed! Press `{gate_key}` for Gate Verdict"
            ));
        } else if has_commented_mechanical_file {
            self.status_message = Some(format!(
                "Approved {approved_hunks} mechanical hunks (kept commented mechanical files visible)"
            ));
        } else {
            self.status_message = Some(format!(
                "Approved & collapsed Mechanical lane ({approved_files} files, {approved_hunks} hunks)"
            ));
        }
    }

    fn toggle_fold_active_hunk(&mut self) {
        let Some(DiffRow::HunkHeader {
            hunk_index,
            hunk_id,
            ..
        }) = self.diff_view.rows.get(self.diff_view.cursor).cloned()
        else {
            return;
        };

        if self.collapsed_hunks.contains(&hunk_id) {
            self.collapsed_hunks.remove(&hunk_id);
            self.status_message = Some("Expanded hunk".to_owned());
        } else {
            self.collapsed_hunks.insert(hunk_id);
            self.status_message = Some("Collapsed hunk".to_owned());
        }
        self.rebuild_current_diff_view_on_hunk(hunk_index);
    }

    fn toggle_keep_smell(&mut self) {
        let Some(finding_index) = self.resolve_target_finding_index() else {
            self.status_message = Some("No smell finding on current line or hunk".to_owned());
            return;
        };

        let next_state = match self.smell_state(finding_index) {
            SmellTriageState::Kept => SmellTriageState::Pending,
            SmellTriageState::Pending | SmellTriageState::Dismissed => SmellTriageState::Kept,
        };
        if let Some(slot) = self.smell_states.get_mut(finding_index) {
            *slot = next_state;
        }

        let (rule_id, hunk_id) = match self.report.findings.get(finding_index) {
            Some(f) => (f.rule_id.clone(), f.hunk_id.clone()),
            None => return,
        };

        if let Some(hid) = hunk_id {
            match next_state {
                SmellTriageState::Kept => {
                    self.hunk_states
                        .insert(hid.clone(), HunkReviewState::Commented);
                    if self.collapsed_hunks.remove(&hid) {
                        self.rebuild_current_diff_view_preserving_cursor();
                    }
                }
                SmellTriageState::Pending | SmellTriageState::Dismissed => {
                    self.recompute_hunk_commented_state(&hid);
                }
            }
        }

        self.status_message = Some(match next_state {
            SmellTriageState::Kept => {
                format!("Kept smell `{rule_id}` (included in agent prompt)")
            }
            SmellTriageState::Pending => format!("Unflagged smell `{rule_id}`"),
            SmellTriageState::Dismissed => format!("Dismissed smell `{rule_id}`"),
        });
    }

    fn toggle_dismiss_smell_or_delete_comment(&mut self) {
        // If cursor is directly on an inline comment, `d` deletes it cleanly.
        if let Some(&DiffRow::InlineComment { comment_id, .. }) =
            self.diff_view.rows.get(self.diff_view.cursor)
        {
            let removed_hunk = self
                .comment_by_id(comment_id)
                .and_then(|entry| self.resolve_hunk_id_for_anchor(&entry.comment.anchor));
            self.comments.retain(|entry| entry.id != comment_id);
            if let Some(hid) = removed_hunk {
                self.recompute_hunk_commented_state(&hid);
            }
            self.rebuild_current_diff_view_preserving_cursor();
            self.status_message = Some("Deleted comment".to_owned());
            return;
        }

        let Some(finding_index) = self.resolve_target_finding_index() else {
            self.status_message = Some("No smell finding on current line or hunk".to_owned());
            return;
        };

        let next_state = match self.smell_state(finding_index) {
            SmellTriageState::Dismissed => SmellTriageState::Pending,
            SmellTriageState::Pending | SmellTriageState::Kept => SmellTriageState::Dismissed,
        };
        if let Some(slot) = self.smell_states.get_mut(finding_index) {
            *slot = next_state;
        }

        let (rule_id, hunk_id) = match self.report.findings.get(finding_index) {
            Some(f) => (f.rule_id.clone(), f.hunk_id.clone()),
            None => return,
        };

        if let Some(hid) = hunk_id {
            self.recompute_hunk_commented_state(&hid);
        }

        self.status_message = Some(match next_state {
            SmellTriageState::Dismissed => format!("Dismissed smell `{rule_id}`"),
            SmellTriageState::Pending => format!("Restored smell `{rule_id}`"),
            SmellTriageState::Kept => format!("Kept smell `{rule_id}`"),
        });
    }

    fn resolve_target_finding_index(&self) -> Option<usize> {
        let rows = &self.diff_view.rows;
        let cursor = self.diff_view.cursor;

        // 1. Directly on an inline finding row.
        if let Some(DiffRow::InlineFinding { finding_index, .. }) = rows.get(cursor) {
            return Some(*finding_index);
        }

        // 2. Directly on a diff line with finding(s) immediately following it.
        if matches!(rows.get(cursor), Some(DiffRow::DiffLine { .. })) {
            let mut anchored = Vec::new();
            for row in rows.iter().skip(cursor + 1) {
                if let DiffRow::InlineFinding { finding_index, .. } = row {
                    anchored.push(*finding_index);
                } else {
                    break;
                }
            }
            if !anchored.is_empty() {
                return anchored
                    .iter()
                    .copied()
                    .find(|&idx| self.smell_state(idx) == SmellTriageState::Pending)
                    .or_else(|| anchored.first().copied());
            }
        }

        // 3. Anywhere inside a hunk that has anchored findings (prefer first pending).
        if let (Some(file), Some(hunk_idx)) = (
            self.selected_file_analysis(),
            self.diff_view.active_hunk_index(),
        ) {
            if let Some(hunk) = file.hunks.get(hunk_idx) {
                if !hunk.finding_indices.is_empty() {
                    return hunk
                        .finding_indices
                        .iter()
                        .copied()
                        .find(|&idx| self.smell_state(idx) == SmellTriageState::Pending)
                        .or_else(|| hunk.finding_indices.first().copied());
                }
            }
        }

        // 4. File-level findings without a specific hunk.
        if let Some(file) = self.selected_file_analysis() {
            let file_level: Vec<usize> = file
                .finding_indices
                .iter()
                .copied()
                .filter(|&idx| {
                    self.report
                        .findings
                        .get(idx)
                        .is_some_and(|f| f.hunk_id.is_none())
                })
                .collect();
            if !file_level.is_empty() {
                return file_level
                    .iter()
                    .copied()
                    .find(|&idx| self.smell_state(idx) == SmellTriageState::Pending)
                    .or_else(|| file_level.first().copied());
            }
        }

        None
    }

    fn open_comment_composer(&mut self) {
        self.dispatcher.clear();

        // If cursor is directly on an existing inline comment, open it for editing.
        if self.focus == FocusPane::Diff {
            if let Some(&DiffRow::InlineComment { comment_id, .. }) =
                self.diff_view.rows.get(self.diff_view.cursor)
            {
                if let Some(entry) = self.comment_by_id(comment_id).cloned() {
                    let mut options = vec![entry.comment.anchor.clone()];
                    if let Some(file) = self.selected_file_analysis() {
                        push_unique_anchor(
                            &mut options,
                            CommentAnchor::File {
                                path: file.path.clone(),
                            },
                        );
                    }
                    push_unique_anchor(&mut options, CommentAnchor::Overall);
                    self.composer = Some(CommentComposer::new(
                        options,
                        self.config.ui.editor_mode,
                        Some((entry.id, &entry.comment.body)),
                    ));
                    self.overlay = ActiveOverlay::Comment;
                    return;
                }
            }
        }

        let options = self.build_anchor_options_for_cursor();
        self.composer = Some(CommentComposer::new(
            options,
            self.config.ui.editor_mode,
            None,
        ));
        self.overlay = ActiveOverlay::Comment;
    }

    fn build_anchor_options_for_cursor(&self) -> Vec<CommentAnchor> {
        let mut options = Vec::new();
        let Some(file_analysis) = self.selected_file_analysis() else {
            options.push(CommentAnchor::Overall);
            return options;
        };
        let path = file_analysis.path.clone();
        let file_diff = self.selected_file_diff();

        if self.focus == FocusPane::Diff {
            match self.diff_view.rows.get(self.diff_view.cursor) {
                Some(
                    DiffRow::DiffLine {
                        hunk_index,
                        old_line_no,
                        new_line_no,
                        ..
                    }
                    | DiffRow::ExpandedContext {
                        hunk_index,
                        old_line_no,
                        new_line_no,
                        ..
                    },
                ) => {
                    if let Some(line_no) = new_line_no.or(*old_line_no) {
                        push_unique_anchor(
                            &mut options,
                            CommentAnchor::LineRange {
                                path: path.clone(),
                                line_start: line_no,
                                line_end: line_no,
                            },
                        );
                    }
                    if let Some(hunk_anchor) =
                        file_diff.and_then(|fd| build_hunk_anchor(&path, fd, *hunk_index))
                    {
                        push_unique_anchor(&mut options, hunk_anchor);
                    }
                }
                Some(DiffRow::InlineFinding {
                    hunk_index,
                    finding_index,
                }) => {
                    if let Some(finding) = self.report.findings.get(*finding_index) {
                        push_unique_anchor(
                            &mut options,
                            CommentAnchor::LineRange {
                                path: finding.path.clone(),
                                line_start: finding.line_start,
                                line_end: finding.line_end,
                            },
                        );
                    }
                    if let Some(h_idx) = hunk_index {
                        if let Some(hunk_anchor) =
                            file_diff.and_then(|fd| build_hunk_anchor(&path, fd, *h_idx))
                        {
                            push_unique_anchor(&mut options, hunk_anchor);
                        }
                    }
                }
                Some(DiffRow::HunkHeader { hunk_index, .. }) => {
                    if let Some(hunk_anchor) =
                        file_diff.and_then(|fd| build_hunk_anchor(&path, fd, *hunk_index))
                    {
                        push_unique_anchor(&mut options, hunk_anchor);
                    }
                }
                _ => {}
            }
        }

        push_unique_anchor(&mut options, CommentAnchor::File { path });
        push_unique_anchor(&mut options, CommentAnchor::Overall);
        options
    }

    fn expand_active_hunk_context(&mut self) {
        let Some(file_index) = self.selected_file_analysis().map(|f| f.file_index) else {
            self.status_message = Some("No file selected for context expansion".to_owned());
            return;
        };
        let Some(hunk_idx) = self.diff_view.active_hunk_index() else {
            self.status_message = Some("Move cursor onto a hunk to expand context".to_owned());
            return;
        };
        let Some((file_status, hunk_id)) = self
            .diff
            .files
            .get(file_index)
            .and_then(|fd| fd.hunks.get(hunk_idx).map(|h| (fd.status, h.id.clone())))
        else {
            return;
        };

        // If the hunk was folded, unfold it before expanding surrounding context.
        if self.collapsed_hunks.remove(&hunk_id) {
            self.rebuild_current_diff_view_on_hunk(hunk_idx);
        }

        let anchor_line = match self.diff_view.rows.get(self.diff_view.cursor) {
            Some(
                DiffRow::DiffLine {
                    old_line_no,
                    new_line_no,
                    ..
                }
                | DiffRow::ExpandedContext {
                    old_line_no,
                    new_line_no,
                    ..
                },
            ) => {
                if file_status == FileStatus::Deleted {
                    *old_line_no
                } else {
                    new_line_no.or(*old_line_no)
                }
            }
            _ => None,
        };

        let outcome = {
            let Some(file_diff) = self.diff.files.get(file_index) else {
                return;
            };
            let current = self.expanded_contexts.get(&hunk_id);
            next_hunk_context_expansion_with_compiled_overrides(
                file_diff,
                hunk_idx,
                anchor_line,
                current,
                &self.compiled_language_overrides,
            )
        };

        match outcome {
            ContextExpansionOutcome::Expanded(exp) => {
                let label = exp.label.clone();
                self.expanded_contexts.insert(hunk_id, exp);
                self.highlight_cache.remove(&file_index);
                self.ensure_highlights_for_file(file_index);
                self.rebuild_current_diff_view_preserving_cursor();
                self.status_message = Some(format!("Expanded context: {label}"));
            }
            ContextExpansionOutcome::Collapsed => {
                self.expanded_contexts.remove(&hunk_id);
                self.rebuild_current_diff_view_on_hunk(hunk_idx);
                self.status_message = Some("Collapsed expanded context".to_owned());
            }
            ContextExpansionOutcome::Unavailable => {
                self.status_message =
                    Some("Full file contents unavailable for context expansion".to_owned());
            }
            ContextExpansionOutcome::AlreadyFull => {
                self.status_message =
                    Some("Hunk already shows full surrounding context".to_owned());
            }
        }
    }

    fn open_gate_verdict(&mut self) {
        self.dispatcher.clear();
        let summary = self.session_summary();
        let kept_findings = self.kept_findings();
        let comments: Vec<ReviewComment> = self
            .comments
            .iter()
            .map(|entry| entry.comment.clone())
            .collect();
        let diff_summary = DiffScopeSummary::from_report(&self.report);

        self.gate_verdict = Some(GateVerdictState::new(
            &self.diff.source_label,
            diff_summary,
            summary,
            kept_findings,
            comments,
            &self.config,
        ));
        self.overlay = ActiveOverlay::GateVerdict;
    }

    fn resolve_hunk_id_for_anchor(&self, anchor: &CommentAnchor) -> Option<HunkId> {
        match anchor {
            CommentAnchor::Overall | CommentAnchor::File { .. } => None,
            CommentAnchor::Hunk {
                path,
                line_start,
                hunk_id,
                ..
            } => {
                if let Some(id) = hunk_id {
                    return Some(id.clone());
                }
                self.find_hunk_id_for_line(path, *line_start)
            }
            CommentAnchor::LineRange {
                path, line_start, ..
            } => self.find_hunk_id_for_line(path, *line_start),
        }
    }

    fn find_hunk_id_for_line(&self, path: &Path, line_no: u32) -> Option<HunkId> {
        let file = self.diff.find_file(path)?;
        for hunk in &file.hunks {
            if hunk_contains_line(hunk, line_no) {
                return Some(hunk.id.clone());
            }
        }
        // Mirror `partition_file_comments_by_hunk`: lines anchored on expanded context map to the
        // nearest hunk in the file so hunk review state stays consistent with inline comment placement.
        file.hunks
            .iter()
            .min_by_key(|h| {
                let start = if h.new_count > 0 {
                    h.new_start
                } else {
                    h.old_start
                };
                start.abs_diff(line_no)
            })
            .map(|h| h.id.clone())
    }

    fn recompute_hunk_commented_state(&mut self, hunk_id: &HunkId) {
        if self.hunk_state(hunk_id) != HunkReviewState::Commented {
            return;
        }
        let has_kept_smell = self
            .report
            .findings
            .iter()
            .enumerate()
            .any(|(idx, finding)| {
                finding.hunk_id.as_ref() == Some(hunk_id)
                    && self.smell_state(idx) == SmellTriageState::Kept
            });
        let has_comment = self.comments.iter().any(|entry| {
            self.resolve_hunk_id_for_anchor(&entry.comment.anchor)
                .as_ref()
                == Some(hunk_id)
        });
        if !has_kept_smell && !has_comment {
            self.hunk_states
                .insert(hunk_id.clone(), HunkReviewState::Unreviewed);
        }
    }

    fn has_unreviewed_mechanical_hunks(&self) -> bool {
        self.report.files.iter().any(|file| {
            file.hunks.iter().any(|hunk| {
                (file.lane == ReviewLane::Mechanical || hunk.lane == ReviewLane::Mechanical)
                    && self.hunk_state(&hunk.hunk_id) == HunkReviewState::Unreviewed
            })
        })
    }

    fn set_all_reviewed_status_message(&mut self) {
        let remaining = self.remaining_unreviewed_hunks();
        if remaining == 0 {
            let gate_key = self.keymap.binding_label(KeyAction::GateVerdict);
            self.status_message = Some(format!(
                "All hunks reviewed — press `{gate_key}` for Gate Verdict"
            ));
        } else {
            let mech_key = self.keymap.binding_label(KeyAction::ToggleMechanical);
            let group_key = self.keymap.binding_label(KeyAction::ApproveGroup);
            self.status_message = Some(format!(
                "All visible hunks reviewed ({remaining} mechanical hidden — `{mech_key}` show, `{group_key}` approve)"
            ));
        }
    }

    fn rebuild_current_diff_view_on_hunk(&mut self, hunk_index: usize) {
        let Some(analysis_idx) = self.selected_file_idx else {
            return;
        };
        let Some(file_analysis) = self.report.files.get(analysis_idx) else {
            return;
        };
        let Some(file_diff) = self.diff.files.get(file_analysis.file_index) else {
            return;
        };
        let prev_scroll = self.diff_view.scroll_offset;
        let prev_horizontal_offset = self.diff_view.horizontal_scroll;
        let prev_content_width = self.diff_view.viewport_content_width;
        self.diff_view = DiffViewState::for_file_with_state(
            file_analysis,
            file_diff,
            &self.report.findings,
            &self.collapsed_hunks,
            &self.expanded_contexts,
            &self.comments,
            self.diff_view.viewport_height,
        );
        self.diff_view.scroll_offset = prev_scroll;
        self.diff_view.horizontal_scroll = prev_horizontal_offset;
        self.diff_view
            .set_viewport_content_width(prev_content_width);
        if let Some(&header_row) = self.diff_view.hunk_header_rows.get(hunk_index) {
            self.diff_view.jump_to_row(header_row);
        } else {
            self.diff_view.ensure_cursor_visible();
        }
        self.search
            .refresh_for_rows(&self.diff_view.rows, self.diff_view.cursor);
    }

    fn rebuild_current_diff_view_preserving_cursor(&mut self) {
        let Some(analysis_idx) = self.selected_file_idx else {
            return;
        };
        let Some(file_analysis) = self.report.files.get(analysis_idx) else {
            return;
        };
        let Some(file_diff) = self.diff.files.get(file_analysis.file_index) else {
            return;
        };

        let anchor_key = self
            .diff_view
            .rows
            .get(self.diff_view.cursor)
            .map(CursorAnchor::from_row);
        let prev_cursor = self.diff_view.cursor;
        let prev_scroll = self.diff_view.scroll_offset;
        let prev_horizontal_offset = self.diff_view.horizontal_scroll;
        let prev_content_width = self.diff_view.viewport_content_width;

        self.diff_view = DiffViewState::for_file_with_state(
            file_analysis,
            file_diff,
            &self.report.findings,
            &self.collapsed_hunks,
            &self.expanded_contexts,
            &self.comments,
            self.diff_view.viewport_height,
        );

        let restored_row = anchor_key
            .and_then(|anchor| {
                self.diff_view
                    .rows
                    .iter()
                    .position(|row| anchor.matches(row))
            })
            .unwrap_or_else(|| prev_cursor.min(self.diff_view.rows.len().saturating_sub(1)));

        self.diff_view.cursor = restored_row;
        self.diff_view.scroll_offset = prev_scroll;
        self.diff_view.horizontal_scroll = prev_horizontal_offset;
        self.diff_view
            .set_viewport_content_width(prev_content_width);
        self.diff_view.ensure_cursor_visible();
        self.search
            .refresh_for_rows(&self.diff_view.rows, self.diff_view.cursor);
    }

    fn select_adjacent_file(&mut self, delta: isize) {
        let visible = self.visible_file_indices();
        if visible.is_empty() {
            self.selected_file_idx = None;
            self.diff_view = DiffViewState::default();
            return;
        }

        let current_pos = self
            .selected_file_idx
            .and_then(|sel| visible.iter().position(|&idx| idx == sel))
            .unwrap_or(0);

        let next_pos = if delta >= 0 {
            let offset = usize::try_from(delta).unwrap_or(usize::MAX);
            current_pos
                .saturating_add(offset)
                .min(visible.len().saturating_sub(1))
        } else {
            let offset = delta.unsigned_abs();
            current_pos.saturating_sub(offset)
        };

        if let Some(&target_idx) = visible.get(next_pos) {
            if self.selected_file_idx != Some(target_idx) {
                self.select_file_by_analysis_index(target_idx);
            }
        }
    }

    fn jump_next_hunk_n(&mut self, count: usize) {
        for _ in 0..count.max(1) {
            if !self.jump_next_hunk() {
                break;
            }
        }
    }

    fn jump_prev_hunk_n(&mut self, count: usize) {
        for _ in 0..count.max(1) {
            if !self.jump_prev_hunk() {
                break;
            }
        }
    }

    fn jump_next_hunk(&mut self) -> bool {
        if self.selected_file_idx.is_none() {
            return false;
        }

        if let Some(current_hunk) = self.diff_view.active_hunk_index() {
            if let Some(&next_row) = self.diff_view.hunk_header_rows.get(current_hunk + 1) {
                self.diff_view.jump_to_row(next_row);
                return true;
            }
        } else if let Some(&first_row) = self
            .diff_view
            .hunk_header_rows
            .iter()
            .find(|&&row| row > self.diff_view.cursor)
        {
            self.diff_view.jump_to_row(first_row);
            return true;
        }

        // Already on the last hunk of the current file: smoothly advance to the next visible file.
        let visible = self.visible_file_indices();
        let Some(current_pos) = self
            .selected_file_idx
            .and_then(|sel| visible.iter().position(|&idx| idx == sel))
        else {
            return false;
        };

        if let Some(&next_file_idx) = visible.get(current_pos + 1) {
            self.select_file_by_analysis_index(next_file_idx);
            if let Some(&first_row) = self.diff_view.hunk_header_rows.first() {
                self.diff_view.jump_to_row(first_row);
            }
            return true;
        }
        false
    }

    fn jump_prev_hunk(&mut self) -> bool {
        if self.selected_file_idx.is_none() {
            return false;
        }

        if let Some(current_hunk) = self.diff_view.active_hunk_index() {
            if current_hunk > 0 {
                if let Some(&prev_row) = self.diff_view.hunk_header_rows.get(current_hunk - 1) {
                    self.diff_view.jump_to_row(prev_row);
                    return true;
                }
            }
        } else if let Some(&prev_row) = self
            .diff_view
            .hunk_header_rows
            .iter()
            .rev()
            .find(|&&row| row < self.diff_view.cursor)
        {
            self.diff_view.jump_to_row(prev_row);
            return true;
        }

        // Already at the first hunk of the current file: smoothly move to the previous visible file's last hunk.
        let visible = self.visible_file_indices();
        let Some(current_pos) = self
            .selected_file_idx
            .and_then(|sel| visible.iter().position(|&idx| idx == sel))
        else {
            return false;
        };

        if current_pos > 0 {
            if let Some(&prev_file_idx) = visible.get(current_pos - 1) {
                self.select_file_by_analysis_index(prev_file_idx);
                if let Some(&last_row) = self.diff_view.hunk_header_rows.last() {
                    self.diff_view.jump_to_row(last_row);
                }
                return true;
            }
        }
        false
    }

    fn collect_visible_unreviewed_queue(
        &self,
        visible_files: &[usize],
    ) -> Vec<(usize, usize, usize)> {
        let mut candidates = Vec::new();
        for (file_rank, &analysis_idx) in visible_files.iter().enumerate() {
            let Some(file) = self.report.files.get(analysis_idx) else {
                continue;
            };
            // Every hunk of a visible file is rendered in the diff pane and counted in
            // `file_progress`, so include all unreviewed hunks regardless of per-hunk lane.
            // (`show_mechanical == false` already hides `ReviewLane::Mechanical` files via
            // `visible_files`.)
            for hunk in &file.hunks {
                if self.hunk_state(&hunk.hunk_id) == HunkReviewState::Unreviewed {
                    candidates.push((file_rank, analysis_idx, hunk.hunk_index));
                }
            }
        }
        candidates
    }

    fn advance_to_next_unreviewed_after(
        &mut self,
        current: Option<(usize, Option<usize>)>,
    ) -> bool {
        self.advance_to_next_unreviewed_by(current, 1)
    }

    fn advance_to_next_unreviewed_by(
        &mut self,
        current: Option<(usize, Option<usize>)>,
        steps: usize,
    ) -> bool {
        let visible_files = self.visible_file_indices();
        let candidates = self.collect_visible_unreviewed_queue(&visible_files);
        let len = candidates.len();
        if len == 0 {
            return false;
        }

        let step_count = steps.max(1);
        let target_idx = match current {
            Some((cur_file, Some(cur_hunk))) => {
                if let Some(pos) = candidates
                    .iter()
                    .position(|&(_, f_idx, h_idx)| f_idx == cur_file && h_idx == cur_hunk)
                {
                    (pos + (step_count % len)) % len
                } else {
                    // Finish every remaining visible unreviewed hunk in `cur_file` before
                    // crossing to the next visible file in sidebar order:
                    // 1. Next unreviewed hunk after `cur_hunk` in `cur_file`
                    // 2. Earliest remaining unreviewed hunk earlier in `cur_file`
                    // 3. First unreviewed hunk in a later visible file in sidebar order
                    // 4. Wrap to the top of the visible unreviewed queue
                    let base = visible_files
                        .iter()
                        .position(|&idx| idx == cur_file)
                        .and_then(|cur_rank| {
                            candidates
                                .iter()
                                .position(|&(cand_rank, _, h_idx)| {
                                    cand_rank == cur_rank && h_idx > cur_hunk
                                })
                                .or_else(|| {
                                    candidates
                                        .iter()
                                        .position(|&(cand_rank, _, _)| cand_rank == cur_rank)
                                })
                                .or_else(|| {
                                    candidates
                                        .iter()
                                        .position(|&(cand_rank, _, _)| cand_rank > cur_rank)
                                })
                        })
                        .unwrap_or(0);
                    (base + ((step_count - 1) % len)) % len
                }
            }
            Some((cur_file, None)) => {
                // Cursor is on a file-level row or 0-hunk file: pick the first unreviewed hunk
                // in this file (if any) or the next unreviewed file in sidebar order.
                let base = visible_files
                    .iter()
                    .position(|&idx| idx == cur_file)
                    .and_then(|cur_rank| {
                        candidates
                            .iter()
                            .position(|&(cand_rank, _, _)| cand_rank >= cur_rank)
                    })
                    .unwrap_or(0);
                (base + ((step_count - 1) % len)) % len
            }
            None => (step_count - 1) % len,
        };
        let (_, target_file, target_hunk) = candidates[target_idx];

        if self.selected_file_idx != Some(target_file) {
            self.select_file_by_analysis_index(target_file);
        }
        if let Some(&row_idx) = self.diff_view.hunk_header_rows.get(target_hunk) {
            self.diff_view.jump_to_row(row_idx);
        }
        self.focus = FocusPane::Diff;
        true
    }

    fn jump_next_unreviewed_hunk(&mut self) {
        self.jump_next_unreviewed_hunk_by(1);
    }

    fn jump_next_unreviewed_hunk_by(&mut self, steps: usize) {
        let current = self
            .selected_file_idx
            .map(|f_idx| (f_idx, self.diff_view.active_hunk_index()));

        if !self.advance_to_next_unreviewed_by(current, steps) {
            self.set_all_reviewed_status_message();
        }
    }

    fn toggle_mechanical_lane(&mut self) {
        self.show_mechanical = !self.show_mechanical;
        self.sidebar_rows = build_sidebar_rows(&self.report, self.show_mechanical);
        self.status_message = Some(if self.show_mechanical {
            "Mechanical lane shown".to_owned()
        } else {
            "Mechanical lane hidden".to_owned()
        });

        let visible = self.visible_file_indices();
        if let Some(sel) = self.selected_file_idx {
            if !visible.contains(&sel) {
                if let Some(&fallback) = visible.last() {
                    self.select_file_by_analysis_index(fallback);
                } else {
                    self.selected_file_idx = None;
                    self.diff_view = DiffViewState::default();
                }
            }
        } else if let Some(&first) = visible.first() {
            self.select_file_by_analysis_index(first);
        }
        self.ensure_sidebar_selection_visible();
    }

    fn ensure_sidebar_selection_visible(&mut self) {
        if self.sidebar_rows.is_empty() {
            self.sidebar_scroll = 0;
            return;
        }

        let Some(selected_idx) = self.selected_file_idx else {
            self.sidebar_scroll = 0;
            return;
        };

        let Some(row_pos) = self
            .sidebar_rows
            .iter()
            .position(|row| matches!(row, SidebarRow::File { analysis_index } if *analysis_index == selected_idx))
        else {
            self.sidebar_scroll = 0;
            return;
        };

        let vh = self.sidebar_viewport_height.max(1);
        let max_scroll = self.sidebar_rows.len().saturating_sub(vh);

        // Prefer showing the enclosing lane header when selecting the first file in a lane.
        let desired_top = if row_pos > 0
            && matches!(
                self.sidebar_rows[row_pos - 1],
                SidebarRow::LaneHeader { .. }
            ) {
            row_pos - 1
        } else {
            row_pos
        };

        if desired_top < self.sidebar_scroll {
            self.sidebar_scroll = desired_top;
        } else if row_pos >= self.sidebar_scroll.saturating_add(vh) {
            self.sidebar_scroll = row_pos.saturating_add(1).saturating_sub(vh);
        }

        self.sidebar_scroll = self.sidebar_scroll.min(max_scroll);
    }
}

/// Returns `true` when `action` is a repeatable navigation/scroll/resize motion rather than a
/// discrete triage, toggle, or session-control action.
const fn action_allows_repeat(action: KeyAction) -> bool {
    match action {
        KeyAction::LineDown
        | KeyAction::LineUp
        | KeyAction::ScrollLeft
        | KeyAction::ScrollRight
        | KeyAction::HalfPageDown
        | KeyAction::HalfPageUp
        | KeyAction::PageDown
        | KeyAction::PageUp
        | KeyAction::NextHunk
        | KeyAction::PrevHunk
        | KeyAction::NextFile
        | KeyAction::PrevFile
        | KeyAction::SearchNext
        | KeyAction::SearchPrev
        | KeyAction::NextUnreviewed
        | KeyAction::SidebarGrow
        | KeyAction::SidebarShrink => true,
        KeyAction::ScrollLineStart
        | KeyAction::ScrollLineEnd
        | KeyAction::Top
        | KeyAction::Bottom
        | KeyAction::CenterView
        | KeyAction::TopView
        | KeyAction::BottomView
        | KeyAction::FocusSidebar
        | KeyAction::FocusDiff
        | KeyAction::Search
        | KeyAction::SearchBackward
        | KeyAction::ApproveHunk
        | KeyAction::ApproveGroup
        | KeyAction::Comment
        | KeyAction::KeepSmell
        | KeyAction::DismissSmell
        | KeyAction::ToggleMechanical
        | KeyAction::ToggleSidebar
        | KeyAction::ToggleLineNumbers
        | KeyAction::ExpandContext
        | KeyAction::GateVerdict
        | KeyAction::Help
        | KeyAction::Quit => false,
    }
}

/// Returns `true` for built-in unmatched navigation aliases that should continue repeating when held.
const fn is_repeatable_builtin_stroke(stroke: KeyStroke) -> bool {
    stroke.modifiers.is_empty()
        && matches!(
            stroke.code,
            KeyCode::Up
                | KeyCode::Down
                | KeyCode::Left
                | KeyCode::Right
                | KeyCode::PageUp
                | KeyCode::PageDown
                | KeyCode::Char('p')
        )
}

#[derive(Debug, Clone, Copy)]
enum CursorAnchor {
    HunkHeader(usize),
    DiffLine(usize, usize),
    InlineFinding(usize),
    InlineComment(usize),
    ExpandedContext(usize, Option<u32>, Option<u32>),
}

impl CursorAnchor {
    fn from_row(row: &DiffRow) -> Self {
        match row {
            DiffRow::HunkHeader { hunk_index, .. } => Self::HunkHeader(*hunk_index),
            DiffRow::DiffLine {
                hunk_index,
                line_index,
                ..
            } => Self::DiffLine(*hunk_index, *line_index),
            DiffRow::InlineFinding { finding_index, .. } => Self::InlineFinding(*finding_index),
            DiffRow::InlineComment { comment_id, .. } => Self::InlineComment(*comment_id),
            DiffRow::ExpandedContext {
                hunk_index,
                old_line_no,
                new_line_no,
                ..
            } => Self::ExpandedContext(*hunk_index, *old_line_no, *new_line_no),
            DiffRow::Notice(_) => Self::HunkHeader(0),
        }
    }

    fn matches(self, row: &DiffRow) -> bool {
        match (self, row) {
            (Self::HunkHeader(a), DiffRow::HunkHeader { hunk_index: b, .. })
            | (
                Self::InlineFinding(a),
                DiffRow::InlineFinding {
                    finding_index: b, ..
                },
            )
            | (Self::InlineComment(a), DiffRow::InlineComment { comment_id: b, .. }) => a == *b,
            (
                Self::DiffLine(ha, la),
                DiffRow::DiffLine {
                    hunk_index: hb,
                    line_index: lb,
                    ..
                },
            ) => ha == *hb && la == *lb,
            (
                Self::ExpandedContext(ha, oa, na),
                DiffRow::ExpandedContext {
                    hunk_index: hb,
                    old_line_no: ob,
                    new_line_no: nb,
                    ..
                },
            ) => ha == *hb && oa == *ob && na == *nb,
            _ => false,
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Pure diff-row builder helper appends expanded context, lines, findings, and comments for one hunk"
)]
fn append_expanded_hunk_body(
    hunk_idx: usize,
    hunk: &Hunk,
    hunk_finding_indices: &[usize],
    findings: &[Finding],
    hunk_comments: &HunkComments,
    expansion: Option<&HunkContextExpansion>,
    rows: &mut Vec<DiffRow>,
    max_old_line_no: &mut u32,
    max_new_line_no: &mut u32,
) {
    // Hunk-level comments appear directly beneath the hunk header.
    for &comment_id in &hunk_comments.header {
        rows.push(DiffRow::InlineComment {
            hunk_index: Some(hunk_idx),
            comment_id,
        });
    }

    // On-demand expanded lines preceding this hunk.
    if let Some(exp) = expansion {
        for ctx in &exp.before_lines {
            if let Some(old_no) = ctx.old_line_no {
                *max_old_line_no = (*max_old_line_no).max(old_no);
            }
            if let Some(new_no) = ctx.new_line_no {
                *max_new_line_no = (*max_new_line_no).max(new_no);
            }
            rows.push(DiffRow::ExpandedContext {
                hunk_index: hunk_idx,
                old_line_no: ctx.old_line_no,
                new_line_no: ctx.new_line_no,
                content: ctx.content.clone(),
            });
        }
    }

    let (anchored_findings, trailing_findings) =
        anchor_hunk_findings(&hunk.lines, hunk_finding_indices, findings);

    for (line_idx, line) in hunk.lines.iter().enumerate() {
        rows.push(DiffRow::DiffLine {
            hunk_index: hunk_idx,
            line_index: line_idx,
            kind: line.kind,
            old_line_no: line.old_line_no,
            new_line_no: line.new_line_no,
            content: line.content.clone(),
        });

        for &finding_index in &anchored_findings[line_idx] {
            rows.push(DiffRow::InlineFinding {
                hunk_index: Some(hunk_idx),
                finding_index,
            });
        }

        for &comment_id in &hunk_comments.by_line[line_idx] {
            rows.push(DiffRow::InlineComment {
                hunk_index: Some(hunk_idx),
                comment_id,
            });
        }
    }

    for finding_index in trailing_findings {
        rows.push(DiffRow::InlineFinding {
            hunk_index: Some(hunk_idx),
            finding_index,
        });
    }

    for &comment_id in &hunk_comments.trailing {
        rows.push(DiffRow::InlineComment {
            hunk_index: Some(hunk_idx),
            comment_id,
        });
    }

    // On-demand expanded lines following this hunk.
    if let Some(exp) = expansion {
        for ctx in &exp.after_lines {
            if let Some(old_no) = ctx.old_line_no {
                *max_old_line_no = (*max_old_line_no).max(old_no);
            }
            if let Some(new_no) = ctx.new_line_no {
                *max_new_line_no = (*max_new_line_no).max(new_no);
            }
            rows.push(DiffRow::ExpandedContext {
                hunk_index: hunk_idx,
                old_line_no: ctx.old_line_no,
                new_line_no: ctx.new_line_no,
                content: ctx.content.clone(),
            });
        }
    }
}

struct HunkComments {
    header: Vec<usize>,
    by_line: Vec<Vec<usize>>,
    trailing: Vec<usize>,
}

impl HunkComments {
    fn for_hunk(line_count: usize) -> Self {
        Self {
            header: Vec::new(),
            by_line: vec![Vec::new(); line_count],
            trailing: Vec::new(),
        }
    }

    fn total_count(&self) -> usize {
        self.header.len() + self.by_line.iter().map(Vec::len).sum::<usize>() + self.trailing.len()
    }
}

fn partition_file_comments_by_hunk(
    file_path: &Path,
    hunks: &[Hunk],
    comments: &[CommentEntry],
) -> Vec<HunkComments> {
    let mut out: Vec<HunkComments> = hunks
        .iter()
        .map(|hunk| HunkComments::for_hunk(hunk.lines.len()))
        .collect();

    for entry in comments {
        match &entry.comment.anchor {
            CommentAnchor::Hunk {
                path,
                line_start,
                hunk_id,
                ..
            } if path == file_path => {
                let target_hunk = hunk_id
                    .as_ref()
                    .and_then(|id| hunks.iter().position(|h| &h.id == id))
                    .or_else(|| {
                        hunks
                            .iter()
                            .position(|h| hunk_contains_line(h, *line_start))
                    });
                if let Some(h_idx) = target_hunk {
                    out[h_idx].header.push(entry.id);
                }
            }
            CommentAnchor::LineRange {
                path, line_start, ..
            } if path == file_path => {
                if let Some((h_idx, maybe_line_idx)) = find_line_anchor_in_hunks(hunks, *line_start)
                {
                    if let Some(line_idx) = maybe_line_idx {
                        out[h_idx].by_line[line_idx].push(entry.id);
                    } else {
                        out[h_idx].trailing.push(entry.id);
                    }
                } else if !out.is_empty() {
                    // Comment anchored on an expanded surrounding context line: attach to nearest hunk.
                    let nearest = hunks
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, h)| {
                            let start = if h.new_count > 0 {
                                h.new_start
                            } else {
                                h.old_start
                            };
                            start.abs_diff(*line_start)
                        })
                        .map_or(0, |(idx, _)| idx);
                    out[nearest].trailing.push(entry.id);
                }
            }
            CommentAnchor::Overall
            | CommentAnchor::File { .. }
            | CommentAnchor::Hunk { .. }
            | CommentAnchor::LineRange { .. } => {}
        }
    }

    out
}

fn find_line_anchor_in_hunks(hunks: &[Hunk], line_no: u32) -> Option<(usize, Option<usize>)> {
    for (h_idx, hunk) in hunks.iter().enumerate() {
        let exact = hunk
            .lines
            .iter()
            .position(|l| l.kind == DiffLineKind::Added && l.new_line_no == Some(line_no))
            .or_else(|| {
                hunk.lines
                    .iter()
                    .position(|l| l.kind == DiffLineKind::Context && l.new_line_no == Some(line_no))
            })
            .or_else(|| {
                hunk.lines
                    .iter()
                    .position(|l| l.kind == DiffLineKind::Removed && l.old_line_no == Some(line_no))
            });
        if let Some(line_idx) = exact {
            return Some((h_idx, Some(line_idx)));
        }
        if hunk_contains_line(hunk, line_no) {
            return Some((h_idx, None));
        }
    }
    None
}

fn hunk_contains_line(hunk: &Hunk, line_no: u32) -> bool {
    if hunk
        .lines
        .iter()
        .any(|line| line.new_line_no == Some(line_no) || line.old_line_no == Some(line_no))
    {
        return true;
    }
    let new_end = hunk
        .new_start
        .saturating_add(hunk.new_count.saturating_sub(1));
    if hunk.new_count > 0 && line_no >= hunk.new_start && line_no <= new_end {
        return true;
    }
    let old_end = hunk
        .old_start
        .saturating_add(hunk.old_count.saturating_sub(1));
    hunk.old_count > 0 && line_no >= hunk.old_start && line_no <= old_end
}

fn build_hunk_anchor(
    path: &Path,
    file_diff: &FileDiff,
    hunk_index: usize,
) -> Option<CommentAnchor> {
    let hunk = file_diff.hunks.get(hunk_index)?;
    let (line_start, line_end) = if hunk.new_count > 0 {
        let start = hunk.new_start.max(1);
        let end = start.saturating_add(hunk.new_count.saturating_sub(1));
        (start, end)
    } else {
        let start = hunk.old_start.max(1);
        let end = start.saturating_add(hunk.old_count.saturating_sub(1));
        (start, end)
    };
    Some(CommentAnchor::Hunk {
        path: path.to_path_buf(),
        line_start,
        line_end,
        hunk_id: Some(hunk.id.clone()),
    })
}

fn push_unique_anchor(options: &mut Vec<CommentAnchor>, candidate: CommentAnchor) {
    if !options.contains(&candidate) {
        options.push(candidate);
    }
}

fn anchor_hunk_findings(
    lines: &[diffvet_core::DiffLine],
    hunk_finding_indices: &[usize],
    findings: &[Finding],
) -> (Vec<Vec<usize>>, Vec<usize>) {
    // Anchor each hunk finding to its best-matching line:
    // 1) Added line with `new_line_no == line_start`
    // 2) Context line with `new_line_no == line_start`
    // 3) Removed line with `old_line_no == line_start`
    // 4) Unmatched -> rendered at the end of the hunk.
    let mut anchored = vec![Vec::new(); lines.len()];
    let mut trailing = Vec::new();

    for &finding_index in hunk_finding_indices {
        let Some(finding) = findings.get(finding_index) else {
            continue;
        };
        let target_line = lines
            .iter()
            .position(|line| {
                line.kind == DiffLineKind::Added && line.new_line_no == Some(finding.line_start)
            })
            .or_else(|| {
                lines.iter().position(|line| {
                    line.kind == DiffLineKind::Context
                        && line.new_line_no == Some(finding.line_start)
                })
            })
            .or_else(|| {
                lines.iter().position(|line| {
                    line.kind == DiffLineKind::Removed
                        && line.old_line_no == Some(finding.line_start)
                })
            });

        if let Some(target_idx) = target_line {
            anchored[target_idx].push(finding_index);
        } else {
            trailing.push(finding_index);
        }
    }

    (anchored, trailing)
}

fn row_belongs_to_hunk(row: &DiffRow, target_hunk: usize) -> bool {
    match row {
        DiffRow::HunkHeader { hunk_index, .. }
        | DiffRow::DiffLine { hunk_index, .. }
        | DiffRow::ExpandedContext { hunk_index, .. } => *hunk_index == target_hunk,
        DiffRow::InlineFinding { hunk_index, .. } | DiffRow::InlineComment { hunk_index, .. } => {
            *hunk_index == Some(target_hunk)
        }
        DiffRow::Notice(_) => false,
    }
}

fn format_diff_row_for_editor(row: &DiffRow) -> Option<String> {
    match row {
        DiffRow::HunkHeader { header, .. } => Some(header.clone()),
        DiffRow::DiffLine {
            kind,
            old_line_no,
            new_line_no,
            content,
            ..
        } => {
            let sign = match kind {
                DiffLineKind::Added => '+',
                DiffLineKind::Removed => '-',
                DiffLineKind::Context => ' ',
            };
            let line_no = new_line_no
                .or(*old_line_no)
                .map_or_else(|| "    ".to_owned(), |n| format!("{n:>4}"));
            Some(format!("{line_no} | {sign}{content}"))
        }
        DiffRow::ExpandedContext {
            old_line_no,
            new_line_no,
            content,
            ..
        } => {
            let line_no = new_line_no
                .or(*old_line_no)
                .map_or_else(|| "    ".to_owned(), |n| format!("{n:>4}"));
            Some(format!("{line_no} |  {content}"))
        }
        DiffRow::InlineFinding { .. } | DiffRow::InlineComment { .. } | DiffRow::Notice(_) => None,
    }
}

fn format_hunk_editor_context(hunk: &Hunk, max_lines: usize) -> Vec<String> {
    let mut out = Vec::with_capacity(max_lines);
    if max_lines == 0 {
        return out;
    }
    out.push(hunk.header.clone());
    for line in hunk.lines.iter().take(max_lines.saturating_sub(1)) {
        let sign = match line.kind {
            DiffLineKind::Added => '+',
            DiffLineKind::Removed => '-',
            DiffLineKind::Context => ' ',
        };
        let line_no = line
            .new_line_no
            .or(line.old_line_no)
            .map_or_else(|| "    ".to_owned(), |n| format!("{n:>4}"));
        out.push(format!("{line_no} | {sign}{}", line.content));
    }
    out
}

fn row_code_content(row: &DiffRow) -> Option<&str> {
    match row {
        DiffRow::DiffLine { content, .. } | DiffRow::ExpandedContext { content, .. } => {
            Some(content.as_str())
        }
        DiffRow::HunkHeader { .. }
        | DiffRow::InlineFinding { .. }
        | DiffRow::InlineComment { .. }
        | DiffRow::Notice(_) => None,
    }
}

fn compute_max_content_width(rows: &[DiffRow]) -> usize {
    rows.iter()
        .filter_map(row_code_content)
        .map(sanitized_display_width)
        .max()
        .unwrap_or(0)
}

fn sanitized_display_width(text: &str) -> usize {
    if text.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        return text.len();
    }
    let mut width = 0usize;
    for ch in text.chars() {
        if ch == '\t' {
            width = width.saturating_add(4);
        } else if !ch.is_control() {
            width = width.saturating_add(char_display_width(ch));
        }
    }
    width
}

fn build_sidebar_rows(report: &AnalysisReport, show_mechanical: bool) -> Vec<SidebarRow> {
    let mut rows = Vec::new();
    for lane in [
        ReviewLane::Flagged,
        ReviewLane::CoreLogic,
        ReviewLane::Mechanical,
    ] {
        let indices: Vec<usize> = report
            .files
            .iter()
            .enumerate()
            .filter(|(_, file)| file.lane == lane)
            .map(|(idx, _)| idx)
            .collect();

        if indices.is_empty() {
            continue;
        }

        let collapsed = lane == ReviewLane::Mechanical && !show_mechanical;
        rows.push(SidebarRow::LaneHeader {
            lane,
            file_count: indices.len(),
            collapsed,
        });

        if !collapsed {
            for analysis_index in indices {
                rows.push(SidebarRow::File { analysis_index });
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use diffvet_core::{
        Config, DiffSet, FileDiff, FileStatus, KeyCode, KeyModifiers, KeyStroke, ReviewLane,
        RuleEngine, parse_unified_diff,
    };

    use super::*;

    fn space_key() -> KeyStroke {
        KeyStroke {
            modifiers: KeyModifiers::NONE,
            code: KeyCode::Space,
        }
    }

    fn mixed_lane_multi_file_patch() -> &'static str {
        concat!(
            "diff --git a/src/mixed.rs b/src/mixed.rs\n",
            "index 1111111..2222222 100644\n",
            "--- a/src/mixed.rs\n",
            "+++ b/src/mixed.rs\n",
            "@@ -1,3 +1,4 @@ fn h0()\n",
            " fn h0(a: i32) -> i32 {\n",
            "-    a\n",
            "+    let x = a + 1;\n",
            "+    x\n",
            " }\n",
            "@@ -20,3 +21,4 @@ fn h1()\n",
            " fn h1(b: i32) -> i32 {\n",
            "-    b\n",
            "+    let y = b + 2;\n",
            "+    y\n",
            " }\n",
            "@@ -40,3 +42,4 @@ fn h2()\n",
            " fn h2(c: i32) -> i32 {\n",
            "-    c\n",
            "+    let z = c + 3;\n",
            "+    z\n",
            " }\n",
            "@@ -60,3 +63,4 @@ fn h3()\n",
            " fn h3(d: i32) -> i32 {\n",
            "-    d\n",
            "+    todo!(\"flagged hunk 3\");\n",
            "+    d\n",
            " }\n",
            "@@ -80,3 +84,4 @@ fn h4()\n",
            " fn h4(e: i32) -> i32 {\n",
            "-    e\n",
            "+    let w = e + 4;\n",
            "+    w\n",
            " }\n",
            "diff --git a/src/other.rs b/src/other.rs\n",
            "index 3333333..4444444 100644\n",
            "--- a/src/other.rs\n",
            "+++ b/src/other.rs\n",
            "@@ -1,3 +1,4 @@ fn other0()\n",
            " fn other0(v: i32) -> i32 {\n",
            "-    v\n",
            "+    let out = v * 2;\n",
            "+    out\n",
            " }\n",
            "diff --git a/Cargo.toml b/Cargo.toml\n",
            "index 5555555..6666666 100644\n",
            "--- a/Cargo.toml\n",
            "+++ b/Cargo.toml\n",
            "@@ -1,4 +1,4 @@\n",
            " [package]\n",
            " name = \"demo\"\n",
            "-version = \"0.1.0\"\n",
            "+version = \"0.2.0\"\n",
            " edition = \"2024\"\n",
        )
    }

    #[test]
    fn collect_visible_unreviewed_queue_preserves_sidebar_and_sequential_hunk_order() {
        let files = parse_unified_diff(mixed_lane_multi_file_patch().as_bytes()).unwrap();
        let diff = DiffSet::new("working tree", None, files);
        let config = Config::default();
        let mut report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);

        // Verify `src/mixed.rs` is Flagged with interleaved CoreLogic and Flagged hunks,
        // and explicitly mark hunk 2 as Mechanical to cover all three lanes in one file.
        let mixed_idx = report
            .files
            .iter()
            .position(|f| f.path == Path::new("src/mixed.rs"))
            .unwrap();
        assert_eq!(report.files[mixed_idx].hunks[0].lane, ReviewLane::CoreLogic);
        assert_eq!(report.files[mixed_idx].hunks[1].lane, ReviewLane::CoreLogic);
        assert_eq!(report.files[mixed_idx].hunks[3].lane, ReviewLane::Flagged);
        assert_eq!(report.files[mixed_idx].hunks[4].lane, ReviewLane::CoreLogic);
        report.files[mixed_idx].hunks[2].lane = ReviewLane::Mechanical;

        let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));
        let visible = state.visible_file_indices();
        let queue: Vec<(usize, usize)> = state
            .collect_visible_unreviewed_queue(&visible)
            .into_iter()
            .map(|(_, f, h)| (f, h))
            .collect();

        let other_idx = state
            .report()
            .files
            .iter()
            .position(|f| f.path == Path::new("src/other.rs"))
            .unwrap();
        let cargo_idx = state
            .report()
            .files
            .iter()
            .position(|f| f.path == Path::new("Cargo.toml"))
            .unwrap();

        assert_eq!(
            queue,
            vec![
                (mixed_idx, 0),
                (mixed_idx, 1),
                (mixed_idx, 2),
                (mixed_idx, 3),
                (mixed_idx, 4),
                (other_idx, 0),
                (cargo_idx, 0),
            ]
        );

        // Hiding Mechanical (`m`) omits Mechanical *files* (`Cargo.toml`) while keeping every
        // rendered hunk inside visible non-mechanical files (`src/mixed.rs`, including hunk 2)
        // in strict sequential source hunk order so diff rendering, `file_progress`, and the
        // unreviewed queue stay 100% consistent.
        state.handle_key_stroke(KeyStroke::char('m'));
        assert!(!state.show_mechanical());
        let visible_no_mech = state.visible_file_indices();
        let queue_no_mech: Vec<(usize, usize)> = state
            .collect_visible_unreviewed_queue(&visible_no_mech)
            .into_iter()
            .map(|(_, f, h)| (f, h))
            .collect();
        assert_eq!(
            queue_no_mech,
            vec![
                (mixed_idx, 0),
                (mixed_idx, 1),
                (mixed_idx, 2),
                (mixed_idx, 3),
                (mixed_idx, 4),
                (other_idx, 0),
            ]
        );
    }

    #[test]
    fn approving_last_hunk_wraps_to_earlier_unreviewed_hunks_in_same_file_before_next_file() {
        let files = parse_unified_diff(mixed_lane_multi_file_patch().as_bytes()).unwrap();
        let diff = DiffSet::new("working tree", None, files);
        let config = Config::default();
        let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
        let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));

        let mixed_idx = state
            .report()
            .files
            .iter()
            .position(|f| f.path == Path::new("src/mixed.rs"))
            .unwrap();
        let other_idx = state
            .report()
            .files
            .iter()
            .position(|f| f.path == Path::new("src/other.rs"))
            .unwrap();
        assert_eq!(state.selected_file_index(), Some(mixed_idx));

        // Jump straight to hunk 3 (leaving hunks 0, 1, 2 unreviewed) and approve hunk 3 -> lands on hunk 4.
        let hunk3_row = state.diff_view().hunk_header_rows[3];
        state.diff_view_mut().jump_to_row(hunk3_row);
        state.approve_current_hunk_and_advance();
        assert_eq!(state.selected_file_index(), Some(mixed_idx));
        assert_eq!(state.diff_view().active_hunk_index(), Some(4));

        // Approving last hunk 4 must wrap back to hunk 0 in `src/mixed.rs`, NOT abandon hunks 0..=2
        // by jumping early to `src/other.rs`.
        state.approve_current_hunk_and_advance();
        assert_eq!(state.selected_file_index(), Some(mixed_idx));
        assert_eq!(state.diff_view().active_hunk_index(), Some(0));

        // Remaining earlier hunks advance sequentially 0 -> 1 -> 2, and only then advance to `src/other.rs`.
        state.approve_current_hunk_and_advance();
        assert_eq!(state.selected_file_index(), Some(mixed_idx));
        assert_eq!(state.diff_view().active_hunk_index(), Some(1));

        state.approve_current_hunk_and_advance();
        assert_eq!(state.selected_file_index(), Some(mixed_idx));
        assert_eq!(state.diff_view().active_hunk_index(), Some(2));

        state.approve_current_hunk_and_advance();
        assert_eq!(
            state.file_progress(&state.report().files[mixed_idx]),
            (5, 5)
        );
        assert_eq!(state.selected_file_index(), Some(other_idx));
        assert_eq!(state.diff_view().active_hunk_index(), Some(0));
    }

    #[test]
    fn key_repeat_suppresses_discrete_actions_while_preserving_scroll_repeat() {
        use crossterm::event::{
            KeyCode as CrosstermKeyCode, KeyEvent, KeyEventKind, KeyModifiers as CrosstermModifiers,
        };

        let files = parse_unified_diff(mixed_lane_multi_file_patch().as_bytes()).unwrap();
        let diff = DiffSet::new("working tree", None, files);
        let config = Config::default();
        let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
        let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));

        let mixed_idx = state.selected_file_index().unwrap();
        let hunk0 = state.report().files[mixed_idx].hunks[0].hunk_id.clone();
        let hunk1 = state.report().files[mixed_idx].hunks[1].hunk_id.clone();

        // Physical Press of `a` approves hunk 0 and advances to hunk 1.
        let press_a = KeyEvent::new_with_kind(
            CrosstermKeyCode::Char('a'),
            CrosstermModifiers::NONE,
            KeyEventKind::Press,
        );
        state.handle_key_event(press_a);
        assert_eq!(state.hunk_state(&hunk0), HunkReviewState::Approved);
        assert_eq!(state.hunk_state(&hunk1), HunkReviewState::Unreviewed);
        assert_eq!(state.diff_view().active_hunk_index(), Some(1));

        // OS/terminal KeyEventKind::Repeat of `a` must NOT approve hunk 1 or advance further.
        let repeat_a = KeyEvent::new_with_kind(
            CrosstermKeyCode::Char('a'),
            CrosstermModifiers::NONE,
            KeyEventKind::Repeat,
        );
        state.handle_key_event(repeat_a);
        state.handle_key_event(repeat_a);
        assert_eq!(state.hunk_state(&hunk1), HunkReviewState::Unreviewed);
        assert_eq!(state.diff_view().active_hunk_index(), Some(1));

        // Repeat of `A` (ApproveGroup) is also suppressed.
        let repeat_cap_a = KeyEvent::new_with_kind(
            CrosstermKeyCode::Char('A'),
            CrosstermModifiers::SHIFT,
            KeyEventKind::Repeat,
        );
        state.handle_key_event(repeat_cap_a);
        assert_eq!(state.hunk_state(&hunk1), HunkReviewState::Unreviewed);
        assert_eq!(state.selected_file_index(), Some(mixed_idx));

        // Repeat of `j` (LineDown) continues to scroll smoothly.
        let cursor_before = state.diff_view().cursor;
        let repeat_j = KeyEvent::new_with_kind(
            CrosstermKeyCode::Char('j'),
            CrosstermModifiers::NONE,
            KeyEventKind::Repeat,
        );
        state.handle_key_event(repeat_j);
        assert_eq!(state.diff_view().cursor, cursor_before + 1);

        // Holding chord prefix `g` (Press then Repeat) does NOT accidentally trigger `gg` (`Top`).
        let press_g = KeyEvent::new_with_kind(
            CrosstermKeyCode::Char('g'),
            CrosstermModifiers::NONE,
            KeyEventKind::Press,
        );
        let repeat_g = KeyEvent::new_with_kind(
            CrosstermKeyCode::Char('g'),
            CrosstermModifiers::NONE,
            KeyEventKind::Repeat,
        );
        state.handle_key_event(press_g);
        state.handle_key_event(repeat_g);
        assert!(state.dispatcher().has_pending_chord());
        assert_eq!(state.diff_view().cursor, cursor_before + 1);

        // Cancel pending chord, open Gate Verdict, and verify Repeat `Enter` never submits.
        state.handle_key_stroke(KeyStroke {
            modifiers: KeyModifiers::NONE,
            code: KeyCode::Esc,
        });
        state.handle_key_stroke(KeyStroke::char('v'));
        assert_eq!(state.overlay(), ActiveOverlay::GateVerdict);
        let repeat_enter = KeyEvent::new_with_kind(
            CrosstermKeyCode::Enter,
            CrosstermModifiers::NONE,
            KeyEventKind::Repeat,
        );
        state.handle_key_event(repeat_enter);
        assert!(!state.should_quit());
        assert_eq!(state.overlay(), ActiveOverlay::GateVerdict);
    }

    #[test]
    fn key_repeat_ignores_trailing_key_of_completed_chord_until_fresh_press() {
        use crossterm::event::{
            KeyCode as CrosstermKeyCode, KeyEvent, KeyEventKind, KeyModifiers as CrosstermModifiers,
        };

        let files = parse_unified_diff(mixed_lane_multi_file_patch().as_bytes()).unwrap();
        let diff = DiffSet::new("working tree", None, files);
        let config = Config::default();
        let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
        let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));

        state.diff_view_mut().set_viewport_content_width(10);
        state.diff_view_mut().scroll_right(2);
        let hscroll_before = state.diff_view().horizontal_scroll;
        assert!(hscroll_before > 0);

        // Complete `]h` (`NextHunk`), then hold `h`: repeat must NOT trigger single-key `ScrollLeft`.
        state.handle_key_event(KeyEvent::new_with_kind(
            CrosstermKeyCode::Char(']'),
            CrosstermModifiers::NONE,
            KeyEventKind::Press,
        ));
        state.handle_key_event(KeyEvent::new_with_kind(
            CrosstermKeyCode::Char('h'),
            CrosstermModifiers::NONE,
            KeyEventKind::Press,
        ));
        assert_eq!(state.diff_view().active_hunk_index(), Some(1));
        state.handle_key_event(KeyEvent::new_with_kind(
            CrosstermKeyCode::Char('h'),
            CrosstermModifiers::NONE,
            KeyEventKind::Repeat,
        ));
        assert_eq!(state.diff_view().horizontal_scroll, hscroll_before);

        // A fresh Press of `h` followed by Repeat DOES scroll left smoothly.
        state.handle_key_event(KeyEvent::new_with_kind(
            CrosstermKeyCode::Char('h'),
            CrosstermModifiers::NONE,
            KeyEventKind::Press,
        ));
        let hscroll_after_press = state.diff_view().horizontal_scroll;
        assert!(hscroll_after_press < hscroll_before);
        state.handle_key_event(KeyEvent::new_with_kind(
            CrosstermKeyCode::Char('h'),
            CrosstermModifiers::NONE,
            KeyEventKind::Repeat,
        ));
        assert!(state.diff_view().horizontal_scroll < hscroll_after_press);
    }

    #[test]
    fn visible_file_indices_and_cross_file_advancement_match_sidebar_order_when_report_unsorted() {
        let files = parse_unified_diff(mixed_lane_multi_file_patch().as_bytes()).unwrap();
        let diff = DiffSet::new("working tree", None, files);
        let config = Config::default();
        let mut report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);

        // Reverse `report.files` so raw indices are [Mechanical, CoreLogic, Flagged],
        // opposite of sidebar display order [Flagged, CoreLogic, Mechanical].
        report.files.reverse();
        assert_eq!(report.files[0].lane, ReviewLane::Mechanical);
        assert_eq!(report.files[1].lane, ReviewLane::CoreLogic);
        assert_eq!(report.files[2].lane, ReviewLane::Flagged);

        let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));
        assert_eq!(state.visible_file_indices(), vec![2, 1, 0]);
        assert_eq!(state.selected_file_index(), Some(2));

        // Select the middle sidebar file (`CoreLogic` at index 1) and approve its only hunk:
        // must advance forward in sidebar order to `Mechanical` (index 0), not wrap to index 2.
        state.select_file_by_analysis_index(1);
        state.approve_current_hunk_and_advance();
        assert_eq!(state.selected_file_index(), Some(0));

        // Approving the last sidebar file (`Mechanical` at index 0) wraps cleanly to `Flagged` (index 2).
        state.approve_current_hunk_and_advance();
        assert_eq!(state.selected_file_index(), Some(2));
        assert_eq!(state.diff_view().active_hunk_index(), Some(0));
    }

    #[test]
    fn advancing_from_zero_hunk_file_and_file_level_comment_row_respects_sidebar_order() {
        let mut files = parse_unified_diff(mixed_lane_multi_file_patch().as_bytes()).unwrap();
        // Insert a 0-hunk binary file that lands in CoreLogic between `src/mixed.rs` and `src/other.rs`.
        files.push(FileDiff::new(
            PathBuf::from("assets/banner.png"),
            None,
            FileStatus::Binary,
            Vec::new(),
        ));
        let diff = DiffSet::new("working tree", None, files);
        let config = Config::default();
        let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
        let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));

        let visible = state.visible_file_indices();
        let binary_pos = visible
            .iter()
            .position(|&idx| state.report().files[idx].path == Path::new("assets/banner.png"))
            .unwrap();
        let binary_idx = visible[binary_pos];
        let next_idx = visible[binary_pos + 1];

        // Starting on the 0-hunk binary file (with an earlier Flagged file still unreviewed):
        // pressing `a` advances forward to `next_idx` instead of wrapping to file 0.
        state.select_file_by_analysis_index(binary_idx);
        assert_eq!(state.diff_view().active_hunk_index(), None);
        state.approve_current_hunk_and_advance();
        assert_eq!(state.selected_file_index(), Some(next_idx));
        assert_eq!(state.diff_view().active_hunk_index(), Some(0));

        // Add a file-level comment on `next_idx` so row 0 has `active_hunk_index() == None`,
        // then press `Space`: must land on `next_idx` hunk 0 instead of wrapping back to file 0.
        let next_path = state.report().files[next_idx].path.clone();
        state.comments.push(CommentEntry {
            id: 1,
            comment: ReviewComment {
                anchor: CommentAnchor::File { path: next_path },
                body: "File-level note".to_owned(),
                snippet: None,
            },
        });
        state.select_file_by_analysis_index(next_idx);
        assert_eq!(state.diff_view().cursor, 0);
        assert_eq!(state.diff_view().active_hunk_index(), None);

        state.handle_key_stroke(space_key());
        assert_eq!(state.selected_file_index(), Some(next_idx));
        assert_eq!(state.diff_view().active_hunk_index(), Some(0));
    }
}
