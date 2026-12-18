//! Incremental in-diff search state machine and UTF-8-safe smartcase matcher for `diffvet-tui`.
//!
//! Supports forward (`/`) and backward (`\` or custom `[keybindings].search_backward`) live
//! incremental search across the active file diff, smartcase matching (case-insensitive for
//! all-lowercase queries, case-sensitive when any uppercase character is present), `n`/`N`
//! match navigation with numeric counts and wraparound, and `Esc` cancel/clear.

use diffvet_core::{KeyCode, KeyStroke};

use crate::state::DiffRow;

/// Direction of an in-diff search initiated via `/` or backward search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchDirection {
    /// Forward search (`/`).
    #[default]
    Forward,
    /// Backward search (`\` by default, keeping `?` conflict-free with Help).
    Backward,
}

impl SearchDirection {
    /// Prompt prefix rendered in the search status bar (`/` for forward, `?` for backward).
    #[must_use]
    pub const fn prompt_char(self) -> char {
        match self {
            Self::Forward => '/',
            Self::Backward => '?',
        }
    }
}

/// Which column side of a rendered diff row a [`SearchMatch`] belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchMatchSide {
    /// Unified single-column row, or symmetric context row appearing identically on both columns.
    #[default]
    Both,
    /// Left (old) column of a paired [`DiffRow::SplitLine`].
    Left,
    /// Right (new) column of a paired [`DiffRow::SplitLine`].
    Right,
}

/// A single matched byte span within a rendered [`DiffRow`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchMatch {
    /// Index into [`crate::DiffViewState::rows`].
    pub row_index: usize,
    /// Column side targeted by this match (`Both` for unified/context, `Left`/`Right` for split edits).
    pub side: SearchMatchSide,
    /// Inclusive UTF-8 byte start offset in the row's raw content/header string.
    pub start_byte: usize,
    /// Exclusive UTF-8 byte end offset in the row's raw content/header string.
    pub end_byte: usize,
}

/// Outcome of handling a keystroke while the inline search prompt is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchInputEvent {
    /// Prompt text changed; caller should recompute matches and jump incrementally.
    QueryChanged,
    /// Only the prompt edit cursor moved (or stroke was ignored).
    Noop,
    /// Reviewer pressed `Enter` to commit the search and return to diff navigation.
    Confirm,
    /// Reviewer cancelled search input (`Esc` or `Backspace` on an empty prompt).
    Cancel {
        /// Diff cursor row before search editing began.
        restore_cursor: usize,
        /// Diff vertical scroll offset before search editing began.
        restore_scroll: usize,
        /// Diff horizontal scroll offset before search editing began.
        restore_hscroll: usize,
    },
}

/// Interactive in-diff search state for the currently selected file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchState {
    editing: bool,
    direction: SearchDirection,
    query: String,
    edit_cursor: usize,
    matches: Vec<SearchMatch>,
    active_match: Option<usize>,
    wrapped: bool,
    origin_cursor: usize,
    origin_scroll: usize,
    origin_hscroll: usize,
    previous_committed: Option<(String, SearchDirection)>,
}

impl SearchState {
    /// Creates an empty, inactive [`SearchState`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` while the bottom inline search input bar is capturing keystrokes.
    #[must_use]
    pub const fn is_editing(&self) -> bool {
        self.editing
    }

    /// Returns `true` when a committed search query is active (`n`/`N` navigate matches,
    /// `Esc` clears highlights).
    #[must_use]
    pub fn is_active(&self) -> bool {
        !self.editing && !self.query.is_empty()
    }

    /// Returns `true` whenever search highlights should be rendered in the diff pane
    /// (both during live incremental typing and after committing with `Enter`).
    #[must_use]
    pub fn has_highlights(&self) -> bool {
        !self.query.is_empty()
    }

    /// Returns the active or in-progress search query string.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Returns the direction of the current search.
    #[must_use]
    pub const fn direction(&self) -> SearchDirection {
        self.direction
    }

