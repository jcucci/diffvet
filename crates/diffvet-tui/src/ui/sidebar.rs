//! Risk-grouped file sidebar widget (`Flagged`, `Core Logic`, `Tests`, and `Mechanical` groups).
//!
//! Layout design (Issue #51):
//! - Keeps 1 line per file without a nested tree: `<progress> <status> <filename>  <dir-hint>  <badge>`.
//! - Displays the filename prominently first in primary text style and allocates remaining width
//!   to a dimmed/muted parent directory hint that expands smoothly when the sidebar is widened
//!   and compacts/hides before truncating the filename.
//! - Disambiguates duplicate filenames (`mod.rs`, `lib.rs`, `Cargo.toml`, `index.ts`, etc.) by
//!   prioritizing their distinguishing parent directory segment(s).
//! - Pins a compact full-path strip at the bottom of the sidebar for the currently selected file
//!   so deep paths stay readable without manually widening the sidebar.

use std::collections::HashMap;
use std::path::Path;

use diffvet_core::{FileAnalysis, ReviewGroup, RuleSeverity};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

use crate::state::{AppState, FocusPane, SidebarRow};
use crate::theme::ResolvedTheme;
use crate::ui::{
    border_type, char_display_width, display_width, file_status_sidebar_glyph,
    sanitize_display_text, truncate_right,
};

/// Normalized filename and parent directory segments for a sidebar file entry.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SplitPath {
    filename: String,
    parent_segments: Vec<String>,
}

/// Precomputed path metadata for rendering a single file row in the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileLabelSpec {
    filename: String,
    parent_segments: Vec<String>,
    /// Minimum trailing parent-segment depth needed to disambiguate this file from peers sharing
    /// the same filename (`0` for repo-root files with no parent directory).
    min_distinguishing_depth: usize,
}

/// Result of laying out a file's filename and optional inline directory hint within a cell budget.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FormattedFileLabel {
    filename: String,
    separator: &'static str,
    dir_hint: Option<String>,
}

/// Renders the risk-grouped sidebar into `area`.
pub fn render(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    let focused = state.focus() == FocusPane::Sidebar;
    let theme = state.theme();
    let title = format!(" Files ({}) ", state.report().budget.total_files);
    let block = Block::default()
        .title(Span::styled(
            title,
            if focused {
                theme.accent_bold_style()
            } else {
                theme.text_style()
            },
        ))
        .borders(Borders::ALL)
        .border_type(border_type(state.config().ui.border_style))
        .border_style(theme.border_style(focused))
        .style(theme.base_style());

    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    if state.sidebar_rows().is_empty() {
        state.set_sidebar_viewport_height(usize::from(inner.height));
        let theme = state.theme();
        let empty = Paragraph::new(Line::from(Span::styled(
            " No changes to review",
            theme.muted_style(),
        )))
        .style(theme.base_style());
        frame.render_widget(empty, inner);
        return;
    }

    let width = usize::from(inner.width);
    let inner_height = usize::from(inner.height);
    let selected_path_display = state
        .selected_file_analysis()
        .map(format_selected_full_path);

    let (show_divider, footer_lines) =
        compute_selected_path_footer(selected_path_display.as_deref(), width, inner_height);
    let footer_height = footer_lines.len().saturating_add(usize::from(show_divider));
    let list_height = inner_height.saturating_sub(footer_height).max(1);

    // Keep sidebar scroll math aligned strictly with the visible file-list height above the footer.
    state.set_sidebar_viewport_height(list_height);

    let theme = state.theme();
    let rendered_lines = build_rendered_sidebar_lines(state, list_height, width, theme);

    if footer_height > 0 {
        let footer_u16 = u16::try_from(footer_height).unwrap_or(u16::MAX);
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(footer_u16)])
            .split(inner);

        frame.render_widget(
            Paragraph::new(rendered_lines).style(theme.base_style()),
            chunks[0],
        );
        render_selected_path_footer(frame, chunks[1], show_divider, &footer_lines, theme);
    } else {
        frame.render_widget(
            Paragraph::new(rendered_lines).style(theme.base_style()),
            inner,
        );
    }
}

