//! Modular inline/modal comment composer state machine for `diffvet review`.
//!
//! Supports both configurable [`EditorMode::Vim`] modal editing (`Normal` / `Insert` / `Visual`,
//! core motions, editing operators, text objects, yank/paste, undo/redo, and `:w`/`:wq`/`:q` Ex
//! commands) and [`EditorMode::Standard`] modeless editing, plus `$EDITOR` handoff (`Ctrl+E`).

use std::fmt::Write as _;

use diffvet_core::{CommentAnchor, EditorMode, KeyCode, KeyStroke, ReviewComment};

/// Maximum number of undo/redo snapshots retained per comment editing session.
const MAX_UNDO_HISTORY: usize = 200;

/// Upper bound on numeric Vim count prefixes inside the comment composer (`e.g. 5j`, `3dd`).
const MAX_VIM_COUNT: usize = 1000;

/// Persisted human reviewer comment tracked inside an interactive review session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentEntry {
    /// Monotonic session-unique comment identifier for safe edit/delete lookup.
    pub id: usize,
    /// Anchored review comment compiled into `REQUEST_CHANGES` prompts and checkpoints.
    pub comment: ReviewComment,
}

/// Active input mode inside [`CommentComposer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ComposerMode {
    /// Vim Normal mode (motions, operators, undo/redo, and `:w`/`:wq`/`:q` Ex commands).
    Normal,
    /// Direct text entry mode (always active in [`EditorMode::Standard`]).
    #[default]
    Insert,
    /// Vim Visual selection mode (`v` charwise or `V` linewise).
    Visual,
}

impl ComposerMode {
    /// Short uppercase status badge displayed inside the comment composer header and border.
    #[must_use]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Insert => "INSERT",
            Self::Visual => "VISUAL",
        }
    }
}

/// High-level action returned when feeding a [`KeyStroke`] into [`CommentComposer`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposerEvent {
    /// Key was consumed internally by the buffer; keep the composer open.
    Continue,
    /// Reviewer aborted editing without mutating saved comments.
    Cancel,
    /// Reviewer submitted a non-empty comment.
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
    /// Reviewer requested `$VISUAL`/`$EDITOR` handoff (`Ctrl+E`) to edit the buffer externally.
    OpenExternalEditor,
}

