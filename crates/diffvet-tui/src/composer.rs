//! Modular inline/modal comment composer state machine for `diffvet review`.
//!
//! Designed with explicit [`ComposerMode`] and [`EditorMode`] seams so #19 (Vim modal editing
//! motions and `$EDITOR` handoff) can extend editing behavior without changing `AppState`
//! or modal rendering boundaries.

use diffvet_core::{CommentAnchor, EditorMode, KeyCode, KeyStroke, ReviewComment};

/// Persisted human reviewer comment tracked inside an interactive review session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentEntry {
    /// Monotonic session-unique comment identifier for safe edit/delete lookup.
    pub id: usize,
    /// Anchored review comment compiled into `REQUEST_CHANGES` prompts and checkpoints.
    pub comment: ReviewComment,
}

/// Active input mode inside [`CommentComposer`].
///
/// Issue #19 extends this enum with Vim `Normal` and `Visual` modes when
/// `[ui].editor_mode = "vim"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ComposerMode {
    /// Direct text entry mode.
    #[default]
    Insert,
}

impl ComposerMode {
    /// Short uppercase status badge displayed inside the comment composer header.
    #[must_use]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Insert => "INSERT",
        }
    }
}

/// High-level action returned when feeding a [`KeyStroke`] into [`CommentComposer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposerEvent {
    /// Key was consumed internally by the buffer; keep the composer open.
    Continue,
    /// Reviewer aborted editing (`Esc`) without mutating saved comments.
    Cancel,
    /// Reviewer submitted a non-empty comment (`Enter` or `Ctrl+S`).
    Submit {
        /// Existing comment ID when editing, or `None` when creating a new comment.
        editing_id: Option<usize>,
        /// Selected target anchor (`LineRange`, `Hunk`, `File`, or `Overall`).
        anchor: CommentAnchor,
        /// Trimmed multi-line comment body.
        body: String,
    },
    /// Reviewer deleted an existing comment (via `Ctrl+D` or submitting an empty body).
    Delete {
        /// Identifier of the existing comment to remove.
        editing_id: usize,
    },
}

/// Stateful multi-line comment composer anchored to a line, hunk, file, or overall review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentComposer {
    editing_id: Option<usize>,
    anchor_options: Vec<CommentAnchor>,
    selected_anchor_idx: usize,
    editor_mode: EditorMode,
    mode: ComposerMode,
    lines: Vec<String>,
    cursor_row: usize,
    cursor_col: usize,
}

impl CommentComposer {
    /// Opens a new [`CommentComposer`] with the ordered `anchor_options` (first option selected).
    ///
    /// Falls back to `[CommentAnchor::Overall]` if `anchor_options` is empty.
    #[must_use]
    pub fn new(
        anchor_options: Vec<CommentAnchor>,
        editor_mode: EditorMode,
        editing: Option<(usize, &str)>,
    ) -> Self {
        let anchor_options = if anchor_options.is_empty() {
            vec![CommentAnchor::Overall]
        } else {
            anchor_options
        };

        let (editing_id, lines) = match editing {
            Some((id, initial_body)) => {
                let split: Vec<String> = if initial_body.is_empty() {
                    vec![String::new()]
                } else {
                    initial_body.lines().map(str::to_owned).collect()
                };
                (
                    Some(id),
                    if split.is_empty() {
                        vec![String::new()]
                    } else {
                        split
                    },
                )
            }
            None => (None, vec![String::new()]),
        };

        let cursor_row = lines.len().saturating_sub(1);
        let cursor_col = lines.get(cursor_row).map_or(0, |line| line.chars().count());

        Self {
            editing_id,
            anchor_options,
            selected_anchor_idx: 0,
            editor_mode,
            mode: ComposerMode::Insert,
            lines,
            cursor_row,
            cursor_col,
        }
    }

    /// Returns the existing comment ID if editing an existing comment.
    #[must_use]
    pub const fn editing_id(&self) -> Option<usize> {
        self.editing_id
    }

    /// Returns the currently selected [`CommentAnchor`].
    #[must_use]
    pub fn anchor(&self) -> &CommentAnchor {
        self.anchor_options
            .get(self.selected_anchor_idx)
            .unwrap_or(&CommentAnchor::Overall)
    }

    /// Returns all available anchor scopes for cycling via `Tab` / `BackTab`.
    #[must_use]
    pub fn anchor_options(&self) -> &[CommentAnchor] {
        &self.anchor_options
    }

    /// Returns the index of the currently selected anchor in [`Self::anchor_options`].
    #[must_use]
    pub const fn selected_anchor_index(&self) -> usize {
        self.selected_anchor_idx
    }

