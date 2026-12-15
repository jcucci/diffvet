//! Keystroke-typing helper shared by `diffvet-tui` integration tests.

use diffvet_core::{KeyCode, KeyModifiers, KeyStroke};
use diffvet_tui::AppState;

/// Feeds every character in `text` into `state` (mapping `' '` to [`KeyCode::Space`]).
pub fn type_text(state: &mut AppState, text: &str) {
    for ch in text.chars() {
        let stroke = if ch == ' ' {
            KeyStroke {
                modifiers: KeyModifiers::NONE,
                code: KeyCode::Space,
            }
        } else {
            KeyStroke::char(ch)
        };
        state.handle_key_stroke(stroke);
    }
}
