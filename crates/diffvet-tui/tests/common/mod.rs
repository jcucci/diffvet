//! Shared Ratatui `TestBackend` rendering helpers for `diffvet-tui` integration tests.

use diffvet_tui::{AppState, ui};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;

/// Renders `state` into a fresh `TestBackend` of size `width x height` and returns its buffer.
#[cfg(test)]
pub fn render_to_buffer(state: &mut AppState, width: u16, height: u16) -> Buffer {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("create test terminal");
    terminal
        .draw(|frame| ui::render(frame, state))
        .expect("draw frame");
    terminal.backend().buffer().clone()
}

/// Converts a Ratatui [`Buffer`] into newline-joined visible text rows.
pub fn buffer_to_text(buf: &Buffer) -> String {
    let area = buf.area;
    let mut lines = Vec::with_capacity(usize::from(area.height));
    for y in 0..area.height {
        let mut row = String::with_capacity(usize::from(area.width));
        let mut x = 0u16;
        while x < area.width {
            let sym = buf[(x, y)].symbol();
            row.push_str(sym);
            let w = u16::try_from(ratatui::text::Span::raw(sym).width())
                .unwrap_or(1)
                .max(1);
            x = x.saturating_add(w);
        }
        lines.push(row);
    }
    lines.join("\n")
}