    /// Returns the configured [`EditorMode`] (`Vim` or `Standard`).
    #[must_use]
    pub const fn editor_mode(&self) -> EditorMode {
        self.editor_mode
    }

    /// Returns the active [`ComposerMode`].
    #[must_use]
    pub const fn mode(&self) -> ComposerMode {
        self.mode
    }

    /// Returns the text lines currently in the composer buffer.
    #[must_use]
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// Returns the 0-based `(row, char_col)` cursor coordinates inside [`Self::lines`].
    #[must_use]
    pub const fn cursor(&self) -> (usize, usize) {
        (self.cursor_row, self.cursor_col)
    }

    /// Returns the joined multi-line body text.
    #[must_use]
    pub fn body(&self) -> String {
        self.lines.join("\n")
    }

    /// Formats a human-readable label describing the active [`CommentAnchor`].
    #[must_use]
    pub fn anchor_label(&self) -> String {
        format_anchor_badge(self.anchor())
    }

    /// Advances the active anchor scope to the next available option (`Line -> Hunk -> File -> Overall`).
    pub fn cycle_anchor_next(&mut self) {
        if self.anchor_options.len() > 1 {
            self.selected_anchor_idx = (self.selected_anchor_idx + 1) % self.anchor_options.len();
        }
    }

    /// Moves the active anchor scope to the previous available option.
    pub fn cycle_anchor_prev(&mut self) {
        if self.anchor_options.len() > 1 {
            self.selected_anchor_idx = (self.selected_anchor_idx + self.anchor_options.len() - 1)
                % self.anchor_options.len();
        }
    }

    /// Processes a normalized [`KeyStroke`] and returns the resulting [`ComposerEvent`].
    pub fn handle_key_stroke(&mut self, stroke: KeyStroke) -> ComposerEvent {
        // `Esc` cancels editing immediately.
        if stroke.code == KeyCode::Esc && stroke.modifiers.is_empty() {
            return ComposerEvent::Cancel;
        }

        if let Some(event) = self.handle_modified_stroke(stroke) {
            return event;
        }

        if stroke.modifiers.ctrl || stroke.modifiers.alt {
            return ComposerEvent::Continue;
        }

        match stroke.code {
            KeyCode::Enter => self.build_submit_event(),
            KeyCode::Tab => {
                self.cycle_anchor_next();
                ComposerEvent::Continue
            }
            KeyCode::BackTab => {
                self.cycle_anchor_prev();
                ComposerEvent::Continue
            }
            KeyCode::Space => {
                self.insert_char(' ');
                ComposerEvent::Continue
            }
            KeyCode::Char(ch) => {
                self.insert_char(ch);
                ComposerEvent::Continue
            }
            KeyCode::Backspace => {
                self.backspace();
                ComposerEvent::Continue
            }
            KeyCode::Delete => {
                self.delete_forward();
                ComposerEvent::Continue
            }
            KeyCode::Left => {
                self.move_left();
                ComposerEvent::Continue
            }
            KeyCode::Right => {
                self.move_right();
                ComposerEvent::Continue
            }
            KeyCode::Up => {
                self.move_up();
                ComposerEvent::Continue
            }
            KeyCode::Down => {
                self.move_down();
                ComposerEvent::Continue
            }
            KeyCode::Home => {
                self.cursor_col = 0;
                ComposerEvent::Continue
            }
            KeyCode::End => {
                self.cursor_col = self.current_line_char_len();
                ComposerEvent::Continue
            }
            _ => ComposerEvent::Continue,
        }
    }

    fn handle_modified_stroke(&mut self, stroke: KeyStroke) -> Option<ComposerEvent> {
        // `Alt+Enter` or `Shift+Enter` inserts a newline.
        if stroke.code == KeyCode::Enter && (stroke.modifiers.alt || stroke.modifiers.shift) {
            self.insert_newline();
            return Some(ComposerEvent::Continue);
        }

        if !(stroke.modifiers.ctrl && !stroke.modifiers.alt && !stroke.modifiers.shift) {
            return None;
        }

        match stroke.code {
            KeyCode::Char('s') => Some(self.build_submit_event()),
            KeyCode::Char('d') => Some(
                self.editing_id
                    .map_or(ComposerEvent::Continue, |editing_id| {
                        ComposerEvent::Delete { editing_id }
                    }),
            ),
            KeyCode::Char('j') => {
                self.insert_newline();
                Some(ComposerEvent::Continue)
            }
            KeyCode::Char('u') => {
                if let Some(line) = self.lines.get_mut(self.cursor_row) {
                    line.clear();
                    self.cursor_col = 0;
                }
                Some(ComposerEvent::Continue)
            }
            KeyCode::Char('w') => {
                self.delete_word_backward();
                Some(ComposerEvent::Continue)
            }
            _ => None,
        }
    }

