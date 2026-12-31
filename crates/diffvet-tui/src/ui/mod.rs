//! Modular Ratatui rendering pipeline for `diffvet review`.
//!
//! Layout hierarchy (designed to render cleanly at `80x24` and scale up smoothly):
//! - Top (`2` rows): Compact Review Budget header
//! - Optional Round-2 banner (`1..=5` rows when `--since-last` checkpoint resolution is active)
//! - Middle (`Min(4)`): Risk-grouped sidebar (left) + line-numbered diff pane (right)
//! - Bottom (`2` rows): Active status bar + dynamic keyhint footer
//! - Overlays: Centered `?` Help, Comment Composer, Round-2 Checklist, and Gate Verdict modals

pub mod comment_modal;
pub mod diff_pane;
pub mod footer;
pub mod header;
pub mod help;
pub mod round2;
pub mod side_by_side;
pub mod sidebar;
pub mod structural;
pub mod verdict_modal;

use diffvet_core::{BorderStyle, FileStatus};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::text::Span;
use ratatui::widgets::{Block, BorderType};

use crate::state::{ActiveOverlay, AppState, FocusPane, SIDEBAR_MIN_DIFF_WIDTH, sidebar_pane_gap};

/// Returns the fixed-width single-character sidebar status glyph (`A`, `D`, `R`, `B`, `M`) for `status`.
#[must_use]
pub(crate) const fn file_status_sidebar_glyph(status: FileStatus) -> &'static str {
    match status {
        FileStatus::Added => "A",
        FileStatus::Deleted => "D",
        FileStatus::Renamed => "R",
        FileStatus::Binary => "B",
        FileStatus::Modified | _ => "M",
    }
}

/// Returns the compact diff-pane title status tag (`A`, `D`, `R`, `BIN`, `M`) for `status`.
#[must_use]
pub(crate) const fn file_status_title_tag(status: FileStatus) -> &'static str {
    match status {
        FileStatus::Added => "A",
        FileStatus::Deleted => "D",
        FileStatus::Renamed => "R",
        FileStatus::Binary => "BIN",
        FileStatus::Modified | _ => "M",
    }
}

/// Converts a configured [`BorderStyle`] into the corresponding Ratatui [`BorderType`].
#[must_use]
pub(crate) const fn border_type(style: BorderStyle) -> BorderType {
    match style {
        BorderStyle::Plain => BorderType::Plain,
        BorderStyle::Double => BorderType::Double,
        BorderStyle::Thick => BorderType::Thick,
        BorderStyle::Rounded | _ => BorderType::Rounded,
    }
}

/// Renders the entire `diffvet review` interface into `frame` from `state`.
pub fn render(frame: &mut Frame<'_>, state: &mut AppState) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }

    // Paint the base canvas background/foreground from the resolved theme.
    frame.render_widget(Block::default().style(state.theme().base_style()), area);

    let round2_height = round2::compact_banner_height(area.height, state);
    let vertical_spacing = u16::from(area.height >= 16 && round2_height == 0);

    let (header_area, round2_area, body_area, footer_area) = if round2_height > 0 {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .spacing(u16::from(area.height >= 22))
            .constraints([
                Constraint::Length(2),
                Constraint::Length(round2_height),
                Constraint::Min(4),
                Constraint::Length(2),
            ])
            .split(area);
        (chunks[0], Some(chunks[1]), chunks[2], chunks[3])
    } else {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .spacing(vertical_spacing)
            .constraints([
                Constraint::Length(2),
                Constraint::Min(4),
                Constraint::Length(2),
            ])
            .split(area);
        (chunks[0], None, chunks[1], chunks[2])
    };

    header::render(frame, header_area, state);

    if let Some(banner_area) = round2_area {
        round2::render_banner(frame, banner_area, state);
    }

    state.set_layout_body_width(body_area.width);

    if state.show_sidebar() {
        let sidebar_width = state.effective_sidebar_width(body_area.width);
        if sidebar_width == 0 {
            // Ultra-narrow terminal fallback: dedicate full width to the focused pane.
            match state.focus() {
                FocusPane::Sidebar => sidebar::render(frame, body_area, state),
                FocusPane::Diff => diff_pane::render(frame, body_area, state),
            }
        } else {
            let pane_gap = sidebar_pane_gap(body_area.width);
            let body = Layout::default()
                .direction(Direction::Horizontal)
                .spacing(pane_gap)
                .constraints([
                    Constraint::Length(sidebar_width),
                    Constraint::Min(SIDEBAR_MIN_DIFF_WIDTH),
                ])
                .split(body_area);

            sidebar::render(frame, body[0], state);
            diff_pane::render(frame, body[1], state);
        }
    } else {
        diff_pane::render(frame, body_area, state);
    }

    footer::render(frame, footer_area, state);

    match state.overlay() {
        ActiveOverlay::None => {}
        ActiveOverlay::Help { .. } => help::render(frame, area, state),
        ActiveOverlay::Comment => comment_modal::render(frame, area, state),
        ActiveOverlay::Round2Checklist { .. } => round2::render_overlay(frame, area, state),
        ActiveOverlay::GateVerdict => verdict_modal::render(frame, area, state),
    }
}