    /// Returns the character-index edit cursor within [`Self::query`] while editing.
    #[must_use]
    pub const fn edit_cursor(&self) -> usize {
        self.edit_cursor
    }

    /// Returns all sorted matches in the currently selected file diff.
    #[must_use]
    pub fn matches(&self) -> &[SearchMatch] {
        &self.matches
    }

    /// Returns the 0-based index of the currently focused match in [`Self::matches`].
    #[must_use]
    pub const fn active_match_index(&self) -> Option<usize> {
        self.active_match
    }

    /// Returns the currently focused [`SearchMatch`], if any.
    #[must_use]
    pub fn active_match(&self) -> Option<SearchMatch> {
        self.active_match
            .and_then(|idx| self.matches.get(idx).copied())
    }

    /// Returns `true` when the most recent match jump wrapped across file boundaries.
    #[must_use]
    pub const fn wrapped(&self) -> bool {
        self.wrapped
    }

    /// Returns the saved cursor row from when inline search editing began.
    #[must_use]
    pub const fn origin_cursor(&self) -> usize {
        self.origin_cursor
    }

    /// Returns the saved vertical scroll offset from when inline search editing began.
    #[must_use]
    pub const fn origin_scroll(&self) -> usize {
        self.origin_scroll
    }

    /// Returns the saved horizontal scroll offset from when inline search editing began.
    #[must_use]
    pub const fn origin_horizontal_offset(&self) -> usize {
        self.origin_hscroll
    }

    /// Clears the active search query, matches, and highlight state.
    pub fn clear(&mut self) {
        self.editing = false;
        self.query.clear();
        self.edit_cursor = 0;
        self.matches.clear();
        self.active_match = None;
        self.wrapped = false;
        self.previous_committed = None;
    }

    /// Opens the inline search prompt in `direction`, capturing current viewport state for `Esc` cancel.
    pub fn begin(
        &mut self,
        direction: SearchDirection,
        origin_cursor: usize,
        origin_scroll: usize,
        origin_horizontal_offset: usize,
    ) {
        if !self.editing && !self.query.is_empty() {
            self.previous_committed = Some((self.query.clone(), self.direction));
        }
        self.editing = true;
        self.direction = direction;
        self.query.clear();
        self.edit_cursor = 0;
        self.matches.clear();
        self.active_match = None;
        self.wrapped = false;
        self.origin_cursor = origin_cursor;
        self.origin_scroll = origin_scroll;
        self.origin_hscroll = origin_horizontal_offset;
    }

    /// Processes a [`KeyStroke`] while the inline search input bar is active.
    pub fn handle_edit_stroke(&mut self, stroke: KeyStroke) -> SearchInputEvent {
        if stroke.modifiers.ctrl && !stroke.modifiers.alt && !stroke.modifiers.shift {
            return self.handle_ctrl_edit_stroke(stroke.code);
        }
        if !stroke.modifiers.is_empty() {
            return SearchInputEvent::Noop;
        }
        self.handle_unmodified_edit_code(stroke.code)
    }

    fn handle_unmodified_edit_code(&mut self, code: KeyCode) -> SearchInputEvent {
        match code {
            KeyCode::Esc => self.handle_cancel(),
            KeyCode::Enter => self.handle_confirm(),
            KeyCode::Backspace => self.handle_backspace(),
            KeyCode::Delete => self.handle_delete(),
            KeyCode::Left | KeyCode::Right | KeyCode::Home | KeyCode::End => {
                self.move_edit_cursor(code);
                SearchInputEvent::Noop
            }
            KeyCode::Space => self.insert_char(' '),
            KeyCode::Char(ch) if !ch.is_control() => self.insert_char(ch),
            _ => SearchInputEvent::Noop,
        }
    }

    fn handle_cancel(&mut self) -> SearchInputEvent {
        self.cancel_editing_state();
        SearchInputEvent::Cancel {
            restore_cursor: self.origin_cursor,
            restore_scroll: self.origin_scroll,
            restore_hscroll: self.origin_hscroll,
        }
    }

