//! Interactive Ratatui review interface for `diffvet`.
//!
//! Implements the flow-first TUI shell, risk-grouped file sidebar, line-numbered diff pane,
//! terminal-native & preset theming engine, customizable action-based keybinding dispatcher,
//! dynamic `?` help overlay, and panic-safe terminal lifecycle on top of [`diffvet_core`].

pub mod keymap;
pub mod state;
pub mod terminal;
pub mod theme;
pub mod ui;

pub use keymap::{
    DispatchOutcome, FooterHint, HelpEntry, HelpGroup, KeyDispatcher, Keymap, KeymapConflictError,
    key_event_to_stroke,
};
pub use state::{
    ActiveOverlay, AppState, DiffRow, DiffViewState, FocusPane, HunkReviewState, ReviewOutcome,
    ReviewSessionInput, SidebarRow,
};
pub use terminal::{TerminalGuard, run_review};
pub use theme::{ResolvedTheme, ansi_color_to_ratatui, color_spec_to_ratatui};
