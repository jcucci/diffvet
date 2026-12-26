//! Lightweight inline/modal comment composer overlay (`c`).
//!
//! Renders the active anchor scope pills (`Line` / `Hunk` / `File` / `Overall`), the exact
//! `path:Lstart-Lend` coordinate badge, unmistakable Vim/Standard mode indicators
//! (`NORMAL` / `INSERT` / `VISUAL` / `STANDARD`), mode-aware cursor & visual selection styling,
//! Ex command-line prompt (`:w`/`:wq`/`:q`), and clear save/cancel/`$EDITOR` hints in both the
//! modal border and footer.

use diffvet_core::{EditorMode, ThemeToken};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::composer::{
    CommentComposer, ComposerMode, VisualRange, anchor_kind_label, format_anchor_badge,
};
use crate::state::AppState;
use crate::theme::ResolvedTheme;
use crate::ui::{border_type, centered_rect, display_width, sanitize_display_text, truncate_right};

/// Renders the centered comment composer modal over `area`.
pub fn render(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let Some(composer) = state.comment_composer() else {
        return;
    };

    let popup_area = centered_rect(area, 76, 48);
    if popup_area.width < 16 || popup_area.height < 8 {
        return;
    }

    let theme = state.theme();
    let action_title = if composer.editing_id().is_some() {
        " Edit Comment "
    } else {
        " Add Comment "
    };
    let mode_style = mode_badge_style(composer, theme);
    let title_line = Line::from(vec![
        Span::styled(action_title, theme.accent_bold_style()),
        Span::styled(format!("[{}] ", composer.mode_badge()), mode_style),
    ]);

    let bottom_hint = border_bottom_hint(composer, usize::from(popup_area.width));
    let mut block = Block::default()
        .title(title_line)
        .borders(Borders::ALL)
        .border_type(border_type(state.config().ui.border_style))
        .border_style(theme.border_style(true))
        .style(theme.base_style());

    if let Some(pending) = composer.pending_display() {
        block = block.title(
            Line::from(Span::styled(
                format!(" {pending} "),
                Style::default()
                    .fg(theme.color(ThemeToken::SmellWarn))
                    .add_modifier(Modifier::BOLD),
            ))
            .alignment(Alignment::Right),
        );
    }

    if !bottom_hint.is_empty() {
        block = block.title_bottom(
            Line::from(Span::styled(bottom_hint, theme.muted_style())).alignment(Alignment::Center),
        );
    }

    let inner = block.inner(popup_area);
    frame.render_widget(Clear, popup_area);
    frame.render_widget(block, popup_area);

    if inner.width < 6 || inner.height < 4 {
        return;
    }

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(2),
            Constraint::Length(1),
        ])
        .split(inner);

    render_scope_header(frame, sections[0], composer, theme);
    render_editor_buffer(frame, sections[1], composer, theme);
    render_footer_hints(frame, sections[2], composer, theme);
}

fn mode_badge_style(composer: &CommentComposer, theme: &ResolvedTheme) -> Style {
    let color = match composer.editor_mode() {
        EditorMode::Vim => match composer.mode() {
            ComposerMode::Normal => theme.color(ThemeToken::Accent),
            ComposerMode::Insert => theme.color(ThemeToken::Approved),
            ComposerMode::Visual => theme.color(ThemeToken::SmellWarn),
        },
        EditorMode::Standard | _ => theme.color(ThemeToken::Accent),
    };
    Style::default().fg(color).add_modifier(Modifier::BOLD)
}

fn border_bottom_hint(composer: &CommentComposer, popup_width: usize) -> String {
    let budget = popup_width.saturating_sub(4);
    if budget < 14 {
        return String::new();
    }
    let full = match composer.editor_mode() {
        EditorMode::Vim => " Ctrl+S/:wq Save · q/Esc×2 Cancel · Ctrl+E $EDITOR ",
        EditorMode::Standard | _ => " Enter/Ctrl+S Save · Esc Cancel · Ctrl+E $EDITOR ",
    };
    if display_width(full) <= budget {
        return full.to_owned();
    }
    let compact = match composer.editor_mode() {
        EditorMode::Vim => " Ctrl+S Save · q/Esc×2 Cancel ",
        EditorMode::Standard | _ => " Enter Save · Esc Cancel ",
    };
    if display_width(compact) <= budget {
        compact.to_owned()
    } else {
        truncate_right(compact, budget)
    }
}