fn build_rendered_sidebar_lines(
    state: &AppState,
    list_height: usize,
    width: usize,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    let label_specs = state.sidebar_label_specs();
    let scroll = state.sidebar_scroll();
    let selected_idx = state.selected_file_index();
    let rows = state.sidebar_rows();

    let mut rendered_lines = Vec::with_capacity(list_height);
    for row in rows.iter().skip(scroll).take(list_height) {
        match *row {
            SidebarRow::LaneHeader {
                lane,
                file_count,
                collapsed,
            } => {
                rendered_lines.push(render_group_header(
                    ReviewGroup::from(lane),
                    file_count,
                    collapsed,
                    theme,
                ));
            }
            SidebarRow::GroupHeader {
                group,
                file_count,
                collapsed,
            } => {
                rendered_lines.push(render_group_header(group, file_count, collapsed, theme));
            }
            SidebarRow::File { analysis_index } => {
                if let Some(file) = state.report().files.get(analysis_index) {
                    let is_selected = selected_idx == Some(analysis_index);
                    let progress = state.file_progress(file);
                    let comment_count = state.comment_count_for_file(&file.path);
                    let fallback_spec;
                    let spec = if let Some(existing) = label_specs.get(analysis_index) {
                        existing
                    } else {
                        let split = split_display_path(&file.path);
                        let depth = usize::from(!split.parent_segments.is_empty());
                        fallback_spec = FileLabelSpec {
                            filename: split.filename,
                            parent_segments: split.parent_segments,
                            min_distinguishing_depth: depth,
                        };
                        &fallback_spec
                    };
                    rendered_lines.push(render_file_row(
                        file,
                        spec,
                        progress,
                        comment_count,
                        is_selected,
                        width,
                        theme,
                    ));
                }
            }
        }
    }
    rendered_lines
}

fn render_group_header(
    group: ReviewGroup,
    file_count: usize,
    collapsed: bool,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let icon = if collapsed { "▶" } else { "▼" };
    let suffix = if collapsed {
        format!(" ({file_count} hidden)")
    } else {
        format!(" ({file_count})")
    };

    Line::from(vec![
        Span::styled(
            format!("{icon} {}", group.as_str()),
            theme.group_style(group),
        ),
        Span::styled(suffix, theme.muted_style()),
    ])
}

fn render_file_row(
    file: &FileAnalysis,
    spec: &FileLabelSpec,
    (reviewed, total): (usize, usize),
    comment_count: usize,
    is_selected: bool,
    inner_width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    // Progress icon: ✓ all reviewed, ◐ partially reviewed, ○ unreviewed (or · for 0-hunk file).
    let (progress_glyph, progress_style) = if total == 0 {
        ("·", theme.muted_style())
    } else if reviewed >= total {
        ("✓", theme.approved_style().add_modifier(Modifier::BOLD))
    } else if reviewed > 0 {
        ("◐", theme.accent_style())
    } else {
        ("○", theme.muted_style())
    };

    // Per-file status indicator (`A`, `M`, `D`, `R`, `B`) right next to the review progress glyph.
    let status_glyph = file_status_sidebar_glyph(file.status);

    // Per-file smell / comment / hunk indicator badge shown on the right.
    let (badge_text, badge_style) = build_file_badge(file, comment_count, theme);

    let prefix_width = 5usize; // " ✓ A "
    let badge_width = if badge_text.is_empty() {
        0
    } else {
        display_width(&badge_text) + 1
    };
    let label_budget = inner_width.saturating_sub(prefix_width + badge_width);
    let formatted = format_file_label(spec, label_budget);
    let label_width = display_width(&formatted.filename)
        + display_width(formatted.separator)
        + formatted.dir_hint.as_deref().map_or(0, display_width);
    let used = prefix_width + label_width + badge_width;
    let pad = inner_width.saturating_sub(used);

    if is_selected {
        let sel = theme.selection_style();
        let sel_muted = theme.selection_muted_style();
        let status_style = theme.selected_file_status_style(file.status);
        let mut spans = vec![
            Span::styled(format!(" {progress_glyph} "), sel),
            Span::styled(status_glyph, status_style),
            Span::styled(" ", sel),
            Span::styled(formatted.filename, sel),
        ];
        if let Some(dir_hint) = formatted.dir_hint {
            if !formatted.separator.is_empty() {
                spans.push(Span::styled(formatted.separator, sel_muted));
            }
            spans.push(Span::styled(dir_hint, sel_muted));
        }
        if pad > 0 {
            spans.push(Span::styled(" ".repeat(pad), sel));
        }
        if !badge_text.is_empty() {
            spans.push(Span::styled(format!(" {badge_text}"), sel));
        }
        Line::from(spans)
    } else {
        let status_style = theme.file_status_style(file.status);
        let mut spans = vec![
            Span::raw(" "),
            Span::styled(progress_glyph, progress_style),
            Span::raw(" "),
            Span::styled(status_glyph, status_style),
            Span::raw(" "),
            Span::styled(formatted.filename, theme.text_style()),
        ];
        if let Some(dir_hint) = formatted.dir_hint {
            if !formatted.separator.is_empty() {
                spans.push(Span::raw(formatted.separator));
            }
            spans.push(Span::styled(dir_hint, theme.muted_style()));
        }
        if pad > 0 {
            spans.push(Span::raw(" ".repeat(pad)));
        }
        if !badge_text.is_empty() {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(badge_text, badge_style));
        }
        Line::from(spans)
    }
}