/// Returns the terminal cell display width of `text` using Ratatui's Unicode width calculation.
#[must_use]
pub(crate) fn display_width(text: &str) -> usize {
    Span::raw(text).width()
}

/// Returns the terminal cell display width of a single Unicode scalar `ch`.
#[must_use]
pub(crate) fn char_display_width(ch: char) -> usize {
    if ch.is_ascii() && !ch.is_ascii_control() {
        return 1;
    }
    let mut buf = [0u8; 4];
    display_width(ch.encode_utf8(&mut buf))
}

/// Sanitizes untrusted display text before rendering to the terminal:
/// expands tabs to 4 spaces and strips all C0/C1 control characters (including `\r` and `\x1b`)
/// to prevent terminal escape injection or layout corruption.
#[must_use]
pub(crate) fn sanitize_display_text(text: &str) -> String {
    if !text.chars().any(|ch| ch == '\t' || ch.is_control()) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch == '\t' {
            out.push_str("    ");
        } else if !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

/// Truncates `text` from the right to at most `max_width` terminal cells, appending `…` if truncated.
#[must_use]
pub(crate) fn truncate_right(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if display_width(text) <= max_width {
        return text.to_owned();
    }
    if max_width == 1 {
        return "…".to_owned();
    }
    let budget = max_width - 1;
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let w = char_display_width(ch);
        if used.saturating_add(w) > budget {
            break;
        }
        out.push(ch);
        used = used.saturating_add(w);
    }
    out.push('…');
    out
}

/// Truncates a file path from the left to at most `max_width` terminal cells, prepending `…` so the
/// filename stays readable in narrow sidebars.
#[must_use]
pub(crate) fn truncate_path_left(path: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if display_width(path) <= max_width {
        return path.to_owned();
    }
    if max_width == 1 {
        return "…".to_owned();
    }
    let budget = max_width - 1;
    let mut kept = Vec::new();
    let mut used = 0usize;
    for ch in path.chars().rev() {
        let w = char_display_width(ch);
        if used.saturating_add(w) > budget {
            break;
        }
        kept.push(ch);
        used = used.saturating_add(w);
    }
    let mut out = String::with_capacity(path.len().min(max_width * 4) + 3);
    out.push('…');
    for ch in kept.into_iter().rev() {
        out.push(ch);
    }
    out
}

/// Computes a centered rectangle covering `percent_x`% width and `percent_y`% height of `area`.
#[must_use]
pub(crate) fn centered_rect(area: Rect, percent_x: u16, percent_y: u16) -> Rect {
    let max_w = area.width.saturating_sub(2).max(1).min(area.width);
    let min_w = area.width.min(36).min(max_w);
    let target_w = area
        .width
        .saturating_mul(percent_x)
        .saturating_div(100)
        .clamp(min_w, max_w);

    let max_h = area.height.saturating_sub(2).max(1).min(area.height);
    let min_h = area.height.min(10).min(max_h);
    let target_h = area
        .height
        .saturating_mul(percent_y)
        .saturating_div(100)
        .clamp(min_h, max_h);

    let x = area
        .x
        .saturating_add(area.width.saturating_sub(target_w) / 2);
    let y = area
        .y
        .saturating_add(area.height.saturating_sub(target_h) / 2);

    Rect::new(x, y, target_w, target_h)
}