fn render_scope_header(
    frame: &mut Frame<'_>,
    area: Rect,
    composer: &CommentComposer,
    theme: &ResolvedTheme,
) {
    let mut scope_spans = vec![Span::styled(" Scope: ", theme.muted_style())];
    for (idx, option) in composer.anchor_options().iter().enumerate() {
        if idx > 0 {
            scope_spans.push(Span::raw(" "));
        }
        let label = format!(" {} ", anchor_kind_label(option));
        let style = if idx == composer.selected_anchor_index() {
            theme.selection_style()
        } else {
            theme.muted_style()
        };
        scope_spans.push(Span::styled(label, style));
    }
    scope_spans.push(Span::styled("  ", theme.muted_style()));
    scope_spans.push(Span::styled(
        format!("[{}]", composer.mode_badge()),
        mode_badge_style(composer, theme),
    ));

    let anchor_text = sanitize_display_text(&format_anchor_badge(composer.anchor()));
    let anchor_budget = usize::from(area.width).saturating_sub(10);
    let anchor_line = Line::from(vec![
        Span::styled(" Anchor: ", theme.muted_style()),
        Span::styled(
            truncate_right(&anchor_text, anchor_budget),
            theme.accent_bold_style(),
        ),
    ]);

    frame.render_widget(
        Paragraph::new(vec![Line::from(scope_spans), anchor_line]).style(theme.base_style()),
        area,
    );
}

fn render_editor_buffer(
    frame: &mut Frame<'_>,
    area: Rect,
    composer: &CommentComposer,
    theme: &ResolvedTheme,
) {
    let input_block = Block::default()
        .borders(Borders::TOP | Borders::BOTTOM)
        .border_style(theme.border_style(false))
        .style(theme.base_style());
    let input_inner = input_block.inner(area);
    frame.render_widget(input_block, area);

    if input_inner.width == 0 || input_inner.height == 0 {
        return;
    }

    let (cursor_row, cursor_col) = composer.cursor();
    let visible_height = usize::from(input_inner.height);
    let scroll_row = cursor_row.saturating_sub(visible_height.saturating_sub(1));
    let max_line_width = usize::from(input_inner.width).saturating_sub(2);
    let visual = composer.visual_selection();
    let lines = composer.lines();

    let mut rendered = Vec::with_capacity(visible_height);

    if lines.len() == 1 && lines[0].is_empty() {
        rendered.push(render_empty_placeholder(composer, max_line_width, theme));
    } else {
        for (idx, raw_line) in lines
            .iter()
            .enumerate()
            .skip(scroll_row)
            .take(visible_height)
        {
            let selection_cols = visual_cols_for_row(idx, raw_line, visual);
            if idx == cursor_row {
                rendered.push(render_cursor_line(
                    raw_line,
                    cursor_col,
                    selection_cols,
                    composer,
                    max_line_width,
                    theme,
                ));
            } else if let Some((sel_start, sel_end)) = selection_cols {
                rendered.push(render_visual_line(
                    raw_line,
                    sel_start,
                    sel_end,
                    max_line_width,
                    theme,
                ));
            } else {
                let sanitized = sanitize_display_text(raw_line);
                rendered.push(Line::from(vec![
                    Span::raw(" "),
                    Span::styled(
                        truncate_right(&sanitized, max_line_width),
                        theme.text_style(),
                    ),
                ]));
            }
        }
    }

    frame.render_widget(
        Paragraph::new(rendered).style(theme.base_style()),
        input_inner,
    );
}

