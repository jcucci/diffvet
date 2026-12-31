//! Risk-grouped file sidebar widget (`Flagged`, `Core Logic`, `Tests`, and `Mechanical` groups)
//! rendered as a compact directory tree per review group (VS Code `compactFolders` style).
//!
//! Layout design (Issue #106):
//! - Collapses single-child directory chains onto a single muted header row (e.g.,
//!   `diffvet-core/src/analysis/`) and indents only where paths actually diverge.
//! - Renders root-level files (`Cargo.toml`, `README.md`) directly under their group header with
//!   no redundant directory row.
//! - Preserves severity/priority ordering inside `Flagged` by emitting compact directory headers
//!   for contiguous same-directory runs rather than re-sorting alphabetically.
//! - Dedicates the full file row width to `<indent><progress> <status> <filename> <badge>` with
//!   color-coded status indicators (Issue #105).
//! - Adapts indentation cleanly to narrow sidebars (`< 28` outer cols / `< 26` inner cols) and
//!   deeply nested hierarchies, applies middle-elision (`crates/…/analysis/`) to overlong
//!   directory headers before right-truncating, and keeps the pinned full-path footer at the
//!   bottom of the sidebar as a lossless fallback for the selected file.

use std::path::Path;

use diffvet_core::{AnalysisReport, FileAnalysis, ReviewGroup, RuleSeverity};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

use crate::state::{AppState, FocusPane, SidebarRow, SidebarVisibility};
use crate::theme::ResolvedTheme;
use crate::ui::{
    border_type, char_display_width, display_width, file_status_sidebar_glyph,
    sanitize_display_text, truncate_right,
};

/// Inner sidebar width threshold below which indentation drops from 2 spaces to 1 space
/// (`26` inner cells corresponds to `28` outer columns including the 2 border columns).
const NARROW_SIDEBAR_INNER_THRESHOLD: usize = 26;

/// Minimum display width reserved for a filename alongside a right-hand badge before omitting
/// the badge on ultra-narrow viewports.
const MIN_FILENAME_WITH_BADGE: usize = 3;

/// Precomputed compact-tree sidebar rows and auxiliary metadata synchronized with
/// [`AnalysisReport::files`].
#[derive(Debug, Clone, Default)]
pub(crate) struct SidebarTreeLayout {
    pub(crate) rows: Vec<SidebarRow>,
    pub(crate) directories: Vec<Vec<String>>,
    pub(crate) file_depths: Vec<usize>,
    pub(crate) filenames: Vec<String>,
}

impl SidebarTreeLayout {
    fn set_file_depth(&mut self, analysis_index: usize, depth: usize) {
        if let Some(slot) = self.file_depths.get_mut(analysis_index) {
            *slot = depth;
        }
    }
}

/// Normalized filename and parent directory segments for a sidebar file entry.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SplitPath {
    filename: String,
    parent_segments: Vec<String>,
}

/// Intermediate trie node used to build and compact a directory tree for one review group.
#[derive(Debug, Default)]
struct DirNode {
    segments: Vec<String>,
    files: Vec<usize>,
    children: Vec<DirNode>,
}

/// Builds the complete compact-directory-tree sidebar layout across all four review groups
/// (`Flagged`, `Core Logic`, `Tests`, `Mechanical`).
#[must_use]
pub(crate) fn build_sidebar_tree_layout(
    report: &AnalysisReport,
    visibility: SidebarVisibility,
) -> SidebarTreeLayout {
    let split_paths: Vec<SplitPath> = report
        .files
        .iter()
        .map(|file| split_display_path(&file.path))
        .collect();

    let mut layout = SidebarTreeLayout {
        rows: Vec::new(),
        directories: Vec::new(),
        file_depths: vec![0; report.files.len()],
        filenames: split_paths.iter().map(|s| s.filename.clone()).collect(),
    };

    for &group in ReviewGroup::ALL {
        let indices: Vec<usize> = report
            .files
            .iter()
            .enumerate()
            .filter(|(_, file)| report.file_group(file) == group)
            .map(|(idx, _)| idx)
            .collect();

        if indices.is_empty() {
            continue;
        }

        let collapsed = (group == ReviewGroup::Tests && !visibility.tests)
            || (group == ReviewGroup::Mechanical && !visibility.mechanical);
        layout.rows.push(SidebarRow::GroupHeader {
            group,
            file_count: indices.len(),
            collapsed,
        });

        if collapsed {
            continue;
        }

        if group == ReviewGroup::Flagged {
            append_flagged_group_rows(&indices, &split_paths, &mut layout);
        } else {
            append_tree_group_rows(&indices, &split_paths, &mut layout);
        }
    }

    layout
}