fn build_file_badge(
    file: &FileAnalysis,
    comment_count: usize,
    theme: &ResolvedTheme,
) -> (String, Style) {
    let finding_count = file.finding_indices.len();
    if finding_count > 0 {
        let sev = file.max_severity.unwrap_or(RuleSeverity::Info);
        let glyph = match sev {
            RuleSeverity::Error => "!",
            RuleSeverity::Warn => "▲",
            RuleSeverity::Info | RuleSeverity::Off => "i",
        };
        if comment_count > 0 {
            return (
                format!("{glyph}{finding_count} ✎{comment_count}"),
                theme.severity_style(sev),
            );
        }
        return (format!("{glyph}{finding_count}"), theme.severity_style(sev));
    }

    if comment_count > 0 {
        return (format!("✎{comment_count}"), theme.accent_bold_style());
    }

    if !file.hunks.is_empty() {
        return (format!("{}h", file.hunks.len()), theme.muted_style());
    }

    (String::new(), theme.muted_style())
}

fn format_selected_full_path(file: &FileAnalysis) -> String {
    let current = normalize_and_sanitize_path(&file.path);
    if let Some(old_path) = &file.old_path {
        let old = normalize_and_sanitize_path(old_path);
        if !old.is_empty() && old != current {
            return format!("{old} → {current}");
        }
    }
    current
}

fn normalize_and_sanitize_path(path: &Path) -> String {
    let normalized = path.to_string_lossy().replace('\\', "/");
    sanitize_display_text(&normalized)
}

fn split_display_path(path: &Path) -> SplitPath {
    let sanitized = normalize_and_sanitize_path(path);
    let mut segments: Vec<String> = sanitized
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .map(ToOwned::to_owned)
        .collect();

    if let Some(filename) = segments.pop() {
        SplitPath {
            filename,
            parent_segments: segments,
        }
    } else {
        SplitPath {
            filename: sanitized,
            parent_segments: Vec::new(),
        }
    }
}

#[must_use]
pub(crate) fn build_file_label_specs(files: &[FileAnalysis]) -> Vec<FileLabelSpec> {
    let split_paths: Vec<SplitPath> = files
        .iter()
        .map(|file| split_display_path(&file.path))
        .collect();

    let mut groups: HashMap<&str, Vec<usize>> = HashMap::new();
    for (idx, split) in split_paths.iter().enumerate() {
        groups.entry(split.filename.as_str()).or_default().push(idx);
    }

    split_paths
        .iter()
        .enumerate()
        .map(|(idx, split)| {
            let depth = if split.parent_segments.is_empty() {
                0
            } else {
                let peers = groups
                    .get(split.filename.as_str())
                    .map_or(&[][..], Vec::as_slice);
                compute_min_distinguishing_depth(idx, &split.parent_segments, peers, &split_paths)
            };
            FileLabelSpec {
                filename: split.filename.clone(),
                parent_segments: split.parent_segments.clone(),
                min_distinguishing_depth: depth,
            }
        })
        .collect()
}

fn compute_min_distinguishing_depth(
    self_idx: usize,
    self_parents: &[String],
    peers: &[usize],
    all_splits: &[SplitPath],
) -> usize {
    if self_parents.is_empty() {
        return 0;
    }
    if peers.len() <= 1 {
        return 1;
    }

    for depth in 1..=self_parents.len() {
        let suffix = &self_parents[self_parents.len() - depth..];
        let collides = peers.iter().any(|&peer_idx| {
            if peer_idx == self_idx {
                return false;
            }
            let Some(peer) = all_splits.get(peer_idx) else {
                return false;
            };
            peer.parent_segments.len() >= depth
                && &peer.parent_segments[peer.parent_segments.len() - depth..] == suffix
        });
        if !collides {
            return depth;
        }
    }

    self_parents.len()
}