fn render_empty_placeholder(
    composer: &CommentComposer,
    max_width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let (cursor_glyph, cursor_style, placeholder) = match composer.editor_mode() {
        EditorMode::Vim => match composer.mode() {
            ComposerMode::Insert => (
                "▎",
                Style::default()
                    .fg(theme.color(ThemeToken::Approved))
                    .add_modifier(Modifier::BOLD),
                "Type review feedback for the agent…",
            ),
            ComposerMode::Normal => (
                "█",
                theme.accent_bold_style(),
                "Press i to insert, or Ctrl+E for $EDITOR…",
            ),
            ComposerMode::Visual => (
                "█",
                theme.search_current_match_style(),
                "Visual mode (Esc for Normal)",
            ),
        },
        EditorMode::Standard | _ => (
            "▎",
            theme.accent_bold_style(),
            "Type review feedback for the agent…",
        ),
    };

    Line::from(vec![
        Span::raw(" "),
        Span::styled(cursor_glyph, cursor_style),
        Span::styled(
            truncate_right(placeholder, max_width.saturating_sub(1)),
            theme.muted_style(),
        ),
    ])
}

/// Returns inclusive raw char column bounds `(start_col, end_col)` selected on `row`, if any.
fn visual_cols_for_row(
    row: usize,
    raw_line: &str,
    visual: Option<VisualRange>,
) -> Option<(usize, usize)> {
    let range = visual?;
    if row < range.start.0 || row > range.end.0 {
        return None;
    }
    let last_col = raw_line.chars().count().saturating_sub(1);
    if range.linewise {
        return Some((0, last_col));
    }
    let col_start = if row == range.start.0 {
        range.start.1
    } else {
        0
    };
    let col_end = if row == range.end.0 {
        range.end.1
    } else {
        last_col
    };
    Some((col_start.min(last_col), col_end.min(last_col)))
}

struct SanitizedLine {
    chars: Vec<char>,
    /// Starting sanitized char index for each raw char index (plus trailing `chars.len()`).
    raw_to_sanitized: Vec<usize>,
}

fn sanitize_with_mapping(raw_line: &str) -> SanitizedLine {
    let mut chars = Vec::with_capacity(raw_line.len());
    let mut raw_to_sanitized = Vec::with_capacity(raw_line.chars().count() + 1);
    for ch in raw_line.chars() {
        raw_to_sanitized.push(chars.len());
        if ch == '\t' {
            chars.extend([' ', ' ', ' ', ' ']);
        } else if !ch.is_control() {
            chars.push(ch);
        }
    }
    raw_to_sanitized.push(chars.len());
    SanitizedLine {
        chars,
        raw_to_sanitized,
    }
}

impl SanitizedLine {
    fn map_col(&self, raw_col: usize) -> usize {
        self.raw_to_sanitized
            .get(raw_col)
            .copied()
            .unwrap_or(self.chars.len())
    }

    fn map_inclusive_end(&self, raw_end: usize) -> usize {
        // Exclusive end of raw char `raw_end` minus 1 (handles 4-space tab expansion).
        let next_start = self
            .raw_to_sanitized
            .get(raw_end.saturating_add(1))
            .copied()
            .unwrap_or(self.chars.len());
        next_start.saturating_sub(1)
    }
}

fn render_visual_line(
    raw_line: &str,
    raw_sel_start: usize,
    raw_sel_end: usize,
    max_width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let mapped = sanitize_with_mapping(raw_line);
    if mapped.chars.is_empty() {
        return Line::from(vec![
            Span::raw(" "),
            Span::styled(" ", theme.search_match_style()),
        ]);
    }
    let sel_start = mapped.map_col(raw_sel_start);
    let sel_end = mapped.map_inclusive_end(raw_sel_end);
    let budget = max_width.max(1);

    let mut before = String::new();
    let mut selected = String::new();
    let mut after = String::new();
    let mut used = 0usize;

    for (idx, &ch) in mapped.chars.iter().enumerate() {
        let w = crate::ui::char_display_width(ch).max(1);
        if used.saturating_add(w) > budget {
            break;
        }
        if idx < sel_start {
            before.push(ch);
        } else if idx <= sel_end {
            selected.push(ch);
        } else {
            after.push(ch);
        }
        used = used.saturating_add(w);
    }

    let mut spans = vec![Span::raw(" ")];
    if !before.is_empty() {
        spans.push(Span::styled(before, theme.text_style()));
    }
    if !selected.is_empty() {
        spans.push(Span::styled(selected, theme.search_match_style()));
    }
    if !after.is_empty() {
        spans.push(Span::styled(after, theme.text_style()));
    }
    Line::from(spans)
}