/// Appends `Flagged` group rows in strict severity/priority order, emitting compact directory
/// headers for contiguous same-directory runs.
fn append_flagged_group_rows(
    indices: &[usize],
    split_paths: &[SplitPath],
    layout: &mut SidebarTreeLayout,
) {
    let mut active_dir: Option<&[String]> = None;

    for &analysis_index in indices {
        let parents = split_paths
            .get(analysis_index)
            .map_or(&[][..], |s| s.parent_segments.as_slice());

        if parents.is_empty() {
            active_dir = None;
            layout.set_file_depth(analysis_index, 0);
            layout.rows.push(SidebarRow::File { analysis_index });
            continue;
        }

        if active_dir != Some(parents) {
            let directory_index = layout.directories.len();
            layout.directories.push(parents.to_vec());
            layout.rows.push(SidebarRow::DirectoryHeader {
                directory_index,
                depth: 0,
            });
            active_dir = Some(parents);
        }

        layout.set_file_depth(analysis_index, 1);
        layout.rows.push(SidebarRow::File { analysis_index });
    }
}

/// Appends compact-directory-tree rows for `Core Logic`, `Tests`, or `Mechanical` groups.
fn append_tree_group_rows(
    indices: &[usize],
    split_paths: &[SplitPath],
    layout: &mut SidebarTreeLayout,
) {
    let mut root = DirNode::default();
    for &analysis_index in indices {
        let parents = split_paths
            .get(analysis_index)
            .map_or(&[][..], |s| s.parent_segments.as_slice());
        insert_into_dir_tree(&mut root, parents, analysis_index);
    }

    sort_dir_children(&mut root.children);
    for child in &mut root.children {
        compact_dir_node(child);
    }

    for &analysis_index in &root.files {
        layout.set_file_depth(analysis_index, 0);
        layout.rows.push(SidebarRow::File { analysis_index });
    }
    for child in &root.children {
        emit_dir_node(child, 0, layout);
    }
}

fn insert_into_dir_tree(root: &mut DirNode, parent_segments: &[String], analysis_index: usize) {
    let mut current = root;
    for segment in parent_segments {
        let next_pos = current
            .children
            .iter()
            .position(|child| child.segments.first().map(String::as_str) == Some(segment.as_str()));
        let idx = if let Some(existing) = next_pos {
            existing
        } else {
            current.children.push(DirNode {
                segments: vec![segment.clone()],
                files: Vec::new(),
                children: Vec::new(),
            });
            current.children.len() - 1
        };
        current = &mut current.children[idx];
    }
    current.files.push(analysis_index);
}

fn compact_dir_node(node: &mut DirNode) {
    while node.files.is_empty() && node.children.len() == 1 {
        if let Some(child) = node.children.pop() {
            node.segments.extend(child.segments);
            node.files = child.files;
            node.children = child.children;
        }
    }

    sort_dir_children(&mut node.children);
    for child in &mut node.children {
        compact_dir_node(child);
    }
}

fn sort_dir_children(children: &mut [DirNode]) {
    children.sort_by(|a, b| {
        let a_seg = a.segments.first().map_or("", String::as_str);
        let b_seg = b.segments.first().map_or("", String::as_str);
        a_seg
            .to_ascii_lowercase()
            .cmp(&b_seg.to_ascii_lowercase())
            .then_with(|| a_seg.cmp(b_seg))
    });
}

fn emit_dir_node(node: &DirNode, depth: usize, layout: &mut SidebarTreeLayout) {
    let directory_index = layout.directories.len();
    layout.directories.push(node.segments.clone());
    layout.rows.push(SidebarRow::DirectoryHeader {
        directory_index,
        depth,
    });

    let child_depth = depth.saturating_add(1);
    for &analysis_index in &node.files {
        layout.set_file_depth(analysis_index, child_depth);
        layout.rows.push(SidebarRow::File { analysis_index });
    }
    for child in &node.children {
        emit_dir_node(child, child_depth, layout);
    }
}