    fn build_submit_event(&self) -> ComposerEvent {
        let trimmed = self.body().trim().to_owned();
        if trimmed.is_empty() {
            return match self.editing_id {
                Some(editing_id) => ComposerEvent::Delete { editing_id },
                None => ComposerEvent::Cancel,
            };
        }
        ComposerEvent::Submit {
            editing_id: self.editing_id,
            anchor: self.anchor().clone(),
            body: trimmed,
        }
    }

    fn current_line_char_len(&self) -> usize {
        self.lines
            .get(self.cursor_row)
            .map_or(0, |line| line.chars().count())
    }

    fn insert_char(&mut self, ch: char) {
        if let Some(line) = self.lines.get_mut(self.cursor_row) {
            let byte_idx = char_to_byte_idx(line, self.cursor_col);
            line.insert(byte_idx, ch);
            self.cursor_col = self.cursor_col.saturating_add(1);
        }
    }

    fn insert_newline(&mut self) {
        if let Some(line) = self.lines.get_mut(self.cursor_row) {
            let byte_idx = char_to_byte_idx(line, self.cursor_col);
            let tail = line.split_off(byte_idx);
            self.cursor_row = self.cursor_row.saturating_add(1);
            self.cursor_col = 0;
            self.lines.insert(self.cursor_row, tail);
        }
    }

    fn backspace(&mut self) {
        if self.cursor_col > 0 {
            if let Some(line) = self.lines.get_mut(self.cursor_row) {
                let start = char_to_byte_idx(line, self.cursor_col - 1);
                let end = char_to_byte_idx(line, self.cursor_col);
                line.replace_range(start..end, "");
                self.cursor_col -= 1;
            }
        } else if self.cursor_row > 0 {
            let current = self.lines.remove(self.cursor_row);
            self.cursor_row -= 1;
            if let Some(prev) = self.lines.get_mut(self.cursor_row) {
                self.cursor_col = prev.chars().count();
                prev.push_str(&current);
            }
        }
    }

    fn delete_forward(&mut self) {
        let len = self.current_line_char_len();
        if self.cursor_col < len {
            if let Some(line) = self.lines.get_mut(self.cursor_row) {
                let start = char_to_byte_idx(line, self.cursor_col);
                let end = char_to_byte_idx(line, self.cursor_col + 1);
                line.replace_range(start..end, "");
            }
        } else if self.cursor_row + 1 < self.lines.len() {
            let next = self.lines.remove(self.cursor_row + 1);
            if let Some(line) = self.lines.get_mut(self.cursor_row) {
                line.push_str(&next);
            }
        }
    }

    fn delete_word_backward(&mut self) {
        if self.cursor_col == 0 {
            return;
        }
        let Some(line) = self.lines.get_mut(self.cursor_row) else {
            return;
        };
        let chars: Vec<char> = line.chars().collect();
        let mut idx = self.cursor_col.min(chars.len());
        while idx > 0 && chars[idx - 1].is_whitespace() {
            idx -= 1;
        }
        while idx > 0 && !chars[idx - 1].is_whitespace() {
            idx -= 1;
        }
        let start = char_to_byte_idx(line, idx);
        let end = char_to_byte_idx(line, self.cursor_col);
        line.replace_range(start..end, "");
        self.cursor_col = idx;
    }

    fn move_left(&mut self) {
        if self.cursor_col > 0 {
            self.cursor_col -= 1;
        } else if self.cursor_row > 0 {
            self.cursor_row -= 1;
            self.cursor_col = self.current_line_char_len();
        }
    }

    fn move_right(&mut self) {
        let len = self.current_line_char_len();
        if self.cursor_col < len {
            self.cursor_col += 1;
        } else if self.cursor_row + 1 < self.lines.len() {
            self.cursor_row += 1;
            self.cursor_col = 0;
        }
    }

    fn move_up(&mut self) {
        if self.cursor_row > 0 {
            self.cursor_row -= 1;
            self.cursor_col = self.cursor_col.min(self.current_line_char_len());
        }
    }

    fn move_down(&mut self) {
        if self.cursor_row + 1 < self.lines.len() {
            self.cursor_row += 1;
            self.cursor_col = self.cursor_col.min(self.current_line_char_len());
        }
    }
}