fn render_cursor_line(
    raw_line: &str,
    raw_cursor_col: usize,
    selection_cols: Option<(usize, usize)>,
    composer: &CommentComposer,
    max_width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let mapped = sanitize_with_mapping(raw_line);
    let budget = max_width.max(1);
    let col = mapped.map_col(raw_cursor_col).min(mapped.chars.len());
    let window_start = compute_horizontal_window_start(&mapped.chars, col, budget);

    let is_bar_cursor =
        composer.editor_mode() == EditorMode::Standard || composer.mode() == ComposerMode::Insert;

    if is_bar_cursor {
        return render_bar_cursor_line(&mapped.chars, col, window_start, budget, composer, theme);
    }

    let mapped_selection =
        selection_cols.map(|(s, e)| (mapped.map_col(s), mapped.map_inclusive_end(e)));
    let cursor_style = if composer.mode() == ComposerMode::Visual {
        theme.search_current_match_style()
    } else {
        theme.selection_style()
    };

    let mut spans = vec![Span::raw(" ")];
    let mut used = 0usize;
    let mut rendered_cursor = false;

    for (idx, &ch) in mapped.chars.iter().enumerate().skip(window_start) {
        let w = crate::ui::char_display_width(ch).max(1);
        if used.saturating_add(w) > budget {
            break;
        }
        let style = if idx == col {
            rendered_cursor = true;
            cursor_style
        } else if mapped_selection.is_some_and(|(s, e)| idx >= s && idx <= e) {
            theme.search_match_style()
        } else {
            theme.text_style()
        };
        push_styled_char(&mut spans, ch, style);
        used = used.saturating_add(w);
    }

    if !rendered_cursor {
        spans.push(Span::styled("█", cursor_style));
    }

    Line::from(spans)
}

fn render_bar_cursor_line(
    chars: &[char],
    col: usize,
    window_start: usize,
    budget: usize,
    composer: &CommentComposer,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let bar_style = if composer.editor_mode() == EditorMode::Vim {
        Style::default()
            .fg(theme.color(ThemeToken::Approved))
            .add_modifier(Modifier::BOLD)
    } else {
        theme.accent_bold_style()
    };

    let mut before = String::new();
    let mut after = String::new();
    let mut used = 0usize;
    let text_budget = budget.saturating_sub(1);

    for (idx, &ch) in chars.iter().enumerate().skip(window_start) {
        let w = crate::ui::char_display_width(ch).max(1);
        if used.saturating_add(w) > text_budget {
            break;
        }
        if idx < col {
            before.push(ch);
        } else {
            after.push(ch);
        }
        used = used.saturating_add(w);
    }

    let mut spans = vec![Span::raw(" ")];
    if !before.is_empty() {
        spans.push(Span::styled(before, theme.text_style()));
    }
    spans.push(Span::styled("▎", bar_style));
    if !after.is_empty() {
        spans.push(Span::styled(after, theme.text_style()));
    }
    Line::from(spans)
}

fn push_styled_char(spans: &mut Vec<Span<'static>>, ch: char, style: Style) {
    if let Some(last) = spans.last_mut() {
        if last.style == style {
            last.content.to_mut().push(ch);
            return;
        }
    }
    spans.push(Span::styled(ch.to_string(), style));
}

fn compute_horizontal_window_start(chars: &[char], cursor_col: usize, budget: usize) -> usize {
    let cursor_w = chars
        .get(cursor_col)
        .map_or(1, |&ch| crate::ui::char_display_width(ch).max(1));
    let before_budget = budget.saturating_sub(cursor_w);

    let mut used = 0usize;
    let mut start = cursor_col;
    while start > 0 {
        let ch = chars[start - 1];
        let w = crate::ui::char_display_width(ch).max(1);
        if used.saturating_add(w) > before_budget {
            break;
        }
        used = used.saturating_add(w);
        start -= 1;
    }
    start
}