    fn handle_confirm(&mut self) -> SearchInputEvent {
        self.editing = false;
        if self.query.is_empty() {
            self.matches.clear();
            self.active_match = None;
            self.wrapped = false;
            self.previous_committed = None;
        } else {
            self.previous_committed = Some((self.query.clone(), self.direction));
        }
        SearchInputEvent::Confirm
    }

    fn move_edit_cursor(&mut self, code: KeyCode) {
        match code {
            KeyCode::Left => {
                self.edit_cursor = self.edit_cursor.saturating_sub(1);
            }
            KeyCode::Right => {
                let char_len = self.query.chars().count();
                self.edit_cursor = self.edit_cursor.saturating_add(1).min(char_len);
            }
            KeyCode::Home => self.edit_cursor = 0,
            KeyCode::End => self.edit_cursor = self.query.chars().count(),
            _ => {}
        }
    }

    fn handle_ctrl_edit_stroke(&mut self, code: KeyCode) -> SearchInputEvent {
        match code {
            KeyCode::Char('u') => {
                if self.query.is_empty() {
                    return SearchInputEvent::Noop;
                }
                self.query.clear();
                self.edit_cursor = 0;
                SearchInputEvent::QueryChanged
            }
            KeyCode::Char('w') => {
                if self.delete_prev_word() {
                    SearchInputEvent::QueryChanged
                } else {
                    SearchInputEvent::Noop
                }
            }
            KeyCode::Char('a') => {
                self.edit_cursor = 0;
                SearchInputEvent::Noop
            }
            KeyCode::Char('e') => {
                self.edit_cursor = self.query.chars().count();
                SearchInputEvent::Noop
            }
            _ => SearchInputEvent::Noop,
        }
    }

    fn handle_backspace(&mut self) -> SearchInputEvent {
        if self.query.is_empty() {
            self.cancel_editing_state();
            return SearchInputEvent::Cancel {
                restore_cursor: self.origin_cursor,
                restore_scroll: self.origin_scroll,
                restore_hscroll: self.origin_hscroll,
            };
        }
        if self.edit_cursor > 0 {
            let remove_idx = self.edit_cursor - 1;
            let byte_idx = char_to_byte_index(&self.query, remove_idx);
            self.query.remove(byte_idx);
            self.edit_cursor = remove_idx;
            return SearchInputEvent::QueryChanged;
        }
        SearchInputEvent::Noop
    }

    fn handle_delete(&mut self) -> SearchInputEvent {
        let char_len = self.query.chars().count();
        if self.edit_cursor < char_len {
            let byte_idx = char_to_byte_index(&self.query, self.edit_cursor);
            self.query.remove(byte_idx);
            return SearchInputEvent::QueryChanged;
        }
        SearchInputEvent::Noop
    }

    fn insert_char(&mut self, ch: char) -> SearchInputEvent {
        let byte_idx = char_to_byte_index(&self.query, self.edit_cursor);
        self.query.insert(byte_idx, ch);
        self.edit_cursor += 1;
        SearchInputEvent::QueryChanged
    }

    fn cancel_editing_state(&mut self) {
        self.editing = false;
        if let Some((prev_query, prev_dir)) = self.previous_committed.clone() {
            self.query = prev_query;
            self.direction = prev_dir;
            self.edit_cursor = self.query.chars().count();
        } else {
            self.query.clear();
            self.edit_cursor = 0;
            self.matches.clear();
            self.active_match = None;
            self.wrapped = false;
        }
    }