fn format_file_label(spec: &FileLabelSpec, budget: usize) -> FormattedFileLabel {
    if budget == 0 {
        return FormattedFileLabel {
            filename: String::new(),
            separator: "",
            dir_hint: None,
        };
    }

    let fname_width = display_width(&spec.filename);
    if fname_width > budget {
        return FormattedFileLabel {
            filename: truncate_right(&spec.filename, budget),
            separator: "",
            dir_hint: None,
        };
    }

    if spec.parent_segments.is_empty() {
        return FormattedFileLabel {
            filename: spec.filename.clone(),
            separator: "",
            dir_hint: None,
        };
    }

    let remaining = budget.saturating_sub(fname_width);
    let full_parent = spec.parent_segments.join("/");
    let full_width = display_width(&full_parent);

    // Prefer an airy 2-space gap when full parent fits, falling back to 1 space before compacting.
    if remaining >= full_width.saturating_add(2) {
        return FormattedFileLabel {
            filename: spec.filename.clone(),
            separator: "  ",
            dir_hint: Some(full_parent),
        };
    }
    if remaining >= full_width.saturating_add(1) {
        return FormattedFileLabel {
            filename: spec.filename.clone(),
            separator: " ",
            dir_hint: Some(full_parent),
        };
    }

    // Prefer whole-segment hints (with 2-space gap first, then 1-space gap) before ever falling
    // back to mid-word truncation of a directory name. Allow 2-cell budgets so short directory
    // names like `ui`, `ci`, `io`, or `db` remain visible intact at tight widths.
    for (sep, sep_width) in [("  ", 2usize), (" ", 1usize)] {
        let dir_budget = remaining.saturating_sub(sep_width);
        if dir_budget >= 2 {
            if let Some(hint) = format_whole_segment_dir_hint(
                &spec.parent_segments,
                spec.min_distinguishing_depth,
                dir_budget,
            ) {
                return FormattedFileLabel {
                    filename: spec.filename.clone(),
                    separator: sep,
                    dir_hint: Some(hint),
                };
            }
        }
    }

    // Last resort before omitting the hint: truncate the key parent segment cleanly with `…`.
    for (sep, sep_width) in [("  ", 2usize), (" ", 1usize)] {
        let dir_budget = remaining.saturating_sub(sep_width);
        if dir_budget >= 3 {
            if let Some(hint) = format_truncated_dir_hint(
                &spec.parent_segments,
                spec.min_distinguishing_depth,
                dir_budget,
            ) {
                return FormattedFileLabel {
                    filename: spec.filename.clone(),
                    separator: sep,
                    dir_hint: Some(hint),
                };
            }
        }
    }

    FormattedFileLabel {
        filename: spec.filename.clone(),
        separator: "",
        dir_hint: None,
    }
}

fn format_whole_segment_dir_hint(
    segments: &[String],
    min_depth: usize,
    budget: usize,
) -> Option<String> {
    if segments.is_empty() || budget < 2 {
        return None;
    }

    let required_depth = min_depth.clamp(1, segments.len());

    // Step 1: Greedily keep as many trailing segments as fit cleanly after `…/` (requires >= 3 cells).
    if budget >= 3 {
        let mut best_trailing: Option<(usize, String)> = None;
        for depth in 1..segments.len() {
            let candidate = format!("…/{}", segments[segments.len() - depth..].join("/"));
            if display_width(&candidate) <= budget {
                best_trailing = Some((depth, candidate));
            } else {
                break;
            }
        }

        if let Some((depth, candidate)) = best_trailing {
            if depth >= required_depth {
                return Some(candidate);
            }
        }
    }

    // Step 2: When duplicate filenames differ at an inner segment (`required_depth > 1`) whose
    // full trailing suffix did not fit, center the compact hint on the distinguishing segment.
    if required_depth > 1 {
        let dist_idx = segments.len().saturating_sub(required_depth);
        let dist_seg = &segments[dist_idx];
        let has_prefix = dist_idx > 0;
        let has_suffix = dist_idx + 1 < segments.len();

        let mut candidates = Vec::with_capacity(4);
        if has_prefix && has_suffix {
            candidates.push(format!("…/{dist_seg}/…"));
        }
        if has_suffix {
            candidates.push(format!("{dist_seg}/…"));
        }
        if has_prefix {
            candidates.push(format!("…/{dist_seg}"));
        }
        candidates.push(dist_seg.clone());

        for candidate in candidates {
            if display_width(&candidate) <= budget {
                return Some(candidate);
            }
        }
        return None;
    }

    // Step 3: Try the nearest parent segment intact (without `…/` when tight).
    let last = segments.last()?;
    if display_width(last) <= budget {
        return Some(last.clone());
    }
    None
}

