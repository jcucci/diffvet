//! Pure, testable Ratatui TUI state machine for `diffvet review`.
//!
//! Decouples navigation, lane filtering, Inbox-Zero hunk clearing, inline smell triage,
//! fast comment composition, on-demand Tree-sitter context expansion, round-2 checkpoint
//! checklists, and Gate Verdict compilation from terminal I/O so every transition can be
//! verified deterministically in unit and `TestBackend` rendering tests.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use crossterm::event::{KeyEvent, KeyEventKind};
use diffvet_core::{
    AnalysisReport, CheckpointResolution, CommentAnchor, CompiledLanguageOverrides, Config,
    DiffLayout, DiffLine, DiffLineKind, DiffScopeSummary, DiffSet, FileAnalysis, FileDiff,
    FileStatus, Finding, GateVerdict, Hunk, HunkId, KeyAction, KeyCode, KeyStroke, LineNumberMode,
    MechanicalReason, ReindentedBlock, ReviewComment, ReviewGroup, ReviewLane, apply_slider_shifts,
};

use diffvet_langs::StructuralFallbackReason;

use crate::composer::{CommentComposer, CommentEntry, ComposerEvent, format_anchor_badge};
use crate::context::{
    ContextExpansionOutcome, HunkContextExpansion,
    next_hunk_context_expansion_with_compiled_overrides,
};
use crate::editor_handoff::{EditorHandoffError, EditorHandoffOutcome, EditorHandoffRequest};
use crate::highlight::{FileHighlights, build_file_highlights_with_compiled_overrides};
use crate::intraline::{FileIntralineDiff, build_file_intraline_diff};
use crate::keymap::{DispatchOutcome, KeyDispatcher, Keymap, key_event_to_stroke};
use crate::search::{SearchDirection, SearchInputEvent, SearchMatch, SearchMatchSide, SearchState};
use crate::structural::{
    FileStructuralDiff, StructuralFileView, build_file_structural_diff, format_fallback_notice,
    transform_hunk_rows_structural,
};
use crate::symbols::{
    FileSymbols, MIN_BREADCRUMB_PANE_HEIGHT, MIN_BREADCRUMB_PANE_WIDTH, ModifiedSymbolTarget,
    ResolvedSymbolChain, build_file_symbols_with_compiled_overrides,
    collect_modified_symbol_targets, find_cursor_symbol_target_index, resolve_row_symbol_chain,
    should_show_sticky_breadcrumb,
};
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
    /// Whether to start the interactive review session in opt-in structural tree-diff mode (`--structural`).
    pub structural_mode: bool,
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
            structural_mode: false,
        }
    }

    /// Attaches round-2 [`CheckpointResolution`] metadata for `--since-last` sessions.
    #[must_use]
    pub fn with_checkpoint_resolution(mut self, resolution: CheckpointResolution) -> Self {
        self.checkpoint_resolution = Some(resolution);
        self
    }

    /// Configures whether the review session starts in opt-in structural tree-diff mode (`--structural`).
    #[must_use]
    pub const fn with_structural_mode(mut self, enabled: bool) -> Self {
        self.structural_mode = enabled;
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
#[non_exhaustive]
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
#[non_exhaustive]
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
    /// Section header for a [`ReviewGroup`] (`Flagged`, `Core Logic`, `Tests`, or `Mechanical`).
    GroupHeader {
        /// Review group represented by this section.
        group: ReviewGroup,
        /// Number of files belonging to this group.
        file_count: usize,
        /// Whether files in this group are currently hidden (e.g., Tests or Mechanical toggled off).
        collapsed: bool,
    },
    /// Non-selectable compact directory header row inside a review group tree.
    DirectoryHeader {
        /// Index into the sidebar's precomputed directory header segments.
        directory_index: usize,
        /// Nesting depth within the enclosing review group (`0` = directly under the group header).
        depth: usize,
    },
    /// Selectable file entry pointing to an index in [`AnalysisReport::files`].
    File {
        /// Index into [`AnalysisReport::files`].
        analysis_index: usize,
    },
}

/// One side (left/old or right/new) of a paired side-by-side [`DiffRow::SplitLine`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitCell {
    /// Index into [`diffvet_core::Hunk::lines`] for syntax & intra-line diff lookup.
    pub line_index: usize,
    /// Line kind (`Context`, `Added`, or `Removed`).
    pub kind: DiffLineKind,
    /// 1-based line number in this side's file (old line number for left, new line number for right).
    pub line_no: Option<u32>,
    /// Raw line content without diff prefix or trailing newline.
    pub content: String,
}