    fn delete_prev_word(&mut self) -> bool {
        if self.edit_cursor == 0 {
            return false;
        }
        let chars: Vec<char> = self.query.chars().collect();
        let mut new_pos = self.edit_cursor;
        while new_pos > 0 && chars[new_pos - 1].is_whitespace() {
            new_pos -= 1;
        }
        while new_pos > 0 && !chars[new_pos - 1].is_whitespace() {
            new_pos -= 1;
        }
        let start_byte = char_to_byte_index(&self.query, new_pos);
        let end_byte = char_to_byte_index(&self.query, self.edit_cursor);
        self.query.replace_range(start_byte..end_byte, "");
        self.edit_cursor = new_pos;
        true
    }

    /// Recomputes matches across `rows` and selects the nearest match from [`Self::origin_cursor`]
    /// in [`Self::direction`] (for live incremental search).
    pub fn recompute_incremental(&mut self, rows: &[DiffRow]) -> Option<SearchMatch> {
        self.matches = find_matches_in_rows(rows, &self.query);
        self.wrapped = false;
        if self.matches.is_empty() {
            self.active_match = None;
            return None;
        }
        let (idx, wrapped) = nearest_match_index(&self.matches, self.origin_cursor, self.direction);
        self.active_match = Some(idx);
        self.wrapped = wrapped;
        self.matches.get(idx).copied()
    }

    /// Refreshes cached matches after `rows` changed (e.g., file switch, hunk fold, context expand)
    /// without forcing a cursor jump.
    pub fn refresh_for_rows(&mut self, rows: &[DiffRow], current_row: usize) {
        if self.query.is_empty() {
            self.matches.clear();
            self.active_match = None;
            self.wrapped = false;
            return;
        }
        self.matches = find_matches_in_rows(rows, &self.query);
        self.wrapped = false;
        if self.matches.is_empty() {
            self.active_match = None;
            return;
        }
        let (idx, _) = nearest_match_index(&self.matches, current_row, self.direction);
        self.active_match = Some(idx);
    }

    /// Advances (`same_direction = true`, `n`) or reverses (`same_direction = false`, `N`) by
    /// `count` matches relative to the current active match or `current_row`.
    pub fn step(
        &mut self,
        same_direction: bool,
        count: usize,
        current_row: usize,
    ) -> Option<SearchMatch> {
        let len = self.matches.len();
        if len == 0 {
            self.active_match = None;
            self.wrapped = false;
            return None;
        }

        let steps = count.max(1);
        let forward = match self.direction {
            SearchDirection::Forward => same_direction,
            SearchDirection::Backward => !same_direction,
        };

        let on_active_row = self
            .active_match
            .and_then(|idx| self.matches.get(idx))
            .is_some_and(|m| m.row_index == current_row);

        let (target_idx, wrapped) = if on_active_row {
            let cur = self.active_match.unwrap_or(0);
            if forward {
                let next = (cur + (steps % len)) % len;
                let wrapped = cur + steps >= len;
                (next, wrapped)
            } else {
                let offset = steps % len;
                let next = (cur + len - offset) % len;
                let wrapped = steps > cur;
                (next, wrapped)
            }
        } else if forward {
            let first_after = self.matches.iter().position(|m| m.row_index > current_row);
            let (base, mut wrapped) = match first_after {
                Some(idx) => (idx, false),
                None => (0, true),
            };
            let extra = steps - 1;
            if base + extra >= len {
                wrapped = true;
            }
            ((base + (extra % len)) % len, wrapped)
        } else {
            let first_before = self.matches.iter().rposition(|m| m.row_index < current_row);
            let (base, mut wrapped) = match first_before {
                Some(idx) => (idx, false),
                None => (len - 1, true),
            };
            let extra = steps - 1;
            if extra > base {
                wrapped = true;
            }
            ((base + len - (extra % len)) % len, wrapped)
        };

        self.active_match = Some(target_idx);
        self.wrapped = wrapped;
        self.matches.get(target_idx).copied()
    }

