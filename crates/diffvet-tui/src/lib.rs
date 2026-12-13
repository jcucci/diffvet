//! Interactive Ratatui review interface for `diffvet`.
//!
//! Implements the flow-first TUI, risk-ordered navigation lanes, Vim-style
//! keybindings, theming, and modal comment composer on top of [`diffvet_core`].

/// Placeholder entry point for launching the interactive review TUI.
///
/// # Errors
///
/// Returns [`diffvet_core::Error::NotImplemented`] until the Ratatui review UI
/// is implemented.
pub fn run_review_placeholder() -> diffvet_core::Result<()> {
    Err(diffvet_core::Error::NotImplemented(
        "interactive review TUI",
    ))
}

#[cfg(test)]
mod tests {
    use super::run_review_placeholder;

    #[test]
    fn placeholder_returns_not_implemented() {
        let err = run_review_placeholder().unwrap_err();
        assert!(matches!(
            err,
            diffvet_core::Error::NotImplemented("interactive review TUI")
        ));
    }
}