/// A single rendered row inside the diff pane.
///
/// Structured explicitly so future issues (#17 syntax highlighting & gutter, #18 Vim navigation
/// & search) can attach styled spans or markers per row cleanly.
#[non_exhaustive]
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
        /// Number of orphan-delimiter member hunks grouped into this logical review unit.
        grouped_member_count: usize,
    },
    /// Subtle inline divider introducing a grouped orphan-delimiter member hunk within its primary review unit.
    GroupedHunkSeparator {
        /// Primary hunk index that owns this logical review unit.
        primary_hunk_index: usize,
        /// Grouped member hunk index rendered directly beneath this separator.
        member_hunk_index: usize,
        /// Unified diff header of the grouped member hunk.
        header: String,
        /// Enclosing AST node kind linking the wrapper hunk pair, if known.
        enclosing_kind: Option<String>,
    },
    /// Foldable summary row hiding semantically unchanged re-indented interior lines inside a wrapped hunk.
    CollapsedReindented {
        /// Enclosing hunk index.
        hunk_index: usize,
        /// Index into [`diffvet_core::HunkAnalysis::reindented_blocks`].
        block_index: usize,
        /// Number of unchanged re-indented interior lines hidden by this summary row.
        line_count: usize,
        /// 1-based inclusive before-file line span covered by this block, if available.
        old_line_span: Option<(u32, u32)>,
        /// 1-based inclusive after-file line span covered by this block, if available.
        new_line_span: Option<(u32, u32)>,
    },
    /// Semantically unchanged re-indented interior line rendered as dimmed context with exact line numbers.
    ReindentedLine {
        /// Enclosing hunk index.
        hunk_index: usize,
        /// Index into [`diffvet_core::HunkAnalysis::reindented_blocks`].
        block_index: usize,
        /// Line index in the hunk (after-side index for highlighting and anchoring).
        line_index: usize,
        /// 1-based line number in the old file, if present.
        old_line_no: Option<u32>,
        /// 1-based line number in the new file, if present.
        new_line_no: Option<u32>,
        /// After-file line content without diff prefix or trailing newline.
        content: String,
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
    /// Paired left (old) and right (new) diff line rendered in side-by-side split layout.
    SplitLine {
        /// Enclosing hunk index.
        hunk_index: usize,
        /// Left (old) column cell, or `None` for an empty filler opposite a pure addition.
        left: Option<SplitCell>,
        /// Right (new) column cell, or `None` for an empty filler opposite a pure removal.
        right: Option<SplitCell>,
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
    /// Maps each original `hunk_index` (including grouped orphan-delimiter members) to the
    /// row index of its enclosing top-level [`DiffRow::HunkHeader`].
    hunk_to_header_row: HashMap<usize, usize>,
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
    /// Whether this view buffer was built with side-by-side split diff pairing enabled.
    is_side_by_side: bool,
    /// Set of hunk indices rendered in two-column side-by-side split mode (excluding hunks
    /// auto-collapsed to a single full-width column because they are purely added or removed).
    split_hunks: HashSet<usize>,
    /// Lazily populated cache of modified enclosing-symbol jump targets (`]m` / `[m`) for `rows`.
    modified_symbol_targets: Option<Vec<ModifiedSymbolTarget>>,
}

impl Default for DiffViewState {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            hunk_header_rows: Vec::new(),
            hunk_to_header_row: HashMap::new(),
            cursor: 0,
            scroll_offset: 0,
            horizontal_scroll: 0,
            viewport_height: 20,
            viewport_content_width: 60,
            max_content_width: 0,
            max_old_line_no: 0,
            max_new_line_no: 0,
            is_side_by_side: false,
            split_hunks: HashSet::new(),
            modified_symbol_targets: None,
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
    /// and inline reviewer comments with default AST grouping and re-indentation collapsing enabled.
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
        Self::for_file_with_presentation(
            file_analysis,
            file_diff,
            findings,
            collapsed_hunks,
            expanded_contexts,
            comments,
            viewport_height,
            false,
            &HashSet::new(),
        )
    }

    /// Builds a [`DiffViewState`] with full control over AST presentation mode (`raw_diff_mode`)
    /// and per-block re-indented interior expansion state (`expanded_reindented_blocks`) using
    /// unified single-column layout.
    #[expect(
        clippy::too_many_arguments,
        reason = "Pure diff-view builder receives immutable analysis, diff, fold/expansion sets, and presentation mode"
    )]
    #[must_use]
    pub fn for_file_with_presentation(
        file_analysis: &FileAnalysis,
        file_diff: &FileDiff,
        findings: &[Finding],
        collapsed_hunks: &HashSet<HunkId>,
        expanded_contexts: &HashMap<HunkId, HunkContextExpansion>,
        comments: &[CommentEntry],
        viewport_height: usize,
        raw_diff_mode: bool,
        expanded_reindented_blocks: &HashSet<(HunkId, usize)>,
    ) -> Self {
        Self::for_file_with_layout(
            file_analysis,
            file_diff,
            findings,
            collapsed_hunks,
            expanded_contexts,
            comments,
            viewport_height,
            raw_diff_mode,
            expanded_reindented_blocks,
            false,
        )
    }

    /// Builds a [`DiffViewState`] with full control over AST presentation mode, re-indented block
    /// expansion state, and unified vs. side-by-side split layout.
    #[expect(
        clippy::too_many_arguments,
        reason = "Pure diff-view builder receives immutable analysis, diff, fold/expansion sets, and layout flags"
    )]
    #[must_use]
    pub fn for_file_with_layout(
        file_analysis: &FileAnalysis,
        file_diff: &FileDiff,
        findings: &[Finding],
        collapsed_hunks: &HashSet<HunkId>,
        expanded_contexts: &HashMap<HunkId, HunkContextExpansion>,
        comments: &[CommentEntry],
        viewport_height: usize,
        raw_diff_mode: bool,
        expanded_reindented_blocks: &HashSet<(HunkId, usize)>,
        side_by_side: bool,
    ) -> Self {
        Self::for_file_with_structural(
            file_analysis,
            file_diff,
            findings,
            collapsed_hunks,
            expanded_contexts,
            comments,
            viewport_height,
            raw_diff_mode,
            expanded_reindented_blocks,
            side_by_side,
            None,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Internal diff-view builder extends for_file_with_layout with optional structural AST view"
    )]
    fn for_file_with_structural(
        file_analysis: &FileAnalysis,
        file_diff: &FileDiff,
        findings: &[Finding],
        collapsed_hunks: &HashSet<HunkId>,
        expanded_contexts: &HashMap<HunkId, HunkContextExpansion>,
        comments: &[CommentEntry],
        viewport_height: usize,
        raw_diff_mode: bool,
        expanded_reindented_blocks: &HashSet<(HunkId, usize)>,
        side_by_side: bool,
        structural_view: Option<&StructuralFileView>,
    ) -> Self {
        let mut rows = Vec::new();
        let mut hunk_header_rows = Vec::new();
        let mut hunk_to_header_row = HashMap::new();
        let mut split_hunks = HashSet::new();
        let mut max_old_line_no = 0u32;
        let mut max_new_line_no = 0u32;

        append_file_level_rows(file_analysis, findings, comments, &mut rows);

        if file_diff.hunks.is_empty() {
            rows.push(DiffRow::Notice(
                empty_file_notice(file_diff.status).to_owned(),
            ));
        } else {
            append_file_hunk_rows(
                file_analysis,
                file_diff,
                findings,
                collapsed_hunks,
                expanded_contexts,
                comments,
                raw_diff_mode,
                expanded_reindented_blocks,
                side_by_side,
                structural_view,
                &mut rows,
                &mut hunk_header_rows,
                &mut hunk_to_header_row,
                &mut split_hunks,
                &mut max_old_line_no,
                &mut max_new_line_no,
            );
        }

        let max_content_width = compute_max_content_width(&rows);

        Self {
            rows,
            hunk_header_rows,
            hunk_to_header_row,
            cursor: 0,
            scroll_offset: 0,
            horizontal_scroll: 0,
            viewport_height: viewport_height.max(1),
            viewport_content_width: 60,
            max_content_width,
            max_old_line_no,
            max_new_line_no,
            is_side_by_side: side_by_side,
            split_hunks,
            modified_symbol_targets: None,
        }
    }

    /// Returns `true` when this diff view buffer was built with side-by-side split layout enabled.
    #[must_use]
    pub const fn is_side_by_side(&self) -> bool {
        self.is_side_by_side
    }

    /// Returns `true` when `hunk_index` is rendered in two-column side-by-side split mode rather
    /// than unified or single-column auto-collapsed mode.
    #[must_use]
    pub fn is_hunk_split(&self, hunk_index: usize) -> bool {
        self.split_hunks.contains(&hunk_index)
    }

    /// Returns `true` when at least one hunk in the active file renders in two-column split mode.
    #[must_use]
    pub fn has_split_rows(&self) -> bool {
        !self.split_hunks.is_empty()
    }

    /// Returns the top-level [`DiffRow::HunkHeader`] row index owning `hunk_index` (including
    /// when `hunk_index` is an orphan-delimiter member hunk grouped into an earlier primary hunk).
    #[must_use]
    pub fn header_row_for_hunk(&self, hunk_index: usize) -> Option<usize> {
        self.hunk_to_header_row
            .get(&hunk_index)
            .copied()
            .or_else(|| self.hunk_header_rows.get(hunk_index).copied())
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
        let cursor_width = self.rows.get(self.cursor).map_or(0, row_max_display_width);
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
        self.ensure_byte_span_visible_on_side(
            row_index,
            SearchMatchSide::Both,
            start_byte,
            end_byte,
        );
    }

    /// Adjusts [`Self::horizontal_scroll`] so the byte range `start_byte..end_byte` on `side` of
    /// `row_index` is visible within the current viewport column budget.
    pub fn ensure_byte_span_visible_on_side(
        &mut self,
        row_index: usize,
        side: SearchMatchSide,
        start_byte: usize,
        end_byte: usize,
    ) {
        let Some(content) = self
            .rows
            .get(row_index)
            .and_then(|row| row_code_content_for_side(row, side))
        else {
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
            | DiffRow::SplitLine { hunk_index, .. }
            | DiffRow::ExpandedContext { hunk_index, .. }
            | DiffRow::CollapsedReindented { hunk_index, .. }
            | DiffRow::ReindentedLine { hunk_index, .. } => Some(*hunk_index),
            DiffRow::GroupedHunkSeparator {
                member_hunk_index, ..
            } => Some(*member_hunk_index),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum DiffPresentationMode {
    #[default]
    Structured,
    RawUnified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum StructuralDiffMode {
    #[default]
    Off,
    On,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SidebarVisibility {
    pub(crate) tests: bool,
    pub(crate) mechanical: bool,
}

impl Default for SidebarVisibility {
    fn default() -> Self {
        Self {
            tests: true,
            mechanical: true,
        }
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
    diff_pane_inner_width: Option<usize>,
    diff_layout: DiffLayout,
    sidebar_visibility: SidebarVisibility,
    presentation_mode: DiffPresentationMode,
    structural_mode: StructuralDiffMode,
    line_number_mode: LineNumberMode,
    compiled_language_overrides: CompiledLanguageOverrides,
    highlight_cache: HashMap<usize, FileHighlights>,
    intraline_cache: HashMap<usize, FileIntralineDiff>,
    symbol_cache: HashMap<usize, FileSymbols>,
    structural_cache: HashMap<usize, FileStructuralDiff>,
    selected_file_idx: Option<usize>,
    sidebar_layout: crate::ui::sidebar::SidebarTreeLayout,
    sidebar_scroll: usize,
    sidebar_viewport_height: usize,
    hunk_states: HashMap<HunkId, HunkReviewState>,
    collapsed_hunks: HashSet<HunkId>,
    smell_states: Vec<SmellTriageState>,
    comments: Vec<CommentEntry>,
    next_comment_id: usize,
    expanded_contexts: HashMap<HunkId, HunkContextExpansion>,
    expanded_reindented_blocks: HashSet<(HunkId, usize)>,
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
        let sidebar_visibility = SidebarVisibility::default();
        let sidebar_layout =
            crate::ui::sidebar::build_sidebar_tree_layout(&input.report, sidebar_visibility);
        let line_number_mode = input.config.ui.line_numbers;
        let compiled_language_overrides = input.config.languages.compile_overrides();
        let show_sidebar = input.config.ui.show_sidebar;
        let sidebar_width = input.config.ui.sidebar_width;
        let diff_layout = input.config.ui.diff_layout;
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
            diff_pane_inner_width: None,
            diff_layout,
            sidebar_visibility,
            presentation_mode: DiffPresentationMode::Structured,
            structural_mode: if input.structural_mode {
                StructuralDiffMode::On
            } else {
                StructuralDiffMode::Off
            },
            line_number_mode,
            compiled_language_overrides,
            highlight_cache: HashMap::new(),
            intraline_cache: HashMap::new(),
            symbol_cache: HashMap::new(),
            structural_cache: HashMap::new(),
            selected_file_idx: None,
            sidebar_layout,
            sidebar_scroll: 0,
            sidebar_viewport_height: 20,
            hunk_states,
            collapsed_hunks: HashSet::new(),
            smell_states,
            comments: Vec::new(),
            next_comment_id: 1,
            expanded_contexts: HashMap::new(),
            expanded_reindented_blocks: HashSet::new(),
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

    /// Returns whether files in the `Tests` review group are currently expanded/visible.
    #[must_use]
    pub const fn show_tests(&self) -> bool {
        self.sidebar_visibility.tests
    }

    /// Returns whether files in the `Mechanical` lane are currently expanded/visible.
    #[must_use]
    pub const fn show_mechanical(&self) -> bool {
        self.sidebar_visibility.mechanical
    }

    /// Returns `true` when raw uncollapsed unified diff mode is active (bypassing AST
    /// orphan-delimiter hunk grouping, re-indented interior collapsing, and slider shifts).
    #[must_use]
    pub const fn is_raw_diff_mode(&self) -> bool {
        matches!(self.presentation_mode, DiffPresentationMode::RawUnified)
    }

    /// Returns `true` when opt-in structural tree-diff mode (`--structural` / `T`) is enabled.
    #[must_use]
    pub const fn is_structural_diff_mode(&self) -> bool {
        matches!(self.structural_mode, StructuralDiffMode::On)
    }

    /// Returns cached structural tree-diff state for the currently selected file when structural
    /// mode is enabled.
    #[must_use]
    pub fn selected_file_structural(&self) -> Option<&FileStructuralDiff> {
        if !self.is_structural_diff_mode() {
            return None;
        }
        let analysis = self.selected_file_analysis()?;
        self.structural_cache.get(&analysis.file_index)
    }

    /// Returns the structural diff fallback reason for the currently selected file, if structural
    /// mode is enabled and the file fell back to standard diffing.
    #[must_use]
    pub fn selected_file_structural_fallback(&self) -> Option<&StructuralFallbackReason> {
        self.selected_file_structural()
            .and_then(FileStructuralDiff::fallback_reason)
    }

    /// Toggles opt-in structural tree-diff mode (`T` / [`KeyAction::ToggleStructuralDiff`]) while
    /// preserving the current cursor position and line coordinates.
    pub fn toggle_structural_diff_mode(&mut self) {
        self.structural_mode = match self.structural_mode {
            StructuralDiffMode::Off => StructuralDiffMode::On,
            StructuralDiffMode::On => StructuralDiffMode::Off,
        };
        if self.is_structural_diff_mode() {
            // Exiting raw unified escape hatch ensures pressing `T` immediately activates `[TREE]`.
            self.presentation_mode = DiffPresentationMode::Structured;
            if let Some(file_index) = self.selected_file_analysis().map(|f| f.file_index) {
                self.ensure_structural_for_file(file_index);
            }
            self.rebuild_current_diff_view_preserving_cursor();
            self.status_message = Some(match self.selected_file_structural() {
                Some(FileStructuralDiff::Ready(view)) => {
                    format!("Structural tree-diff mode ({})", view.language_id)
                }
                Some(FileStructuralDiff::Fallback(reason)) => format_fallback_notice(reason),
                None => "Structural tree-diff mode enabled".to_owned(),
            });
        } else {
            self.rebuild_current_diff_view_preserving_cursor();
            self.status_message = Some("Structural tree-diff mode disabled".to_owned());
        }
    }

    /// Toggles between AST-grouped/collapsed review view and raw uncollapsed unified diff lines.
    pub fn toggle_raw_diff_mode(&mut self) {
        self.presentation_mode = match self.presentation_mode {
            DiffPresentationMode::Structured => DiffPresentationMode::RawUnified,
            DiffPresentationMode::RawUnified => DiffPresentationMode::Structured,
        };
        self.rebuild_current_diff_view_preserving_cursor();
        self.status_message = Some(if self.is_raw_diff_mode() {
            "Raw unified diff view (uncollapsed)".to_owned()
        } else {
            "AST-grouped & collapsed diff view".to_owned()
        });
    }

    /// Returns the active diff pane [`LineNumberMode`] (initialized from `[ui].line_numbers`
    /// and toggleable live via [`KeyAction::ToggleLineNumbers`]).
    #[must_use]
    pub const fn line_number_mode(&self) -> LineNumberMode {
        self.line_number_mode
    }

    /// Sets the active diff pane [`LineNumberMode`] and resynchronizes side-by-side layout if a
    /// pane width has been recorded.
    pub fn set_line_number_mode(&mut self, mode: LineNumberMode) {
        self.line_number_mode = mode;
        if let Some(inner_width) = self.diff_pane_inner_width {
            self.sync_diff_layout_for_pane_width(inner_width);
        }
    }

    /// Returns the active configured/toggled [`DiffLayout`] preference (`unified`, `side-by-side`,
    /// or `auto`).
    #[must_use]
    pub const fn diff_layout(&self) -> DiffLayout {
        self.diff_layout
    }

    /// Returns `true` when side-by-side split diff display is effectively active for the current
    /// layout preference and terminal/pane dimensions.
    #[must_use]
    pub fn is_side_by_side_effective(&self) -> bool {
        self.is_side_by_side_for_metrics(
            self.diff_view.max_old_line_no,
            self.diff_view.max_new_line_no,
            self.diff_view.rows.len(),
        )
    }

    fn is_side_by_side_for_file(&self, file_diff: &FileDiff) -> bool {
        let mut max_old = 0u32;
        let mut max_new = 0u32;
        let mut est_rows = 0usize;
        for hunk in &file_diff.hunks {
            est_rows = est_rows.saturating_add(1 + hunk.lines.len());
            for line in &hunk.lines {
                extend_max_line_nos(
                    &mut max_old,
                    &mut max_new,
                    line.old_line_no,
                    line.new_line_no,
                );
            }
            if let Some(exp) = self.expanded_contexts.get(&hunk.id) {
                est_rows = est_rows.saturating_add(exp.before_lines.len() + exp.after_lines.len());
                for ctx in exp.before_lines.iter().chain(&exp.after_lines) {
                    extend_max_line_nos(
                        &mut max_old,
                        &mut max_new,
                        ctx.old_line_no,
                        ctx.new_line_no,
                    );
                }
            }
        }
        self.is_side_by_side_for_metrics(max_old, max_new, est_rows)
    }

    fn is_side_by_side_for_metrics(&self, max_old: u32, max_new: u32, total_rows: usize) -> bool {
        let wants_split = match self.diff_layout {
            DiffLayout::SideBySide => true,
            DiffLayout::Auto => self.layout_body_width >= self.config.ui.side_by_side_min_width,
            DiffLayout::Unified | _ => false,
        };
        if !wants_split {
            return false;
        }
        self.diff_pane_inner_width.is_none_or(|inner_width| {
            let gutter = crate::ui::diff_pane::GutterMetrics::for_file(
                self.line_number_mode,
                max_old,
                max_new,
                total_rows,
            );
            crate::ui::side_by_side::can_render_split(inner_width, gutter)
        })
    }

    /// Toggles live between unified and side-by-side split diff layouts (`S` /
    /// [`KeyAction::ToggleDiffLayout`]), preserving the current cursor position.
    pub fn toggle_diff_layout(&mut self) {
        let next = match self.diff_layout {
            DiffLayout::SideBySide => DiffLayout::Unified,
            DiffLayout::Auto => {
                if self.is_side_by_side_effective() {
                    DiffLayout::Unified
                } else {
                    DiffLayout::SideBySide
                }
            }
            DiffLayout::Unified | _ => DiffLayout::SideBySide,
        };
        self.diff_layout = next;
        let effective_split = self.is_side_by_side_effective();
        if effective_split != self.diff_view.is_side_by_side() {
            self.rebuild_current_diff_view_preserving_cursor();
        }
        self.status_message = Some(match next {
            DiffLayout::SideBySide if effective_split => "Diff layout: side-by-side".to_owned(),
            DiffLayout::SideBySide => {
                "Diff layout: side-by-side (pane too narrow — showing unified)".to_owned()
            }
            DiffLayout::Auto => "Diff layout: auto".to_owned(),
            DiffLayout::Unified | _ => "Diff layout: unified".to_owned(),
        });
    }

    /// Records the latest diff pane inner width (in cells) and synchronizes the diff view buffer
    /// whenever terminal resizing or sidebar toggling crosses the side-by-side width threshold.
    pub fn sync_diff_layout_for_pane_width(&mut self, inner_width: usize) {
        self.diff_pane_inner_width = Some(inner_width);
        let want_split = self.is_side_by_side_effective();
        if want_split != self.diff_view.is_side_by_side() {
            self.rebuild_current_diff_view_preserving_cursor();
        }
    }

    /// Cycles the active diff pane line-number gutter mode (`hybrid` -> `absolute` -> `relative`
    /// -> `off` -> `hybrid`) and reports the new mode in the status bar.
    pub fn cycle_line_number_mode(&mut self) {
        self.line_number_mode = self.line_number_mode.next();
        if let Some(inner_width) = self.diff_pane_inner_width {
            self.sync_diff_layout_for_pane_width(inner_width);
        }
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

    /// Returns cached enclosing Tree-sitter symbol chains for the currently selected file.
    #[must_use]
    pub fn selected_file_symbols(&self) -> Option<&FileSymbols> {
        let analysis = self.selected_file_analysis()?;
        self.symbol_cache.get(&analysis.file_index)
    }

    /// Returns the sticky enclosing-symbol breadcrumb chain to pin at the top of the diff pane
    /// for a viewport of `inner_width` × `inner_height`, or `None` when disabled, unsupported,
    /// outside any named symbol, too narrow/short, or when every enclosing symbol header is
    /// already visible in the viewport.
    #[must_use]
    pub fn active_sticky_breadcrumb(
        &self,
        inner_width: usize,
        inner_height: usize,
    ) -> Option<ResolvedSymbolChain> {
        if !self.config.ui.sticky_breadcrumb
            || inner_width < MIN_BREADCRUMB_PANE_WIDTH
            || inner_height < MIN_BREADCRUMB_PANE_HEIGHT
        {
            return None;
        }
        let symbols = self.selected_file_symbols()?;
        let chain = resolve_row_symbol_chain(&self.diff_view.rows, self.diff_view.cursor, symbols)?;
        should_show_sticky_breadcrumb(
            &self.diff_view.rows,
            self.diff_view.scroll_offset,
            inner_height,
            &chain,
        )
        .then_some(chain)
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

    /// Returns the path segments for a [`SidebarRow::DirectoryHeader`], if `directory_index` is valid.
    #[must_use]
    pub fn sidebar_directory_segments(&self, directory_index: usize) -> Option<&[String]> {
        self.sidebar_layout
            .directories
            .get(directory_index)
            .map(Vec::as_slice)
    }

    /// Returns the visual nesting depth of the file at `analysis_index` in the sidebar tree.
    #[must_use]
    pub fn sidebar_file_depth(&self, analysis_index: usize) -> usize {
        self.sidebar_layout
            .file_depths
            .get(analysis_index)
            .copied()
            .unwrap_or(0)
    }

    /// Returns the cached sanitized filename for the file at `analysis_index`.
    #[must_use]
    pub(crate) fn sidebar_filename(&self, analysis_index: usize) -> Option<&str> {
        self.sidebar_layout
            .filenames
            .get(analysis_index)
            .map(String::as_str)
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
    /// sidebar display order (`Flagged` -> `Core Logic` -> `Tests` -> `Mechanical`).
    #[must_use]
    pub fn visible_file_indices(&self) -> Vec<usize> {
        self.sidebar_layout
            .rows
            .iter()
            .filter_map(|row| match row {
                SidebarRow::File { analysis_index } => Some(*analysis_index),
                SidebarRow::LaneHeader { .. }
                | SidebarRow::GroupHeader { .. }
                | SidebarRow::DirectoryHeader { .. } => None,
            })
            .collect()
    }

    /// Returns the cached risk-grouped sidebar rows (`Flagged`, `Core Logic`, `Tests`, `Mechanical`).
    #[must_use]
    pub fn sidebar_rows(&self) -> &[SidebarRow] {
        &self.sidebar_layout.rows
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
                let mut out = Vec::with_capacity(end.saturating_sub(start).min(MAX_CONTEXT_LINES));
                for row in &rows[start..end] {
                    if out.len() >= MAX_CONTEXT_LINES {
                        break;
                    }
                    push_diff_row_for_editor(row, &mut out);
                }
                out.truncate(MAX_CONTEXT_LINES);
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
            CommentAnchor::Overall | _ => vec![format!(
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

        self.ensure_group_visible_for_file(analysis_idx);

        // Unfold the hunk containing `target_line` if previously collapsed so we can land on it.
        if let Some(line_no) = target_line {
            if let Some(hunk_id) = self.find_hunk_id_for_line(&path, line_no) {
                self.collapsed_hunks.remove(&hunk_id);
                // Also expand any collapsed re-indented block covering `line_no`.
                if let Some(hunk_analysis) = self
                    .report
                    .files
                    .get(analysis_idx)
                    .and_then(|f| f.hunks.iter().find(|h| h.hunk_id == hunk_id))
                {
                    if let Some(primary_idx) = hunk_analysis.grouped_with_hunk_index {
                        if let Some(primary_id) = self
                            .report
                            .files
                            .get(analysis_idx)
                            .and_then(|f| f.hunks.get(primary_idx))
                            .map(|h| h.hunk_id.clone())
                        {
                            self.collapsed_hunks.remove(&primary_id);
                        }
                    }
                    for (b_idx, block) in hunk_analysis.reindented_blocks.iter().enumerate() {
                        let covers = block.lines.iter().any(|p| {
                            p.new_line_no == Some(line_no) || p.old_line_no == Some(line_no)
                        });
                        if covers {
                            self.expanded_reindented_blocks
                                .insert((hunk_id.clone(), b_idx));
                        }
                    }
                }
            }
        }

        self.select_file_by_analysis_index(analysis_idx);
        if let Some(line_no) = target_line {
            if let Some(row_idx) = self.diff_view.rows.iter().position(|row| match row {
                DiffRow::DiffLine {
                    new_line_no,
                    old_line_no,
                    ..
                }
                | DiffRow::ReindentedLine {
                    new_line_no,
                    old_line_no,
                    ..
                } => *new_line_no == Some(line_no) || *old_line_no == Some(line_no),
                DiffRow::SplitLine { left, right, .. } => {
                    right.as_ref().is_some_and(|c| c.line_no == Some(line_no))
                        || left.as_ref().is_some_and(|c| c.line_no == Some(line_no))
                }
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
        self.diff_view.ensure_byte_span_visible_on_side(
            m.row_index,
            m.side,
            m.start_byte,
            m.end_byte,
        );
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
            | KeyAction::NextSymbol
            | KeyAction::PrevSymbol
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
            KeyAction::NextSymbol => self.jump_symbol(true, repeat),
            KeyAction::PrevSymbol => self.jump_symbol(false, repeat),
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
            KeyAction::ToggleTests => self.toggle_tests_group(),
            KeyAction::ToggleMechanical => self.toggle_mechanical_lane(),
            KeyAction::ToggleSidebar => self.toggle_sidebar(),
            KeyAction::SidebarGrow => self.grow_sidebar(repeat),
            KeyAction::SidebarShrink => self.shrink_sidebar(repeat),
            KeyAction::ToggleLineNumbers => self.cycle_line_number_mode(),
            KeyAction::ToggleDiffLayout => self.toggle_diff_layout(),
            KeyAction::ToggleRawDiff => self.toggle_raw_diff_mode(),
            KeyAction::ToggleStructuralDiff => self.toggle_structural_diff_mode(),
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
        let Some(file_index) = self.report.files.get(analysis_index).map(|f| f.file_index) else {
            return;
        };
        if self.diff.files.get(file_index).is_none() {
            return;
        }
        if self.is_structural_diff_mode() {
            self.ensure_structural_for_file(file_index);
        }

        let Some(file_analysis) = self.report.files.get(analysis_index) else {
            return;
        };
        let Some(file_diff) = self.diff.files.get(file_index) else {
            return;
        };

        let prev_content_width = self.diff_view.viewport_content_width;
        let side_by_side = self.is_side_by_side_for_file(file_diff);
        let structural_view = (self.is_structural_diff_mode() && !self.is_raw_diff_mode())
            .then(|| self.structural_cache.get(&file_index))
            .flatten()
            .and_then(FileStructuralDiff::as_ready);
        self.selected_file_idx = Some(analysis_index);
        self.visited_files.insert(analysis_index);
        self.diff_view = DiffViewState::for_file_with_structural(
            file_analysis,
            file_diff,
            &self.report.findings,
            &self.collapsed_hunks,
            &self.expanded_contexts,
            &self.comments,
            self.diff_view.viewport_height,
            self.is_raw_diff_mode(),
            &self.expanded_reindented_blocks,
            side_by_side,
            structural_view,
        );
        self.diff_view
            .set_viewport_content_width(prev_content_width);
        self.search
            .refresh_for_rows(&self.diff_view.rows, self.diff_view.cursor);
        self.ensure_highlights_for_file(file_index);
        self.ensure_intraline_for_file(file_index);
        self.ensure_symbols_for_file(file_index);
        self.ensure_sidebar_selection_visible();
    }

    fn ensure_structural_for_file(&mut self, file_index: usize) {
        if self.structural_cache.contains_key(&file_index) {
            return;
        }
        let Some(file_diff) = self.diff.files.get(file_index) else {
            return;
        };
        let structural = build_file_structural_diff(
            file_diff,
            self.config.diff.structural_options(),
            &self.compiled_language_overrides,
        );
        self.structural_cache.insert(file_index, structural);
    }

    fn ensure_symbols_for_file(&mut self, file_index: usize) {
        if self.symbol_cache.contains_key(&file_index) {
            return;
        }
        let Some(file_diff) = self.diff.files.get(file_index) else {
            return;
        };
        let symbols = build_file_symbols_with_compiled_overrides(
            file_diff,
            &self.expanded_contexts,
            &self.compiled_language_overrides,
        );
        self.symbol_cache.insert(file_index, symbols);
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

        // In AST-grouped mode, approving any hunk in a wrapper group approves and collapses
        // the entire logical review unit (primary hunk + linked orphan-delimiter member hunks).
        let primary_idx = if self.is_raw_diff_mode() {
            hunk_idx
        } else {
            hunk_analysis.grouped_with_hunk_index.unwrap_or(hunk_idx)
        };
        let Some(primary_analysis) = file_analysis.hunks.get(primary_idx) else {
            return;
        };
        let primary_id = primary_analysis.hunk_id.clone();
        let member_ids: Vec<HunkId> = if self.is_raw_diff_mode() {
            Vec::new()
        } else {
            primary_analysis
                .grouped_member_hunk_indices
                .iter()
                .filter_map(|&idx| file_analysis.hunks.get(idx).map(|h| h.hunk_id.clone()))
                .collect()
        };

        self.hunk_states
            .insert(primary_id.clone(), HunkReviewState::Approved);
        self.collapsed_hunks.insert(primary_id);
        for member_id in member_ids {
            if self.hunk_state(&member_id) != HunkReviewState::Commented {
                self.hunk_states
                    .insert(member_id.clone(), HunkReviewState::Approved);
            }
            self.collapsed_hunks.insert(member_id);
        }
        self.rebuild_current_diff_view_on_hunk(primary_idx);

        // Advance smoothly to the next unreviewed hunk in sequential file/hunk order.
        if !self.advance_to_next_unreviewed_after(Some((file_idx, Some(primary_idx)))) {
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
            self.sidebar_visibility.mechanical = false;
            self.rebuild_sidebar_layout();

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
        match self.diff_view.rows.get(self.diff_view.cursor).cloned() {
            Some(
                DiffRow::CollapsedReindented {
                    hunk_index,
                    block_index,
                    ..
                }
                | DiffRow::ReindentedLine {
                    hunk_index,
                    block_index,
                    ..
                },
            ) => {
                let _ = self.toggle_reindented_block(hunk_index, block_index);
            }
            Some(DiffRow::HunkHeader {
                hunk_index,
                hunk_id,
                ..
            }) => {
                let member_ids: Vec<HunkId> = if self.is_raw_diff_mode() {
                    Vec::new()
                } else {
                    self.selected_file_analysis()
                        .and_then(|file| file.hunks.get(hunk_index))
                        .map(|h| {
                            h.grouped_member_hunk_indices
                                .iter()
                                .filter_map(|&idx| {
                                    self.selected_file_analysis()
                                        .and_then(|f| f.hunks.get(idx))
                                        .map(|m| m.hunk_id.clone())
                                })
                                .collect()
                        })
                        .unwrap_or_default()
                };

                if self.collapsed_hunks.contains(&hunk_id) {
                    self.collapsed_hunks.remove(&hunk_id);
                    for mid in member_ids {
                        self.collapsed_hunks.remove(&mid);
                    }
                    self.status_message = Some("Expanded hunk".to_owned());
                } else {
                    self.collapsed_hunks.insert(hunk_id);
                    for mid in member_ids {
                        self.collapsed_hunks.insert(mid);
                    }
                    self.status_message = Some("Collapsed hunk".to_owned());
                }
                self.rebuild_current_diff_view_on_hunk(hunk_index);
            }
            _ => {}
        }
    }

    fn toggle_reindented_block(&mut self, hunk_index: usize, block_index: usize) -> bool {
        let Some((hunk_id, line_count)) = self
            .selected_file_analysis()
            .and_then(|f| f.hunks.get(hunk_index))
            .and_then(|h| {
                h.reindented_blocks
                    .get(block_index)
                    .map(|b| (h.hunk_id.clone(), b.lines.len()))
            })
        else {
            return false;
        };
        if line_count <= 1 {
            return false;
        }

        let key = (hunk_id, block_index);
        let expanded = if self.expanded_reindented_blocks.remove(&key) {
            false
        } else {
            self.expanded_reindented_blocks.insert(key);
            true
        };
        self.rebuild_current_diff_view_preserving_cursor();
        // When collapsing a re-indented block, land cursor cleanly on its summary row.
        if !expanded {
            if let Some(summary_row) = self.diff_view.rows.iter().position(|row| {
                matches!(
                    row,
                    DiffRow::CollapsedReindented {
                        hunk_index: h,
                        block_index: b,
                        ..
                    } if *h == hunk_index && *b == block_index
                )
            }) {
                self.diff_view.jump_to_row(summary_row);
            }
        }
        self.status_message = Some(if expanded {
            format!("Expanded {line_count} unchanged re-indented lines")
        } else {
            format!("Collapsed {line_count} unchanged re-indented lines")
        });
        true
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
        if matches!(
            rows.get(cursor),
            Some(DiffRow::DiffLine { .. } | DiffRow::SplitLine { .. })
        ) {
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
            if let Some(row) = self.diff_view.rows.get(self.diff_view.cursor) {
                push_cursor_row_anchors(row, &path, file_diff, &self.report.findings, &mut options);
            }
        }

        push_unique_anchor(&mut options, CommentAnchor::File { path });
        push_unique_anchor(&mut options, CommentAnchor::Overall);
        options
    }

    fn expand_active_hunk_context(&mut self) {
        // When cursor sits directly on a foldable re-indented block summary (or a multi-line
        // expanded re-indented block), `e` toggles that block inline before expanding surrounding context.
        if let Some(
            DiffRow::CollapsedReindented {
                hunk_index: hunk_idx,
                block_index: block_idx,
                ..
            }
            | DiffRow::ReindentedLine {
                hunk_index: hunk_idx,
                block_index: block_idx,
                ..
            },
        ) = self.diff_view.rows.get(self.diff_view.cursor)
        {
            if self.toggle_reindented_block(*hunk_idx, *block_idx) {
                return;
            }
        }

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

        let anchor_line = anchor_line_for_context_expansion(
            self.diff_view.rows.get(self.diff_view.cursor),
            file_status,
        );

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
                self.symbol_cache.remove(&file_index);
                self.ensure_symbols_for_file(file_index);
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
            CommentAnchor::Overall | CommentAnchor::File { .. } | _ => None,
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

    fn has_unreviewed_test_hunks(&self) -> bool {
        self.report.files.iter().any(|file| {
            self.report.file_group(file) == ReviewGroup::Tests
                && file
                    .hunks
                    .iter()
                    .any(|hunk| self.hunk_state(&hunk.hunk_id) == HunkReviewState::Unreviewed)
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
            let hidden_tests = !self.sidebar_visibility.tests && self.has_unreviewed_test_hunks();
            let hidden_mech =
                !self.sidebar_visibility.mechanical && self.has_unreviewed_mechanical_hunks();
            let tests_key = self.keymap.binding_label(KeyAction::ToggleTests);
            let mech_key = self.keymap.binding_label(KeyAction::ToggleMechanical);
            let group_key = self.keymap.binding_label(KeyAction::ApproveGroup);
            self.status_message = Some(match (hidden_tests, hidden_mech) {
                (true, true) => format!(
                    "All visible hunks reviewed ({remaining} hidden — `{tests_key}` tests, `{mech_key}` mech)"
                ),
                (true, false) => format!(
                    "All visible hunks reviewed ({remaining} tests hidden — `{tests_key}` show)"
                ),
                _ => format!(
                    "All visible hunks reviewed ({remaining} mechanical hidden — `{mech_key}` show, `{group_key}` approve)"
                ),
            });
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
        let side_by_side = self.is_side_by_side_for_file(file_diff);
        let structural_view = (self.is_structural_diff_mode() && !self.is_raw_diff_mode())
            .then(|| self.structural_cache.get(&file_analysis.file_index))
            .flatten()
            .and_then(FileStructuralDiff::as_ready);
        self.diff_view = DiffViewState::for_file_with_structural(
            file_analysis,
            file_diff,
            &self.report.findings,
            &self.collapsed_hunks,
            &self.expanded_contexts,
            &self.comments,
            self.diff_view.viewport_height,
            self.is_raw_diff_mode(),
            &self.expanded_reindented_blocks,
            side_by_side,
            structural_view,
        );
        self.diff_view.scroll_offset = prev_scroll;
        self.diff_view.horizontal_scroll = prev_horizontal_offset;
        self.diff_view
            .set_viewport_content_width(prev_content_width);
        if let Some(header_row) = self.diff_view.header_row_for_hunk(hunk_index) {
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
        let side_by_side = self.is_side_by_side_for_file(file_diff);
        let structural_view = (self.is_structural_diff_mode() && !self.is_raw_diff_mode())
            .then(|| self.structural_cache.get(&file_analysis.file_index))
            .flatten()
            .and_then(FileStructuralDiff::as_ready);

        self.diff_view = DiffViewState::for_file_with_structural(
            file_analysis,
            file_diff,
            &self.report.findings,
            &self.collapsed_hunks,
            &self.expanded_contexts,
            &self.comments,
            self.diff_view.viewport_height,
            self.is_raw_diff_mode(),
            &self.expanded_reindented_blocks,
            side_by_side,
            structural_view,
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

    fn jump_symbol(&mut self, forward: bool, count: usize) {
        let Some(file_index) = self.selected_file_analysis().map(|f| f.file_index) else {
            self.status_message = Some("No modified symbols in this file".to_owned());
            return;
        };
        let Some(symbols) = self.symbol_cache.get(&file_index) else {
            self.status_message = Some("No modified symbols in this file".to_owned());
            return;
        };
        let targets = self
            .diff_view
            .modified_symbol_targets
            .get_or_insert_with(|| collect_modified_symbol_targets(&self.diff_view.rows, symbols));
        if targets.is_empty() {
            self.status_message = Some("No modified symbols in this file".to_owned());
            return;
        }

        let steps = count.max(1);
        let cursor = self.diff_view.cursor;
        let current_target =
            find_cursor_symbol_target_index(&self.diff_view.rows, cursor, symbols, targets);

        let dest_idx = if forward {
            if let Some(cur_idx) = current_target {
                if cur_idx + 1 >= targets.len() {
                    self.status_message = Some("Already at last modified symbol".to_owned());
                    return;
                }
                cur_idx.saturating_add(steps).min(targets.len() - 1)
            } else {
                let Some(first_after) = targets.iter().position(|t| t.row_index > cursor) else {
                    self.status_message = Some("No next modified symbol in this file".to_owned());
                    return;
                };
                first_after
                    .saturating_add(steps.saturating_sub(1))
                    .min(targets.len() - 1)
            }
        } else if let Some(cur_idx) = current_target {
            if cur_idx == 0 {
                if cursor > targets[0].row_index {
                    0
                } else {
                    self.status_message = Some("Already at first modified symbol".to_owned());
                    return;
                }
            } else {
                cur_idx.saturating_sub(steps)
            }
        } else {
            let Some(last_before) = targets.iter().rposition(|t| t.row_index < cursor) else {
                self.status_message = Some("No previous modified symbol in this file".to_owned());
                return;
            };
            last_before.saturating_sub(steps.saturating_sub(1))
        };

        let target_row = targets[dest_idx].row_index;
        let target_count = targets.len();
        let target_label = targets[dest_idx].chain.display_path();
        self.diff_view.jump_to_row(target_row);
        self.status_message = Some(format!(
            "Symbol {}/{target_count}: {target_label}",
            dest_idx + 1,
        ));
    }

    fn jump_next_hunk(&mut self) -> bool {
        if self.selected_file_idx.is_none() {
            return false;
        }

        if let Some(current_hunk) = self.diff_view.active_hunk_index() {
            if let Some(cur_header_row) = self.diff_view.header_row_for_hunk(current_hunk) {
                if let Some(pos) = self
                    .diff_view
                    .hunk_header_rows
                    .iter()
                    .position(|&row| row == cur_header_row)
                {
                    if let Some(&next_row) = self.diff_view.hunk_header_rows.get(pos + 1) {
                        self.diff_view.jump_to_row(next_row);
                        return true;
                    }
                }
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
            if let Some(cur_header_row) = self.diff_view.header_row_for_hunk(current_hunk) {
                if let Some(pos) = self
                    .diff_view
                    .hunk_header_rows
                    .iter()
                    .position(|&row| row == cur_header_row)
                {
                    if pos > 0 {
                        if let Some(&prev_row) = self.diff_view.hunk_header_rows.get(pos - 1) {
                            self.diff_view.jump_to_row(prev_row);
                            return true;
                        }
                    }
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
                    // In AST-grouped mode, avoid queuing an orphan-delimiter member hunk separately
                    // when its enclosing primary hunk is already queued as the logical review unit.
                    if !self.is_raw_diff_mode() {
                        if let Some(primary_idx) = hunk.grouped_with_hunk_index {
                            if file.hunks.get(primary_idx).is_some_and(|p| {
                                self.hunk_state(&p.hunk_id) == HunkReviewState::Unreviewed
                            }) {
                                continue;
                            }
                        }
                    }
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
        if let Some(row_idx) = self.diff_view.header_row_for_hunk(target_hunk) {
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

    /// Toggles visibility of the `Tests` review group in the sidebar (`t` /
    /// [`KeyAction::ToggleTests`]).
    pub fn toggle_tests_group(&mut self) {
        self.sidebar_visibility.tests = !self.sidebar_visibility.tests;
        self.rebuild_sidebar_layout();
        self.status_message = Some(if self.sidebar_visibility.tests {
            "Tests group shown".to_owned()
        } else {
            "Tests group hidden".to_owned()
        });
        self.reconcile_selection_after_sidebar_toggle();
    }

    fn toggle_mechanical_lane(&mut self) {
        self.sidebar_visibility.mechanical = !self.sidebar_visibility.mechanical;
        self.rebuild_sidebar_layout();
        self.status_message = Some(if self.sidebar_visibility.mechanical {
            "Mechanical lane shown".to_owned()
        } else {
            "Mechanical lane hidden".to_owned()
        });
        self.reconcile_selection_after_sidebar_toggle();
    }

    fn ensure_group_visible_for_file(&mut self, analysis_idx: usize) {
        let Some(file) = self.report.files.get(analysis_idx) else {
            return;
        };
        let target_group = self.report.file_group(file);
        let mut expanded = false;
        if target_group == ReviewGroup::Tests && !self.sidebar_visibility.tests {
            self.sidebar_visibility.tests = true;
            expanded = true;
        }
        if target_group == ReviewGroup::Mechanical && !self.sidebar_visibility.mechanical {
            self.sidebar_visibility.mechanical = true;
            expanded = true;
        }
        if expanded {
            self.rebuild_sidebar_layout();
        }
    }

    fn rebuild_sidebar_layout(&mut self) {
        self.sidebar_layout =
            crate::ui::sidebar::build_sidebar_tree_layout(&self.report, self.sidebar_visibility);
    }

    fn reconcile_selection_after_sidebar_toggle(&mut self) {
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
        let rows = &self.sidebar_layout.rows;
        if rows.is_empty() {
            self.sidebar_scroll = 0;
            return;
        }

        let Some(selected_idx) = self.selected_file_idx else {
            self.sidebar_scroll = 0;
            return;
        };

        let Some(row_pos) = rows
            .iter()
            .position(|row| matches!(row, SidebarRow::File { analysis_index } if *analysis_index == selected_idx))
        else {
            self.sidebar_scroll = 0;
            return;
        };

        let vh = self.sidebar_viewport_height.max(1);
        let max_scroll = rows.len().saturating_sub(vh);

        // Walk upward across contiguous non-file headers (enclosing directory headers and the
        // group header) directly above the selected file so scrolling upward keeps directory
        // context visible while never pushing `row_pos` below the viewport.
        let min_top_keeping_selected_visible = row_pos.saturating_add(1).saturating_sub(vh);
        let mut desired_top = row_pos;
        while desired_top > min_top_keeping_selected_visible
            && !matches!(rows[desired_top - 1], SidebarRow::File { .. })
        {
            desired_top -= 1;
        }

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
        | KeyAction::NextSymbol
        | KeyAction::PrevSymbol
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
        | KeyAction::ToggleTests
        | KeyAction::ToggleMechanical
        | KeyAction::ToggleSidebar
        | KeyAction::ToggleLineNumbers
        | KeyAction::ToggleDiffLayout
        | KeyAction::ToggleRawDiff
        | KeyAction::ToggleStructuralDiff
        | KeyAction::ExpandContext
        | KeyAction::GateVerdict
        | KeyAction::Help
        | KeyAction::Quit
        | _ => false,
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
    GroupedHunkSeparator(usize),
    CollapsedReindented(usize, usize),
    ReindentedLine(usize, usize),
    DiffLine(usize, usize),
    SplitLine {
        hunk_index: usize,
        left_line_index: Option<usize>,
        right_line_index: Option<usize>,
    },
    InlineFinding(usize),
    InlineComment(usize),
    ExpandedContext(usize, Option<u32>, Option<u32>),
}

impl CursorAnchor {
    fn from_row(row: &DiffRow) -> Self {
        match row {
            DiffRow::HunkHeader { hunk_index, .. } => Self::HunkHeader(*hunk_index),
            DiffRow::GroupedHunkSeparator {
                member_hunk_index, ..
            } => Self::GroupedHunkSeparator(*member_hunk_index),
            DiffRow::CollapsedReindented {
                hunk_index,
                block_index,
                ..
            } => Self::CollapsedReindented(*hunk_index, *block_index),
            DiffRow::ReindentedLine {
                hunk_index,
                line_index,
                ..
            } => Self::ReindentedLine(*hunk_index, *line_index),
            DiffRow::DiffLine {
                hunk_index,
                line_index,
                ..
            } => Self::DiffLine(*hunk_index, *line_index),
            DiffRow::SplitLine {
                hunk_index,
                left,
                right,
            } => Self::SplitLine {
                hunk_index: *hunk_index,
                left_line_index: left.as_ref().map(|c| c.line_index),
                right_line_index: right.as_ref().map(|c| c.line_index),
            },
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
                Self::GroupedHunkSeparator(a),
                DiffRow::GroupedHunkSeparator {
                    member_hunk_index: b,
                    ..
                },
            )
            | (
                Self::InlineFinding(a),
                DiffRow::InlineFinding {
                    finding_index: b, ..
                },
            )
            | (Self::InlineComment(a), DiffRow::InlineComment { comment_id: b, .. }) => a == *b,
            (
                Self::CollapsedReindented(ha, ba),
                DiffRow::CollapsedReindented {
                    hunk_index: hb,
                    block_index: bb,
                    ..
                }
                | DiffRow::ReindentedLine {
                    hunk_index: hb,
                    block_index: bb,
                    ..
                },
            ) => ha == *hb && ba == *bb,
            (
                Self::ReindentedLine(ha, la) | Self::DiffLine(ha, la),
                DiffRow::ReindentedLine {
                    hunk_index: hb,
                    line_index: lb,
                    ..
                }
                | DiffRow::DiffLine {
                    hunk_index: hb,
                    line_index: lb,
                    ..
                },
            ) => ha == *hb && la == *lb,
            (
                Self::DiffLine(ha, la) | Self::ReindentedLine(ha, la),
                DiffRow::SplitLine {
                    hunk_index: hb,
                    left,
                    right,
                },
            ) => {
                ha == *hb
                    && (right.as_ref().is_some_and(|c| c.line_index == la)
                        || left.as_ref().is_some_and(|c| c.line_index == la))
            }
            (
                Self::SplitLine {
                    hunk_index: ha,
                    left_line_index,
                    right_line_index,
                },
                DiffRow::DiffLine {
                    hunk_index: hb,
                    line_index: lb,
                    ..
                }
                | DiffRow::ReindentedLine {
                    hunk_index: hb,
                    line_index: lb,
                    ..
                },
            ) => ha == *hb && right_line_index.or(left_line_index) == Some(*lb),
            (
                Self::SplitLine {
                    hunk_index: ha,
                    left_line_index,
                    right_line_index,
                },
                DiffRow::SplitLine {
                    hunk_index: hb,
                    left,
                    right,
                },
            ) => {
                ha == *hb
                    && ((right_line_index.is_some()
                        && right.as_ref().map(|c| c.line_index) == right_line_index)
                        || (left_line_index.is_some()
                            && left.as_ref().map(|c| c.line_index) == left_line_index))
            }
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
    reason = "Pure diff-row builder helper appends expanded context, lines, collapsible re-indented blocks, findings, and comments for one hunk"
)]
fn append_expanded_hunk_body(
    hunk_idx: usize,
    hunk: &Hunk,
    effective_lines: &[DiffLine],
    reindented_blocks: &[ReindentedBlock],
    expanded_reindented_blocks: &HashSet<(HunkId, usize)>,
    hunk_finding_indices: &[usize],
    findings: &[Finding],
    hunk_comments: &HunkComments,
    expansion: Option<&HunkContextExpansion>,
    side_by_side: bool,
    structural_view: Option<&StructuralFileView>,
    rows: &mut Vec<DiffRow>,
    split_hunks: &mut HashSet<usize>,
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
        anchor_hunk_findings(effective_lines, hunk_finding_indices, findings);

    // Emit diff lines and line-anchored findings/comments separately from hunk-trailing
    // annotations so side-by-side run pairing never absorbs hunk-trailing findings/comments onto
    // the final Added/Removed line of an EOF change run.
    let mut line_rows_buf = if side_by_side {
        Vec::with_capacity(effective_lines.len())
    } else {
        Vec::new()
    };
    let line_target = if side_by_side {
        &mut line_rows_buf
    } else {
        &mut *rows
    };

    if reindented_blocks.is_empty() {
        for (line_idx, line) in effective_lines.iter().enumerate() {
            emit_plain_diff_line(
                hunk_idx,
                line_idx,
                line,
                &anchored_findings,
                hunk_comments,
                line_target,
            );
        }
    } else {
        emit_hunk_lines_with_reindent_collapsing(
            hunk_idx,
            &hunk.id,
            effective_lines,
            reindented_blocks,
            expanded_reindented_blocks,
            &anchored_findings,
            hunk_comments,
            line_target,
        );
    }

    if side_by_side {
        let (transformed, is_split) = match structural_view {
            Some(view) => transform_hunk_rows_structural(line_rows_buf, view),
            None => crate::ui::side_by_side::transform_hunk_rows(line_rows_buf),
        };
        if is_split {
            split_hunks.insert(hunk_idx);
        }
        rows.extend(transformed);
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

fn emit_plain_diff_line(
    hunk_idx: usize,
    line_idx: usize,
    line: &DiffLine,
    anchored_findings: &[Vec<usize>],
    hunk_comments: &HunkComments,
    rows: &mut Vec<DiffRow>,
) {
    rows.push(DiffRow::DiffLine {
        hunk_index: hunk_idx,
        line_index: line_idx,
        kind: line.kind,
        old_line_no: line.old_line_no,
        new_line_no: line.new_line_no,
        content: line.content.clone(),
    });

    if let Some(f_indices) = anchored_findings.get(line_idx) {
        for &finding_index in f_indices {
            rows.push(DiffRow::InlineFinding {
                hunk_index: Some(hunk_idx),
                finding_index,
            });
        }
    }

    if let Some(c_indices) = hunk_comments.by_line.get(line_idx) {
        for &comment_id in c_indices {
            rows.push(DiffRow::InlineComment {
                hunk_index: Some(hunk_idx),
                comment_id,
            });
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Pure hunk-body emitter interleaves wrapper lines, collapsible re-indented blocks, and inline annotations"
)]
fn emit_hunk_lines_with_reindent_collapsing(
    hunk_idx: usize,
    hunk_id: &HunkId,
    lines: &[DiffLine],
    reindented_blocks: &[ReindentedBlock],
    expanded_reindented_blocks: &HashSet<(HunkId, usize)>,
    anchored_findings: &[Vec<usize>],
    hunk_comments: &HunkComments,
    rows: &mut Vec<DiffRow>,
) {
    let mut owned_by_block = vec![false; lines.len()];
    for block in reindented_blocks {
        for pair in &block.lines {
            if let Some(rem_idx) = pair.removed_line_index {
                if let Some(slot) = owned_by_block.get_mut(rem_idx) {
                    *slot = true;
                }
            }
            if let Some(slot) = owned_by_block.get_mut(pair.added_line_index) {
                *slot = true;
            }
        }
    }

    // Track which blocks have been emitted so every block and every unmatched line emits once
    // in clean logical order (wrapping, unwrapping, inner edits, and blank-merged blocks).
    let mut emitted_line = vec![false; lines.len()];
    let mut next_block_idx = 0usize;

    let mut i = 0usize;
    while i < lines.len() {
        if emitted_line[i] {
            i += 1;
            continue;
        }

        if lines[i].kind == DiffLineKind::Context && !owned_by_block[i] {
            emit_plain_diff_line(
                hunk_idx,
                i,
                &lines[i],
                anchored_findings,
                hunk_comments,
                rows,
            );
            emitted_line[i] = true;
            i += 1;
            continue;
        }

        // Determine the contiguous edit region starting at `i` (extending across any blank context
        // lines that belong to a merged `ReindentedBlock`).
        let region_start = i;
        let mut region_end = i + 1;
        while region_end < lines.len()
            && (lines[region_end].kind != DiffLineKind::Context || owned_by_block[region_end])
        {
            region_end += 1;
        }

        // Collect blocks whose lines fall within `[region_start..region_end]`.
        let block_start = next_block_idx;
        while next_block_idx < reindented_blocks.len()
            && block_within_region(&reindented_blocks[next_block_idx], region_start, region_end)
        {
            next_block_idx += 1;
        }
        let region_blocks = &reindented_blocks[block_start..next_block_idx];

        if region_blocks.is_empty() {
            for idx in region_start..region_end {
                emit_plain_diff_line(
                    hunk_idx,
                    idx,
                    &lines[idx],
                    anchored_findings,
                    hunk_comments,
                    rows,
                );
                emitted_line[idx] = true;
            }
        } else {
            emit_edit_region_with_blocks(
                hunk_idx,
                hunk_id,
                lines,
                region_start,
                region_end,
                block_start,
                region_blocks,
                &owned_by_block,
                &mut emitted_line,
                expanded_reindented_blocks,
                anchored_findings,
                hunk_comments,
                rows,
            );
        }

        i = region_end;
    }
}

fn block_within_region(block: &ReindentedBlock, region_start: usize, region_end: usize) -> bool {
    block.lines.iter().all(|p| {
        p.added_line_index >= region_start
            && p.added_line_index < region_end
            && p.removed_line_index
                .is_none_or(|r| r >= region_start && r < region_end)
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "Segment walker interleaves unmatched Removed/Added wrapper lines around verified ReindentedBlocks"
)]
fn emit_edit_region_with_blocks(
    hunk_idx: usize,
    hunk_id: &HunkId,
    lines: &[DiffLine],
    region_start: usize,
    region_end: usize,
    block_idx_offset: usize,
    region_blocks: &[ReindentedBlock],
    owned_by_block: &[bool],
    emitted_line: &mut [bool],
    expanded_reindented_blocks: &HashSet<(HunkId, usize)>,
    anchored_findings: &[Vec<usize>],
    hunk_comments: &HunkComments,
    rows: &mut Vec<DiffRow>,
) {
    let mut rem_cursor = region_start;
    let mut add_cursor = region_start;

    for (rel_idx, block) in region_blocks.iter().enumerate() {
        let block_idx = block_idx_offset + rel_idx;
        let (b_rem_first, b_rem_last, b_add_first, b_add_last) =
            reindented_block_index_bounds(block, region_start);

        // Emit unmatched Removed lines preceding this block, then unmatched Added lines preceding it.
        emit_unmatched_range(
            hunk_idx,
            lines,
            rem_cursor..b_rem_first.min(region_end),
            DiffLineKind::Removed,
            owned_by_block,
            emitted_line,
            anchored_findings,
            hunk_comments,
            rows,
        );
        emit_unmatched_range(
            hunk_idx,
            lines,
            add_cursor..b_add_first.min(region_end),
            DiffLineKind::Added,
            owned_by_block,
            emitted_line,
            anchored_findings,
            hunk_comments,
            rows,
        );

        emit_reindented_block_rows(
            hunk_idx,
            hunk_id,
            block_idx,
            block,
            lines,
            expanded_reindented_blocks,
            anchored_findings,
            hunk_comments,
            rows,
        );
        for pair in &block.lines {
            if let Some(rem_idx) = pair.removed_line_index {
                emitted_line[rem_idx] = true;
            }
            emitted_line[pair.added_line_index] = true;
        }

        rem_cursor = rem_cursor.max(b_rem_last.saturating_add(1));
        add_cursor = add_cursor.max(b_add_last.saturating_add(1));
    }

    // Emit any remaining unmatched Removed/Added lines after the final re-indented block
    // (for example, closing wrapper lines `+ }` or `- }`).
    emit_unmatched_range(
        hunk_idx,
        lines,
        region_start..region_end,
        DiffLineKind::Removed,
        owned_by_block,
        emitted_line,
        anchored_findings,
        hunk_comments,
        rows,
    );
    emit_unmatched_range(
        hunk_idx,
        lines,
        region_start..region_end,
        DiffLineKind::Added,
        owned_by_block,
        emitted_line,
        anchored_findings,
        hunk_comments,
        rows,
    );
}

fn reindented_block_index_bounds(
    block: &ReindentedBlock,
    fallback: usize,
) -> (usize, usize, usize, usize) {
    let rem_first = block
        .lines
        .iter()
        .filter_map(|p| p.removed_line_index)
        .min()
        .unwrap_or(fallback);
    let rem_last = block
        .lines
        .iter()
        .filter_map(|p| p.removed_line_index)
        .max()
        .unwrap_or(rem_first);
    let add_first = block
        .lines
        .iter()
        .map(|p| p.added_line_index)
        .min()
        .unwrap_or(fallback);
    let add_last = block
        .lines
        .iter()
        .map(|p| p.added_line_index)
        .max()
        .unwrap_or(add_first);
    (rem_first, rem_last, add_first, add_last)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Emits unowned diff lines of a single kind within an edit-region segment"
)]
fn emit_unmatched_range(
    hunk_idx: usize,
    lines: &[DiffLine],
    range: std::ops::Range<usize>,
    kind: DiffLineKind,
    owned_by_block: &[bool],
    emitted_line: &mut [bool],
    anchored_findings: &[Vec<usize>],
    hunk_comments: &HunkComments,
    rows: &mut Vec<DiffRow>,
) {
    for idx in range {
        if !emitted_line[idx] && !owned_by_block[idx] && lines[idx].kind == kind {
            emit_plain_diff_line(
                hunk_idx,
                idx,
                &lines[idx],
                anchored_findings,
                hunk_comments,
                rows,
            );
            emitted_line[idx] = true;
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Emits either a foldable summary row or dimmed expanded ReindentedLine rows with inline annotations"
)]
fn emit_reindented_block_rows(
    hunk_idx: usize,
    hunk_id: &HunkId,
    block_idx: usize,
    block: &ReindentedBlock,
    lines: &[DiffLine],
    expanded_reindented_blocks: &HashSet<(HunkId, usize)>,
    anchored_findings: &[Vec<usize>],
    hunk_comments: &HunkComments,
    rows: &mut Vec<DiffRow>,
) {
    let has_annotation = block.lines.iter().any(|p| {
        let add_has = anchored_findings
            .get(p.added_line_index)
            .is_some_and(|f| !f.is_empty())
            || hunk_comments
                .by_line
                .get(p.added_line_index)
                .is_some_and(|c| !c.is_empty());
        let rem_has = p.removed_line_index.is_some_and(|r| {
            anchored_findings.get(r).is_some_and(|f| !f.is_empty())
                || hunk_comments.by_line.get(r).is_some_and(|c| !c.is_empty())
        });
        add_has || rem_has
    });

    let expanded = block.lines.len() <= 1
        || has_annotation
        || expanded_reindented_blocks.contains(&(hunk_id.clone(), block_idx));

    if !expanded {
        rows.push(DiffRow::CollapsedReindented {
            hunk_index: hunk_idx,
            block_index: block_idx,
            line_count: block.lines.len(),
            old_line_span: block.old_line_span,
            new_line_span: block.new_line_span,
        });
        return;
    }

    for pair in &block.lines {
        let Some(added_line) = lines.get(pair.added_line_index) else {
            continue;
        };
        rows.push(DiffRow::ReindentedLine {
            hunk_index: hunk_idx,
            block_index: block_idx,
            line_index: pair.added_line_index,
            old_line_no: pair.old_line_no,
            new_line_no: pair.new_line_no,
            content: added_line.content.clone(),
        });

        let mut emitted_findings = Vec::new();
        for line_idx in pair
            .removed_line_index
            .into_iter()
            .chain(std::iter::once(pair.added_line_index))
        {
            if let Some(f_indices) = anchored_findings.get(line_idx) {
                for &finding_index in f_indices {
                    if !emitted_findings.contains(&finding_index) {
                        emitted_findings.push(finding_index);
                        rows.push(DiffRow::InlineFinding {
                            hunk_index: Some(hunk_idx),
                            finding_index,
                        });
                    }
                }
            }
        }

        let mut emitted_comments = Vec::new();
        for line_idx in pair
            .removed_line_index
            .into_iter()
            .chain(std::iter::once(pair.added_line_index))
        {
            if let Some(c_indices) = hunk_comments.by_line.get(line_idx) {
                for &comment_id in c_indices {
                    if !emitted_comments.contains(&comment_id) {
                        emitted_comments.push(comment_id);
                        rows.push(DiffRow::InlineComment {
                            hunk_index: Some(hunk_idx),
                            comment_id,
                        });
                    }
                }
            }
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

fn partition_file_comments_by_hunk_lines(
    file_path: &Path,
    hunks: &[Hunk],
    effective_lines: &[Cow<'_, [DiffLine]>],
    comments: &[CommentEntry],
) -> Vec<HunkComments> {
    let mut out: Vec<HunkComments> = effective_lines
        .iter()
        .map(|lines| HunkComments::for_hunk(lines.len()))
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
                if let Some((h_idx, maybe_line_idx)) =
                    find_line_anchor_in_hunk_lines(hunks, effective_lines, *line_start)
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
            | CommentAnchor::LineRange { .. }
            | _ => {}
        }
    }

    out
}

fn find_line_anchor_in_hunk_lines(
    hunks: &[Hunk],
    effective_lines: &[Cow<'_, [DiffLine]>],
    line_no: u32,
) -> Option<(usize, Option<usize>)> {
    for (h_idx, (hunk, lines)) in hunks.iter().zip(effective_lines.iter()).enumerate() {
        let exact = lines
            .iter()
            .position(|l| l.kind == DiffLineKind::Added && l.new_line_no == Some(line_no))
            .or_else(|| {
                lines
                    .iter()
                    .position(|l| l.kind == DiffLineKind::Context && l.new_line_no == Some(line_no))
            })
            .or_else(|| {
                lines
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

fn append_file_level_rows(
    file_analysis: &FileAnalysis,
    findings: &[Finding],
    comments: &[CommentEntry],
    rows: &mut Vec<DiffRow>,
) {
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
}

const fn empty_file_notice(status: FileStatus) -> &'static str {
    match status {
        FileStatus::Binary => "Binary file changed — text diff preview unavailable.",
        FileStatus::Renamed => "File renamed without content changes.",
        FileStatus::Added => "New empty file added (0 changed lines).",
        FileStatus::Deleted => "Empty file deleted (0 changed lines).",
        FileStatus::Modified | _ => "Metadata or mode-only change (0 text hunks).",
    }
}

fn build_effective_hunk_lines<'a>(
    file_analysis: &FileAnalysis,
    file_diff: &'a FileDiff,
    raw_diff_mode: bool,
) -> Vec<Cow<'a, [DiffLine]>> {
    file_diff
        .hunks
        .iter()
        .enumerate()
        .map(|(idx, hunk)| {
            if !raw_diff_mode {
                if let Some(ha) = file_analysis.hunks.get(idx) {
                    if !ha.slider_shifts.is_empty() {
                        return Cow::Owned(apply_slider_shifts(hunk, &ha.slider_shifts));
                    }
                }
            }
            Cow::Borrowed(hunk.lines.as_slice())
        })
        .collect()
}

#[expect(
    clippy::too_many_arguments,
    reason = "Pure hunk-list builder coordinates slider refinement, orphan-delimiter grouping, re-indentation collapsing, and split layout"
)]
fn append_file_hunk_rows(
    file_analysis: &FileAnalysis,
    file_diff: &FileDiff,
    findings: &[Finding],
    collapsed_hunks: &HashSet<HunkId>,
    expanded_contexts: &HashMap<HunkId, HunkContextExpansion>,
    comments: &[CommentEntry],
    raw_diff_mode: bool,
    expanded_reindented_blocks: &HashSet<(HunkId, usize)>,
    side_by_side: bool,
    structural_view: Option<&StructuralFileView>,
    rows: &mut Vec<DiffRow>,
    hunk_header_rows: &mut Vec<usize>,
    hunk_to_header_row: &mut HashMap<usize, usize>,
    split_hunks: &mut HashSet<usize>,
    max_old_line_no: &mut u32,
    max_new_line_no: &mut u32,
) {
    let effective_lines = build_effective_hunk_lines(file_analysis, file_diff, raw_diff_mode);

    let file_hunk_comments = partition_file_comments_by_hunk_lines(
        &file_analysis.path,
        &file_diff.hunks,
        &effective_lines,
        comments,
    );

    for lines in &effective_lines {
        for line in lines.iter() {
            if let Some(old_no) = line.old_line_no {
                *max_old_line_no = (*max_old_line_no).max(old_no);
            }
            if let Some(new_no) = line.new_line_no {
                *max_new_line_no = (*max_new_line_no).max(new_no);
            }
        }
    }

    for (hunk_idx, hunk) in file_diff.hunks.iter().enumerate() {
        let hunk_analysis = file_analysis.hunks.get(hunk_idx);

        if !raw_diff_mode
            && hunk_analysis
                .and_then(|h| h.grouped_with_hunk_index)
                .is_some_and(|primary| primary < file_diff.hunks.len())
        {
            continue;
        }

        let member_indices: &[usize] = if raw_diff_mode {
            &[]
        } else {
            hunk_analysis.map_or(&[], |h| h.grouped_member_hunk_indices.as_slice())
        };

        let header_row = rows.len();
        hunk_header_rows.push(header_row);
        hunk_to_header_row.insert(hunk_idx, header_row);
        for &member_idx in member_indices {
            hunk_to_header_row.insert(member_idx, header_row);
        }

        let collapsed = collapsed_hunks.contains(&hunk.id);
        let expansion = expanded_contexts.get(&hunk.id);
        rows.push(build_hunk_header_row(
            hunk_idx,
            hunk,
            file_analysis,
            file_diff,
            &effective_lines,
            &file_hunk_comments,
            member_indices,
            collapsed,
            expansion,
        ));

        if !collapsed {
            let reindented_blocks: &[ReindentedBlock] =
                if raw_diff_mode || structural_view.is_some() {
                    &[]
                } else {
                    hunk_analysis.map_or(&[], |h| h.reindented_blocks.as_slice())
                };
            let hunk_finding_indices: &[usize] =
                hunk_analysis.map_or(&[], |h| h.finding_indices.as_slice());
            append_expanded_hunk_body(
                hunk_idx,
                hunk,
                &effective_lines[hunk_idx],
                reindented_blocks,
                expanded_reindented_blocks,
                hunk_finding_indices,
                findings,
                &file_hunk_comments[hunk_idx],
                expansion,
                side_by_side,
                structural_view,
                rows,
                split_hunks,
                max_old_line_no,
                max_new_line_no,
            );

            append_grouped_member_bodies(
                hunk_idx,
                member_indices,
                file_analysis,
                file_diff,
                &effective_lines,
                &file_hunk_comments,
                expanded_contexts,
                expanded_reindented_blocks,
                findings,
                side_by_side,
                structural_view,
                rows,
                split_hunks,
                max_old_line_no,
                max_new_line_no,
            );
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Builds a single DiffRow::HunkHeader aggregating grouped member counts"
)]
fn build_hunk_header_row(
    hunk_idx: usize,
    hunk: &Hunk,
    file_analysis: &FileAnalysis,
    file_diff: &FileDiff,
    effective_lines: &[Cow<'_, [DiffLine]>],
    file_hunk_comments: &[HunkComments],
    member_indices: &[usize],
    collapsed: bool,
    expansion: Option<&HunkContextExpansion>,
) -> DiffRow {
    let hunk_analysis = file_analysis.hunks.get(hunk_idx);
    let lane = hunk_analysis.map_or(file_analysis.lane, |h| h.lane);
    let mut additions = hunk_analysis.map_or_else(|| hunk.additions(), |h| h.additions);
    let mut deletions = hunk_analysis.map_or_else(|| hunk.deletions(), |h| h.deletions);
    let mechanical_reason = hunk_analysis.and_then(|h| h.mechanical_reason);
    let mut total_findings = hunk_analysis.map_or(0, |h| h.finding_indices.len());
    let mut total_comments = file_hunk_comments[hunk_idx].total_count();
    let mut total_hidden_lines = effective_lines[hunk_idx].len();

    for &member_idx in member_indices {
        if let Some(member_hunk) = file_diff.hunks.get(member_idx) {
            let member_analysis = file_analysis.hunks.get(member_idx);
            additions += member_analysis.map_or_else(|| member_hunk.additions(), |h| h.additions);
            deletions += member_analysis.map_or_else(|| member_hunk.deletions(), |h| h.deletions);
            total_findings += member_analysis.map_or(0, |h| h.finding_indices.len());
            total_comments += file_hunk_comments
                .get(member_idx)
                .map_or(0, HunkComments::total_count);
            total_hidden_lines += effective_lines
                .get(member_idx)
                .map_or(member_hunk.lines.len(), |l| l.len());
        }
    }

    DiffRow::HunkHeader {
        hunk_index: hunk_idx,
        hunk_id: hunk.id.clone(),
        lane,
        header: hunk.header.clone(),
        additions,
        deletions,
        mechanical_reason,
        finding_count: total_findings,
        comment_count: total_comments,
        collapsed,
        hidden_line_count: total_hidden_lines,
        expanded_label: expansion.map(|e| e.label.clone()),
        grouped_member_count: member_indices.len(),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Appends inline separators and hunk bodies for grouped orphan-delimiter member hunks"
)]
fn append_grouped_member_bodies(
    primary_hunk_idx: usize,
    member_indices: &[usize],
    file_analysis: &FileAnalysis,
    file_diff: &FileDiff,
    effective_lines: &[Cow<'_, [DiffLine]>],
    file_hunk_comments: &[HunkComments],
    expanded_contexts: &HashMap<HunkId, HunkContextExpansion>,
    expanded_reindented_blocks: &HashSet<(HunkId, usize)>,
    findings: &[Finding],
    side_by_side: bool,
    structural_view: Option<&StructuralFileView>,
    rows: &mut Vec<DiffRow>,
    split_hunks: &mut HashSet<usize>,
    max_old_line_no: &mut u32,
    max_new_line_no: &mut u32,
) {
    let primary_analysis = file_analysis.hunks.get(primary_hunk_idx);
    for &member_idx in member_indices {
        let Some(member_hunk) = file_diff.hunks.get(member_idx) else {
            continue;
        };
        let member_analysis = file_analysis.hunks.get(member_idx);
        rows.push(DiffRow::GroupedHunkSeparator {
            primary_hunk_index: primary_hunk_idx,
            member_hunk_index: member_idx,
            header: member_hunk.header.clone(),
            enclosing_kind: member_analysis
                .and_then(|h| h.group_enclosing_kind.clone())
                .or_else(|| primary_analysis.and_then(|h| h.group_enclosing_kind.clone())),
        });
        let member_reindented: &[ReindentedBlock] = if structural_view.is_some() {
            &[]
        } else {
            member_analysis.map_or(&[], |h| h.reindented_blocks.as_slice())
        };
        let member_findings: &[usize] =
            member_analysis.map_or(&[], |h| h.finding_indices.as_slice());
        let member_expansion = expanded_contexts.get(&member_hunk.id);
        append_expanded_hunk_body(
            member_idx,
            member_hunk,
            &effective_lines[member_idx],
            member_reindented,
            expanded_reindented_blocks,
            member_findings,
            findings,
            &file_hunk_comments[member_idx],
            member_expansion,
            side_by_side,
            structural_view,
            rows,
            split_hunks,
            max_old_line_no,
            max_new_line_no,
        );
    }
}

fn anchor_line_for_context_expansion(
    row: Option<&DiffRow>,
    file_status: FileStatus,
) -> Option<u32> {
    match row? {
        DiffRow::DiffLine {
            old_line_no,
            new_line_no,
            ..
        }
        | DiffRow::ExpandedContext {
            old_line_no,
            new_line_no,
            ..
        } => {
            if file_status == FileStatus::Deleted {
                *old_line_no
            } else {
                new_line_no.or(*old_line_no)
            }
        }
        DiffRow::SplitLine { left, right, .. } => {
            let old_no = left.as_ref().and_then(|c| c.line_no);
            let new_no = right.as_ref().and_then(|c| c.line_no);
            if file_status == FileStatus::Deleted {
                old_no
            } else {
                new_no.or(old_no)
            }
        }
        _ => None,
    }
}

fn push_line_span_and_hunk_anchors(
    line_span: Option<(u32, u32)>,
    hunk_index: usize,
    path: &Path,
    file_diff: Option<&FileDiff>,
    options: &mut Vec<CommentAnchor>,
) {
    if let Some((line_start, line_end)) = line_span {
        push_unique_anchor(
            options,
            CommentAnchor::LineRange {
                path: path.to_path_buf(),
                line_start,
                line_end,
            },
        );
    }
    if let Some(hunk_anchor) = file_diff.and_then(|fd| build_hunk_anchor(path, fd, hunk_index)) {
        push_unique_anchor(options, hunk_anchor);
    }
}

fn push_cursor_row_anchors(
    row: &DiffRow,
    path: &Path,
    file_diff: Option<&FileDiff>,
    findings: &[Finding],
    options: &mut Vec<CommentAnchor>,
) {
    match row {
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
        }
        | DiffRow::ReindentedLine {
            hunk_index,
            old_line_no,
            new_line_no,
            ..
        } => {
            let span = new_line_no.or(*old_line_no).map(|n| (n, n));
            push_line_span_and_hunk_anchors(span, *hunk_index, path, file_diff, options);
        }
        DiffRow::SplitLine {
            hunk_index,
            left,
            right,
        } => {
            let span = right
                .as_ref()
                .and_then(|c| c.line_no)
                .or_else(|| left.as_ref().and_then(|c| c.line_no))
                .map(|n| (n, n));
            push_line_span_and_hunk_anchors(span, *hunk_index, path, file_diff, options);
        }
        DiffRow::CollapsedReindented {
            hunk_index,
            old_line_span,
            new_line_span,
            ..
        } => {
            push_line_span_and_hunk_anchors(
                new_line_span.or(*old_line_span),
                *hunk_index,
                path,
                file_diff,
                options,
            );
        }
        DiffRow::GroupedHunkSeparator {
            member_hunk_index, ..
        } => {
            push_line_span_and_hunk_anchors(None, *member_hunk_index, path, file_diff, options);
        }
        DiffRow::InlineFinding {
            hunk_index,
            finding_index,
        } => {
            if let Some(finding) = findings.get(*finding_index) {
                push_unique_anchor(
                    options,
                    CommentAnchor::LineRange {
                        path: finding.path.clone(),
                        line_start: finding.line_start,
                        line_end: finding.line_end,
                    },
                );
            }
            if let Some(h_idx) = hunk_index {
                push_line_span_and_hunk_anchors(None, *h_idx, path, file_diff, options);
            }
        }
        DiffRow::HunkHeader { hunk_index, .. } => {
            push_line_span_and_hunk_anchors(None, *hunk_index, path, file_diff, options);
        }
        DiffRow::InlineComment { .. } | DiffRow::Notice(_) => {}
    }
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
        | DiffRow::SplitLine { hunk_index, .. }
        | DiffRow::ExpandedContext { hunk_index, .. }
        | DiffRow::CollapsedReindented { hunk_index, .. }
        | DiffRow::ReindentedLine { hunk_index, .. } => *hunk_index == target_hunk,
        DiffRow::GroupedHunkSeparator {
            primary_hunk_index,
            member_hunk_index,
            ..
        } => *primary_hunk_index == target_hunk || *member_hunk_index == target_hunk,
        DiffRow::InlineFinding { hunk_index, .. } | DiffRow::InlineComment { hunk_index, .. } => {
            *hunk_index == Some(target_hunk)
        }
        DiffRow::Notice(_) => false,
    }
}

fn extend_max_line_nos(
    max_old: &mut u32,
    max_new: &mut u32,
    old_line_no: Option<u32>,
    new_line_no: Option<u32>,
) {
    if let Some(n) = old_line_no {
        *max_old = (*max_old).max(n);
    }
    if let Some(n) = new_line_no {
        *max_new = (*max_new).max(n);
    }
}

fn push_formatted_editor_line(
    out: &mut Vec<String>,
    line_no: Option<u32>,
    sign: char,
    content: &str,
) {
    let num = line_no.map_or_else(|| "    ".to_owned(), |n| format!("{n:>4}"));
    out.push(format!("{num} | {sign}{content}"));
}

fn push_diff_row_for_editor(row: &DiffRow, out: &mut Vec<String>) {
    match row {
        DiffRow::HunkHeader { header, .. } | DiffRow::GroupedHunkSeparator { header, .. } => {
            out.push(header.clone());
        }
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
            push_formatted_editor_line(out, new_line_no.or(*old_line_no), sign, content);
        }
        DiffRow::SplitLine { left, right, .. } => {
            if matches!(
                (left, right),
                (Some(l), Some(r))
                    if l.kind == DiffLineKind::Context
                        && r.kind == DiffLineKind::Context
                        && l.content == r.content
            ) {
                if let Some(r) = right {
                    let line_no = r.line_no.or_else(|| left.as_ref().and_then(|l| l.line_no));
                    push_formatted_editor_line(out, line_no, ' ', &r.content);
                }
            } else {
                if let Some(l) = left {
                    push_formatted_editor_line(out, l.line_no, '-', &l.content);
                }
                if let Some(r) = right {
                    push_formatted_editor_line(out, r.line_no, '+', &r.content);
                }
            }
        }
        DiffRow::ExpandedContext {
            old_line_no,
            new_line_no,
            content,
            ..
        }
        | DiffRow::ReindentedLine {
            old_line_no,
            new_line_no,
            content,
            ..
        } => {
            push_formatted_editor_line(out, new_line_no.or(*old_line_no), ' ', content);
        }
        DiffRow::CollapsedReindented { line_count, .. } => {
            let noun = if *line_count == 1 { "line" } else { "lines" };
            out.push(format!(
                "     | ⋯ {line_count} unchanged re-indented {noun}"
            ));
        }
        DiffRow::InlineFinding { .. } | DiffRow::InlineComment { .. } | DiffRow::Notice(_) => {}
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

fn row_code_content_for_side(row: &DiffRow, side: SearchMatchSide) -> Option<&str> {
    match row {
        DiffRow::DiffLine { content, .. }
        | DiffRow::ExpandedContext { content, .. }
        | DiffRow::ReindentedLine { content, .. } => Some(content.as_str()),
        DiffRow::SplitLine { left, right, .. } => match side {
            SearchMatchSide::Left => left
                .as_ref()
                .map(|c| c.content.as_str())
                .or_else(|| right.as_ref().map(|c| c.content.as_str())),
            SearchMatchSide::Right | SearchMatchSide::Both => right
                .as_ref()
                .map(|c| c.content.as_str())
                .or_else(|| left.as_ref().map(|c| c.content.as_str())),
        },
        DiffRow::HunkHeader { .. }
        | DiffRow::GroupedHunkSeparator { .. }
        | DiffRow::CollapsedReindented { .. }
        | DiffRow::InlineFinding { .. }
        | DiffRow::InlineComment { .. }
        | DiffRow::Notice(_) => None,
    }
}

fn row_max_display_width(row: &DiffRow) -> usize {
    match row {
        DiffRow::DiffLine { content, .. }
        | DiffRow::ExpandedContext { content, .. }
        | DiffRow::ReindentedLine { content, .. } => sanitized_display_width(content),
        DiffRow::SplitLine { left, right, .. } => {
            let lw = left
                .as_ref()
                .map_or(0, |c| sanitized_display_width(&c.content));
            let rw = right
                .as_ref()
                .map_or(0, |c| sanitized_display_width(&c.content));
            lw.max(rw)
        }
        DiffRow::HunkHeader { .. }
        | DiffRow::GroupedHunkSeparator { .. }
        | DiffRow::CollapsedReindented { .. }
        | DiffRow::InlineFinding { .. }
        | DiffRow::InlineComment { .. }
        | DiffRow::Notice(_) => 0,
    }
}

fn compute_max_content_width(rows: &[DiffRow]) -> usize {
    rows.iter().map(row_max_display_width).max().unwrap_or(0)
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