    /// Returns `(matches_on_row, active_match_span_on_row)` in `O(log M)` via binary search.
    #[must_use]
    pub fn matches_for_row(&self, row_index: usize) -> (&[SearchMatch], Option<(usize, usize)>) {
        if self.matches.is_empty() {
            return (&[], None);
        }
        let start = self.matches.partition_point(|m| m.row_index < row_index);
        if start >= self.matches.len() || self.matches[start].row_index != row_index {
            return (&[], None);
        }
        let mut end = start + 1;
        while end < self.matches.len() && self.matches[end].row_index == row_index {
            end += 1;
        }
        let active_span = self
            .active_match
            .filter(|&idx| idx >= start && idx < end)
            .map(|idx| (self.matches[idx].start_byte, self.matches[idx].end_byte));
        (&self.matches[start..end], active_span)
    }

    /// Returns `(matches_for_side, active_match_span_for_side)` for a specific side (`Left` or
    /// `Right`) of a paired side-by-side row in `O(log M)` without allocating.
    #[must_use]
    pub fn matches_for_row_side(
        &self,
        row_index: usize,
        side: SearchMatchSide,
    ) -> (&[SearchMatch], Option<(usize, usize)>) {
        if self.matches.is_empty() {
            return (&[], None);
        }
        let row_start = self.matches.partition_point(|m| m.row_index < row_index);
        if row_start >= self.matches.len() || self.matches[row_start].row_index != row_index {
            return (&[], None);
        }
        let mut row_end = row_start + 1;
        while row_end < self.matches.len() && self.matches[row_end].row_index == row_index {
            row_end += 1;
        }

        // Within a single row, matches are either all `Both` (symmetric context/unified) or
        // contiguous `Left` matches followed by contiguous `Right` matches.
        if self.matches[row_start].side == SearchMatchSide::Both {
            let active_span = self
                .active_match
                .filter(|&idx| idx >= row_start && idx < row_end)
                .map(|idx| (self.matches[idx].start_byte, self.matches[idx].end_byte));
            return (&self.matches[row_start..row_end], active_span);
        }

        let mut split = row_start;
        while split < row_end && self.matches[split].side == SearchMatchSide::Left {
            split += 1;
        }
        let (seg_start, seg_end) = match side {
            SearchMatchSide::Left => (row_start, split),
            SearchMatchSide::Right => (split, row_end),
            SearchMatchSide::Both => (row_start, row_end),
        };
        if seg_start >= seg_end {
            return (&[], None);
        }
        let active_span = self
            .active_match
            .filter(|&idx| idx >= seg_start && idx < seg_end)
            .map(|idx| (self.matches[idx].start_byte, self.matches[idx].end_byte));
        (&self.matches[seg_start..seg_end], active_span)
    }
}

/// Finds all non-overlapping smartcase matches of `query` across `rows`.
///
/// Smartcase rule:
/// - All-lowercase queries match case-insensitively.
/// - Queries containing any uppercase character match case-sensitively.
#[must_use]
pub fn find_matches_in_rows(rows: &[DiffRow], query: &str) -> Vec<SearchMatch> {
    if query.is_empty() {
        return Vec::new();
    }

    let case_sensitive = query.chars().any(char::is_uppercase);
    let mut matches = Vec::new();

    for (row_index, row) in rows.iter().enumerate() {
        match row {
            DiffRow::DiffLine { content, .. }
            | DiffRow::ExpandedContext { content, .. }
            | DiffRow::ReindentedLine { content, .. } => {
                collect_row_matches(
                    row_index,
                    SearchMatchSide::Both,
                    content.as_str(),
                    query,
                    case_sensitive,
                    &mut matches,
                );
            }
            DiffRow::SplitLine { left, right, .. } => {
                let symmetric_context = matches!(
                    (left, right),
                    (Some(l), Some(r))
                        if l.kind == diffvet_core::DiffLineKind::Context
                            && r.kind == diffvet_core::DiffLineKind::Context
                            && l.content == r.content
                );
                if symmetric_context {
                    if let Some(r) = right {
                        collect_row_matches(
                            row_index,
                            SearchMatchSide::Both,
                            r.content.as_str(),
                            query,
                            case_sensitive,
                            &mut matches,
                        );
                    }
                } else {
                    if let Some(l) = left {
                        collect_row_matches(
                            row_index,
                            SearchMatchSide::Left,
                            l.content.as_str(),
                            query,
                            case_sensitive,
                            &mut matches,
                        );
                    }
                    if let Some(r) = right {
                        collect_row_matches(
                            row_index,
                            SearchMatchSide::Right,
                            r.content.as_str(),
                            query,
                            case_sensitive,
                            &mut matches,
                        );
                    }
                }
            }
            DiffRow::HunkHeader { header, .. } | DiffRow::GroupedHunkSeparator { header, .. } => {
                collect_row_matches(
                    row_index,
                    SearchMatchSide::Both,
                    header.as_str(),
                    query,
                    case_sensitive,
                    &mut matches,
                );
            }
            DiffRow::CollapsedReindented { .. }
            | DiffRow::InlineFinding { .. }
            | DiffRow::InlineComment { .. }
            | DiffRow::Notice(_) => {}
        }
    }

    matches
}

