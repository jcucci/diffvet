//! Dynamic `?` Help Overlay modal rendered directly from the active resolved [`crate::Keymap`].

use diffvet_core::{KeyAction, ThemeToken};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::state::{ActiveOverlay, AppState};
use crate::ui::{border_type, centered_rect, display_width, truncate_right};

/// Renders the centered `?` Help Overlay over `area`.
pub fn render(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    let popup_area = centered_rect(area, 76, 82);
    if popup_area.width < 12 || popup_area.height < 6 {
        return;
    }

    let groups = state.keymap().help_groups();
    let total_lines = groups
        .iter()
        .enumerate()
        .map(|(idx, g)| usize::from(idx > 0) + 1 + g.entries.len())
        .sum::<usize>();
    let inner_height = usize::from(popup_area.height.saturating_sub(2));
    state.clamp_help_scroll(total_lines.saturating_sub(inner_height));

    let theme = state.theme();
    let help_key = state.keymap().binding_label(KeyAction::Help);
    let scroll = match state.overlay() {
        ActiveOverlay::Help { scroll } => scroll,
        ActiveOverlay::None
        | ActiveOverlay::Comment
        | ActiveOverlay::Round2Checklist { .. }
        | ActiveOverlay::GateVerdict => 0,
    };

    let mut content_lines: Vec<Line<'static>> = Vec::with_capacity(total_lines);
    let key_col_width = 14usize;
    let key_style = Style::default()
        .fg(theme.color(ThemeToken::Accent))
        .add_modifier(Modifier::BOLD);
    let section_style = Style::default()
        .fg(theme.color(ThemeToken::DiffHunkHeader))
        .add_modifier(Modifier::BOLD);

    let inner_width = usize::from(popup_area.width.saturating_sub(2));

    for (group_idx, group) in groups.iter().enumerate() {
        if group_idx > 0 {
            content_lines.push(Line::from(""));
        }
        content_lines.push(Line::from(Span::styled(
            format!(" {}", group.title),
            section_style,
        )));

        for entry in &group.entries {
            let key_label = format!("  {:<width$}", entry.binding, width = key_col_width);
            let desc_budget = inner_width.saturating_sub(display_width(&key_label) + 1);
            let desc = truncate_right(entry.description, desc_budget);
            content_lines.push(Line::from(vec![
                Span::styled(key_label, key_style),
                Span::raw(" "),
                Span::styled(desc, theme.text_style()),
            ]));
        }
    }

    let title = format!(" Keybindings Help (Esc or `{help_key}` to close) ");
    let block = Block::default()
        .title(Span::styled(title, theme.accent_bold_style()))
        .borders(Borders::ALL)
        .border_type(border_type(state.config().ui.border_style))
        .border_style(theme.border_style(true))
        .style(theme.base_style());

    let visible_lines: Vec<Line<'static>> = content_lines
        .into_iter()
        .skip(scroll)
        .take(inner_height)
        .collect();

    frame.render_widget(Clear, popup_area);
    frame.render_widget(
        Paragraph::new(visible_lines)
            .block(block)
            .style(theme.base_style()),
        popup_area,
    );
}