/// Inclusive visual selection bounds inside [`CommentComposer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisualRange {
    /// Inclusive start coordinate `(row, char_col)` in document order.
    pub start: (usize, usize),
    /// Inclusive end coordinate `(row, char_col)` in document order.
    pub end: (usize, usize),
    /// `true` when entered via `V` (linewise), `false` for `v` (character-wise).
    pub linewise: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VisualKind {
    Charwise,
    Linewise,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VisualAnchor {
    row: usize,
    col: usize,
    kind: VisualKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VimOperator {
    Delete,
    Change,
    Yank,
}

impl VimOperator {
    const fn symbol(self) -> char {
        match self {
            Self::Delete => 'd',
            Self::Change => 'c',
            Self::Yank => 'y',
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingNormal {
    None,
    G,
    Operator {
        op: VimOperator,
        count: Option<usize>,
    },
    TextObject {
        operator: VimOperator,
        around: bool,
    },
    OperatorG {
        op: VimOperator,
        count: Option<usize>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum YankRegister {
    Charwise(String),
    Linewise(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BufferSnapshot {
    lines: Vec<String>,
    cursor_row: usize,
    cursor_col: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct UndoHistory {
    undo: Vec<BufferSnapshot>,
    redo: Vec<BufferSnapshot>,
    pending_insert: Option<BufferSnapshot>,
}

impl UndoHistory {
    fn push_undo(&mut self, snapshot: BufferSnapshot) {
        self.redo.clear();
        if self.undo.len() >= MAX_UNDO_HISTORY {
            self.undo.remove(0);
        }
        self.undo.push(snapshot);
    }

    fn begin_insert(&mut self, snapshot: BufferSnapshot) {
        self.pending_insert = Some(snapshot);
    }

    fn commit_insert(&mut self, current_lines: &[String]) {
        if let Some(before) = self.pending_insert.take() {
            if before.lines != current_lines {
                self.push_undo(before);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Whitespace,
    Word,
    Punct,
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
    pending: PendingNormal,
    pending_count: Option<usize>,
    visual: Option<VisualAnchor>,
    register: Option<YankRegister>,
    history: UndoHistory,
    command_line: Option<String>,
    esc_armed: bool,
    feedback: Option<String>,
}

impl CommentComposer {
    /// Opens a new [`CommentComposer`] with the ordered `anchor_options` (first option selected).
    ///
    /// Falls back to `[CommentAnchor::Overall]` if `anchor_options` is empty.
    ///
    /// In [`EditorMode::Vim`], adding a new comment opens in [`ComposerMode::Insert`] for
    /// immediate typing, whereas editing an existing comment opens in [`ComposerMode::Normal`]
    /// at the top of the buffer so Vim motions and operators work right away.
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
            Some((id, initial_body)) => (Some(id), split_buffer_lines(initial_body)),
            None => (None, vec![String::new()]),
        };

        let (mode, cursor_row, cursor_col) = match (editor_mode, editing_id.is_some()) {
            (EditorMode::Vim, true) => (ComposerMode::Normal, 0, 0),
            (EditorMode::Vim, false) => (ComposerMode::Insert, 0, 0),
            (EditorMode::Standard | _, _) => {
                let row = lines.len().saturating_sub(1);
                let col = lines.get(row).map_or(0, |line| line.chars().count());
                (ComposerMode::Insert, row, col)
            }
        };

        let mut history = UndoHistory::default();
        if editor_mode == EditorMode::Vim && mode == ComposerMode::Insert {
            history.begin_insert(BufferSnapshot {
                lines: lines.clone(),
                cursor_row,
                cursor_col,
            });
        }

        Self {
            editing_id,
            anchor_options,
            selected_anchor_idx: 0,
            editor_mode,
            mode,
            lines,
            cursor_row,
            cursor_col,
            pending: PendingNormal::None,
            pending_count: None,
            visual: None,
            register: None,
            history,
            command_line: None,
            esc_armed: false,
            feedback: None,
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

    /// Returns the display mode badge rendered in the composer modal border and header.
    #[must_use]
    pub fn mode_badge(&self) -> &'static str {
        match self.editor_mode {
            EditorMode::Vim => match self.mode {
                ComposerMode::Visual
                    if matches!(
                        self.visual,
                        Some(VisualAnchor {
                            kind: VisualKind::Linewise,
                            ..
                        })
                    ) =>
                {
                    "VISUAL LINE"
                }
                mode => mode.badge(),
            },
            EditorMode::Standard | _ => "STANDARD",
        }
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

    /// Returns the active Ex command-line text (without the leading `:`) when typing `:w`/`:wq`/`:q`.
    #[must_use]
    pub fn command_line(&self) -> Option<&str> {
        self.command_line.as_deref()
    }

    /// Returns `true` when double-`Esc` cancel is armed in Vim Normal mode.
    #[must_use]
    pub const fn is_esc_armed(&self) -> bool {
        self.esc_armed
    }

    /// Returns any transient feedback message from the composer (e.g. unknown `:command`).
    #[must_use]
    pub fn feedback_message(&self) -> Option<&str> {
        self.feedback.as_deref()
    }

    /// Returns the pending Vim count/operator sequence for display (e.g., `"2"`, `"2d"`, `"2d3"`, `"ci"`).
    #[must_use]
    pub fn pending_display(&self) -> Option<String> {
        if self.editor_mode != EditorMode::Vim {
            return None;
        }
        let mut out = String::new();
        match self.pending {
            PendingNormal::None => {
                if let Some(count) = self.pending_count {
                    let _ = write!(out, "{count}");
                }
            }
            PendingNormal::G => {
                if let Some(count) = self.pending_count {
                    let _ = write!(out, "{count}");
                }
                out.push('g');
            }
            PendingNormal::Operator { op, count } => {
                if let Some(op_count) = count {
                    let _ = write!(out, "{op_count}");
                }
                out.push(op.symbol());
                if let Some(motion_count) = self.pending_count {
                    let _ = write!(out, "{motion_count}");
                }
            }
            PendingNormal::TextObject { operator, around } => {
                out.push(operator.symbol());
                out.push(if around { 'a' } else { 'i' });
            }
            PendingNormal::OperatorG { op, count } => {
                if let Some(op_count) = count {
                    let _ = write!(out, "{op_count}");
                }
                out.push(op.symbol());
                if let Some(motion_count) = self.pending_count {
                    let _ = write!(out, "{motion_count}");
                }
                out.push('g');
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// Returns normalized inclusive [`VisualRange`] bounds when in [`ComposerMode::Visual`].
    #[must_use]
    pub fn visual_selection(&self) -> Option<VisualRange> {
        if self.mode != ComposerMode::Visual {
            return None;
        }
        let anchor = self.visual?;
        let a = (anchor.row, anchor.col);
        let b = (self.cursor_row, self.cursor_col);
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        Some(VisualRange {
            start,
            end,
            linewise: anchor.kind == VisualKind::Linewise,
        })
    }

    /// Replaces the composer buffer with text loaded back from an external `$EDITOR` session,
    /// recording an undo snapshot so the handoff edit can be undone cleanly with `u`.
    pub fn replace_body(&mut self, new_body: &str) {
        self.history.commit_insert(&self.lines);
        let new_lines = split_buffer_lines(new_body);
        if new_lines != self.lines {
            self.history.push_undo(self.snapshot());
            self.lines = new_lines;
        }
        self.pending = PendingNormal::None;
        self.pending_count = None;
        self.visual = None;
        self.command_line = None;
        self.esc_armed = false;
        self.feedback = None;

        if self.editor_mode == EditorMode::Vim {
            self.mode = ComposerMode::Normal;
            self.cursor_row = self.cursor_row.min(self.lines.len().saturating_sub(1));
            self.clamp_cursor_normal();
        } else {
            self.mode = ComposerMode::Insert;
            self.cursor_row = self.lines.len().saturating_sub(1);
            self.cursor_col = self.current_line_char_len();
        }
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
        self.feedback = None;

        if let Some(global) = self.handle_global_shortcuts(stroke) {
            return global;
        }

        match self.editor_mode {
            EditorMode::Vim => {
                if self.command_line.is_some() {
                    self.handle_command_line_stroke(stroke)
                } else {
                    match self.mode {
                        ComposerMode::Normal => self.handle_vim_normal_stroke(stroke),
                        ComposerMode::Insert => self.handle_vim_insert_stroke(stroke),
                        ComposerMode::Visual => self.handle_vim_visual_stroke(stroke),
                    }
                }
            }
            EditorMode::Standard | _ => self.handle_standard_stroke(stroke),
        }
    }

    fn handle_global_shortcuts(&mut self, stroke: KeyStroke) -> Option<ComposerEvent> {
        let ctrl_only = stroke.modifiers.ctrl && !stroke.modifiers.alt && !stroke.modifiers.shift;
        if !ctrl_only {
            return None;
        }
        match stroke.code {
            KeyCode::Char('c') => Some(ComposerEvent::Cancel),
            KeyCode::Char('s') | KeyCode::Enter => Some(self.build_submit_event()),
            KeyCode::Char('e') => {
                self.command_line = None;
                self.clear_pending();
                self.esc_armed = false;
                Some(ComposerEvent::OpenExternalEditor)
            }
            KeyCode::Char('d') => Some(
                self.editing_id
                    .map_or(ComposerEvent::Continue, |editing_id| {
                        ComposerEvent::Delete { editing_id }
                    }),
            ),
            _ => None,
        }
    }

    fn handle_standard_stroke(&mut self, stroke: KeyStroke) -> ComposerEvent {
        if stroke.code == KeyCode::Esc && stroke.modifiers.is_empty() {
            return ComposerEvent::Cancel;
        }
        if stroke.code == KeyCode::Enter && (stroke.modifiers.alt || stroke.modifiers.shift) {
            self.insert_newline();
            return ComposerEvent::Continue;
        }
        if stroke.modifiers.ctrl && !stroke.modifiers.alt && !stroke.modifiers.shift {
            return self.handle_insert_ctrl_edit(stroke.code);
        }
        if stroke.modifiers.ctrl || stroke.modifiers.alt {
            return ComposerEvent::Continue;
        }

        match stroke.code {
            KeyCode::Enter => self.build_submit_event(),
            other => {
                self.handle_common_insert_key(other);
                ComposerEvent::Continue
            }
        }
    }

    fn handle_vim_insert_stroke(&mut self, stroke: KeyStroke) -> ComposerEvent {
        if stroke.code == KeyCode::Esc && stroke.modifiers.is_empty() {
            self.exit_insert_to_normal();
            self.esc_armed = true;
            return ComposerEvent::Continue;
        }
        if stroke.code == KeyCode::Enter && (stroke.modifiers.alt || stroke.modifiers.shift) {
            self.insert_newline();
            return ComposerEvent::Continue;
        }
        if stroke.modifiers.ctrl && !stroke.modifiers.alt && !stroke.modifiers.shift {
            return self.handle_insert_ctrl_edit(stroke.code);
        }
        if stroke.modifiers.ctrl || stroke.modifiers.alt {
            return ComposerEvent::Continue;
        }

        match stroke.code {
            KeyCode::Enter => {
                self.insert_newline();
                ComposerEvent::Continue
            }
            other => {
                self.handle_common_insert_key(other);
                ComposerEvent::Continue
            }
        }
    }

    fn handle_insert_ctrl_edit(&mut self, code: KeyCode) -> ComposerEvent {
        match code {
            KeyCode::Char('j') => self.insert_newline(),
            KeyCode::Char('u') => {
                if let Some(line) = self.lines.get_mut(self.cursor_row) {
                    let byte_end = char_to_byte_idx(line, self.cursor_col);
                    line.replace_range(..byte_end, "");
                    self.cursor_col = 0;
                }
            }
            KeyCode::Char('w') => self.delete_word_backward(),
            _ => {}
        }
        ComposerEvent::Continue
    }

    fn handle_common_insert_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Tab => self.cycle_anchor_next(),
            KeyCode::BackTab => self.cycle_anchor_prev(),
            KeyCode::Space => self.insert_char(' '),
            KeyCode::Char(ch) => self.insert_char(ch),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete_forward(),
            KeyCode::Left => self.move_left_insert(),
            KeyCode::Right => self.move_right_insert(),
            KeyCode::Up => self.move_up_insert(),
            KeyCode::Down => self.move_down_insert(),
            KeyCode::Home => self.cursor_col = 0,
            KeyCode::End => self.cursor_col = self.current_line_char_len(),
            _ => {}
        }
    }

    fn handle_command_line_stroke(&mut self, stroke: KeyStroke) -> ComposerEvent {
        if stroke.modifiers.ctrl || stroke.modifiers.alt {
            return ComposerEvent::Continue;
        }
        match stroke.code {
            KeyCode::Esc => {
                self.command_line = None;
                self.esc_armed = false;
                ComposerEvent::Continue
            }
            KeyCode::Backspace => {
                let is_empty = match self.command_line.as_mut() {
                    Some(cmd) => {
                        cmd.pop();
                        cmd.is_empty()
                    }
                    None => true,
                };
                if is_empty {
                    self.command_line = None;
                }
                ComposerEvent::Continue
            }
            KeyCode::Enter => {
                let cmd = self.command_line.take().unwrap_or_default();
                self.execute_ex_command(&cmd)
            }
            KeyCode::Space => {
                if let Some(cmd) = self.command_line.as_mut() {
                    cmd.push(' ');
                }
                ComposerEvent::Continue
            }
            KeyCode::Char(ch) => {
                if let Some(cmd) = self.command_line.as_mut() {
                    cmd.push(ch);
                }
                ComposerEvent::Continue
            }
            _ => ComposerEvent::Continue,
        }
    }

    fn execute_ex_command(&mut self, raw: &str) -> ComposerEvent {
        match raw.trim() {
            "" => ComposerEvent::Continue,
            "w" | "wq" | "x" => self.build_submit_event(),
            "q" | "q!" => ComposerEvent::Cancel,
            other => {
                self.feedback = Some(format!("Unknown command :{other} (try :w, :wq, :q)"));
                ComposerEvent::Continue
            }
        }
    }

    fn handle_vim_normal_stroke(&mut self, stroke: KeyStroke) -> ComposerEvent {
        if stroke.modifiers.ctrl || stroke.modifiers.alt {
            self.handle_normal_modified_stroke(stroke);
            return ComposerEvent::Continue;
        }
        if stroke.code == KeyCode::Esc {
            return self.handle_normal_esc();
        }
        self.esc_armed = false;

        match self.pending {
            PendingNormal::None => self.handle_normal_idle(stroke.code),
            PendingNormal::G => self.handle_normal_after_g(stroke.code),
            PendingNormal::Operator { op, count } => {
                self.handle_normal_after_operator(op, count, stroke.code)
            }
            PendingNormal::TextObject { operator, around } => {
                self.handle_normal_text_object(operator, around, stroke.code);
                ComposerEvent::Continue
            }
            PendingNormal::OperatorG { op, count } => {
                self.handle_normal_operator_g(op, count, stroke.code);
                ComposerEvent::Continue
            }
        }
    }

    fn handle_normal_modified_stroke(&mut self, stroke: KeyStroke) {
        let ctrl_only = stroke.modifiers.ctrl && !stroke.modifiers.alt && !stroke.modifiers.shift;
        if ctrl_only && stroke.code == KeyCode::Char('r') {
            self.clear_pending();
            self.esc_armed = false;
            self.redo();
        }
    }

    fn handle_normal_esc(&mut self) -> ComposerEvent {
        if self.pending != PendingNormal::None || self.pending_count.is_some() {
            self.clear_pending();
            self.esc_armed = false;
            return ComposerEvent::Continue;
        }
        if self.esc_armed {
            self.esc_armed = false;
            return ComposerEvent::Cancel;
        }
        self.esc_armed = true;
        ComposerEvent::Continue
    }

    fn handle_normal_idle(&mut self, code: KeyCode) -> ComposerEvent {
        if let KeyCode::Char(ch @ '0'..='9') = code {
            if ch != '0' || self.pending_count.is_some() {
                self.push_count_digit(ch);
                return ComposerEvent::Continue;
            }
        }

        match code {
            KeyCode::Char('q') => {
                self.clear_pending();
                return ComposerEvent::Cancel;
            }
            KeyCode::Char(':') => {
                self.clear_pending();
                self.command_line = Some(String::new());
            }
            KeyCode::Tab => {
                self.clear_pending();
                self.cycle_anchor_next();
            }
            KeyCode::BackTab => {
                self.clear_pending();
                self.cycle_anchor_prev();
            }
            KeyCode::Char('g') => self.pending = PendingNormal::G,
            KeyCode::Char('d') => {
                let count = self.take_count();
                self.pending = PendingNormal::Operator {
                    op: VimOperator::Delete,
                    count,
                };
            }
            KeyCode::Char('c') => {
                let count = self.take_count();
                self.pending = PendingNormal::Operator {
                    op: VimOperator::Change,
                    count,
                };
            }
            KeyCode::Char('y') => {
                let count = self.take_count();
                self.pending = PendingNormal::Operator {
                    op: VimOperator::Yank,
                    count,
                };
            }
            KeyCode::Char('v') => self.enter_visual(VisualKind::Charwise),
            KeyCode::Char('V') => self.enter_visual(VisualKind::Linewise),
            _ => self.dispatch_normal_action(code),
        }
        ComposerEvent::Continue
    }

    fn dispatch_normal_action(&mut self, code: KeyCode) {
        let count = self.take_count();
        if self.try_dispatch_motion(code, count) || self.try_dispatch_insert_entry(code) {
            return;
        }
        self.dispatch_normal_single_edit(code, count.unwrap_or(1));
    }

    fn try_dispatch_motion(&mut self, code: KeyCode, count: Option<usize>) -> bool {
        match code {
            KeyCode::Char('h') | KeyCode::Left => self.move_left_normal(count),
            KeyCode::Char('l') | KeyCode::Right => self.move_right_normal(count),
            KeyCode::Char('j') | KeyCode::Down => self.move_down_normal(count),
            KeyCode::Char('k') | KeyCode::Up => self.move_up_normal(count),
            KeyCode::Char('0') | KeyCode::Home => self.cursor_col = 0,
            KeyCode::Char('^') => self.cursor_col = self.first_non_ws_col(self.cursor_row),
            KeyCode::Char('$') | KeyCode::End => {
                self.cursor_col = self.current_line_char_len().saturating_sub(1);
            }
            KeyCode::Char('w') => self.move_word_forward(count),
            KeyCode::Char('b') => self.move_word_backward(count),
            KeyCode::Char('e') => self.move_word_end(count),
            KeyCode::Char('G') => self.jump_to_line_or_bottom(count),
            _ => return false,
        }
        true
    }

    fn try_dispatch_insert_entry(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::Char('i') => self.enter_insert_at_cursor(),
            KeyCode::Char('a') => self.enter_insert_append(),
            KeyCode::Char('I') => {
                self.cursor_col = self.first_non_ws_col(self.cursor_row);
                self.enter_insert_at_cursor();
            }
            KeyCode::Char('A') => {
                self.cursor_col = self.current_line_char_len();
                self.enter_insert_at_cursor();
            }
            KeyCode::Char('o') => self.open_line_below(),
            KeyCode::Char('O') => self.open_line_above(),
            _ => return false,
        }
        true
    }

    fn dispatch_normal_single_edit(&mut self, code: KeyCode, count: usize) {
        match code {
            KeyCode::Char('x') | KeyCode::Delete => self.delete_chars_under_cursor(count),
            KeyCode::Char('D') => self.delete_to_line_end(false),
            KeyCode::Char('C') => self.delete_to_line_end(true),
            KeyCode::Char('S') => self.change_lines(count),
            KeyCode::Char('Y') => self.yank_lines(count),
            KeyCode::Char('p') => self.paste(false, count),
            KeyCode::Char('P') => self.paste(true, count),
            KeyCode::Char('u') => self.undo(),
            _ => {}
        }
    }

    fn handle_normal_after_g(&mut self, code: KeyCode) -> ComposerEvent {
        self.pending = PendingNormal::None;
        let count = self.take_count();
        if code == KeyCode::Char('g') {
            self.jump_to_line_or_top(count);
        }
        ComposerEvent::Continue
    }

    fn handle_normal_after_operator(
        &mut self,
        op: VimOperator,
        op_count: Option<usize>,
        code: KeyCode,
    ) -> ComposerEvent {
        if let KeyCode::Char(ch @ '1'..='9') = code {
            self.push_count_digit(ch);
            return ComposerEvent::Continue;
        }
        if code == KeyCode::Char('0') && self.pending_count.is_some() {
            self.push_count_digit('0');
            return ComposerEvent::Continue;
        }

        match code {
            KeyCode::Char('i') => {
                self.pending = PendingNormal::TextObject {
                    operator: op,
                    around: false,
                };
                return ComposerEvent::Continue;
            }
            KeyCode::Char('a') => {
                self.pending = PendingNormal::TextObject {
                    operator: op,
                    around: true,
                };
                return ComposerEvent::Continue;
            }
            KeyCode::Char('g') => {
                self.pending = PendingNormal::OperatorG {
                    op,
                    count: op_count,
                };
                return ComposerEvent::Continue;
            }
            _ => {}
        }

        self.pending = PendingNormal::None;
        let motion_count = self.take_count();
        let total_count = combine_operator_counts(op_count, motion_count);

        // Doubled operator (`dd`, `cc`, `yy`) acts linewise.
        if code == KeyCode::Char(op.symbol()) {
            self.apply_linewise_operator(
                op,
                self.cursor_row,
                self.cursor_row
                    .saturating_add(total_count.saturating_sub(1))
                    .min(self.lines.len().saturating_sub(1)),
            );
            return ComposerEvent::Continue;
        }

        self.apply_operator_motion(op, code, op_count, motion_count);
        ComposerEvent::Continue
    }

    fn handle_normal_text_object(&mut self, op: VimOperator, around: bool, code: KeyCode) {
        self.pending = PendingNormal::None;
        let _ = self.take_count();
        if code != KeyCode::Char('w') {
            return;
        }
        let Some(line) = self.lines.get(self.cursor_row) else {
            return;
        };
        let bounds = if around {
            find_around_word_bounds(line, self.cursor_col)
        } else {
            find_inner_word_bounds(line, self.cursor_col)
        };
        match bounds {
            Some((start, end)) => self.apply_inline_operator(op, start, end),
            None if op == VimOperator::Change => self.enter_insert_at_cursor(),
            None => {}
        }
    }

    fn handle_normal_operator_g(
        &mut self,
        op: VimOperator,
        op_count: Option<usize>,
        code: KeyCode,
    ) {
        self.pending = PendingNormal::None;
        let motion_count = self.take_count();
        let line_target = motion_count.or(op_count);
        if code == KeyCode::Char('g') {
            let target = line_target.map_or(0, |n| {
                n.saturating_sub(1).min(self.lines.len().saturating_sub(1))
            });
            let start = self.cursor_row.min(target);
            let end = self.cursor_row.max(target);
            self.apply_linewise_operator(op, start, end);
        }
    }

    fn apply_operator_motion(
        &mut self,
        op: VimOperator,
        code: KeyCode,
        op_count: Option<usize>,
        motion_count: Option<usize>,
    ) {
        let count = combine_operator_counts(op_count, motion_count);
        match code {
            KeyCode::Char('j') | KeyCode::Down => {
                let end_row = self
                    .cursor_row
                    .saturating_add(count)
                    .min(self.lines.len().saturating_sub(1));
                self.apply_linewise_operator(op, self.cursor_row, end_row);
            }
            KeyCode::Char('k') | KeyCode::Up => {
                let start_row = self.cursor_row.saturating_sub(count);
                self.apply_linewise_operator(op, start_row, self.cursor_row);
            }
            KeyCode::Char('G') => {
                let last = self.lines.len().saturating_sub(1);
                let target = motion_count
                    .or(op_count)
                    .map_or(last, |n| n.saturating_sub(1).min(last));
                let start_row = self.cursor_row.min(target);
                let end_row = self.cursor_row.max(target);
                self.apply_linewise_operator(op, start_row, end_row);
            }
            other => self.apply_inline_motion_operator(op, other, count),
        }
    }

    fn apply_inline_motion_operator(&mut self, op: VimOperator, code: KeyCode, count: usize) {
        let Some(line) = self.lines.get(self.cursor_row) else {
            return;
        };
        let line_len = line.chars().count();
        let range = match code {
            KeyCode::Char('w') if !line.is_empty() => {
                let end = if op == VimOperator::Change {
                    change_word_end_col(line, self.cursor_col, count)
                } else {
                    delete_word_end_col(line, self.cursor_col, count)
                };
                Some((self.cursor_col, end))
            }
            KeyCode::Char('e') if !line.is_empty() => {
                let end = word_end_col_on_line(line, self.cursor_col, count)
                    .saturating_add(1)
                    .min(line_len);
                Some((self.cursor_col, end))
            }
            KeyCode::Char('b') => Some((
                word_backward_col_on_line(line, self.cursor_col, count),
                self.cursor_col,
            )),
            KeyCode::Char('$') | KeyCode::End => Some((self.cursor_col, line_len)),
            KeyCode::Char('0') | KeyCode::Home => Some((0, self.cursor_col)),
            KeyCode::Char('^') => {
                let first = self.first_non_ws_col(self.cursor_row);
                Some((first.min(self.cursor_col), first.max(self.cursor_col)))
            }
            KeyCode::Char('l') | KeyCode::Right => Some((
                self.cursor_col,
                self.cursor_col.saturating_add(count).min(line_len),
            )),
            KeyCode::Char('h') | KeyCode::Left => {
                Some((self.cursor_col.saturating_sub(count), self.cursor_col))
            }
            KeyCode::Char('w' | 'e') => Some((self.cursor_col, self.cursor_col)),
            _ => None,
        };

        if let Some((start, end)) = range {
            if start < end {
                self.apply_inline_operator(op, start, end);
            } else if op == VimOperator::Change {
                self.enter_insert_at_cursor();
            }
        }
    }

    fn apply_inline_operator(&mut self, op: VimOperator, start_col: usize, end_col: usize) {
        let Some(line) = self.lines.get(self.cursor_row) else {
            return;
        };
        let len = line.chars().count();
        let start = start_col.min(len);
        let end = end_col.clamp(start, len);
        let start_b = char_to_byte_idx(line, start);
        let end_b = char_to_byte_idx(line, end);
        let slice = line[start_b..end_b].to_owned();

        if !slice.is_empty() {
            self.register = Some(YankRegister::Charwise(slice));
        }

        match op {
            VimOperator::Yank => {
                self.cursor_col = start;
                self.clamp_cursor_normal();
            }
            VimOperator::Delete => {
                if start < end {
                    self.history.push_undo(self.snapshot());
                    if let Some(line_mut) = self.lines.get_mut(self.cursor_row) {
                        line_mut.replace_range(start_b..end_b, "");
                    }
                    self.cursor_col = start;
                    self.clamp_cursor_normal();
                }
            }
            VimOperator::Change => {
                self.history.begin_insert(self.snapshot());
                if start < end {
                    if let Some(line_mut) = self.lines.get_mut(self.cursor_row) {
                        line_mut.replace_range(start_b..end_b, "");
                    }
                }
                self.cursor_col = start;
                self.mode = ComposerMode::Insert;
            }
        }
    }

    fn apply_linewise_operator(&mut self, op: VimOperator, start_row: usize, end_row: usize) {
        if self.lines.is_empty() {
            return;
        }
        let last = self.lines.len().saturating_sub(1);
        let start = start_row.min(last);
        let end = end_row.clamp(start, last);
        let yanked = self.lines[start..=end].to_vec();
        self.register = Some(YankRegister::Linewise(yanked));

        match op {
            VimOperator::Yank => {
                self.cursor_row = start;
                self.clamp_cursor_normal();
            }
            VimOperator::Delete => {
                self.history.push_undo(self.snapshot());
                self.lines.drain(start..=end);
                if self.lines.is_empty() {
                    self.lines.push(String::new());
                }
                self.cursor_row = start.min(self.lines.len().saturating_sub(1));
                self.cursor_col = self.first_non_ws_col(self.cursor_row);
                self.clamp_cursor_normal();
            }
            VimOperator::Change => {
                self.history.begin_insert(self.snapshot());
                self.lines.splice(start..=end, [String::new()]);
                self.cursor_row = start;
                self.cursor_col = 0;
                self.mode = ComposerMode::Insert;
            }
        }
    }

    fn handle_vim_visual_stroke(&mut self, stroke: KeyStroke) -> ComposerEvent {
        if stroke.modifiers.ctrl || stroke.modifiers.alt {
            return ComposerEvent::Continue;
        }
        if stroke.code == KeyCode::Esc {
            self.exit_visual_to_normal();
            self.esc_armed = true;
            return ComposerEvent::Continue;
        }
        self.esc_armed = false;

        if self.handle_visual_pending_or_count(stroke.code) {
            return ComposerEvent::Continue;
        }
        self.dispatch_visual_command(stroke.code);
        ComposerEvent::Continue
    }

    fn handle_visual_pending_or_count(&mut self, code: KeyCode) -> bool {
        if self.pending == PendingNormal::G {
            self.pending = PendingNormal::None;
            let count = self.take_count();
            if code == KeyCode::Char('g') {
                self.jump_to_line_or_top(count);
            }
            return true;
        }
        if let KeyCode::Char(ch @ '0'..='9') = code {
            if ch != '0' || self.pending_count.is_some() {
                self.push_count_digit(ch);
                return true;
            }
        }
        false
    }

    fn dispatch_visual_command(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('v') => self.toggle_visual_kind(VisualKind::Charwise),
            KeyCode::Char('V') => self.toggle_visual_kind(VisualKind::Linewise),
            KeyCode::Char('g') => self.pending = PendingNormal::G,
            KeyCode::Char('d' | 'x') => self.apply_visual_operator(VimOperator::Delete),
            KeyCode::Char('c') => self.apply_visual_operator(VimOperator::Change),
            KeyCode::Char('y') => self.apply_visual_operator(VimOperator::Yank),
            other => {
                let count = self.take_count();
                let _ = self.try_dispatch_motion(other, count);
            }
        }
    }

    fn apply_visual_operator(&mut self, op: VimOperator) {
        let Some(range) = self.visual_selection() else {
            self.exit_visual_to_normal();
            return;
        };
        self.visual = None;
        self.pending = PendingNormal::None;
        self.pending_count = None;

        if range.linewise {
            self.mode = ComposerMode::Normal;
            self.apply_linewise_operator(op, range.start.0, range.end.0);
            return;
        }

        // Charwise single-line or multi-line inclusive visual range.
        let extracted = self.extract_charwise_range(range.start, range.end);
        self.register = Some(YankRegister::Charwise(extracted));

        match op {
            VimOperator::Yank => {
                self.cursor_row = range.start.0;
                self.cursor_col = range.start.1;
                self.mode = ComposerMode::Normal;
                self.clamp_cursor_normal();
            }
            VimOperator::Delete => {
                self.history.push_undo(self.snapshot());
                self.delete_charwise_range(range.start, range.end);
                self.mode = ComposerMode::Normal;
                self.clamp_cursor_normal();
            }
            VimOperator::Change => {
                self.history.begin_insert(self.snapshot());
                self.delete_charwise_range(range.start, range.end);
                self.mode = ComposerMode::Insert;
            }
        }
    }

    fn extract_charwise_range(&self, start: (usize, usize), end: (usize, usize)) -> String {
        if start.0 == end.0 {
            let Some(line) = self.lines.get(start.0) else {
                return String::new();
            };
            let len = line.chars().count();
            let s = char_to_byte_idx(line, start.1.min(len));
            let e = char_to_byte_idx(line, end.1.saturating_add(1).min(len));
            return line[s..e].to_owned();
        }

        let mut parts = Vec::with_capacity(end.0.saturating_sub(start.0) + 1);
        if let Some(first) = self.lines.get(start.0) {
            let s = char_to_byte_idx(first, start.1.min(first.chars().count()));
            parts.push(first[s..].to_owned());
        }
        for row in (start.0 + 1)..end.0 {
            if let Some(mid) = self.lines.get(row) {
                parts.push(mid.clone());
            }
        }
        if let Some(last) = self.lines.get(end.0) {
            let len = last.chars().count();
            let e = char_to_byte_idx(last, end.1.saturating_add(1).min(len));
            parts.push(last[..e].to_owned());
        }
        parts.join("\n")
    }

    fn delete_charwise_range(&mut self, start: (usize, usize), end: (usize, usize)) {
        if start.0 == end.0 {
            if let Some(line) = self.lines.get_mut(start.0) {
                let len = line.chars().count();
                let s = char_to_byte_idx(line, start.1.min(len));
                let e = char_to_byte_idx(line, end.1.saturating_add(1).min(len));
                line.replace_range(s..e, "");
            }
            self.cursor_row = start.0;
            self.cursor_col = start.1;
            return;
        }

        let prefix = self.lines.get(start.0).map_or_else(String::new, |line| {
            let s = char_to_byte_idx(line, start.1.min(line.chars().count()));
            line[..s].to_owned()
        });
        let suffix = self.lines.get(end.0).map_or_else(String::new, |line| {
            let len = line.chars().count();
            let e = char_to_byte_idx(line, end.1.saturating_add(1).min(len));
            line[e..].to_owned()
        });

        let joined = format!("{prefix}{suffix}");
        let end_clamped = end.0.min(self.lines.len().saturating_sub(1));
        self.lines.splice(start.0..=end_clamped, [joined]);
        self.cursor_row = start.0;
        self.cursor_col = start.1;
    }

    fn enter_visual(&mut self, kind: VisualKind) {
        self.clear_pending();
        self.mode = ComposerMode::Visual;
        self.visual = Some(VisualAnchor {
            row: self.cursor_row,
            col: self.cursor_col,
            kind,
        });
    }

    fn toggle_visual_kind(&mut self, kind: VisualKind) {
        self.clear_pending();
        match self.visual {
            Some(anchor) if anchor.kind == kind => self.exit_visual_to_normal(),
            Some(mut anchor) => {
                anchor.kind = kind;
                self.visual = Some(anchor);
            }
            None => self.enter_visual(kind),
        }
    }

    fn exit_visual_to_normal(&mut self) {
        self.visual = None;
        self.clear_pending();
        self.mode = ComposerMode::Normal;
        self.clamp_cursor_normal();
    }

    fn enter_insert_at_cursor(&mut self) {
        self.clear_pending();
        self.history.begin_insert(self.snapshot());
        self.mode = ComposerMode::Insert;
    }

    fn enter_insert_append(&mut self) {
        self.clear_pending();
        self.history.begin_insert(self.snapshot());
        let len = self.current_line_char_len();
        if len > 0 {
            self.cursor_col = self.cursor_col.saturating_add(1).min(len);
        }
        self.mode = ComposerMode::Insert;
    }

    fn exit_insert_to_normal(&mut self) {
        self.history.commit_insert(&self.lines);
        self.mode = ComposerMode::Normal;
        self.cursor_col = self.cursor_col.saturating_sub(1);
        self.clamp_cursor_normal();
    }

    fn open_line_below(&mut self) {
        self.clear_pending();
        self.history.begin_insert(self.snapshot());
        self.cursor_row = self.cursor_row.saturating_add(1);
        self.lines.insert(self.cursor_row, String::new());
        self.cursor_col = 0;
        self.mode = ComposerMode::Insert;
    }

    fn open_line_above(&mut self) {
        self.clear_pending();
        self.history.begin_insert(self.snapshot());
        self.lines.insert(self.cursor_row, String::new());
        self.cursor_col = 0;
        self.mode = ComposerMode::Insert;
    }

    fn delete_chars_under_cursor(&mut self, count: usize) {
        let len = self.current_line_char_len();
        if len == 0 || self.cursor_col >= len {
            return;
        }
        let end = self.cursor_col.saturating_add(count).min(len);
        self.apply_inline_operator(VimOperator::Delete, self.cursor_col, end);
    }

    fn delete_to_line_end(&mut self, enter_insert: bool) {
        let len = self.current_line_char_len();
        if enter_insert {
            self.apply_inline_operator(VimOperator::Change, self.cursor_col, len);
        } else if self.cursor_col < len {
            self.apply_inline_operator(VimOperator::Delete, self.cursor_col, len);
        }
    }

    fn change_lines(&mut self, count: usize) {
        let end_row = self
            .cursor_row
            .saturating_add(count.saturating_sub(1))
            .min(self.lines.len().saturating_sub(1));
        self.apply_linewise_operator(VimOperator::Change, self.cursor_row, end_row);
    }

    fn yank_lines(&mut self, count: usize) {
        let end_row = self
            .cursor_row
            .saturating_add(count.saturating_sub(1))
            .min(self.lines.len().saturating_sub(1));
        self.apply_linewise_operator(VimOperator::Yank, self.cursor_row, end_row);
    }

    fn paste(&mut self, before: bool, count: usize) {
        let Some(register) = self.register.clone() else {
            return;
        };
        if count == 0 {
            return;
        }
        match register {
            YankRegister::Linewise(yanked_lines) => {
                if yanked_lines.is_empty() {
                    return;
                }
                self.history.push_undo(self.snapshot());
                let insert_at = if before {
                    self.cursor_row
                } else {
                    self.cursor_row.saturating_add(1)
                };
                let mut repeated = Vec::with_capacity(yanked_lines.len().saturating_mul(count));
                for _ in 0..count {
                    repeated.extend(yanked_lines.iter().cloned());
                }
                self.lines.splice(insert_at..insert_at, repeated);
                self.cursor_row = insert_at.min(self.lines.len().saturating_sub(1));
                self.cursor_col = self.first_non_ws_col(self.cursor_row);
                self.clamp_cursor_normal();
            }
            YankRegister::Charwise(text) => {
                if text.is_empty() {
                    return;
                }
                self.history.push_undo(self.snapshot());
                let repeated = text.repeat(count);
                let line_len = self.current_line_char_len();
                let insert_col = if before || line_len == 0 {
                    self.cursor_col.min(line_len)
                } else {
                    self.cursor_col.saturating_add(1).min(line_len)
                };
                self.insert_text_at(self.cursor_row, insert_col, &repeated);
                self.clamp_cursor_normal();
            }
        }
    }

    fn insert_text_at(&mut self, row: usize, col: usize, text: &str) {
        let Some(line) = self.lines.get(row) else {
            return;
        };
        let byte_idx = char_to_byte_idx(line, col);
        let prefix = line[..byte_idx].to_owned();
        let suffix = line[byte_idx..].to_owned();
        let parts: Vec<&str> = text.split('\n').collect();

        if parts.len() == 1 {
            let added_chars = parts[0].chars().count();
            let combined = format!("{prefix}{}{suffix}", parts[0]);
            if let Some(target) = self.lines.get_mut(row) {
                *target = combined;
            }
            self.cursor_row = row;
            self.cursor_col = col.saturating_add(added_chars).saturating_sub(1);
        } else {
            let mut replacement = Vec::with_capacity(parts.len());
            replacement.push(format!("{prefix}{}", parts[0]));
            for mid in &parts[1..parts.len() - 1] {
                replacement.push((*mid).to_owned());
            }
            let last_part = parts[parts.len() - 1];
            let last_part_chars = last_part.chars().count();
            replacement.push(format!("{last_part}{suffix}"));

            let new_last_row = row.saturating_add(parts.len().saturating_sub(1));
            self.lines.splice(row..=row, replacement);
            self.cursor_row = new_last_row;
            self.cursor_col = last_part_chars.saturating_sub(1);
        }
    }

    fn undo(&mut self) {
        let Some(prev) = self.history.undo.pop() else {
            return;
        };
        let current = self.snapshot();
        if self.history.redo.len() >= MAX_UNDO_HISTORY {
            self.history.redo.remove(0);
        }
        self.history.redo.push(current);
        self.restore_snapshot(prev);
    }

    fn redo(&mut self) {
        let Some(next) = self.history.redo.pop() else {
            return;
        };
        let current = self.snapshot();
        if self.history.undo.len() >= MAX_UNDO_HISTORY {
            self.history.undo.remove(0);
        }
        self.history.undo.push(current);
        self.restore_snapshot(next);
    }

    fn snapshot(&self) -> BufferSnapshot {
        BufferSnapshot {
            lines: self.lines.clone(),
            cursor_row: self.cursor_row,
            cursor_col: self.cursor_col,
        }
    }

    fn restore_snapshot(&mut self, snap: BufferSnapshot) {
        self.lines = if snap.lines.is_empty() {
            vec![String::new()]
        } else {
            snap.lines
        };
        self.cursor_row = snap.cursor_row.min(self.lines.len().saturating_sub(1));
        self.cursor_col = snap.cursor_col;
        self.clamp_cursor_normal();
    }

    fn clear_pending(&mut self) {
        self.pending = PendingNormal::None;
        self.pending_count = None;
    }

    fn push_count_digit(&mut self, ch: char) {
        let digit = usize::try_from(ch.to_digit(10).unwrap_or(0)).unwrap_or(0);
        let next = self
            .pending_count
            .unwrap_or(0)
            .saturating_mul(10)
            .saturating_add(digit)
            .min(MAX_VIM_COUNT);
        self.pending_count = Some(next);
    }

    fn take_count(&mut self) -> Option<usize> {
        self.pending_count.take()
    }

    fn move_left_normal(&mut self, count: Option<usize>) {
        self.cursor_col = self.cursor_col.saturating_sub(count.unwrap_or(1));
    }

    fn move_right_normal(&mut self, count: Option<usize>) {
        let max_col = self.current_line_char_len().saturating_sub(1);
        self.cursor_col = self
            .cursor_col
            .saturating_add(count.unwrap_or(1))
            .min(max_col);
    }

    fn move_up_normal(&mut self, count: Option<usize>) {
        self.cursor_row = self.cursor_row.saturating_sub(count.unwrap_or(1));
        self.clamp_cursor_normal();
    }

    fn move_down_normal(&mut self, count: Option<usize>) {
        let max_row = self.lines.len().saturating_sub(1);
        self.cursor_row = self
            .cursor_row
            .saturating_add(count.unwrap_or(1))
            .min(max_row);
        self.clamp_cursor_normal();
    }

    fn jump_to_line_or_top(&mut self, count: Option<usize>) {
        let target = count.map_or(0, |n| {
            n.saturating_sub(1).min(self.lines.len().saturating_sub(1))
        });
        self.cursor_row = target;
        self.cursor_col = self.first_non_ws_col(self.cursor_row);
        self.clamp_cursor_normal();
    }

    fn jump_to_line_or_bottom(&mut self, count: Option<usize>) {
        let max_row = self.lines.len().saturating_sub(1);
        let target = count.map_or(max_row, |n| n.saturating_sub(1).min(max_row));
        self.cursor_row = target;
        self.cursor_col = self.first_non_ws_col(self.cursor_row);
        self.clamp_cursor_normal();
    }

    fn move_word_forward(&mut self, count: Option<usize>) {
        for _ in 0..count.unwrap_or(1) {
            self.step_word_forward();
        }
    }

    fn step_word_forward(&mut self) {
        let Some(line) = self.lines.get(self.cursor_row) else {
            return;
        };
        let chars: Vec<char> = line.chars().collect();
        let mut idx = self.cursor_col.min(chars.len());

        if idx < chars.len() {
            let start_class = char_class(chars[idx]);
            if start_class != CharClass::Whitespace {
                while idx < chars.len() && char_class(chars[idx]) == start_class {
                    idx += 1;
                }
            }
            while idx < chars.len() && char_class(chars[idx]) == CharClass::Whitespace {
                idx += 1;
            }
            if idx < chars.len() {
                self.cursor_col = idx;
                return;
            }
        }

        if self.cursor_row + 1 < self.lines.len() {
            self.cursor_row += 1;
            self.cursor_col = self.first_non_ws_col(self.cursor_row);
            self.clamp_cursor_normal();
        } else {
            self.cursor_col = chars.len().saturating_sub(1);
        }
    }

    fn move_word_backward(&mut self, count: Option<usize>) {
        for _ in 0..count.unwrap_or(1) {
            self.step_word_backward();
        }
    }

    fn step_word_backward(&mut self) {
        if self.cursor_col > 0 {
            if let Some(line) = self.lines.get(self.cursor_row) {
                let chars: Vec<char> = line.chars().collect();
                let mut idx = self.cursor_col.min(chars.len());
                while idx > 0 && char_class(chars[idx - 1]) == CharClass::Whitespace {
                    idx -= 1;
                }
                if idx > 0 {
                    let target_class = char_class(chars[idx - 1]);
                    while idx > 0 && char_class(chars[idx - 1]) == target_class {
                        idx -= 1;
                    }
                    self.cursor_col = idx;
                    return;
                }
            }
        }

        if self.cursor_row > 0 {
            self.cursor_row -= 1;
            if let Some(prev_line) = self.lines.get(self.cursor_row) {
                let chars: Vec<char> = prev_line.chars().collect();
                let mut idx = chars.len();
                while idx > 0 && char_class(chars[idx - 1]) == CharClass::Whitespace {
                    idx -= 1;
                }
                if idx > 0 {
                    let target_class = char_class(chars[idx - 1]);
                    while idx > 0 && char_class(chars[idx - 1]) == target_class {
                        idx -= 1;
                    }
                    self.cursor_col = idx;
                } else {
                    self.cursor_col = 0;
                }
            }
        } else {
            self.cursor_col = 0;
        }
    }

    fn move_word_end(&mut self, count: Option<usize>) {
        for _ in 0..count.unwrap_or(1) {
            self.step_word_end();
        }
    }

    fn step_word_end(&mut self) {
        let mut row = self.cursor_row;
        let mut col = self.cursor_col;

        loop {
            let Some(line) = self.lines.get(row) else {
                return;
            };
            let chars: Vec<char> = line.chars().collect();
            let mut idx = if row == self.cursor_row {
                col.saturating_add(1)
            } else {
                0
            };

            while idx < chars.len() && char_class(chars[idx]) == CharClass::Whitespace {
                idx += 1;
            }
            if idx < chars.len() {
                let target = char_class(chars[idx]);
                while idx + 1 < chars.len() && char_class(chars[idx + 1]) == target {
                    idx += 1;
                }
                self.cursor_row = row;
                self.cursor_col = idx;
                return;
            }

            if row + 1 < self.lines.len() {
                row += 1;
                col = 0;
            } else {
                self.cursor_row = row;
                self.cursor_col = chars.len().saturating_sub(1);
                return;
            }
        }
    }

    fn clamp_cursor_normal(&mut self) {
        self.cursor_row = self.cursor_row.min(self.lines.len().saturating_sub(1));
        let max_col = self.current_line_char_len().saturating_sub(1);
        self.cursor_col = self.cursor_col.min(max_col);
    }

    fn first_non_ws_col(&self, row: usize) -> usize {
        self.lines
            .get(row)
            .and_then(|line| line.chars().position(|ch| !ch.is_whitespace()))
            .unwrap_or(0)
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

    fn move_left_insert(&mut self) {
        if self.cursor_col > 0 {
            self.cursor_col -= 1;
        } else if self.cursor_row > 0 {
            self.cursor_row -= 1;
            self.cursor_col = self.current_line_char_len();
        }
    }

    fn move_right_insert(&mut self) {
        let len = self.current_line_char_len();
        if self.cursor_col < len {
            self.cursor_col += 1;
        } else if self.cursor_row + 1 < self.lines.len() {
            self.cursor_row += 1;
            self.cursor_col = 0;
        }
    }

    fn move_up_insert(&mut self) {
        if self.cursor_row > 0 {
            self.cursor_row -= 1;
            self.cursor_col = self.cursor_col.min(self.current_line_char_len());
        }
    }

    fn move_down_insert(&mut self) {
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
        _ => anchor
            .format_location()
            .unwrap_or_else(|| "Review note".to_owned()),
    }
}

/// Short scope tag for anchor selector pills inside the composer modal.
#[must_use]
pub const fn anchor_kind_label(anchor: &CommentAnchor) -> &'static str {
    match anchor {
        CommentAnchor::LineRange { .. } => "Line",
        CommentAnchor::Hunk { .. } => "Hunk",
        CommentAnchor::File { .. } => "File",
        CommentAnchor::Overall | _ => "Overall",
    }
}

fn combine_operator_counts(op_count: Option<usize>, motion_count: Option<usize>) -> usize {
    op_count
        .unwrap_or(1)
        .saturating_mul(motion_count.unwrap_or(1))
        .clamp(1, MAX_VIM_COUNT)
}

fn split_buffer_lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    let normalized = text.replace("\r\n", "\n");
    normalized.split('\n').map(str::to_owned).collect()
}

fn char_class(ch: char) -> CharClass {
    if ch.is_whitespace() {
        CharClass::Whitespace
    } else if ch.is_alphanumeric() || ch == '_' {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

fn find_inner_word_bounds(line: &str, col: usize) -> Option<(usize, usize)> {
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let idx = col.min(chars.len() - 1);
    let target = char_class(chars[idx]);
    let mut start = idx;
    while start > 0 && char_class(chars[start - 1]) == target {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < chars.len() && char_class(chars[end]) == target {
        end += 1;
    }
    Some((start, end))
}

fn find_around_word_bounds(line: &str, col: usize) -> Option<(usize, usize)> {
    let chars: Vec<char> = line.chars().collect();
    let (mut start, mut end) = find_inner_word_bounds(line, col)?;
    let target = char_class(chars[start]);
    if target == CharClass::Whitespace {
        if end < chars.len() {
            let next_class = char_class(chars[end]);
            while end < chars.len() && char_class(chars[end]) == next_class {
                end += 1;
            }
        }
    } else {
        let orig_end = end;
        while end < chars.len() && char_class(chars[end]) == CharClass::Whitespace {
            end += 1;
        }
        if end == orig_end {
            while start > 0 && char_class(chars[start - 1]) == CharClass::Whitespace {
                start -= 1;
            }
        }
    }
    Some((start, end))
}

fn delete_word_end_col(line: &str, start_col: usize, count: usize) -> usize {
    let chars: Vec<char> = line.chars().collect();
    let mut idx = start_col.min(chars.len());
    for _ in 0..count {
        if idx >= chars.len() {
            break;
        }
        let cls = char_class(chars[idx]);
        if cls != CharClass::Whitespace {
            while idx < chars.len() && char_class(chars[idx]) == cls {
                idx += 1;
            }
        }
        while idx < chars.len() && char_class(chars[idx]) == CharClass::Whitespace {
            idx += 1;
        }
    }
    idx
}

fn change_word_end_col(line: &str, start_col: usize, count: usize) -> usize {
    let chars: Vec<char> = line.chars().collect();
    let mut idx = start_col.min(chars.len());
    if idx >= chars.len() {
        return idx;
    }
    // Vim's `cw` stops at the end of the word (preserving trailing whitespace) when starting on
    // non-whitespace; when starting on whitespace, it deletes up to the next word.
    if count == 1 && char_class(chars[idx]) == CharClass::Whitespace {
        while idx < chars.len() && char_class(chars[idx]) == CharClass::Whitespace {
            idx += 1;
        }
        return idx;
    }
    for step in 0..count {
        if idx >= chars.len() {
            break;
        }
        if step > 0 {
            while idx < chars.len() && char_class(chars[idx]) == CharClass::Whitespace {
                idx += 1;
            }
        }
        if idx >= chars.len() {
            break;
        }
        let cls = char_class(chars[idx]);
        while idx < chars.len() && char_class(chars[idx]) == cls {
            idx += 1;
        }
    }
    idx
}

fn word_end_col_on_line(line: &str, start_col: usize, count: usize) -> usize {
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return 0;
    }
    let mut idx = start_col.min(chars.len() - 1);
    for _ in 0..count {
        let mut next = idx.saturating_add(1);
        while next < chars.len() && char_class(chars[next]) == CharClass::Whitespace {
            next += 1;
        }
        if next >= chars.len() {
            return chars.len() - 1;
        }
        let cls = char_class(chars[next]);
        while next + 1 < chars.len() && char_class(chars[next + 1]) == cls {
            next += 1;
        }
        idx = next;
    }
    idx
}

fn word_backward_col_on_line(line: &str, start_col: usize, count: usize) -> usize {
    let chars: Vec<char> = line.chars().collect();
    let mut idx = start_col.min(chars.len());
    for _ in 0..count {
        while idx > 0 && char_class(chars[idx - 1]) == CharClass::Whitespace {
            idx -= 1;
        }
        if idx == 0 {
            break;
        }
        let cls = char_class(chars[idx - 1]);
        while idx > 0 && char_class(chars[idx - 1]) == cls {
            idx -= 1;
        }
    }
    idx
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

    use super::{CommentComposer, ComposerEvent, ComposerMode, VisualRange};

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

    fn ctrl_enter() -> KeyStroke {
        KeyStroke {
            modifiers: KeyModifiers {
                ctrl: true,
                alt: false,
                shift: false,
            },
            code: KeyCode::Enter,
        }
    }

    fn type_chars(composer: &mut CommentComposer, text: &str) {
        for ch in text.chars() {
            let stroke = if ch == ' ' {
                key(KeyCode::Space)
            } else {
                KeyStroke::char(ch)
            };
            assert_eq!(composer.handle_key_stroke(stroke), ComposerEvent::Continue);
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
        assert_eq!(composer.mode(), ComposerMode::Insert);
        assert_eq!(composer.anchor_label(), "src/auth.rs:L12-L12");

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

        // In Vim Insert mode, `Enter` inserts a newline and `Ctrl+S` saves.
        type_chars(&mut composer, "Check café");
        assert_eq!(
            composer.handle_key_stroke(key(KeyCode::Enter)),
            ComposerEvent::Continue
        );
        type_chars(&mut composer, "and add test");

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
    fn standard_mode_remains_modeless_with_enter_submit_and_single_esc_cancel() {
        let mut composer = CommentComposer::new(
            vec![CommentAnchor::Overall],
            EditorMode::Standard,
            Some((7, "Old note")),
        );
        assert_eq!(composer.editing_id(), Some(7));
        assert_eq!(composer.mode(), ComposerMode::Insert);
        assert_eq!(composer.mode_badge(), "STANDARD");
        assert_eq!(composer.body(), "Old note");

        assert_eq!(
            composer.handle_key_stroke(ctrl('d')),
            ComposerEvent::Delete { editing_id: 7 }
        );

        composer.handle_key_stroke(ctrl('u'));
        assert_eq!(
            composer.handle_key_stroke(key(KeyCode::Enter)),
            ComposerEvent::Delete { editing_id: 7 }
        );

        assert_eq!(
            composer.handle_key_stroke(key(KeyCode::Esc)),
            ComposerEvent::Cancel
        );
    }

    #[test]
    fn vim_core_motions_navigate_words_lines_and_bounds_with_utf8() {
        let initial = "  alpha beta_gamma(δ)\nsecond line\nthird";
        let mut c = CommentComposer::new(
            vec![CommentAnchor::Overall],
            EditorMode::Vim,
            Some((1, initial)),
        );
        assert_eq!(c.mode(), ComposerMode::Normal);
        assert_eq!(c.cursor(), (0, 0));

        // `^`, `$`, `0`, `h`, `l`
        c.handle_key_stroke(KeyStroke::char('^'));
        assert_eq!(c.cursor(), (0, 2)); // 'a' of alpha
        c.handle_key_stroke(KeyStroke::char('$'));
        assert_eq!(c.cursor(), (0, 20)); // ')'
        c.handle_key_stroke(KeyStroke::char('h'));
        assert_eq!(c.cursor(), (0, 19)); // 'δ'
        c.handle_key_stroke(KeyStroke::char('l'));
        assert_eq!(c.cursor(), (0, 20));
        c.handle_key_stroke(KeyStroke::char('0'));
        assert_eq!(c.cursor(), (0, 0));

        // `w`, `e`, `b` across words, punctuation, and newlines
        c.handle_key_stroke(KeyStroke::char('w'));
        assert_eq!(c.cursor(), (0, 2)); // alpha
        c.handle_key_stroke(KeyStroke::char('w'));
        assert_eq!(c.cursor(), (0, 8)); // beta_gamma
        c.handle_key_stroke(KeyStroke::char('w'));
        assert_eq!(c.cursor(), (0, 18)); // '('
        c.handle_key_stroke(KeyStroke::char('w'));
        assert_eq!(c.cursor(), (0, 19)); // 'δ'
        c.handle_key_stroke(KeyStroke::char('b'));
        assert_eq!(c.cursor(), (0, 18)); // '('
        c.handle_key_stroke(KeyStroke::char('b'));
        assert_eq!(c.cursor(), (0, 8)); // beta_gamma
        c.handle_key_stroke(KeyStroke::char('e'));
        assert_eq!(c.cursor(), (0, 17)); // 'a' at end of beta_gamma

        // `j`, `k`, `G`, `gg`, count prefixes
        c.handle_key_stroke(KeyStroke::char('G'));
        assert_eq!(c.cursor(), (2, 0));
        c.handle_key_stroke(KeyStroke::char('k'));
        assert_eq!(c.cursor(), (1, 0));
        c.handle_key_stroke(KeyStroke::char('g'));
        assert_eq!(c.pending_display().as_deref(), Some("g"));
        c.handle_key_stroke(KeyStroke::char('g'));
        assert_eq!(c.cursor(), (0, 2));
        c.handle_key_stroke(KeyStroke::char('2'));
        c.handle_key_stroke(KeyStroke::char('j'));
        assert_eq!(c.cursor(), (2, 2));
    }

    #[test]
    fn vim_insert_entry_commands_and_undo_redo_work_atomically() {
        let mut c = CommentComposer::new(
            vec![CommentAnchor::Overall],
            EditorMode::Vim,
            Some((1, "  hello")),
        );

        // `I` inserts at first non-whitespace
        c.handle_key_stroke(KeyStroke::char('I'));
        assert_eq!(c.mode(), ComposerMode::Insert);
        type_chars(&mut c, "say ");
        c.handle_key_stroke(key(KeyCode::Esc));
        assert_eq!(c.mode(), ComposerMode::Normal);
        assert_eq!(c.body(), "  say hello");

        // `A` appends at end of line
        c.handle_key_stroke(KeyStroke::char('A'));
        type_chars(&mut c, "!");
        c.handle_key_stroke(key(KeyCode::Esc));
        assert_eq!(c.body(), "  say hello!");

        // `o` opens below, `O` opens above
        c.handle_key_stroke(KeyStroke::char('o'));
        type_chars(&mut c, "bottom");
        c.handle_key_stroke(key(KeyCode::Esc));
        c.handle_key_stroke(KeyStroke::char('O'));
        type_chars(&mut c, "middle");
        c.handle_key_stroke(key(KeyCode::Esc));
        assert_eq!(c.body(), "  say hello!\nmiddle\nbottom");

        // `u` undoes each Insert session cleanly, `Ctrl+r` redoes
        c.handle_key_stroke(KeyStroke::char('u'));
        assert_eq!(c.body(), "  say hello!\nbottom");
        c.handle_key_stroke(KeyStroke::char('u'));
        assert_eq!(c.body(), "  say hello!");
        c.handle_key_stroke(ctrl('r'));
        assert_eq!(c.body(), "  say hello!\nbottom");
        c.handle_key_stroke(ctrl('r'));
        assert_eq!(c.body(), "  say hello!\nmiddle\nbottom");
    }

    #[test]
    fn vim_operators_x_dd_dw_d_cap_c_cap_cc_ciw_diw_yy_p() {
        let mut c = CommentComposer::new(
            vec![CommentAnchor::Overall],
            EditorMode::Vim,
            Some((1, "one two three\nkeep_me foo bar\nlast line")),
        );

        // `x` deletes char under cursor
        c.handle_key_stroke(KeyStroke::char('x'));
        assert_eq!(c.lines()[0], "ne two three");
        c.handle_key_stroke(KeyStroke::char('u'));
        assert_eq!(c.lines()[0], "one two three");

        // `dw` deletes word + trailing space
        c.handle_key_stroke(KeyStroke::char('d'));
        assert_eq!(c.pending_display().as_deref(), Some("d"));
        c.handle_key_stroke(KeyStroke::char('w'));
        assert_eq!(c.lines()[0], "two three");

        // `D` deletes to end of line
        c.handle_key_stroke(KeyStroke::char('w')); // onto "three"
        c.handle_key_stroke(KeyStroke::char('D'));
        assert_eq!(c.lines()[0], "two ");

        // `C` changes to end of line
        c.handle_key_stroke(KeyStroke::char('0'));
        c.handle_key_stroke(KeyStroke::char('C'));
        assert_eq!(c.mode(), ComposerMode::Insert);
        type_chars(&mut c, "first");
        c.handle_key_stroke(key(KeyCode::Esc));
        assert_eq!(c.lines()[0], "first");

        // `ciw` on middle of `keep_me` on row 1
        c.handle_key_stroke(KeyStroke::char('j'));
        c.handle_key_stroke(KeyStroke::char('l'));
        c.handle_key_stroke(KeyStroke::char('l'));
        c.handle_key_stroke(KeyStroke::char('c'));
        c.handle_key_stroke(KeyStroke::char('i'));
        assert_eq!(c.pending_display().as_deref(), Some("ci"));
        c.handle_key_stroke(KeyStroke::char('w'));
        assert_eq!(c.mode(), ComposerMode::Insert);
        type_chars(&mut c, "replaced");
        c.handle_key_stroke(key(KeyCode::Esc));
        assert_eq!(c.lines()[1], "replaced foo bar");

        // `diw` on `foo`
        c.handle_key_stroke(KeyStroke::char('w')); // onto `foo`
        c.handle_key_stroke(KeyStroke::char('d'));
        c.handle_key_stroke(KeyStroke::char('i'));
        c.handle_key_stroke(KeyStroke::char('w'));
        assert_eq!(c.lines()[1], "replaced  bar");

        // `yy` + `p` duplicates line below; `dd` removes it; `cc` replaces line
        c.handle_key_stroke(KeyStroke::char('y'));
        c.handle_key_stroke(KeyStroke::char('y'));
        c.handle_key_stroke(KeyStroke::char('p'));
        assert_eq!(c.lines().len(), 4);
        assert_eq!(c.lines()[2], "replaced  bar");

        c.handle_key_stroke(KeyStroke::char('d'));
        c.handle_key_stroke(KeyStroke::char('d'));
        assert_eq!(c.lines().len(), 3);

        c.handle_key_stroke(KeyStroke::char('c'));
        c.handle_key_stroke(KeyStroke::char('c'));
        assert_eq!(c.mode(), ComposerMode::Insert);
        type_chars(&mut c, "clean last");
        c.handle_key_stroke(key(KeyCode::Esc));
        assert_eq!(c.lines()[2], "clean last");
    }

    #[test]
    fn vim_visual_mode_supports_charwise_and_linewise_delete_change_yank() {
        let mut c = CommentComposer::new(
            vec![CommentAnchor::Overall],
            EditorMode::Vim,
            Some((1, "hello world\nsecond row\nthird row")),
        );

        // Charwise Visual `v` -> `e` -> `y` then `p`
        c.handle_key_stroke(KeyStroke::char('v'));
        assert_eq!(c.mode(), ComposerMode::Visual);
        c.handle_key_stroke(KeyStroke::char('e'));
        assert_eq!(
            c.visual_selection(),
            Some(VisualRange {
                start: (0, 0),
                end: (0, 4),
                linewise: false,
            })
        );
        c.handle_key_stroke(KeyStroke::char('y'));
        assert_eq!(c.mode(), ComposerMode::Normal);
        assert_eq!(c.visual_selection(), None);

        c.handle_key_stroke(KeyStroke::char('$'));
        c.handle_key_stroke(KeyStroke::char('p'));
        assert_eq!(c.lines()[0], "hello worldhello");

        // Charwise Visual `d` deletes exact span
        c.handle_key_stroke(KeyStroke::char('b'));
        c.handle_key_stroke(KeyStroke::char('v'));
        c.handle_key_stroke(KeyStroke::char('$'));
        c.handle_key_stroke(KeyStroke::char('d'));
        assert_eq!(c.lines()[0], "hello ");

        // Linewise Visual `V` + `j` + `c` replaces two lines
        c.handle_key_stroke(KeyStroke::char('j'));
        c.handle_key_stroke(KeyStroke::char('V'));
        assert_eq!(c.mode_badge(), "VISUAL LINE");
        c.handle_key_stroke(KeyStroke::char('j'));
        c.handle_key_stroke(KeyStroke::char('c'));
        assert_eq!(c.mode(), ComposerMode::Insert);
        type_chars(&mut c, "merged");
        c.handle_key_stroke(key(KeyCode::Esc));
        assert_eq!(c.body(), "hello \nmerged");
    }

    #[test]
    fn vim_save_cancel_ex_commands_and_editor_handoff_ergonomics() {
        let mut c = CommentComposer::new(vec![CommentAnchor::Overall], EditorMode::Vim, None);
        type_chars(&mut c, "Fix race condition");

        // `Ctrl+Enter` saves directly from Insert mode.
        assert!(matches!(
            c.handle_key_stroke(ctrl_enter()),
            ComposerEvent::Submit { ref body, .. } if body == "Fix race condition"
        ));

        // `Ctrl+E` triggers external editor handoff in any mode.
        assert_eq!(
            c.handle_key_stroke(ctrl('e')),
            ComposerEvent::OpenExternalEditor
        );

        // `Esc` from Insert returns to Normal and arms double-Esc; second `Esc` cancels.
        assert_eq!(
            c.handle_key_stroke(key(KeyCode::Esc)),
            ComposerEvent::Continue
        );
        assert_eq!(c.mode(), ComposerMode::Normal);
        assert!(c.is_esc_armed());
        assert_eq!(
            c.handle_key_stroke(key(KeyCode::Esc)),
            ComposerEvent::Cancel
        );

        // Any motion disarms double-Esc; `q` cancels immediately in Normal mode.
        let mut c2 = CommentComposer::new(
            vec![CommentAnchor::Overall],
            EditorMode::Vim,
            Some((2, "Existing")),
        );
        assert!(!c2.is_esc_armed());
        assert_eq!(
            c2.handle_key_stroke(KeyStroke::char('q')),
            ComposerEvent::Cancel
        );

        // Ex commands `:w`, `:wq`, `:q`, and unknown command feedback.
        let mut c3 = CommentComposer::new(
            vec![CommentAnchor::Overall],
            EditorMode::Vim,
            Some((3, "Ship after test")),
        );
        c3.handle_key_stroke(KeyStroke::char(':'));
        assert_eq!(c3.command_line(), Some(""));
        type_chars(&mut c3, "bogus");
        assert_eq!(
            c3.handle_key_stroke(key(KeyCode::Enter)),
            ComposerEvent::Continue
        );
        assert!(c3.feedback_message().unwrap().contains(":bogus"));

        c3.handle_key_stroke(KeyStroke::char(':'));
        type_chars(&mut c3, "wq");
        assert!(matches!(
            c3.handle_key_stroke(key(KeyCode::Enter)),
            ComposerEvent::Submit { editing_id: Some(3), ref body, .. } if body == "Ship after test"
        ));

        c3.handle_key_stroke(KeyStroke::char(':'));
        type_chars(&mut c3, "q");
        assert_eq!(
            c3.handle_key_stroke(key(KeyCode::Enter)),
            ComposerEvent::Cancel
        );

        // `Ctrl+C` cancels cleanly from any mode.
        assert_eq!(c3.handle_key_stroke(ctrl('c')), ComposerEvent::Cancel);
    }

    #[test]
    fn replace_body_records_undo_snapshot_and_handles_empty_buffers() {
        let mut c = CommentComposer::new(
            vec![CommentAnchor::Overall],
            EditorMode::Vim,
            Some((5, "before handoff")),
        );
        c.replace_body("line 1\nline 2");
        assert_eq!(c.mode(), ComposerMode::Normal);
        assert_eq!(c.body(), "line 1\nline 2");

        // Can undo the `$EDITOR` handoff replacement cleanly with `u`.
        c.handle_key_stroke(KeyStroke::char('u'));
        assert_eq!(c.body(), "before handoff");

        // Deleting on empty buffer never panics.
        let mut empty =
            CommentComposer::new(vec![CommentAnchor::Overall], EditorMode::Vim, Some((6, "")));
        for ch in ['x', 'D', 'w', 'b', 'e', 'p', 'P', 'u'] {
            assert_eq!(
                empty.handle_key_stroke(KeyStroke::char(ch)),
                ComposerEvent::Continue
            );
        }
        empty.handle_key_stroke(KeyStroke::char('d'));
        empty.handle_key_stroke(KeyStroke::char('d'));
        assert_eq!(empty.lines(), &[String::new()]);
    }

    #[test]
    fn vim_dual_counts_operator_line_targets_and_ctrl_e_pending_cleanup() {
        // `2d2w` multiplies counts (2 * 2 = 4 words), not base-10 concatenation (22).
        let mut c = CommentComposer::new(
            vec![CommentAnchor::Overall],
            EditorMode::Vim,
            Some((1, "w1 w2 w3 w4 w5 w6")),
        );
        c.handle_key_stroke(KeyStroke::char('2'));
        c.handle_key_stroke(KeyStroke::char('d'));
        assert_eq!(c.pending_display().as_deref(), Some("2d"));
        c.handle_key_stroke(KeyStroke::char('2'));
        assert_eq!(c.pending_display().as_deref(), Some("2d2"));
        c.handle_key_stroke(KeyStroke::char('w'));
        assert_eq!(c.body(), "w5 w6");

        // `d2G` deletes rows 0..=1 (leaving lines 3 and 4 intact), whereas `dG` deletes to end.
        let mut c2 = CommentComposer::new(
            vec![CommentAnchor::Overall],
            EditorMode::Vim,
            Some((2, "line1\nline2\nline3\nline4")),
        );
        c2.handle_key_stroke(KeyStroke::char('d'));
        c2.handle_key_stroke(KeyStroke::char('2'));
        c2.handle_key_stroke(KeyStroke::char('G'));
        assert_eq!(c2.body(), "line3\nline4");

        // `Ctrl+E` clears active `:` command line and pending operator/count cleanly.
        c2.handle_key_stroke(KeyStroke::char(':'));
        type_chars(&mut c2, "wq");
        assert_eq!(c2.command_line(), Some("wq"));
        assert_eq!(
            c2.handle_key_stroke(ctrl('e')),
            ComposerEvent::OpenExternalEditor
        );
        assert_eq!(c2.command_line(), None);

        c2.handle_key_stroke(KeyStroke::char('2'));
        c2.handle_key_stroke(KeyStroke::char('d'));
        assert_eq!(c2.pending_display().as_deref(), Some("2d"));
        assert_eq!(
            c2.handle_key_stroke(ctrl('e')),
            ComposerEvent::OpenExternalEditor
        );
        assert_eq!(c2.pending_display(), None);
    }
}