fn collect_row_matches(
    row_index: usize,
    side: SearchMatchSide,
    text: &str,
    query: &str,
    case_sensitive: bool,
    out: &mut Vec<SearchMatch>,
) {
    if case_sensitive {
        collect_case_sensitive_matches(row_index, side, text, query, out);
    } else if query.is_ascii() {
        collect_ascii_case_insensitive_matches(row_index, side, text, query, out);
    } else {
        collect_unicode_case_insensitive_matches(row_index, side, text, query, out);
    }
}

fn collect_case_sensitive_matches(
    row_index: usize,
    side: SearchMatchSide,
    text: &str,
    query: &str,
    out: &mut Vec<SearchMatch>,
) {
    let mut offset = 0usize;
    while offset <= text.len() {
        let Some(found) = text[offset..].find(query) else {
            break;
        };
        let start_byte = offset + found;
        let end_byte = start_byte + query.len();
        out.push(SearchMatch {
            row_index,
            side,
            start_byte,
            end_byte,
        });
        offset = end_byte;
    }
}

fn collect_ascii_case_insensitive_matches(
    row_index: usize,
    side: SearchMatchSide,
    text: &str,
    query: &str,
    out: &mut Vec<SearchMatch>,
) {
    let bytes = text.as_bytes();
    let qbytes = query.as_bytes();
    let qlen = qbytes.len();
    if qlen == 0 || bytes.len() < qlen {
        return;
    }
    let mut i = 0usize;
    while i + qlen <= bytes.len() {
        if bytes[i..i + qlen].eq_ignore_ascii_case(qbytes) {
            out.push(SearchMatch {
                row_index,
                side,
                start_byte: i,
                end_byte: i + qlen,
            });
            i += qlen;
        } else {
            i += 1;
        }
    }
}

