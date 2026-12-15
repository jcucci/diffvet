//! Lightweight inline/modal comment composer overlay (`c`).
//!
//! Renders the active anchor scope pills (`Line` / `Hunk` / `File` / `Overall`), the exact
//! `path:Lstart-Lend` coordinate badge, composer mode indicator (ready for #19 Vim modal editing),
//! and an interactive multi-line text input area.

use diffvet_core::ThemeToken;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::composer::{CommentComposer, anchor_kind_label, format_anchor_badge};
use crate::state::AppState;
use crate::theme::ResolvedTheme;
use crate::ui::{border_type, centered_rect, sanitize_display_text, truncate_right};

/// Renders the centered comment composer modal over `area`.
pub fn render(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let Some(composer) = state.comment_composer() else {
        return;
    };

    let popup_area = centered_rect(area, 72, 46);
    if popup_area.width < 16 || popup_area.height < 8 {
        return;
    }

    let theme = state.theme();
    let action_title = if composer.editing_id().is_some() {
        " Edit Comment "
    } else {
        " Add Comment "
    };

    let block = Block::default()
        .title(Span::styled(action_title, theme.accent_bold_style()))
        .borders(Borders::ALL)
        .border_type(border_type(state.config().ui.border_style))
        .border_style(theme.border_style(true))
        .style(theme.base_style());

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
        format!("[{}]", composer.mode().badge()),
        Style::default()
            .fg(theme.color(ThemeToken::Approved))
            .add_modifier(Modifier::BOLD),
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

    let mut rendered = Vec::with_capacity(visible_height);
    let lines = composer.lines();

    if lines.len() == 1 && lines[0].is_empty() {
        rendered.push(Line::from(vec![
            Span::raw(" "),
            Span::styled("█", theme.accent_bold_style()),
            Span::styled(
                truncate_right("Type review feedback for the agent…", max_line_width),
                theme.muted_style(),
            ),
        ]));
    } else {
        for (idx, raw_line) in lines
            .iter()
            .enumerate()
            .skip(scroll_row)
            .take(visible_height)
        {
            if idx == cursor_row {
                rendered.push(render_cursor_line(
                    raw_line,
                    cursor_col,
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

fn render_cursor_line(
    raw_line: &str,
    raw_cursor_col: usize,
    max_width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    // Sanitize while preserving exact cursor position across tab expansion and control stripping.
    let mut sanitized_chars: Vec<char> = Vec::with_capacity(raw_line.len());
    let mut mapped_col = 0usize;
    for (idx, ch) in raw_line.chars().enumerate() {
        if idx == raw_cursor_col {
            mapped_col = sanitized_chars.len();
        }
        if ch == '\t' {
            sanitized_chars.extend([' ', ' ', ' ', ' ']);
        } else if !ch.is_control() {
            sanitized_chars.push(ch);
        }
    }
    if raw_cursor_col >= raw_line.chars().count() {
        mapped_col = sanitized_chars.len();
    }

    // Horizontally window the line so the active cursor stays visible on long comments.
    let budget = max_width.max(1);
    let col = mapped_col.min(sanitized_chars.len());
    let window_start = compute_horizontal_window_start(&sanitized_chars, col, budget);

    let mut before = String::new();
    let mut at_cursor: Option<char> = None;
    let mut after = String::new();
    let mut used = 0usize;

    for (idx, &ch) in sanitized_chars.iter().enumerate().skip(window_start) {
        let w = crate::ui::display_width(ch.encode_utf8(&mut [0u8; 4])).max(1);
        if used.saturating_add(w) > budget {
            break;
        }
        match idx.cmp(&col) {
            std::cmp::Ordering::Less => before.push(ch),
            std::cmp::Ordering::Equal => at_cursor = Some(ch),
            std::cmp::Ordering::Greater => after.push(ch),
        }
        used = used.saturating_add(w);
    }

    let mut spans = vec![Span::raw(" "), Span::styled(before, theme.text_style())];
    match at_cursor {
        Some(ch) => {
            spans.push(Span::styled(ch.to_string(), theme.selection_style()));
        }
        None => {
            spans.push(Span::styled("█", theme.accent_bold_style()));
        }
    }
    if !after.is_empty() {
        spans.push(Span::styled(after, theme.text_style()));
    }
    Line::from(spans)
}

fn compute_horizontal_window_start(chars: &[char], cursor_col: usize, budget: usize) -> usize {
    // Reserve 1 cell for the cursor block (or active char width).
    let cursor_w = chars.get(cursor_col).map_or(1, |ch| {
        crate::ui::display_width(ch.encode_utf8(&mut [0u8; 4])).max(1)
    });
    let before_budget = budget.saturating_sub(cursor_w);

    let mut used = 0usize;
    let mut start = cursor_col;
    while start > 0 {
        let ch = chars[start - 1];
        let w = crate::ui::display_width(ch.encode_utf8(&mut [0u8; 4])).max(1);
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
    let mut hint_spans = vec![
        Span::raw(" "),
        Span::styled("Enter/Ctrl+S", theme.accent_bold_style()),
        Span::styled(" save · ", theme.muted_style()),
        Span::styled("Tab", theme.accent_bold_style()),
        Span::styled(" scope · ", theme.muted_style()),
        Span::styled("Ctrl+J", theme.accent_bold_style()),
        Span::styled(" newline · ", theme.muted_style()),
    ];
    if composer.editing_id().is_some() {
        hint_spans.push(Span::styled("Ctrl+D", theme.accent_bold_style()));
        hint_spans.push(Span::styled(" delete · ", theme.muted_style()));
    }
    hint_spans.push(Span::styled("Esc", theme.accent_bold_style()));
    hint_spans.push(Span::styled(" cancel", theme.muted_style()));

    frame.render_widget(
        Paragraph::new(Line::from(hint_spans)).style(theme.base_style()),
        area,
    );
}