/// Formats a compact, human-readable anchor badge for a [`CommentAnchor`].
#[must_use]
pub fn format_anchor_badge(anchor: &CommentAnchor) -> String {
    match anchor {
        CommentAnchor::Overall => "Overall review note".to_owned(),
        CommentAnchor::File { .. } => {
            let loc = anchor.format_location().unwrap_or_default();
            format!("{loc} (file)")
        }
        CommentAnchor::Hunk { .. } => {
            let loc = anchor.format_location().unwrap_or_default();
            format!("{loc} (hunk)")
        }
        CommentAnchor::LineRange { .. } => anchor.format_location().unwrap_or_default(),
    }
}

/// Short scope tag for anchor selector pills inside the composer modal.
#[must_use]
pub const fn anchor_kind_label(anchor: &CommentAnchor) -> &'static str {
    match anchor {
        CommentAnchor::LineRange { .. } => "Line",
        CommentAnchor::Hunk { .. } => "Hunk",
        CommentAnchor::File { .. } => "File",
        CommentAnchor::Overall => "Overall",
    }
}

fn char_to_byte_idx(text: &str, char_idx: usize) -> usize {
    text.char_indices()
        .nth(char_idx)
        .map_or(text.len(), |(byte_idx, _)| byte_idx)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use diffvet_core::{CommentAnchor, EditorMode, KeyCode, KeyModifiers, KeyStroke};

    use super::{CommentComposer, ComposerEvent};

    fn key(code: KeyCode) -> KeyStroke {
        KeyStroke {
            modifiers: KeyModifiers::NONE,
            code,
        }
    }

    fn ctrl(ch: char) -> KeyStroke {
        KeyStroke {
            modifiers: KeyModifiers {
                ctrl: true,
                alt: false,
                shift: false,
            },
            code: KeyCode::Char(ch),
        }
    }

    #[test]
    fn cycles_anchor_scopes_edits_multiline_utf8_and_submits() {
        let options = vec![
            CommentAnchor::LineRange {
                path: PathBuf::from("src/auth.rs"),
                line_start: 12,
                line_end: 12,
            },
            CommentAnchor::Hunk {
                path: PathBuf::from("src/auth.rs"),
                line_start: 10,
                line_end: 15,
                hunk_id: None,
            },
            CommentAnchor::File {
                path: PathBuf::from("src/auth.rs"),
            },
            CommentAnchor::Overall,
        ];

        let mut composer = CommentComposer::new(options, EditorMode::Vim, None);
        assert_eq!(composer.anchor_label(), "src/auth.rs:L12-L12");

        // `Tab` cycles to Hunk, `BackTab` returns to Line.
        assert_eq!(
            composer.handle_key_stroke(key(KeyCode::Tab)),
            ComposerEvent::Continue
        );
        assert_eq!(composer.anchor_label(), "src/auth.rs:L10-L15 (hunk)");
        assert_eq!(
            composer.handle_key_stroke(key(KeyCode::BackTab)),
            ComposerEvent::Continue
        );
        assert_eq!(composer.anchor_label(), "src/auth.rs:L12-L12");

        // Type UTF-8 text, newline with Ctrl+J, and submit with Ctrl+S.
        for ch in "Check café".chars() {
            composer.handle_key_stroke(if ch == ' ' {
                key(KeyCode::Space)
            } else {
                KeyStroke::char(ch)
            });
        }
        composer.handle_key_stroke(ctrl('j'));
        for ch in "and add test".chars() {
            composer.handle_key_stroke(if ch == ' ' {
                key(KeyCode::Space)
            } else {
                KeyStroke::char(ch)
            });
        }

        let event = composer.handle_key_stroke(ctrl('s'));
        assert_eq!(
            event,
            ComposerEvent::Submit {
                editing_id: None,
                anchor: CommentAnchor::LineRange {
                    path: PathBuf::from("src/auth.rs"),
                    line_start: 12,
                    line_end: 12,
                },
                body: "Check café\nand add test".to_owned(),
            }
        );
    }

    #[test]
    fn editing_existing_comment_supports_delete_and_cancel() {
        let mut composer = CommentComposer::new(
            vec![CommentAnchor::Overall],
            EditorMode::Standard,
            Some((7, "Old note")),
        );
        assert_eq!(composer.editing_id(), Some(7));
        assert_eq!(composer.body(), "Old note");

        // `Ctrl+D` deletes the existing comment.
        assert_eq!(
            composer.handle_key_stroke(ctrl('d')),
            ComposerEvent::Delete { editing_id: 7 }
        );

        // Clearing line and pressing Enter also emits Delete.
        composer.handle_key_stroke(ctrl('u'));
        assert_eq!(
            composer.handle_key_stroke(key(KeyCode::Enter)),
            ComposerEvent::Delete { editing_id: 7 }
        );

        // `Esc` cancels cleanly.
        assert_eq!(
            composer.handle_key_stroke(key(KeyCode::Esc)),
            ComposerEvent::Cancel
        );
    }
}