fn collect_unicode_case_insensitive_matches(
    row_index: usize,
    side: SearchMatchSide,
    text: &str,
    query: &str,
    out: &mut Vec<SearchMatch>,
) {
    let query_lower: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    if query_lower.is_empty() {
        return;
    }

    let mut lowered: Vec<(char, usize, usize)> = Vec::with_capacity(text.len());
    for (byte_start, ch) in text.char_indices() {
        let byte_end = byte_start + ch.len_utf8();
        for lower_ch in ch.to_lowercase() {
            lowered.push((lower_ch, byte_start, byte_end));
        }
    }

    let qlen = query_lower.len();
    let mut i = 0usize;
    while i + qlen <= lowered.len() {
        let matched = query_lower
            .iter()
            .enumerate()
            .all(|(k, &qch)| lowered[i + k].0 == qch);
        if matched {
            let start_byte = lowered[i].1;
            let end_byte = lowered[i + qlen - 1].2;
            out.push(SearchMatch {
                row_index,
                side,
                start_byte,
                end_byte,
            });
            i += qlen;
            // Ensure subsequent matches cannot start inside an already-matched multi-char
            // Unicode lowercase expansion (e.g., `İ` -> `i\u{0307}`).
            while i < lowered.len() && lowered[i].1 < end_byte {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
}

fn nearest_match_index(
    matches: &[SearchMatch],
    origin_row: usize,
    direction: SearchDirection,
) -> (usize, bool) {
    match direction {
        SearchDirection::Forward => {
            if let Some(idx) = matches.iter().position(|m| m.row_index >= origin_row) {
                (idx, false)
            } else {
                (0, true)
            }
        }
        SearchDirection::Backward => {
            if let Some(idx) = matches.iter().rposition(|m| m.row_index <= origin_row) {
                (idx, false)
            } else {
                (matches.len() - 1, true)
            }
        }
    }
}

fn char_to_byte_index(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(byte_idx, _)| byte_idx)
}

#[cfg(test)]
mod tests {
    use diffvet_core::{DiffLineKind, KeyCode, KeyModifiers, KeyStroke};

    use crate::state::DiffRow;

    use super::{
        SearchDirection, SearchInputEvent, SearchMatch, SearchMatchSide, SearchState,
        find_matches_in_rows,
    };

    fn diff_line(content: &str) -> DiffRow {
        DiffRow::DiffLine {
            hunk_index: 0,
            line_index: 0,
            kind: DiffLineKind::Added,
            old_line_no: None,
            new_line_no: Some(1),
            content: content.to_owned(),
        }
    }

    #[test]
    fn smartcase_and_unicode_matching_produces_valid_utf8_byte_spans() {
        let rows = vec![
            diff_line("fn verify_Token(token: &str) {"),
            diff_line("    let café = \"CAFÉ\";"),
            diff_line("    let repeat = \"aaaa\";"),
        ];

        // Lowercase query is case-insensitive.
        let lower = find_matches_in_rows(&rows, "token");
        assert_eq!(lower.len(), 2);
        assert_eq!(
            lower[0],
            SearchMatch {
                row_index: 0,
                side: SearchMatchSide::Both,
                start_byte: 10,
                end_byte: 15,
            }
        );
        assert_eq!(
            lower[1],
            SearchMatch {
                row_index: 0,
                side: SearchMatchSide::Both,
                start_byte: 16,
                end_byte: 21,
            }
        );

        // Uppercase query switches to case-sensitive smartcase.
        let upper = find_matches_in_rows(&rows, "Token");
        assert_eq!(upper.len(), 1);
        assert_eq!(upper[0].start_byte, 10);

        // Unicode case-insensitive match lands on exact UTF-8 byte offsets.
        let unicode = find_matches_in_rows(&rows, "café");
        assert_eq!(unicode.len(), 2);
        if let DiffRow::DiffLine { content, .. } = &rows[1] {
            assert_eq!(&content[unicode[0].start_byte..unicode[0].end_byte], "café");
            assert_eq!(&content[unicode[1].start_byte..unicode[1].end_byte], "CAFÉ");
        }

        // Non-overlapping matches on repeated characters.
        let repeated = find_matches_in_rows(&rows, "aa");
        assert_eq!(repeated.len(), 2);
        assert_eq!(repeated[0].end_byte, repeated[1].start_byte);

        // Multi-char Unicode lowercase expansion (`İ` -> `i\u{0307}`) never yields overlapping byte spans.
        let unicode_rows = vec![diff_line("İİ")];
        let combining = find_matches_in_rows(&unicode_rows, "\u{0307}");
        assert_eq!(combining.len(), 2);
        assert!(combining[0].end_byte <= combining[1].start_byte);
    }

    #[test]
    fn incremental_edit_and_match_navigation_support_forward_backward_counts_and_wrap() {
        let rows = vec![
            diff_line("alpha one"),
            diff_line("beta"),
            diff_line("alpha two alpha three"),
            diff_line("gamma"),
            diff_line("alpha four"),
        ];

        let mut search = SearchState::new();
        search.begin(SearchDirection::Forward, 1, 0, 0);
        for ch in "alpha".chars() {
            assert_eq!(
                search.handle_edit_stroke(KeyStroke::char(ch)),
                SearchInputEvent::QueryChanged
            );
        }
        let first = search.recompute_incremental(&rows).unwrap();
        assert_eq!(first.row_index, 2);
        assert_eq!(search.active_match_index(), Some(1));
        assert!(!search.wrapped());

        // Confirm with Enter.
        assert_eq!(
            search.handle_edit_stroke(KeyStroke {
                modifiers: KeyModifiers::NONE,
                code: KeyCode::Enter,
            }),
            SearchInputEvent::Confirm
        );
        assert!(search.is_active());

        // Step forward (`n`) moves to second match on row 2, then row 4, then wraps to row 0.
        let m2 = search.step(true, 1, 2).unwrap();
        assert_eq!(m2.row_index, 2);
        assert_eq!(search.active_match_index(), Some(2));
        assert!(!search.wrapped());

        let m3 = search.step(true, 1, 2).unwrap();
        assert_eq!(m3.row_index, 4);
        assert_eq!(search.active_match_index(), Some(3));

        let wrapped = search.step(true, 1, 4).unwrap();
        assert_eq!(wrapped.row_index, 0);
        assert_eq!(search.active_match_index(), Some(0));
        assert!(search.wrapped());

        // Count prefix `2n` jumps two matches forward (0 -> 2).
        let jumped = search.step(true, 2, 0).unwrap();
        assert_eq!(jumped.row_index, 2);
        assert_eq!(search.active_match_index(), Some(2));

        // Reverse (`N`) steps back to match 1.
        let prev = search.step(false, 1, 2).unwrap();
        assert_eq!(prev.row_index, 2);
        assert_eq!(search.active_match_index(), Some(1));

        // Backward search reverses `n` / `N` semantics cleanly.
        search.begin(SearchDirection::Backward, 3, 0, 0);
        for ch in "alpha".chars() {
            search.handle_edit_stroke(KeyStroke::char(ch));
        }
        let bfirst = search.recompute_incremental(&rows).unwrap();
        assert_eq!(bfirst.row_index, 2);
        assert_eq!(search.active_match_index(), Some(2));
        search.handle_edit_stroke(KeyStroke {
            modifiers: KeyModifiers::NONE,
            code: KeyCode::Enter,
        });
        let bnext = search.step(true, 1, 2).unwrap();
        assert_eq!(search.active_match_index(), Some(1));
        assert_eq!(bnext.row_index, 2);
    }

    #[test]
    fn cancel_restores_origin_and_prior_committed_search() {
        let rows = vec![diff_line("foo"), diff_line("bar"), diff_line("baz")];
        let mut search = SearchState::new();
        search.begin(SearchDirection::Forward, 0, 0, 0);
        for ch in "bar".chars() {
            search.handle_edit_stroke(KeyStroke::char(ch));
        }
        search.recompute_incremental(&rows);
        search.handle_edit_stroke(KeyStroke {
            modifiers: KeyModifiers::NONE,
            code: KeyCode::Enter,
        });
        assert_eq!(search.query(), "bar");

        // Start a new search then cancel via Esc -> restores prior committed query and origin.
        search.begin(SearchDirection::Forward, 1, 0, 4);
        search.handle_edit_stroke(KeyStroke::char('z'));
        let ev = search.handle_edit_stroke(KeyStroke {
            modifiers: KeyModifiers::NONE,
            code: KeyCode::Esc,
        });
        assert_eq!(
            ev,
            SearchInputEvent::Cancel {
                restore_cursor: 1,
                restore_scroll: 0,
                restore_hscroll: 4,
            }
        );
        assert!(!search.is_editing());
        assert_eq!(search.query(), "bar");
    }
}