fn format_truncated_dir_hint(
    segments: &[String],
    min_depth: usize,
    budget: usize,
) -> Option<String> {
    if segments.is_empty() || budget < 3 {
        return None;
    }

    let required_depth = min_depth.clamp(1, segments.len());
    if required_depth > 1 {
        let dist_idx = segments.len().saturating_sub(required_depth);
        let dist_seg = &segments[dist_idx];
        let has_suffix = dist_idx + 1 < segments.len();
        if has_suffix && budget >= 4 {
            let trimmed = truncate_right(dist_seg, budget - 2);
            return Some(format!("{trimmed}/…"));
        }
        return Some(truncate_right(dist_seg, budget));
    }

    let last = segments.last()?;
    Some(truncate_right(last, budget))
}

fn compute_selected_path_footer(
    selected_path: Option<&str>,
    inner_width: usize,
    inner_height: usize,
) -> (bool, Vec<String>) {
    let Some(path) = selected_path else {
        return (false, Vec::new());
    };
    if path.is_empty() || inner_width == 0 || inner_height < 4 {
        return (false, Vec::new());
    }

    let (show_divider, max_path_lines) = if inner_height >= 8 {
        (true, 3usize)
    } else if inner_height >= 6 {
        (true, 2usize)
    } else {
        (false, 1usize)
    };

    let text_width = if inner_width >= 4 {
        inner_width - 2
    } else {
        inner_width
    };
    let lines = wrap_path_lines(path, text_width, max_path_lines);
    if lines.is_empty() {
        (false, Vec::new())
    } else {
        (show_divider, lines)
    }
}

fn render_selected_path_footer(
    frame: &mut Frame<'_>,
    area: Rect,
    show_divider: bool,
    path_lines: &[String],
    theme: &ResolvedTheme,
) {
    let width = usize::from(area.width);
    let pad_left = if width >= 4 { " " } else { "" };
    let mut lines = Vec::with_capacity(path_lines.len() + usize::from(show_divider));

    if show_divider {
        lines.push(Line::from(Span::styled(
            "─".repeat(width),
            theme.border_style(false),
        )));
    }
    for text in path_lines {
        lines.push(Line::from(vec![
            Span::raw(pad_left),
            Span::styled(text.clone(), theme.muted_style()),
        ]));
    }

    frame.render_widget(Paragraph::new(lines).style(theme.base_style()), area);
}

/// Wraps a file path cleanly into at most `max_lines` lines of `max_width` display cells,
/// preferring `/` segment boundaries and gracefully truncating with `…` only if `max_lines` is
/// exhausted.
fn wrap_path_lines(path: &str, max_width: usize, max_lines: usize) -> Vec<String> {
    if path.is_empty() || max_width == 0 || max_lines == 0 {
        return Vec::new();
    }
    if display_width(path) <= max_width {
        return vec![path.to_owned()];
    }
    if max_lines == 1 {
        return vec![truncate_right(path, max_width)];
    }

    let tokens = tokenize_path_for_wrapping(path);
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_width = 0usize;

    for (token_idx, token) in tokens.iter().enumerate() {
        let token_width = display_width(token);

        if current_width > 0 && current_width.saturating_add(token_width) <= max_width {
            current.push_str(token);
            current_width = current_width.saturating_add(token_width);
            continue;
        }

        if current_width > 0 {
            lines.push(std::mem::take(&mut current));
            current_width = 0;

            if lines.len() + 1 == max_lines {
                let rest: String = tokens[token_idx..].concat();
                lines.push(truncate_right(&rest, max_width));
                return lines;
            }
        }

        if token_width <= max_width {
            current.push_str(token);
            current_width = token_width;
        } else {
            // Single token wider than `max_width`: split cleanly on Unicode scalar boundaries.
            let mut remaining_chars = token.chars().peekable();
            while remaining_chars.peek().is_some() {
                if lines.len() + 1 == max_lines {
                    let mut rest: String = remaining_chars.collect();
                    for tail in &tokens[token_idx + 1..] {
                        rest.push_str(tail);
                    }
                    lines.push(truncate_right(&rest, max_width));
                    return lines;
                }

                let mut piece = String::new();
                let mut piece_width = 0usize;
                while let Some(&ch) = remaining_chars.peek() {
                    let cw = char_display_width(ch);
                    if piece_width.saturating_add(cw) > max_width {
                        if piece_width == 0 {
                            // Wide character (e.g. 2-cell CJK) cannot fit in a 1-cell column:
                            // emit `…` and stop so every returned line obeys `<= max_width`.
                            lines.push("…".to_owned());
                            return lines;
                        }
                        break;
                    }
                    piece.push(ch);
                    piece_width = piece_width.saturating_add(cw);
                    let _ = remaining_chars.next();
                    if piece_width >= max_width {
                        break;
                    }
                }

                if remaining_chars.peek().is_some() {
                    lines.push(piece);
                } else {
                    current = piece;
                    current_width = piece_width;
                }
            }
        }
    }

    if !current.is_empty() {
        lines.push(current);
    }

    lines
}

