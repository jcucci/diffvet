//! Pure, testable Ratatui TUI state machine for `diffvet review`.
//!
//! Decouples navigation, lane filtering, hunk/file selection, review progress tracking,
//! key chord dispatch, and overlay state from terminal I/O so every transition can be
//! verified deterministically in unit and `TestBackend` rendering tests.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crossterm::event::KeyEvent;
use diffvet_core::{
    AnalysisReport, CheckpointResolution, Config, DiffLineKind, DiffSet, FileAnalysis, FileDiff,
    FileStatus, Finding, HunkId, KeyAction, KeyCode, KeyStroke, MechanicalReason, ReviewLane,
};

use crate::keymap::{DispatchOutcome, KeyDispatcher, Keymap, key_event_to_stroke};
use crate::theme::ResolvedTheme;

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewOutcome {
    /// Reviewer exited the session without emitting a gate verdict.
    Quit,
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
}

/// Lightweight per-hunk review progress state shared across the header, sidebar, and diff pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HunkReviewState {
    /// Hunk has not yet been reviewed.
    #[default]
    Unreviewed,
    /// Hunk was approved/cleared.
    Approved,
    /// Hunk has flagged smells or reviewer comments attached.
    Flagged,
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
/// & search, #13 inline smell triage) can attach styled spans or markers per row cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffRow {
    /// Unified diff hunk header (`@@ -a,b +c,d @@ section`) with lane and delta metadata.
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
    /// Builds a fresh [`DiffViewState`] for `file_analysis` and its corresponding `file_diff`.
    #[must_use]
    pub fn for_file(
        file_analysis: &FileAnalysis,
        file_diff: &FileDiff,
        findings: &[Finding],
        viewport_height: usize,
    ) -> Self {
        let mut rows = Vec::new();
        let mut hunk_header_rows = Vec::new();
        let mut max_old_line_no = 0u32;
        let mut max_new_line_no = 0u32;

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
            for (hunk_idx, hunk) in file_diff.hunks.iter().enumerate() {
                let hunk_analysis = file_analysis.hunks.get(hunk_idx);
                let lane = hunk_analysis.map_or(file_analysis.lane, |h| h.lane);
                let additions = hunk_analysis.map_or_else(|| hunk.additions(), |h| h.additions);
                let deletions = hunk_analysis.map_or_else(|| hunk.deletions(), |h| h.deletions);
                let mechanical_reason = hunk_analysis.and_then(|h| h.mechanical_reason);
                let hunk_finding_indices: &[usize] =
                    hunk_analysis.map_or(&[], |h| h.finding_indices.as_slice());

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
                });

                let (anchored_findings, trailing_findings) =
                    anchor_hunk_findings(&hunk.lines, hunk_finding_indices, findings);

                for (line_idx, line) in hunk.lines.iter().enumerate() {
                    if let Some(old_no) = line.old_line_no {
                        max_old_line_no = max_old_line_no.max(old_no);
                    }
                    if let Some(new_no) = line.new_line_no {
                        max_new_line_no = max_new_line_no.max(new_no);
                    }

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
                }

                for finding_index in trailing_findings {
                    rows.push(DiffRow::InlineFinding {
                        hunk_index: Some(hunk_idx),
                        finding_index,
                    });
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
            DiffRow::HunkHeader { hunk_index, .. } | DiffRow::DiffLine { hunk_index, .. } => {
                Some(*hunk_index)
            }
            DiffRow::InlineFinding { hunk_index, .. } => *hunk_index,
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
    selected_file_idx: Option<usize>,
    sidebar_rows: Vec<SidebarRow>,
    sidebar_scroll: usize,
    sidebar_viewport_height: usize,
    hunk_states: HashMap<HunkId, HunkReviewState>,
    diff_view: DiffViewState,
    overlay: ActiveOverlay,
    status_message: Option<String>,
    should_quit: bool,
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

        let sidebar_rows = build_sidebar_rows(&input.report, true);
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
            selected_file_idx: None,
            sidebar_rows,
            sidebar_scroll: 0,
            sidebar_viewport_height: 20,
            hunk_states,
            diff_view: DiffViewState::default(),
            overlay: ActiveOverlay::None,
            status_message: None,
            should_quit: false,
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

    /// Returns the active modal overlay state.
    #[must_use]
    pub const fn overlay(&self) -> ActiveOverlay {
        self.overlay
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

    /// Handles a normalized [`KeyStroke`] through the active keymap and state machine.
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
            KeyAction::ToggleMechanical => self.toggle_mechanical_lane(),
            KeyAction::Help => {
                self.dispatcher.clear();
                self.overlay = ActiveOverlay::Help { scroll: 0 };
            }
            KeyAction::Quit => {
                self.should_quit = true;
            }
            KeyAction::ApproveHunk
            | KeyAction::ApproveGroup
            | KeyAction::KeepSmell
            | KeyAction::DismissSmell
            | KeyAction::GateVerdict => {
                self.status_message = Some(format!(
                    "`{action}` interactive triage workflow coming in next milestone"
                ));
            }
            KeyAction::Comment => {
                self.status_message =
                    Some("Inline comment composer coming in next milestone".to_owned());
            }
            KeyAction::Search | KeyAction::ExpandContext => {
                self.status_message = Some(format!(
                    "`{action}` diff navigation coming in next milestone"
                ));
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

        self.selected_file_idx = Some(analysis_index);
        self.diff_view = DiffViewState::for_file(
            file_analysis,
            file_diff,
            &self.report.findings,
            self.diff_view.viewport_height,
        );
        self.ensure_sidebar_selection_visible();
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

    fn jump_next_unreviewed_hunk(&mut self) {
        // Collect all visible unreviewed hunks in risk-prioritized review_queue order.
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

        if candidates.is_empty() {
            self.status_message = Some("All visible hunks reviewed".to_owned());
            return;
        }

        let current = self.selected_file_idx.and_then(|f_idx| {
            self.diff_view
                .active_hunk_index()
                .map(|h_idx| (f_idx, h_idx))
        });

        let target = current
            .and_then(|cur| {
                candidates
                    .iter()
                    .position(|&item| item == cur)
                    .map(|pos| candidates[(pos + 1) % candidates.len()])
            })
            .unwrap_or(candidates[0]);

        if self.selected_file_idx != Some(target.0) {
            self.select_file_by_analysis_index(target.0);
        }
        if let Some(&row_idx) = self.diff_view.hunk_header_rows.get(target.1) {
            self.diff_view.jump_to_row(row_idx);
        }
        self.focus = FocusPane::Diff;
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
