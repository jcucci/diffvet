//! Interactive Ratatui review interface for `diffvet`.
//!
//! Implements the flow-first TUI shell, risk-grouped file sidebar, Inbox-Zero hunk clearing,
//! inline smell triage, fast multi-scope comment composer, on-demand Tree-sitter context
//! expansion, round-2 `--since-last` checklist overlay, Gate Verdict screen & prompt dispatch,
//! terminal-native & preset theming engine, customizable action-based keybinding dispatcher,
//! dynamic `?` help overlay, and panic-safe terminal lifecycle on top of [`diffvet_core`].

pub mod composer;
pub mod context;
pub mod highlight;
pub mod keymap;
pub mod search;
pub mod state;
pub mod terminal;
pub mod theme;
pub mod ui;
pub mod verdict;

pub use composer::{
    CommentComposer, CommentEntry, ComposerEvent, ComposerMode, anchor_kind_label,
    format_anchor_badge,
};
pub use context::{
    ContextExpansionOutcome, ExpandedContextLine, HunkContextExpansion, SURROUNDING_CONTEXT_STEP,
    next_hunk_context_expansion,
};
pub use highlight::{
    FileHighlights, SearchHighlightOverlay, build_file_highlights, render_diff_code_spans,
    render_highlighted_spans,
};
pub use keymap::{
    DEFAULT_CHORD_TIMEOUT, DispatchOutcome, FooterHint, HelpEntry, HelpGroup, KeyDispatcher,
    Keymap, KeymapConflictError, MAX_MOTION_COUNT, key_event_to_stroke,
};
pub use search::{
    SearchDirection, SearchInputEvent, SearchMatch, SearchState, find_matches_in_rows,
};
pub use state::{
    ActiveOverlay, AppState, DiffRow, DiffViewState, FocusPane, HORIZONTAL_SCROLL_STEP,
    HunkReviewState, ReviewOutcome, ReviewSessionInput, SidebarRow, SmellTriageState,
};
pub use terminal::{TerminalGuard, run_review};
pub use theme::{ResolvedTheme, ansi_color_to_ratatui, color_spec_to_ratatui};
pub use verdict::{
    GateVerdictState, SessionSummary, VerdictDispatchResult, VerdictSubmission, finalize_verdict,
    finalize_verdict_with,
};