fn render_footer_hints(
    frame: &mut Frame<'_>,
    area: Rect,
    composer: &CommentComposer,
    theme: &ResolvedTheme,
) {
    let width = usize::from(area.width);
    if width == 0 {
        return;
    }

    if let Some(cmd) = composer.command_line() {
        let sanitized = sanitize_display_text(cmd);
        let cmd_line = Line::from(vec![
            Span::raw(" "),
            Span::styled(":", theme.accent_bold_style()),
            Span::styled(
                truncate_right(&sanitized, width.saturating_sub(24).max(4)),
                theme.text_style(),
            ),
            Span::styled("▎", theme.accent_bold_style()),
            Span::styled("  Enter run · Esc normal", theme.muted_style()),
        ]);
        frame.render_widget(Paragraph::new(cmd_line).style(theme.base_style()), area);
        return;
    }

    if let Some(msg) = composer.feedback_message() {
        let warn_style = Style::default()
            .fg(theme.color(ThemeToken::SmellWarn))
            .add_modifier(Modifier::BOLD);
        let line = Line::from(vec![
            Span::raw(" "),
            Span::styled(
                truncate_right(&sanitize_display_text(msg), width.saturating_sub(1)),
                warn_style,
            ),
        ]);
        frame.render_widget(Paragraph::new(line).style(theme.base_style()), area);
        return;
    }

    if composer.editor_mode() == EditorMode::Vim && composer.is_esc_armed() {
        let warn_style = Style::default()
            .fg(theme.color(ThemeToken::SmellWarn))
            .add_modifier(Modifier::BOLD);
        let prompt = truncate_right(
            "Press Esc again (or q / :q) to cancel · Ctrl+S / :wq to save",
            width.saturating_sub(1),
        );
        let line = Line::from(vec![Span::raw(" "), Span::styled(prompt, warn_style)]);
        frame.render_widget(Paragraph::new(line).style(theme.base_style()), area);
        return;
    }

    let pairs = modal_footer_hint_pairs(composer);
    let mut spans = vec![Span::raw(" ")];
    let mut used = 1usize;

    for (idx, (keys, label)) in pairs.iter().enumerate() {
        let sep = if idx == 0 { "" } else { " · " };
        let piece_len = display_width(sep) + display_width(keys) + 1 + display_width(label);
        if used.saturating_add(piece_len) > width {
            break;
        }
        if !sep.is_empty() {
            spans.push(Span::styled(sep, theme.muted_style()));
        }
        spans.push(Span::styled(*keys, theme.accent_bold_style()));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(*label, theme.muted_style()));
        used = used.saturating_add(piece_len);
    }

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(theme.base_style()),
        area,
    );
}

fn modal_footer_hint_pairs(composer: &CommentComposer) -> Vec<(&'static str, &'static str)> {
    let mut pairs: Vec<(&'static str, &'static str)> = match composer.editor_mode() {
        EditorMode::Vim => match composer.mode() {
            ComposerMode::Normal => vec![
                ("i/a", "insert"),
                ("v", "visual"),
                ("Ctrl+S/:wq", "save"),
                ("q/Esc×2", "cancel"),
                ("Ctrl+E", "$EDITOR"),
                ("u/Ctrl+R", "undo"),
                ("Tab", "scope"),
            ],
            ComposerMode::Insert => vec![
                ("Esc", "normal"),
                ("Ctrl+S", "save"),
                ("Ctrl+E", "$EDITOR"),
                ("Tab", "scope"),
                ("Ctrl+C", "cancel"),
            ],
            ComposerMode::Visual => vec![
                ("d/c/y", "operate"),
                ("Esc", "normal"),
                ("Ctrl+S", "save"),
                ("Ctrl+E", "$EDITOR"),
                ("Ctrl+C", "cancel"),
            ],
        },
        EditorMode::Standard | _ => vec![
            ("Enter/Ctrl+S", "save"),
            ("Esc", "cancel"),
            ("Ctrl+E", "$EDITOR"),
            ("Tab", "scope"),
            ("Ctrl+J", "newline"),
        ],
    };
    if composer.editing_id().is_some() {
        pairs.push(("Ctrl+D", "delete"));
    }
    pairs
}
