//! Pure, testable Ratatui TUI state machine for `diffvet review`.
//!
//! Decouples navigation, lane filtering, Inbox-Zero hunk clearing, inline smell triage,
//! fast comment composition, on-demand Tree-sitter context expansion, round-2 checkpoint
//! checklists, and Gate Verdict compilation from terminal I/O so every transition can be
//! verified deterministically in unit and `TestBackend` rendering tests.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use crossterm::event::KeyEvent;
use diffvet_core::{
    AnalysisReport, CheckpointResolution, CommentAnchor, Config, DiffLineKind, DiffScopeSummary,
    DiffSet, FileAnalysis, FileDiff, FileStatus, Finding, GateVerdict, Hunk, HunkId, KeyAction,
    KeyCode, KeyStroke, LineNumberMode, MechanicalReason, ReviewComment, ReviewLane,
};

use crate::composer::{CommentComposer, CommentEntry, ComposerEvent, format_anchor_badge};
use crate::context::{ContextExpansionOutcome, HunkContextExpansion, next_hunk_context_expansion};
use crate::highlight::{FileHighlights, build_file_highlights};
use crate::keymap::{DispatchOutcome, KeyDispatcher, Keymap, key_event_to_stroke};
use crate::theme::ResolvedTheme;
use crate::verdict::{GateVerdictState, SessionSummary, VerdictSubmission};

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
    /// Last rendered inner viewport height (in rows).
    pub viewport_height: usize,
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
            viewport_height: 20,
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

        Self {
            rows,
            hunk_header_rows,
            cursor: 0,
            scroll_offset: 0,
            viewport_height: viewport_height.max(1),
            max_old_line_no,
            max_new_line_no,
        }
    }

    /// Updates the cached viewport height from the latest layout pass and keeps the cursor visible.
    pub fn set_viewport_height(&mut self, height: usize) {
        self.viewport_height = height.max(1);
        self.ensure_cursor_visible();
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
        let max_scroll = self.rows.len().saturating_sub(self.viewport_height);
        if self.cursor < self.scroll_offset
            || self.cursor >= self.scroll_offset.saturating_add(self.viewport_height)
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
    checkpoint_resolution: Option<CheckpointResolution>,
    focus: FocusPane,
    show_mechanical: bool,
    line_number_mode: LineNumberMode,
    highlight_cache: HashMap<usize, FileHighlights>,
    selected_file_idx: Option<usize>,
    sidebar_rows: Vec<SidebarRow>,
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
    overlay: ActiveOverlay,
    composer: Option<CommentComposer>,
    gate_verdict: Option<GateVerdictState>,
    status_message: Option<String>,
    should_quit: bool,
    outcome: Option<ReviewOutcome>,
    started_at: Instant,
    elapsed_override: Option<Duration>,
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
        let line_number_mode = input.config.ui.line_numbers;
        let mut state = Self {
            diff: input.diff,
            report: input.report,
            config: input.config,
            theme,
            keymap,
            dispatcher: KeyDispatcher::new(),
            checkpoint_resolution: input.checkpoint_resolution,
            focus: FocusPane::Diff,
            show_mechanical: true,
            line_number_mode,
            highlight_cache: HashMap::new(),
            selected_file_idx: None,
            sidebar_rows,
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
            overlay: ActiveOverlay::None,
            composer: None,
            gate_verdict: None,
            status_message: None,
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

    /// Returns the ordered list of visible file indices into [`AnalysisReport::files`].
    #[must_use]
    pub fn visible_file_indices(&self) -> Vec<usize> {
        self.report
            .files
            .iter()
            .enumerate()
            .filter(|(_, file)| self.show_mechanical || file.lane != ReviewLane::Mechanical)
            .map(|(idx, _)| idx)
            .collect()
    }

    /// Returns the cached risk-grouped sidebar rows (`Flagged`, `Core Logic`, `Mechanical`).
    #[must_use]
    pub fn sidebar_rows(&self) -> &[SidebarRow] {
        &self.sidebar_rows
    }

    /// Handles a raw Crossterm [`KeyEvent`].
    pub fn handle_key_event(&mut self, event: KeyEvent) {
        if let Some(stroke) = key_event_to_stroke(event) {
            self.handle_key_stroke(stroke);
        }
    }

    /// Handles a normalized [`KeyStroke`] through the active overlay or keymap state machine.
    pub fn handle_key_stroke(&mut self, stroke: KeyStroke) {
        // `Ctrl+C` (without Alt/Shift) always terminates cleanly regardless of overlay or bindings.
        if stroke.modifiers.ctrl
            && !stroke.modifiers.alt
            && !stroke.modifiers.shift
            && stroke.code == KeyCode::Char('c')
        {
            self.should_quit = true;
            return;
        }

        match self.overlay {
            ActiveOverlay::Help { .. } => self.handle_help_overlay_stroke(stroke),
            ActiveOverlay::Comment => self.handle_comment_overlay_stroke(stroke),
            ActiveOverlay::Round2Checklist { .. } => self.handle_round2_overlay_stroke(stroke),
            ActiveOverlay::GateVerdict => self.handle_gate_verdict_stroke(stroke),
            ActiveOverlay::None => self.handle_main_stroke(stroke),
        }
    }

    fn handle_help_overlay_stroke(&mut self, stroke: KeyStroke) {
        if stroke.code == KeyCode::Esc && stroke.modifiers.is_empty() {
            self.dispatcher.clear();
            self.overlay = ActiveOverlay::None;
            return;
        }

        match self.dispatcher.feed(stroke, &self.keymap) {
            DispatchOutcome::Pending | DispatchOutcome::Cancelled => {}
            DispatchOutcome::Action(action) => match action {
                KeyAction::Help | KeyAction::Quit => {
                    self.overlay = ActiveOverlay::None;
                }
                KeyAction::LineDown => self.scroll_help_by(1, true),
                KeyAction::LineUp => self.scroll_help_by(1, false),
                KeyAction::HalfPageDown => self.scroll_help_by(6, true),
                KeyAction::HalfPageUp => self.scroll_help_by(6, false),
                KeyAction::PageDown => self.scroll_help_by(12, true),
                KeyAction::PageUp => self.scroll_help_by(12, false),
                KeyAction::Top => self.set_help_scroll(0),
                KeyAction::Bottom => self.set_help_scroll(usize::MAX / 2),
                _ => {}
            },
            DispatchOutcome::Unmatched(unmatched) => {
                if unmatched.modifiers.is_empty() {
                    match unmatched.code {
                        KeyCode::Down => self.scroll_help_by(1, true),
                        KeyCode::Up => self.scroll_help_by(1, false),
                        KeyCode::PageDown => self.scroll_help_by(12, true),
                        KeyCode::PageUp => self.scroll_help_by(12, false),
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
        }
    }

    fn handle_round2_overlay_stroke(&mut self, stroke: KeyStroke) {
        let total = self.round2_item_count();
        if !stroke.modifiers.is_empty() {
            return;
        }
        match stroke.code {
            KeyCode::Esc | KeyCode::Char('r' | 'q') => {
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
            KeyCode::Char('g') | KeyCode::Home => {
                if let ActiveOverlay::Round2Checklist { scroll, selected } = &mut self.overlay {
                    *scroll = 0;
                    *selected = 0;
                }
            }
            KeyCode::Char('G') | KeyCode::End => {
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
            KeyCode::Enter => {
                if let ActiveOverlay::Round2Checklist { selected, .. } = self.overlay {
                    self.jump_to_round2_item(selected);
                }
                self.overlay = ActiveOverlay::None;
            }
            _ => {}
        }
    }

    fn handle_gate_verdict_stroke(&mut self, stroke: KeyStroke) {
        // Close on `Esc` or `q` (unmodified) or the user's configured `GateVerdict` key.
        if stroke.modifiers.is_empty() && matches!(stroke.code, KeyCode::Esc | KeyCode::Char('q')) {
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
            | KeyCode::Char('h' | 'l') => {
                if let Some(gv) = self.gate_verdict.as_mut() {
                    gv.toggle();
                }
            }
            KeyCode::Char('1') => {
                if let Some(gv) = self.gate_verdict.as_mut() {
                    gv.select(GateVerdict::RequestChanges);
                }
            }
            KeyCode::Char('2') => {
                if let Some(gv) = self.gate_verdict.as_mut() {
                    gv.select(GateVerdict::Approve);
                }
            }
            KeyCode::Char('j') | KeyCode::Down => self.scroll_verdict_preview(1, true),
            KeyCode::Char('k') | KeyCode::Up => self.scroll_verdict_preview(1, false),
            KeyCode::PageDown => self.scroll_verdict_preview(10, true),
            KeyCode::PageUp => self.scroll_verdict_preview(10, false),
            KeyCode::Home | KeyCode::Char('g') => self.set_verdict_preview_scroll(0),
            KeyCode::End | KeyCode::Char('G') => self.set_verdict_preview_scroll(usize::MAX / 2),
            KeyCode::Enter => {
                if let Some(gv) = self.gate_verdict.take() {
                    let submission = gv.into_submission();
                    self.outcome = Some(ReviewOutcome::Submitted(Box::new(submission)));
                    self.overlay = ActiveOverlay::None;
                    self.should_quit = true;
                }
            }
            _ => {
                // Also allow closing via the configured `GateVerdict` single-key binding (e.g. `v`).
                if self.keymap.exact_match(&[stroke]) == Some(KeyAction::GateVerdict) {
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

    fn handle_main_stroke(&mut self, stroke: KeyStroke) {
        match self.dispatcher.feed(stroke, &self.keymap) {
            DispatchOutcome::Pending => {}
            DispatchOutcome::Cancelled => {
                self.status_message = None;
            }
            DispatchOutcome::Action(action) => {
                self.status_message = None;
                self.apply_action(action);
            }
            DispatchOutcome::Unmatched(unmatched) => {
                self.handle_builtin_unmatched(unmatched);
            }
        }
    }

    fn handle_builtin_unmatched(&mut self, stroke: KeyStroke) {
        if !stroke.modifiers.is_empty() {
            return;
        }

        match stroke.code {
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = match self.focus {
                    FocusPane::Sidebar => FocusPane::Diff,
                    FocusPane::Diff => FocusPane::Sidebar,
                };
                self.status_message = None;
            }
            KeyCode::Char('h') | KeyCode::Left => {
                self.focus = FocusPane::Sidebar;
                self.status_message = None;
            }
            KeyCode::Char('l') | KeyCode::Right => {
                self.focus = FocusPane::Diff;
                self.status_message = None;
            }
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
            KeyCode::Down => self.apply_action(KeyAction::LineDown),
            KeyCode::Up => self.apply_action(KeyAction::LineUp),
            KeyCode::PageDown => self.apply_action(KeyAction::PageDown),
            KeyCode::PageUp => self.apply_action(KeyAction::PageUp),
            KeyCode::Home => self.apply_action(KeyAction::Top),
            KeyCode::End => self.apply_action(KeyAction::Bottom),
            // Convenience `p` alias for previous hunk when unbound in `[keybindings]`.
            KeyCode::Char('p') => {
                self.status_message = None;
                self.jump_prev_hunk();
            }
            KeyCode::Esc => {
                self.status_message = None;
            }
            _ => {}
        }
    }

    /// Executes a resolved [`KeyAction`] against the current application state.
    pub fn apply_action(&mut self, action: KeyAction) {
        match action {
            KeyAction::LineDown => match self.focus {
                FocusPane::Sidebar => self.select_adjacent_file(1),
                FocusPane::Diff => self.diff_view.move_down(1),
            },
            KeyAction::LineUp => match self.focus {
                FocusPane::Sidebar => self.select_adjacent_file(-1),
                FocusPane::Diff => self.diff_view.move_up(1),
            },
            KeyAction::NextHunk | KeyAction::SearchNext => self.jump_next_hunk(),
            KeyAction::PrevHunk | KeyAction::SearchPrev => self.jump_prev_hunk(),
            KeyAction::HalfPageDown => match self.focus {
                FocusPane::Sidebar => {
                    let step = isize::try_from((self.sidebar_viewport_height / 2).max(1))
                        .unwrap_or(isize::MAX);
                    self.select_adjacent_file(step);
                }
                FocusPane::Diff => {
                    let step = self.diff_view.half_page_step();
                    self.diff_view.move_down(step);
                }
            },
            KeyAction::HalfPageUp => match self.focus {
                FocusPane::Sidebar => {
                    let step = isize::try_from((self.sidebar_viewport_height / 2).max(1))
                        .unwrap_or(isize::MAX);
                    self.select_adjacent_file(-step);
                }
                FocusPane::Diff => {
                    let step = self.diff_view.half_page_step();
                    self.diff_view.move_up(step);
                }
            },
            KeyAction::PageDown => match self.focus {
                FocusPane::Sidebar => {
                    let step =
                        isize::try_from(self.sidebar_viewport_height.max(1)).unwrap_or(isize::MAX);
                    self.select_adjacent_file(step);
                }
                FocusPane::Diff => {
                    let step = self.diff_view.full_page_step();
                    self.diff_view.move_down(step);
                }
            },
            KeyAction::PageUp => match self.focus {
                FocusPane::Sidebar => {
                    let step =
                        isize::try_from(self.sidebar_viewport_height.max(1)).unwrap_or(isize::MAX);
                    self.select_adjacent_file(-step);
                }
                FocusPane::Diff => {
                    let step = self.diff_view.full_page_step();
                    self.diff_view.move_up(step);
                }
            },
            KeyAction::Top => match self.focus {
                FocusPane::Sidebar => {
                    if let Some(&first) = self.visible_file_indices().first() {
                        self.select_file_by_analysis_index(first);
                    }
                }
                FocusPane::Diff => self.diff_view.jump_top(),
            },
            KeyAction::Bottom => match self.focus {
                FocusPane::Sidebar => {
                    if let Some(&last) = self.visible_file_indices().last() {
                        self.select_file_by_analysis_index(last);
                    }
                }
                FocusPane::Diff => self.diff_view.jump_bottom(),
            },
            KeyAction::NextUnreviewed => self.jump_next_unreviewed_hunk(),
            KeyAction::ApproveHunk => self.approve_current_hunk_and_advance(),
            KeyAction::ApproveGroup => self.approve_group(),
            KeyAction::KeepSmell => self.toggle_keep_smell(),
            KeyAction::DismissSmell => self.toggle_dismiss_smell_or_delete_comment(),
            KeyAction::Comment => self.open_comment_composer(),
            KeyAction::ToggleMechanical => self.toggle_mechanical_lane(),
            KeyAction::ToggleLineNumbers => self.cycle_line_number_mode(),
            KeyAction::ExpandContext => self.expand_active_hunk_context(),
            KeyAction::GateVerdict => self.open_gate_verdict(),
            KeyAction::Help => {
                self.dispatcher.clear();
                self.overlay = ActiveOverlay::Help { scroll: 0 };
            }
            KeyAction::Quit => {
                self.should_quit = true;
            }
            KeyAction::Search => {
                self.status_message =
                    Some("In-diff search (`/`) coming in next milestone".to_owned());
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
        self.ensure_highlights_for_file(file_index);
        self.ensure_sidebar_selection_visible();
    }

    fn ensure_highlights_for_file(&mut self, file_index: usize) {
        if !self.config.ui.syntax_highlighting || self.highlight_cache.contains_key(&file_index) {
            return;
        }
        let Some(file_diff) = self.diff.files.get(file_index) else {
            return;
        };
        let highlights = build_file_highlights(file_diff, &self.expanded_contexts);
        self.highlight_cache.insert(file_index, highlights);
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

        // Advance smoothly to the next unreviewed hunk across the repo.
        if !self.advance_to_next_unreviewed_after(Some((file_idx, hunk_idx))) {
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
            let advanced = self.advance_to_next_unreviewed_after(Some((file_idx, count)));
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
            Some(f) => (f.rule_id, f.hunk_id.clone()),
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
            Some(f) => (f.rule_id, f.hunk_id.clone()),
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
            next_hunk_context_expansion(file_diff, hunk_idx, anchor_line, current)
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
        if let Some(&header_row) = self.diff_view.hunk_header_rows.get(hunk_index) {
            self.diff_view.jump_to_row(header_row);
        } else {
            self.diff_view.ensure_cursor_visible();
        }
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
        self.diff_view.ensure_cursor_visible();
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

    fn jump_next_hunk(&mut self) {
        if self.selected_file_idx.is_none() {
            return;
        }

        if let Some(current_hunk) = self.diff_view.active_hunk_index() {
            if let Some(&next_row) = self.diff_view.hunk_header_rows.get(current_hunk + 1) {
                self.diff_view.jump_to_row(next_row);
                return;
            }
        } else if let Some(&first_row) = self
            .diff_view
            .hunk_header_rows
            .iter()
            .find(|&&row| row > self.diff_view.cursor)
        {
            self.diff_view.jump_to_row(first_row);
            return;
        }

        // Already on the last hunk of the current file: smoothly advance to the next visible file.
        let visible = self.visible_file_indices();
        let Some(current_pos) = self
            .selected_file_idx
            .and_then(|sel| visible.iter().position(|&idx| idx == sel))
        else {
            return;
        };

        if let Some(&next_file_idx) = visible.get(current_pos + 1) {
            self.select_file_by_analysis_index(next_file_idx);
            if let Some(&first_row) = self.diff_view.hunk_header_rows.first() {
                self.diff_view.jump_to_row(first_row);
            }
        }
    }

    fn jump_prev_hunk(&mut self) {
        if self.selected_file_idx.is_none() {
            return;
        }

        if let Some(current_hunk) = self.diff_view.active_hunk_index() {
            if current_hunk > 0 {
                if let Some(&prev_row) = self.diff_view.hunk_header_rows.get(current_hunk - 1) {
                    self.diff_view.jump_to_row(prev_row);
                    return;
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
            return;
        }

        // Already at the first hunk of the current file: smoothly move to the previous visible file's last hunk.
        let visible = self.visible_file_indices();
        let Some(current_pos) = self
            .selected_file_idx
            .and_then(|sel| visible.iter().position(|&idx| idx == sel))
        else {
            return;
        };

        if current_pos > 0 {
            if let Some(&prev_file_idx) = visible.get(current_pos - 1) {
                self.select_file_by_analysis_index(prev_file_idx);
                if let Some(&last_row) = self.diff_view.hunk_header_rows.last() {
                    self.diff_view.jump_to_row(last_row);
                }
            }
        }
    }

    fn collect_visible_unreviewed_queue(&self) -> Vec<(usize, usize)> {
        let mut candidates: Vec<(usize, usize)> = Vec::new();
        for lane in [
            ReviewLane::Flagged,
            ReviewLane::CoreLogic,
            ReviewLane::Mechanical,
        ] {
            if lane == ReviewLane::Mechanical && !self.show_mechanical {
                continue;
            }
            for (analysis_idx, file) in self.report.files.iter().enumerate() {
                if !self.show_mechanical && file.lane == ReviewLane::Mechanical {
                    continue;
                }
                for hunk in &file.hunks {
                    if hunk.lane == lane
                        && self.hunk_state(&hunk.hunk_id) == HunkReviewState::Unreviewed
                    {
                        candidates.push((analysis_idx, hunk.hunk_index));
                    }
                }
            }
        }
        candidates
    }

    fn advance_to_next_unreviewed_after(&mut self, current: Option<(usize, usize)>) -> bool {
        let candidates = self.collect_visible_unreviewed_queue();
        if candidates.is_empty() {
            return false;
        }

        let target = current
            .and_then(|cur| {
                if let Some(pos) = candidates.iter().position(|&item| item == cur) {
                    Some(candidates[(pos + 1) % candidates.len()])
                } else {
                    // Prefer the next unreviewed hunk in the same file after `cur.1`, if any.
                    candidates
                        .iter()
                        .copied()
                        .find(|&(f_idx, h_idx)| f_idx == cur.0 && h_idx > cur.1)
                }
            })
            .unwrap_or(candidates[0]);

        if self.selected_file_idx != Some(target.0) {
            self.select_file_by_analysis_index(target.0);
        }
        if let Some(&row_idx) = self.diff_view.hunk_header_rows.get(target.1) {
            self.diff_view.jump_to_row(row_idx);
        }
        self.focus = FocusPane::Diff;
        true
    }

    fn jump_next_unreviewed_hunk(&mut self) {
        let current = self.selected_file_idx.and_then(|f_idx| {
            self.diff_view
                .active_hunk_index()
                .map(|h_idx| (f_idx, h_idx))
        });

        if !self.advance_to_next_unreviewed_after(current) {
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