/// Renders the risk-grouped compact directory tree sidebar into `area`.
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
            SidebarRow::DirectoryHeader {
                directory_index,
                depth,
            } => {
                let segments = state
                    .sidebar_directory_segments(directory_index)
                    .unwrap_or(&[]);
                rendered_lines.push(render_directory_row(segments, depth, width, theme));
            }
            SidebarRow::File { analysis_index } => {
                if let Some(file) = state.report().files.get(analysis_index) {
                    let is_selected = selected_idx == Some(analysis_index);
                    let progress = state.file_progress(file);
                    let comment_count = state.comment_count_for_file(&file.path);
                    let depth = state.sidebar_file_depth(analysis_index);
                    let fallback_name;
                    let filename = if let Some(cached) = state.sidebar_filename(analysis_index) {
                        cached
                    } else {
                        fallback_name = split_display_path(&file.path).filename;
                        &fallback_name
                    };
                    rendered_lines.push(render_file_row(
                        file,
                        filename,
                        depth,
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

/// Computes visual leading indentation (in terminal columns) for a sidebar tree row at `depth`.
///
/// Uses 2-space indentation normally, drops to 1-space indentation when sidebar inner width is
/// below `26` cols (outer sidebar `< 28` cols, such as `80x24`), and caps maximum indentation so
/// deeply nested trees never crush filenames or badges.
#[must_use]
fn compute_indent_cols(depth: usize, inner_width: usize) -> usize {
    if inner_width <= 8 {
        return 0;
    }
    let (step, max_indent) = if inner_width < NARROW_SIDEBAR_INNER_THRESHOLD {
        (1usize, inner_width.saturating_sub(16).clamp(2, 5))
    } else {
        (2usize, inner_width.saturating_sub(18).clamp(4, 12))
    };
    depth.saturating_add(1).saturating_mul(step).min(max_indent)
}

/// Formats a collapsed directory header (`segments` joined by `/` with trailing `/`) within
/// `budget` terminal cells, applying clean segment middle-elision (`crates/…/analysis/`) before
/// falling back to right-truncation.
#[must_use]
fn format_directory_header(segments: &[String], budget: usize) -> String {
    if segments.is_empty() || budget == 0 {
        return String::new();
    }

    let full = format!("{}/", segments.join("/"));
    if display_width(&full) <= budget {
        return full;
    }

    if segments.len() >= 3 {
        let first = &segments[0];
        for tail_count in (1..=(segments.len() - 2)).rev() {
            let tail = segments[segments.len() - tail_count..].join("/");
            let candidate = format!("{first}/…/{tail}/");
            if display_width(&candidate) <= budget {
                return candidate;
            }
        }
    }

    truncate_right(&full, budget)
}

fn render_directory_row(
    segments: &[String],
    depth: usize,
    inner_width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let indent_cols = compute_indent_cols(depth, inner_width);
    let budget = inner_width.saturating_sub(indent_cols);
    let label = format_directory_header(segments, budget);

    if indent_cols == 0 {
        Line::from(Span::styled(label, theme.muted_style()))
    } else {
        Line::from(vec![
            Span::raw(" ".repeat(indent_cols)),
            Span::styled(label, theme.muted_style()),
        ])
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Pure file-row renderer takes immutable file metadata, tree depth, review progress, and viewport width"
)]
fn render_file_row(
    file: &FileAnalysis,
    filename: &str,
    depth: usize,
    (reviewed, total): (usize, usize),
    comment_count: usize,
    is_selected: bool,
    inner_width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let (progress_glyph, progress_style) = progress_indicator(reviewed, total, theme);
    let status_glyph = file_status_sidebar_glyph(file.status);
    let (badge_text, badge_style) = build_file_badge(file, comment_count, theme);

    let indent_cols = compute_indent_cols(depth, inner_width);
    let prefix_width = indent_cols.saturating_add(4); // "<indent><progress> <status> "

    if inner_width < prefix_width {
        let compact = truncate_right(
            &format!("{progress_glyph} {status_glyph} {filename}"),
            inner_width,
        );
        let style = if is_selected {
            theme.selection_style()
        } else {
            theme.text_style()
        };
        return Line::from(Span::styled(compact, style));
    }

    let raw_badge_width = if badge_text.is_empty() {
        0
    } else {
        display_width(&badge_text).saturating_add(1)
    };
    let remaining_after_prefix = inner_width.saturating_sub(prefix_width);
    let show_badge = raw_badge_width > 0
        && remaining_after_prefix >= raw_badge_width.saturating_add(MIN_FILENAME_WITH_BADGE);
    let badge_width = if show_badge { raw_badge_width } else { 0 };
    let filename_budget = remaining_after_prefix.saturating_sub(badge_width);
    let rendered_filename = truncate_right(filename, filename_budget);
    let filename_width = display_width(&rendered_filename);
    let used = prefix_width
        .saturating_add(filename_width)
        .saturating_add(badge_width);
    let pad = inner_width.saturating_sub(used);
    let indent = " ".repeat(indent_cols);

    if is_selected {
        render_selected_file_spans(
            file,
            &indent,
            progress_glyph,
            status_glyph,
            rendered_filename,
            pad,
            show_badge.then_some(badge_text.as_str()),
            theme,
        )
    } else {
        render_unselected_file_spans(
            file,
            indent,
            progress_glyph,
            progress_style,
            status_glyph,
            rendered_filename,
            pad,
            show_badge.then_some((badge_text, badge_style)),
            theme,
        )
    }
}

fn progress_indicator(
    reviewed: usize,
    total: usize,
    theme: &ResolvedTheme,
) -> (&'static str, Style) {
    if total == 0 {
        ("·", theme.muted_style())
    } else if reviewed >= total {
        ("✓", theme.approved_style().add_modifier(Modifier::BOLD))
    } else if reviewed > 0 {
        ("◐", theme.accent_style())
    } else {
        ("○", theme.muted_style())
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Focused selected-row span builder keeps render_file_row flat and readable"
)]
fn render_selected_file_spans(
    file: &FileAnalysis,
    indent: &str,
    progress_glyph: &'static str,
    status_glyph: &'static str,
    filename: String,
    pad: usize,
    badge: Option<&str>,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let sel = theme.selection_style();
    let status_style = theme.selected_file_status_style(file.status);
    let mut spans = vec![
        Span::styled(format!("{indent}{progress_glyph} "), sel),
        Span::styled(status_glyph, status_style),
        Span::styled(" ", sel),
        Span::styled(filename, sel),
    ];
    if pad > 0 {
        spans.push(Span::styled(" ".repeat(pad), sel));
    }
    if let Some(badge_text) = badge {
        spans.push(Span::styled(format!(" {badge_text}"), sel));
    }
    Line::from(spans)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Focused unselected-row span builder keeps render_file_row flat and readable"
)]
fn render_unselected_file_spans(
    file: &FileAnalysis,
    indent: String,
    progress_glyph: &'static str,
    progress_style: Style,
    status_glyph: &'static str,
    filename: String,
    pad: usize,
    badge: Option<(String, Style)>,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let status_style = theme.file_status_style(file.status);
    let mut spans = Vec::with_capacity(8);
    if !indent.is_empty() {
        spans.push(Span::raw(indent));
    }
    spans.push(Span::styled(progress_glyph, progress_style));
    spans.push(Span::raw(" "));
    spans.push(Span::styled(status_glyph, status_style));
    spans.push(Span::raw(" "));
    spans.push(Span::styled(filename, theme.text_style()));
    if pad > 0 {
        spans.push(Span::raw(" ".repeat(pad)));
    }
    if let Some((badge_text, badge_style)) = badge {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(badge_text, badge_style));
    }
    Line::from(spans)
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

    use diffvet_core::{FileStatus, ReviewBudget, ReviewLane, ThemeConfig, ThemePreset};

    use super::*;

    fn fake_file(path: &str) -> FileAnalysis {
        fake_file_in_lane(path, ReviewLane::CoreLogic)
    }

    fn fake_file_in_lane(path: &str, lane: ReviewLane) -> FileAnalysis {
        FileAnalysis {
            file_index: 0,
            path: PathBuf::from(path),
            old_path: None,
            status: FileStatus::Modified,
            lane,
            flag_reasons: Vec::new(),
            mechanical_reason: None,
            hunks: Vec::new(),
            finding_indices: Vec::new(),
            max_severity: None,
            additions: 1,
            deletions: 0,
        }
    }

    fn fake_report(files: Vec<FileAnalysis>) -> AnalysisReport {
        AnalysisReport {
            source_label: "test".to_owned(),
            files,
            findings: Vec::new(),
            budget: ReviewBudget {
                total_files: 0,
                flagged_files: 0,
                core_logic_files: 0,
                mechanical_files: 0,
                lines_added: 0,
                lines_removed: 0,
                total_loc_delta: 0,
                flagged_loc: 0,
                core_logic_loc: 0,
                mechanical_loc: 0,
                total_hunks: 0,
                flagged_hunks: 0,
                core_logic_hunks: 0,
                mechanical_hunks: 0,
                reviewable_hunks: 0,
                mechanical_pct: 0.0,
                core_logic_pct: 0.0,
                flagged_pct: 0.0,
                total_findings: 0,
                error_findings: 0,
                warn_findings: 0,
                info_findings: 0,
            },
            analyzer_metadata: Vec::new(),
            analyzer_diagnostics: Vec::new(),
            moved_blocks: Vec::new(),
        }
    }

    /// Formats a `SidebarTreeLayout` into human-readable indented rows for concise tree assertions.
    fn format_layout_outline(layout: &SidebarTreeLayout, report: &AnalysisReport) -> Vec<String> {
        layout
            .rows
            .iter()
            .map(|row| match *row {
                SidebarRow::GroupHeader {
                    group,
                    file_count,
                    collapsed,
                } => {
                    let icon = if collapsed { "▶" } else { "▼" };
                    format!("{icon} {} ({file_count})", group.as_str())
                }
                SidebarRow::DirectoryHeader {
                    directory_index,
                    depth,
                } => {
                    let indent = "  ".repeat(depth + 1);
                    let dir = layout.directories[directory_index].join("/");
                    format!("{indent}{dir}/")
                }
                SidebarRow::File { analysis_index } => {
                    let depth = layout.file_depths[analysis_index];
                    let indent = "  ".repeat(depth + 1);
                    let name = &layout.filenames[analysis_index];
                    format!(
                        "{indent}{name} [#{analysis_index}:{}]",
                        report.files[analysis_index].path.display()
                    )
                }
                SidebarRow::LaneHeader { lane, .. } => format!("LANE {}", lane.as_str()),
            })
            .collect()
    }

    #[test]
    fn collapses_single_child_chains_and_branches_only_on_divergence() {
        let report = fake_report(vec![
            fake_file("crates/diffvet-core/src/analysis/lanes.rs"),
            fake_file("crates/diffvet-core/src/analysis/tests_group.rs"),
            fake_file("crates/diffvet-tui/src/state.rs"),
            fake_file("crates/diffvet-tui/src/ui/sidebar.rs"),
            fake_file("crates/diffvet-tui/src/ui/diff_pane.rs"),
            fake_file("crates/diffvet-tui/src/ui/header.rs"),
        ]);

        let layout = build_sidebar_tree_layout(&report, SidebarVisibility::default());
        let outline = format_layout_outline(&layout, &report);

        assert_eq!(
            outline,
            vec![
                "▼ Core Logic (6)",
                "  crates/",
                "    diffvet-core/src/analysis/",
                "      lanes.rs [#0:crates/diffvet-core/src/analysis/lanes.rs]",
                "      tests_group.rs [#1:crates/diffvet-core/src/analysis/tests_group.rs]",
                "    diffvet-tui/src/",
                "      state.rs [#2:crates/diffvet-tui/src/state.rs]",
                "      ui/",
                "        sidebar.rs [#3:crates/diffvet-tui/src/ui/sidebar.rs]",
                "        diff_pane.rs [#4:crates/diffvet-tui/src/ui/diff_pane.rs]",
                "        header.rs [#5:crates/diffvet-tui/src/ui/header.rs]",
            ]
        );
    }

    #[test]
    fn root_level_files_render_directly_under_group_header_without_directory_row() {
        let report = fake_report(vec![
            fake_file("Cargo.toml"),
            fake_file("README.md"),
            fake_file("src/lib.rs"),
        ]);

        let layout = build_sidebar_tree_layout(&report, SidebarVisibility::default());
        let outline = format_layout_outline(&layout, &report);

        assert_eq!(
            outline,
            vec![
                "▼ Core Logic (3)",
                "  Cargo.toml [#0:Cargo.toml]",
                "  README.md [#1:README.md]",
                "  src/",
                "    lib.rs [#2:src/lib.rs]",
            ]
        );
        assert_eq!(layout.file_depths[0], 0);
        assert_eq!(layout.file_depths[1], 0);
        assert_eq!(layout.file_depths[2], 1);
    }

    #[test]
    fn single_deep_file_collapses_entire_chain_to_one_header_row() {
        let report = fake_report(vec![fake_file(
            "crates/diffvet-core/src/rules/tier2/err_swallowed_catch.rs",
        )]);

        let layout = build_sidebar_tree_layout(&report, SidebarVisibility::default());
        let outline = format_layout_outline(&layout, &report);

        assert_eq!(
            outline,
            vec![
                "▼ Core Logic (1)",
                "  crates/diffvet-core/src/rules/tier2/",
                "    err_swallowed_catch.rs [#0:crates/diffvet-core/src/rules/tier2/err_swallowed_catch.rs]",
            ]
        );
    }

    #[test]
    fn flagged_group_preserves_severity_order_with_contiguous_directory_runs() {
        let mut f0 = fake_file_in_lane("crates/zeta/src/critical.rs", ReviewLane::Flagged);
        f0.max_severity = Some(RuleSeverity::Error);
        let mut f1 = fake_file_in_lane("crates/zeta/src/secret.rs", ReviewLane::Flagged);
        f1.max_severity = Some(RuleSeverity::Error);
        let mut f2 = fake_file_in_lane("Cargo.toml", ReviewLane::Flagged);
        f2.max_severity = Some(RuleSeverity::Error);
        let mut f3 = fake_file_in_lane("crates/alpha/src/warn.rs", ReviewLane::Flagged);
        f3.max_severity = Some(RuleSeverity::Warn);
        let mut f4 = fake_file_in_lane("crates/zeta/src/info.rs", ReviewLane::Flagged);
        f4.max_severity = Some(RuleSeverity::Info);

        let report = fake_report(vec![f0, f1, f2, f3, f4]);
        let layout = build_sidebar_tree_layout(&report, SidebarVisibility::default());
        let outline = format_layout_outline(&layout, &report);

        assert_eq!(
            outline,
            vec![
                "▼ Flagged (5)",
                "  crates/zeta/src/",
                "    critical.rs [#0:crates/zeta/src/critical.rs]",
                "    secret.rs [#1:crates/zeta/src/secret.rs]",
                "  Cargo.toml [#2:Cargo.toml]",
                "  crates/alpha/src/",
                "    warn.rs [#3:crates/alpha/src/warn.rs]",
                "  crates/zeta/src/",
                "    info.rs [#4:crates/zeta/src/info.rs]",
            ]
        );
    }

    #[test]
    fn duplicate_filenames_disambiguate_naturally_via_tree_branches() {
        let report = fake_report(vec![
            fake_file("Cargo.toml"),
            fake_file("crates/diffvet-cli/Cargo.toml"),
            fake_file("crates/diffvet-core/src/diff/mod.rs"),
            fake_file("crates/diffvet-core/src/rules/mod.rs"),
            fake_file("packages/billing-service/src/handlers/index.ts"),
            fake_file("packages/payments-service/src/handlers/index.ts"),
        ]);

        let layout = build_sidebar_tree_layout(&report, SidebarVisibility::default());
        let outline = format_layout_outline(&layout, &report);

        assert_eq!(
            outline,
            vec![
                "▼ Core Logic (6)",
                "  Cargo.toml [#0:Cargo.toml]",
                "  crates/",
                "    diffvet-cli/",
                "      Cargo.toml [#1:crates/diffvet-cli/Cargo.toml]",
                "    diffvet-core/src/",
                "      diff/",
                "        mod.rs [#2:crates/diffvet-core/src/diff/mod.rs]",
                "      rules/",
                "        mod.rs [#3:crates/diffvet-core/src/rules/mod.rs]",
                "  packages/",
                "    billing-service/src/handlers/",
                "      index.ts [#4:packages/billing-service/src/handlers/index.ts]",
                "    payments-service/src/handlers/",
                "      index.ts [#5:packages/payments-service/src/handlers/index.ts]",
            ]
        );
    }

    #[test]
    fn directory_header_applies_middle_elision_before_right_truncation() {
        let segs: Vec<String> = ["crates", "diffvet-core", "src", "rules", "tier2"]
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();

        // Full path fits at 36+ cells.
        assert_eq!(
            format_directory_header(&segs, 40),
            "crates/diffvet-core/src/rules/tier2/"
        );

        // Middle-elides preserving first segment and as many trailing segments as fit.
        assert_eq!(
            format_directory_header(&segs, 26),
            "crates/…/src/rules/tier2/"
        );
        assert_eq!(format_directory_header(&segs, 22), "crates/…/rules/tier2/");
        assert_eq!(format_directory_header(&segs, 16), "crates/…/tier2/");

        // When even `first/…/last/` cannot fit, right-truncates cleanly within budget.
        let right_trunc = format_directory_header(&segs, 12);
        assert_eq!(right_trunc, "crates/diff…");
        assert!(display_width(&right_trunc) <= 12);

        // Single-segment overlong directory right-truncates cleanly.
        let single = vec!["very_long_directory_name".to_owned()];
        assert_eq!(format_directory_header(&single, 12), "very_long_d…");

        // Zero budget produces empty string without panic.
        assert_eq!(format_directory_header(&segs, 0), "");
    }

    #[test]
    fn adaptive_indentation_shrinks_on_narrow_sidebars_and_caps_deep_trees() {
        // Normal sidebar (>= 26 inner / >= 28 outer): 2-space steps, capped cleanly.
        assert_eq!(compute_indent_cols(0, 34), 2);
        assert_eq!(compute_indent_cols(1, 34), 4);
        assert_eq!(compute_indent_cols(2, 34), 6);
        assert_eq!(compute_indent_cols(3, 34), 8);
        assert_eq!(compute_indent_cols(5, 34), 12);
        assert_eq!(compute_indent_cols(12, 34), 12); // capped!

        // Narrow sidebar (< 26 inner / < 28 outer, e.g. 80x24 -> 22 inner cols): 1-space steps.
        assert_eq!(compute_indent_cols(0, 22), 1);
        assert_eq!(compute_indent_cols(1, 22), 2);
        assert_eq!(compute_indent_cols(2, 22), 3);
        assert_eq!(compute_indent_cols(4, 22), 5);
        assert_eq!(compute_indent_cols(10, 22), 5); // capped so filename keeps >= 13 cells!

        // Minimum sidebar (16 outer / 14 inner): caps at 2 spaces.
        assert_eq!(compute_indent_cols(0, 14), 1);
        assert_eq!(compute_indent_cols(1, 14), 2);
        assert_eq!(compute_indent_cols(8, 14), 2);

        // Extreme tiny width drops indentation to 0.
        assert_eq!(compute_indent_cols(3, 8), 0);
    }

    #[test]
    fn unicode_and_control_characters_respect_display_width_across_all_widths() {
        let file = fake_file("src/\x1b[31mモジュール/サブ/テスト\tファイル.rs");
        let split = split_display_path(&file.path);
        let theme = ResolvedTheme::default();

        assert!(!split.filename.contains('\x1b'));
        assert!(!split.filename.contains('\t'));
        for seg in &split.parent_segments {
            assert!(!seg.contains('\x1b'));
            assert!(!seg.contains('\t'));
        }

        for width in 1..=45 {
            let dir_line = render_directory_row(&split.parent_segments, 2, width, &theme);
            let dir_w: usize = dir_line
                .spans
                .iter()
                .map(|s| display_width(&s.content))
                .sum();
            assert!(dir_w <= width, "dir width={width} exceeded: {dir_w}");

            for is_selected in [false, true] {
                let file_line = render_file_row(
                    &file,
                    &split.filename,
                    3,
                    (0, 1),
                    0,
                    is_selected,
                    width,
                    &theme,
                );
                let file_w: usize = file_line
                    .spans
                    .iter()
                    .map(|s| display_width(&s.content))
                    .sum();
                assert!(
                    file_w <= width,
                    "file width={width} selected={is_selected} exceeded: {file_w}"
                );
            }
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
                let filename = split_display_path(&file.path).filename;

                // Unselected row at depth 1 on 40-col inner width (`    ○ X filename...`).
                let unselected = render_file_row(&file, &filename, 1, (0, 1), 0, false, 40, &theme);
                let plain_unsel: String = unselected
                    .spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect();
                let expected_prefix = format!("    ○ {expected_glyph} {filename}");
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
                let selected = render_file_row(&file, &filename, 1, (0, 1), 0, true, 40, &theme);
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