fn tokenize_path_for_wrapping(path: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start = 0usize;
    for (idx, ch) in path.char_indices() {
        if ch == '/' {
            let end = idx + ch.len_utf8();
            tokens.push(&path[start..end]);
            start = end;
        }
    }
    if start < path.len() {
        tokens.push(&path[start..]);
    }
    tokens
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use diffvet_core::{FileStatus, ReviewLane, ThemeConfig, ThemePreset};

    use super::*;

    fn fake_file(path: &str) -> FileAnalysis {
        FileAnalysis {
            file_index: 0,
            path: PathBuf::from(path),
            old_path: None,
            status: FileStatus::Modified,
            lane: ReviewLane::CoreLogic,
            flag_reasons: Vec::new(),
            mechanical_reason: None,
            hunks: Vec::new(),
            finding_indices: Vec::new(),
            max_severity: None,
            additions: 1,
            deletions: 0,
        }
    }

    #[test]
    fn root_files_omit_directory_hint() {
        let files = vec![fake_file("README.md"), fake_file("Cargo.toml")];
        let specs = build_file_label_specs(&files);

        assert_eq!(specs[0].filename, "README.md");
        assert_eq!(specs[0].parent_segments, Vec::<String>::new());
        assert_eq!(specs[0].min_distinguishing_depth, 0);

        let formatted = format_file_label(&specs[0], 30);
        assert_eq!(formatted.filename, "README.md");
        assert_eq!(formatted.dir_hint, None);
    }

    #[test]
    fn deeply_nested_path_scales_smoothly_and_protects_filename() {
        let files = vec![fake_file(
            "crates/diffvet-core/src/rules/tier2/test_assertion_drop.rs",
        )];
        let specs = build_file_label_specs(&files);
        let spec = &specs[0];

        // Wide sidebar fits filename + full parent directory cleanly.
        let wide = format_file_label(spec, 64);
        assert_eq!(wide.filename, "test_assertion_drop.rs");
        assert_eq!(wide.separator, "  ");
        assert_eq!(
            wide.dir_hint.as_deref(),
            Some("crates/diffvet-core/src/rules/tier2")
        );

        // Medium sidebar keeps full filename and left-compacts outer segments cleanly.
        let medium = format_file_label(spec, 38);
        assert_eq!(medium.filename, "test_assertion_drop.rs");
        assert_eq!(medium.dir_hint.as_deref(), Some("…/rules/tier2"));

        // Tighter sidebar compacts further to nearest segment before dropping hint.
        let tight = format_file_label(spec, 31);
        assert_eq!(tight.filename, "test_assertion_drop.rs");
        assert_eq!(tight.dir_hint.as_deref(), Some("…/tier2"));

        // Narrow sidebar drops the directory hint completely before ever truncating filename.
        let filename_only = format_file_label(spec, 23);
        assert_eq!(filename_only.filename, "test_assertion_drop.rs");
        assert_eq!(filename_only.dir_hint, None);

        // Ultra-narrow sidebar (< filename width) truncates filename cleanly with `…`.
        let ultra_narrow = format_file_label(spec, 12);
        assert_eq!(ultra_narrow.filename, "test_assert…");
        assert_eq!(ultra_narrow.dir_hint, None);
        assert!(display_width(&ultra_narrow.filename) <= 12);
    }

    #[test]
    fn duplicate_filenames_surface_disambiguating_parent_segments() {
        let files = vec![
            fake_file("crates/diffvet-core/src/diff/mod.rs"),
            fake_file("crates/diffvet-core/src/rules/mod.rs"),
            fake_file("packages/payments-service/src/handlers/index.ts"),
            fake_file("packages/billing-service/src/handlers/index.ts"),
            fake_file("Cargo.toml"),
            fake_file("crates/diffvet-cli/Cargo.toml"),
        ];
        let specs = build_file_label_specs(&files);

        // Nearest segment differs (`diff` vs `rules`).
        assert_eq!(specs[0].min_distinguishing_depth, 1);
        assert_eq!(specs[1].min_distinguishing_depth, 1);
        let mod_a = format_file_label(&specs[0], 16);
        let mod_b = format_file_label(&specs[1], 16);
        assert_eq!(mod_a.filename, "mod.rs");
        assert_eq!(mod_b.filename, "mod.rs");
        assert_ne!(mod_a.dir_hint, mod_b.dir_hint);
        assert!(
            mod_a
                .dir_hint
                .as_deref()
                .is_some_and(|h| h.contains("diff"))
        );
        assert!(
            mod_b
                .dir_hint
                .as_deref()
                .is_some_and(|h| h.contains("rules"))
        );

        // Shared trailing tail (`src/handlers`) differs at depth 3 (`payments-service` vs `billing-service`).
        assert_eq!(specs[2].min_distinguishing_depth, 3);
        assert_eq!(specs[3].min_distinguishing_depth, 3);
        let idx_pay = format_file_label(&specs[2], 28);
        let idx_bill = format_file_label(&specs[3], 28);
        assert_eq!(idx_pay.filename, "index.ts");
        assert_eq!(idx_bill.filename, "index.ts");
        assert_ne!(idx_pay.dir_hint, idx_bill.dir_hint);
        assert!(
            idx_pay
                .dir_hint
                .as_deref()
                .is_some_and(|h| h.contains("payments-service")),
            "expected payments-service in {idx_pay:?}"
        );
        assert!(
            idx_bill
                .dir_hint
                .as_deref()
                .is_some_and(|h| h.contains("billing-service")),
            "expected billing-service in {idx_bill:?}"
        );

        // Even at a tight budget (20 cells -> ~10-11 cells for dir hint), hints still distinguish!
        let tight_pay = format_file_label(&specs[2], 20);
        let tight_bill = format_file_label(&specs[3], 20);
        assert_ne!(tight_pay.dir_hint, tight_bill.dir_hint);

        // Root `Cargo.toml` vs nested `crates/diffvet-cli/Cargo.toml`.
        assert_eq!(specs[4].min_distinguishing_depth, 0);
        assert_eq!(specs[5].min_distinguishing_depth, 1);
        assert_eq!(format_file_label(&specs[4], 24).dir_hint, None);
        assert!(
            format_file_label(&specs[5], 24)
                .dir_hint
                .as_deref()
                .is_some_and(|h| h.contains("diffvet-cli"))
        );
    }

    #[test]
    fn unicode_and_control_characters_respect_display_width_safely() {
        let files = vec![fake_file("src/\x1b[31mモジュール/テスト\tファイル.rs")];
        let specs = build_file_label_specs(&files);

        for budget in 0..=40 {
            let formatted = format_file_label(&specs[0], budget);
            let total_w = display_width(&formatted.filename)
                + display_width(formatted.separator)
                + formatted.dir_hint.as_deref().map_or(0, display_width);
            assert!(
                total_w <= budget,
                "budget={budget}, total_w={total_w}, formatted={formatted:?}"
            );
            assert!(!formatted.filename.contains('\x1b'));
            assert!(!formatted.filename.contains('\t'));
        }
    }

    #[test]
    fn wrap_path_lines_preserves_full_deep_path_across_lines_and_respects_bounds() {
        let deep = "crates/diffvet-core/src/rules/tier2/test_assertion_drop.rs";
        let wrapped = wrap_path_lines(deep, 26, 3);
        assert_eq!(wrapped.len(), 3);
        assert_eq!(wrapped.concat(), deep);
        for line in &wrapped {
            assert!(
                display_width(line) <= 26,
                "line exceeded max_width: {line:?}"
            );
        }

        // Single-line short path stays on 1 line.
        assert_eq!(wrap_path_lines("src/main.rs", 26, 3), vec!["src/main.rs"]);

        // Absurdly long path truncates cleanly on the final allowed line without panic.
        let huge = format!("{}/file.rs", "segment".repeat(30));
        let capped = wrap_path_lines(&huge, 20, 2);
        assert_eq!(capped.len(), 2);
        assert!(capped[1].ends_with('…'));
        for line in &capped {
            assert!(display_width(line) <= 20);
        }

        // 1-cell column with 2-cell CJK characters strictly obeys `display_width <= max_width`.
        let cjk_wrapped = wrap_path_lines("モジュール/ファイル.rs", 1, 3);
        assert_eq!(cjk_wrapped, vec!["…".to_owned()]);
        for line in &cjk_wrapped {
            assert!(
                display_width(line) <= 1,
                "wide char overflowed 1-cell width: {line:?}"
            );
        }
    }

    #[test]
    fn two_char_nested_directory_hint_renders_intact_at_tight_width() {
        let files = vec![fake_file("crates/diffvet-tui/src/ui/sidebar.rs")];
        let specs = build_file_label_specs(&files);
        // `sidebar.rs` is 10 cells; budget 13 leaves 1-space separator + 2-cell `"ui"`.
        let formatted = format_file_label(&specs[0], 13);
        assert_eq!(formatted.filename, "sidebar.rs");
        assert_eq!(formatted.separator, " ");
        assert_eq!(formatted.dir_hint.as_deref(), Some("ui"));
    }

    #[test]
    fn selected_row_maintains_distinct_filename_and_dir_hint_styles_across_all_presets() {
        let files = vec![fake_file("crates/diffvet-tui/src/ui/sidebar.rs")];
        let specs = build_file_label_specs(&files);

        for preset in [
            ThemePreset::Ansi,
            ThemePreset::Dark,
            ThemePreset::Light,
            ThemePreset::Catppuccin,
            ThemePreset::TokyoNight,
        ] {
            let cfg = ThemeConfig {
                preset,
                ..ThemeConfig::default()
            };
            let theme = ResolvedTheme::from_config(&cfg);
            let line = render_file_row(&files[0], &specs[0], (0, 1), 0, true, 40, &theme);

            let fname_span = line
                .spans
                .iter()
                .find(|s| s.content == "sidebar.rs")
                .expect("filename span");
            let dir_span = line
                .spans
                .iter()
                .find(|s| s.content.contains("ui"))
                .expect("dir hint span");

            assert!(fname_span.style.add_modifier.contains(Modifier::BOLD));
            assert!(dir_span.style.add_modifier.contains(Modifier::DIM));
            assert!(!dir_span.style.add_modifier.contains(Modifier::BOLD));
            assert_eq!(fname_span.style.bg, dir_span.style.bg);
            assert_ne!(fname_span.style, dir_span.style);
        }
    }

    #[test]
    fn file_rows_render_fixed_width_color_coded_status_indicators_for_all_statuses() {
        let cases = [
            (FileStatus::Added, "A", "src/added.rs"),
            (FileStatus::Modified, "M", "src/modified.rs"),
            (FileStatus::Deleted, "D", "src/deleted.rs"),
            (FileStatus::Renamed, "R", "src/renamed.rs"),
            (FileStatus::Binary, "B", "assets/logo.png"),
        ];

        for preset in [
            ThemePreset::Ansi,
            ThemePreset::Dark,
            ThemePreset::Light,
            ThemePreset::Catppuccin,
            ThemePreset::TokyoNight,
        ] {
            let cfg = ThemeConfig {
                preset,
                ..ThemeConfig::default()
            };
            let theme = ResolvedTheme::from_config(&cfg);

            for (status, expected_glyph, path) in cases {
                let mut file = fake_file(path);
                file.status = status;
                let specs = build_file_label_specs(std::slice::from_ref(&file));

                // Unselected row: `" ○ X filename..."` with semantic `file_status_style`.
                let unselected = render_file_row(&file, &specs[0], (0, 1), 0, false, 40, &theme);
                let plain_unsel: String = unselected
                    .spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect();
                let expected_prefix = format!(" ○ {expected_glyph} {}", specs[0].filename);
                assert!(
                    plain_unsel.starts_with(&expected_prefix),
                    "preset={preset:?} status={status:?} line={plain_unsel:?}"
                );
                let status_span = unselected
                    .spans
                    .iter()
                    .find(|s| s.content == expected_glyph)
                    .expect("unselected status span");
                assert_eq!(
                    status_span.style,
                    theme.file_status_style(status),
                    "preset={preset:?} status={status:?}"
                );

                // Selected row: keeps fixed alignment, continuous SelectionBg, and contrast-safe style.
                let selected = render_file_row(&file, &specs[0], (0, 1), 0, true, 40, &theme);
                let plain_sel: String = selected.spans.iter().map(|s| s.content.as_ref()).collect();
                assert!(
                    plain_sel.starts_with(&expected_prefix),
                    "preset={preset:?} status={status:?} selected line={plain_sel:?}"
                );
                let sel_status_span = selected
                    .spans
                    .iter()
                    .find(|s| s.content == expected_glyph)
                    .expect("selected status span");
                assert_eq!(
                    sel_status_span.style,
                    theme.selected_file_status_style(status),
                    "preset={preset:?} status={status:?}"
                );
                assert_ne!(
                    sel_status_span.style.fg, sel_status_span.style.bg,
                    "preset={preset:?} status={status:?}"
                );
                assert_eq!(
                    sel_status_span.style.bg,
                    theme.selection_style().bg,
                    "preset={preset:?} status={status:?}"
                );
            }
        }
    }
}
