//! Interactive Ratatui review interface for `diffvet`.
//!
//! Implements the flow-first TUI shell, risk-grouped file sidebar, Inbox-Zero hunk clearing,
//! inline smell triage, fast multi-scope comment composer, on-demand Tree-sitter context
//! expansion, round-2 `--since-last` checklist overlay, Gate Verdict screen & prompt dispatch,
//! terminal-native & preset theming engine, customizable action-based keybinding dispatcher,
//! dynamic `?` help overlay, and panic-safe terminal lifecycle on top of [`diffvet_core`].

pub mod composer;
pub mod context;
pub mod editor_handoff;
pub mod highlight;
pub mod intraline;
pub mod keymap;
pub mod search;
pub mod state;
pub mod structural;
pub mod symbols;
pub mod terminal;
pub mod theme;
pub mod ui;
pub mod verdict;

pub use composer::{
    CommentComposer, CommentEntry, ComposerEvent, ComposerMode, VisualRange, anchor_kind_label,
    format_anchor_badge,
};
pub use context::{
    ContextExpansionOutcome, ExpandedContextLine, HunkContextExpansion, SURROUNDING_CONTEXT_STEP,
    next_hunk_context_expansion, next_hunk_context_expansion_with_compiled_overrides,
    next_hunk_context_expansion_with_languages,
};
pub use editor_handoff::{
    EDITOR_SCISSORS_LINE, EditorCommand, EditorHandoffError, EditorHandoffOutcome,
    EditorHandoffRequest, format_editor_buffer, parse_editor_command, resolve_editor_command,
    resolve_editor_command_from, run_editor_handoff, run_editor_handoff_with_command,
    strip_editor_comments,
};
pub use highlight::{
    FileHighlights, IntralineHighlightOverlay, SearchHighlightOverlay, build_file_highlights,
    build_file_highlights_with_compiled_overrides, build_file_highlights_with_languages,
    render_diff_code_spans, render_diff_code_spans_with_intraline, render_highlighted_spans,
};
pub use intraline::{
    FileIntralineDiff, IntralineSpan, IntralineSpanKind, build_file_intraline_diff, diff_line_pair,
};
pub use keymap::{
    DEFAULT_CHORD_TIMEOUT, DispatchOutcome, FooterHint, HelpEntry, HelpGroup, KeyDispatcher,
    Keymap, KeymapConflictError, MAX_MOTION_COUNT, key_event_to_stroke,
};
pub use search::{
    SearchDirection, SearchInputEvent, SearchMatch, SearchMatchSide, SearchState,
    find_matches_in_rows,
};
pub use state::{
    ActiveOverlay, AppState, DiffRow, DiffViewState, FocusPane, HORIZONTAL_SCROLL_STEP,
    HunkReviewState, ReviewOutcome, ReviewSessionInput, SIDEBAR_MIN_DIFF_WIDTH,
    SIDEBAR_MIN_SPLIT_WIDTH, SIDEBAR_MIN_WIDTH, SIDEBAR_RESIZE_STEP, SidebarRow, SmellTriageState,
    SplitCell, compute_sidebar_width, default_sidebar_width, sidebar_pane_gap,
    sidebar_width_bounds,
};
pub use structural::{
    FileStructuralDiff, StructuralFileView, build_file_structural_diff, format_fallback_notice,
};
pub use symbols::{
    BREADCRUMB_SEPARATOR, BreadcrumbPart, BreadcrumbPartRole, FileSymbols,
    MIN_BREADCRUMB_PANE_HEIGHT, MIN_BREADCRUMB_PANE_WIDTH, ModifiedSymbolTarget,
    ResolvedSymbolChain, SymbolSegment, SymbolSide, build_file_symbols,
    build_file_symbols_with_compiled_overrides, build_file_symbols_with_languages,
    collect_modified_symbol_targets, find_cursor_symbol_target_index, format_breadcrumb_segments,
    resolve_row_symbol_chain, should_show_sticky_breadcrumb,
};
pub use terminal::{TerminalGuard, run_review};
pub use theme::{ResolvedTheme, ansi_color_to_ratatui, color_spec_to_ratatui};
pub use ui::side_by_side::{
    MIN_SPLIT_COLUMN_CONTENT_WIDTH, MIN_SPLIT_PANE_WIDTH, SplitLayoutMetrics,
};
pub use verdict::{
    GateVerdictState, SessionSummary, VerdictDispatchResult, VerdictSubmission, finalize_verdict,
    finalize_verdict_with,
};
