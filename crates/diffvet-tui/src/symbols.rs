//! Cached Tree-sitter enclosing-symbol index, sticky breadcrumb layout, and symbol-jump targets.
//!
//! Powered by `diffvet-langs` `symbols.scm` queries (`ParsedFile::enclosing_symbols`) while
//! honoring configured `[languages.overrides]` glob mappings and `#!` shebang/content sniffing.
//! Gracefully omits symbol metadata for binary files, unsupported languages, and patch-only diffs
//! without full file contents.

use std::collections::HashMap;
use std::hash::BuildHasher;
use std::path::Path;

use diffvet_core::{
    CompiledLanguageOverrides, DiffLineKind, FileDiff, FileStatus, HunkId, LanguagesConfig,
};
use diffvet_langs::{EnclosingSymbol, LanguageRegistry, SymbolKind};

use crate::context::HunkContextExpansion;
use crate::state::DiffRow;
use crate::ui::{display_width, sanitize_display_text, truncate_right};

/// Minimum inner diff-pane width (in terminal columns) required to render the sticky breadcrumb.
pub const MIN_BREADCRUMB_PANE_WIDTH: usize = 12;

/// Minimum inner diff-pane height (in rows) required to reserve a 1-line sticky breadcrumb.
pub const MIN_BREADCRUMB_PANE_HEIGHT: usize = 4;

/// Visual separator placed between enclosing symbol segments (`Outer › Inner › method`).
pub const BREADCRUMB_SEPARATOR: &str = " › ";

/// Leading prefix rendered when outer breadcrumb segments are elided to fit narrow viewports.
const BREADCRUMB_ELIDED_PREFIX: &str = "… › ";

/// Upper bound on distinct visible lines for direct per-line `ParsedFile::enclosing_symbols`
/// caching; larger diffs switch to a single `ParsedFile::symbols` pass producing identical results.
const PER_LINE_QUERY_THRESHOLD: usize = 256;

/// Which side of a [`FileDiff`] produced an enclosing symbol chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SymbolSide {
    /// Before-edit source (`old_line_no` / `before_content`).
    Before,
    /// After-edit source (`new_line_no` / `after_content`).
    After,
}

/// A single named enclosing symbol segment in a breadcrumb chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolSegment {
    /// Whether this symbol is a function/method or a type declaration.
    pub kind: SymbolKind,
    /// Sanitized single-line display name (guaranteed non-empty).
    pub name: String,
    /// 1-based inclusive start line of the symbol definition in its file side.
    pub start_line: u32,
    /// 1-based inclusive end line of the symbol definition in its file side.
    pub end_line: u32,
}

/// Resolved non-empty enclosing symbol chain for a line or diff row, ordered outermost to innermost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSymbolChain {
    /// File side (`Before` or `After`) whose line coordinates define this chain.
    pub side: SymbolSide,
    /// Enclosing named symbols ordered from outermost to innermost.
    pub segments: Vec<SymbolSegment>,
}

impl ResolvedSymbolChain {
    /// Formats the chain as a single display string joined by ` › ` (e.g., `Service › compute`).
    #[must_use]
    pub fn display_path(&self) -> String {
        let mut out = String::new();
        for (idx, seg) in self.segments.iter().enumerate() {
            if idx > 0 {
                out.push_str(BREADCRUMB_SEPARATOR);
            }
            out.push_str(&seg.name);
        }
        out
    }

    fn same_qualified_names(&self, other: &Self) -> bool {
        self.segments.len() == other.segments.len()
            && self
                .segments
                .iter()
                .zip(&other.segments)
                .all(|(a, b)| a.kind == b.kind && a.name == b.name)
    }

    fn same_exact_span(&self, other: &Self) -> bool {
        self.side == other.side && self.segments == other.segments
    }
}

/// A navigable modified enclosing-symbol jump target (`]m` / `[m`) in the active file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModifiedSymbolTarget {
    /// Index into [`crate::DiffViewState::rows`] of the first modified line inside this symbol.
    pub row_index: usize,
    /// Enclosing hunk index owning `row_index`.
    pub hunk_index: usize,
    /// Enclosing symbol chain (outermost to innermost) for this target.
    pub chain: ResolvedSymbolChain,
    /// Optional peer chain when both `Before` and `After` modified lines belong to this target.
    peer_chain: Option<ResolvedSymbolChain>,
}

impl ModifiedSymbolTarget {
    fn matches_exact(&self, chain: &ResolvedSymbolChain) -> bool {
        self.chain.same_exact_span(chain)
            || self
                .peer_chain
                .as_ref()
                .is_some_and(|peer| peer.same_exact_span(chain))
    }

    fn matches_cross_side_in_hunk(&self, hunk_index: usize, chain: &ResolvedSymbolChain) -> bool {
        self.hunk_index == hunk_index
            && self.chain.side != chain.side
            && self.chain.same_qualified_names(chain)
    }
}

/// Styled piece produced by [`format_breadcrumb_segments`] for single-line breadcrumb rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreadcrumbPart {
    /// Text slice to render (already sanitized and width-bounded).
    pub text: String,
    /// Semantic role used by the renderer to pick theme styling.
    pub role: BreadcrumbPartRole,
}

/// Visual role of a [`BreadcrumbPart`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreadcrumbPartRole {
    /// Leading elision prefix (`… › `) or inter-segment separator (` › `).
    Separator,
    /// Named symbol segment (`kind` and whether it is the innermost active symbol).
    Symbol {
        /// Symbol category (`Type` vs `Function`).
        kind: SymbolKind,
        /// `true` for the rightmost (innermost) symbol in the chain.
        is_innermost: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IndexedSymbol {
    segment: SymbolSegment,
    start_byte: usize,
    byte_len: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum SideSymbols {
    #[default]
    Empty,
    ByLine(HashMap<u32, Vec<SymbolSegment>>),
    AllSymbols(Vec<IndexedSymbol>),
}

impl SideSymbols {
    const fn is_active(&self) -> bool {
        !matches!(self, Self::Empty)
    }

    fn enclosing_for_line(&self, line: u32) -> Option<Vec<SymbolSegment>> {
        if line == 0 {
            return None;
        }
        match self {
            Self::Empty => None,
            Self::ByLine(map) => map.get(&line).filter(|segs| !segs.is_empty()).cloned(),
            Self::AllSymbols(symbols) => {
                let prefix_len = symbols.partition_point(|sym| sym.segment.start_line <= line);
                let mut matches: Vec<&IndexedSymbol> = symbols[..prefix_len]
                    .iter()
                    .filter(|sym| line <= sym.segment.end_line)
                    .collect();
                if matches.is_empty() {
                    return None;
                }
                // Outermost to innermost (exact reverse of `ParsedFile::enclosing_symbols`).
                matches.sort_by(|a, b| {
                    b.byte_len
                        .cmp(&a.byte_len)
                        .then_with(|| a.start_byte.cmp(&b.start_byte))
                        .then_with(|| b.segment.kind.cmp(&a.segment.kind))
                });
                Some(matches.into_iter().map(|sym| sym.segment.clone()).collect())
            }
        }
    }
}

/// Cached enclosing-symbol index for a single [`FileDiff`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileSymbols {
    before: SideSymbols,
    after: SideSymbols,
}

impl FileSymbols {
    /// Returns `true` when symbol metadata is available for at least one side of this file.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.before.is_active() || self.after.is_active()
    }

    /// Returns the outermost-to-innermost enclosing named symbol chain covering 1-based `line`
    /// on `side`, or `None` when outside any named symbol or unavailable.
    #[must_use]
    pub fn enclosing_for_line(&self, side: SymbolSide, line: u32) -> Option<ResolvedSymbolChain> {
        let store = match side {
            SymbolSide::Before => &self.before,
            SymbolSide::After => &self.after,
        };
        let segments = store.enclosing_for_line(line)?;
        Some(ResolvedSymbolChain { side, segments })
    }
}

/// Builds cached enclosing symbols for `file_diff` using default language mappings.
#[must_use]
pub fn build_file_symbols<S: BuildHasher>(
    file_diff: &FileDiff,
    expanded_contexts: &HashMap<HunkId, HunkContextExpansion, S>,
) -> FileSymbols {
    build_file_symbols_with_languages(file_diff, expanded_contexts, &LanguagesConfig::default())
}

/// Builds cached enclosing symbols for `file_diff`, honoring configured `[languages.overrides]`
/// glob mappings and `#!` shebang/content sniffing.
#[must_use]
pub fn build_file_symbols_with_languages<S: BuildHasher>(
    file_diff: &FileDiff,
    expanded_contexts: &HashMap<HunkId, HunkContextExpansion, S>,
    languages: &LanguagesConfig,
) -> FileSymbols {
    let compiled = languages.compile_overrides();
    build_file_symbols_with_compiled_overrides(file_diff, expanded_contexts, &compiled)
}

/// Builds cached enclosing symbols for `file_diff` using a precompiled
/// [`CompiledLanguageOverrides`] matcher and `#!` shebang/content sniffing.
///
/// Gracefully returns an empty [`FileSymbols`] for binary files, zero-hunk files, unsupported
/// languages, or patch-only diffs without full `before_content` / `after_content`.
#[must_use]
pub fn build_file_symbols_with_compiled_overrides<S: BuildHasher>(
    file_diff: &FileDiff,
    expanded_contexts: &HashMap<HunkId, HunkContextExpansion, S>,
    overrides: &CompiledLanguageOverrides,
) -> FileSymbols {
    if file_diff.status == FileStatus::Binary || file_diff.hunks.is_empty() {
        return FileSymbols::default();
    }

    let Ok(registry) = LanguageRegistry::shared_defaults() else {
        return FileSymbols::default();
    };

    let after_path = file_diff.path.as_path();
    let before_path = file_diff.old_path.as_deref().unwrap_or(after_path);

    let after_source = file_diff.after_content();
    let before_source = file_diff.before_content();

    let after = build_side_symbols(
        registry,
        after_path,
        overrides,
        after_source.as_deref(),
        &collect_side_lines(file_diff, expanded_contexts, false),
    );
    let before = build_side_symbols(
        registry,
        before_path,
        overrides,
        before_source.as_deref(),
        &collect_side_lines(file_diff, expanded_contexts, true),
    );

    FileSymbols { before, after }
}

fn build_side_symbols(
    registry: &LanguageRegistry,
    path: &Path,
    overrides: &CompiledLanguageOverrides,
    source: Option<&str>,
    lines: &[u32],
) -> SideSymbols {
    let Some(text) = source else {
        return SideSymbols::Empty;
    };
    if text.is_empty() || lines.is_empty() {
        return SideSymbols::Empty;
    }

    let Some(lang_id) = resolve_symbol_language_id(registry, path, overrides.resolve(path), text)
    else {
        return SideSymbols::Empty;
    };

    let Ok(parsed) = registry.parse_with_id_for_path(lang_id, path, text) else {
        return SideSymbols::Empty;
    };
    if !parsed.has_symbols_query() {
        return SideSymbols::Empty;
    }

    if lines.len() <= PER_LINE_QUERY_THRESHOLD {
        let mut by_line = HashMap::new();
        for &line in lines {
            let chain = named_segments_outer_to_inner(parsed.enclosing_symbols(line));
            if !chain.is_empty() {
                by_line.insert(line, chain);
            }
        }
        if by_line.is_empty() {
            SideSymbols::Empty
        } else {
            SideSymbols::ByLine(by_line)
        }
    } else {
        let mut all: Vec<IndexedSymbol> = parsed
            .symbols()
            .into_iter()
            .filter_map(to_indexed_symbol)
            .collect();
        all.sort_by_key(|sym| sym.segment.start_line);
        if all.is_empty() {
            SideSymbols::Empty
        } else {
            SideSymbols::AllSymbols(all)
        }
    }
}

fn resolve_symbol_language_id(
    registry: &LanguageRegistry,
    path: &Path,
    override_id: Option<&str>,
    source: &str,
) -> Option<&'static str> {
    let pack = if let Some(id) = override_id {
        registry.get(id)
    } else {
        registry.for_path_and_content(path, source)
    }?;
    pack.queries().symbols.is_some().then(|| pack.id())
}

fn push_nonzero_line(lines: &mut Vec<u32>, line_no: Option<u32>) {
    if let Some(n) = line_no.filter(|&n| n > 0) {
        lines.push(n);
    }
}

fn collect_side_lines<S: BuildHasher>(
    file_diff: &FileDiff,
    expanded_contexts: &HashMap<HunkId, HunkContextExpansion, S>,
    is_before: bool,
) -> Vec<u32> {
    let pick = |old_no: Option<u32>, new_no: Option<u32>| if is_before { old_no } else { new_no };
    let mut lines = Vec::new();
    for hunk in &file_diff.hunks {
        for line in &hunk.lines {
            push_nonzero_line(&mut lines, pick(line.old_line_no, line.new_line_no));
        }
        if let Some(exp) = expanded_contexts.get(&hunk.id) {
            for ctx in exp.before_lines.iter().chain(&exp.after_lines) {
                push_nonzero_line(&mut lines, pick(ctx.old_line_no, ctx.new_line_no));
            }
        }
    }
    lines.sort_unstable();
    lines.dedup();
    lines
}

fn named_segments_outer_to_inner(
    enclosing_inner_first: Vec<EnclosingSymbol>,
) -> Vec<SymbolSegment> {
    enclosing_inner_first
        .into_iter()
        .rev()
        .filter_map(to_symbol_segment)
        .collect()
}

fn to_symbol_segment(symbol: EnclosingSymbol) -> Option<SymbolSegment> {
    let raw_name = symbol.name?;
    let clean = sanitize_symbol_name(&raw_name);
    if clean.is_empty() {
        return None;
    }
    Some(SymbolSegment {
        kind: symbol.kind,
        name: clean,
        start_line: symbol.span.start_line,
        end_line: symbol.span.end_line,
    })
}

fn to_indexed_symbol(symbol: EnclosingSymbol) -> Option<IndexedSymbol> {
    let start_byte = symbol.span.start_byte;
    let byte_len = symbol.span.byte_len();
    let segment = to_symbol_segment(symbol)?;
    Some(IndexedSymbol {
        segment,
        start_byte,
        byte_len,
    })
}

fn sanitize_symbol_name(raw: &str) -> String {
    let sanitized = sanitize_display_text(raw);
    let mut out = String::with_capacity(sanitized.len());
    let mut prev_space = true;
    for ch in sanitized.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Resolves the enclosing symbol chain for `rows[row_idx]`, handling unified lines, side-by-side
/// split lines, expanded context (`e`), collapsed/expanded re-indented rows, inline findings and
/// comments (inheriting from the nearest preceding code row in the hunk), and uncollapsed hunk
/// headers (inheriting from the first code row in the hunk).
#[must_use]
pub fn resolve_row_symbol_chain(
    rows: &[DiffRow],
    row_idx: usize,
    symbols: &FileSymbols,
) -> Option<ResolvedSymbolChain> {
    if !symbols.is_active() {
        return None;
    }
    let row = rows.get(row_idx)?;
    if let Some(chain) = resolve_direct_code_row_symbol(row, symbols) {
        return Some(chain);
    }

    match row {
        DiffRow::InlineFinding {
            hunk_index: Some(hunk_idx),
            ..
        }
        | DiffRow::InlineComment {
            hunk_index: Some(hunk_idx),
            ..
        } => {
            for candidate in rows[..row_idx].iter().rev() {
                if row_hunk_index(candidate) != Some(*hunk_idx) {
                    break;
                }
                if is_code_row(candidate) {
                    return resolve_direct_code_row_symbol(candidate, symbols);
                }
            }
            // Hunk-level annotations sit directly beneath `HunkHeader` before any code row.
            resolve_first_code_row_in_hunk(rows, row_idx + 1, *hunk_idx, symbols)
        }
        DiffRow::HunkHeader {
            hunk_index,
            collapsed: false,
            ..
        } => resolve_first_code_row_in_hunk(rows, row_idx + 1, *hunk_index, symbols),
        DiffRow::GroupedHunkSeparator {
            member_hunk_index, ..
        } => resolve_first_code_row_in_hunk(rows, row_idx + 1, *member_hunk_index, symbols),
        _ => None,
    }
}

fn resolve_first_code_row_in_hunk(
    rows: &[DiffRow],
    start_idx: usize,
    hunk_index: usize,
    symbols: &FileSymbols,
) -> Option<ResolvedSymbolChain> {
    for candidate in rows.get(start_idx..).unwrap_or(&[]) {
        if matches!(
            candidate,
            DiffRow::HunkHeader { .. } | DiffRow::GroupedHunkSeparator { .. }
        ) {
            break;
        }
        if row_hunk_index(candidate) != Some(hunk_index) {
            break;
        }
        if is_code_row(candidate) {
            return resolve_direct_code_row_symbol(candidate, symbols);
        }
    }
    None
}

fn is_code_row(row: &DiffRow) -> bool {
    matches!(
        row,
        DiffRow::DiffLine { .. }
            | DiffRow::SplitLine { .. }
            | DiffRow::ExpandedContext { .. }
            | DiffRow::ReindentedLine { .. }
            | DiffRow::CollapsedReindented { .. }
    )
}

fn row_hunk_index(row: &DiffRow) -> Option<usize> {
    match row {
        DiffRow::HunkHeader { hunk_index, .. }
        | DiffRow::DiffLine { hunk_index, .. }
        | DiffRow::SplitLine { hunk_index, .. }
        | DiffRow::ExpandedContext { hunk_index, .. }
        | DiffRow::CollapsedReindented { hunk_index, .. }
        | DiffRow::ReindentedLine { hunk_index, .. } => Some(*hunk_index),
        DiffRow::GroupedHunkSeparator {
            member_hunk_index, ..
        } => Some(*member_hunk_index),
        DiffRow::InlineFinding { hunk_index, .. } | DiffRow::InlineComment { hunk_index, .. } => {
            *hunk_index
        }
        DiffRow::Notice(_) => None,
    }
}

fn resolve_direct_code_row_symbol(
    row: &DiffRow,
    symbols: &FileSymbols,
) -> Option<ResolvedSymbolChain> {
    match row {
        DiffRow::DiffLine {
            kind,
            old_line_no,
            new_line_no,
            ..
        } => {
            if *kind == DiffLineKind::Removed {
                old_line_no.and_then(|line| symbols.enclosing_for_line(SymbolSide::Before, line))
            } else {
                new_line_no
                    .and_then(|line| symbols.enclosing_for_line(SymbolSide::After, line))
                    .or_else(|| {
                        old_line_no
                            .and_then(|line| symbols.enclosing_for_line(SymbolSide::Before, line))
                    })
            }
        }
        DiffRow::SplitLine { left, right, .. } => {
            let right_modified = right
                .as_ref()
                .is_some_and(|cell| cell.kind != DiffLineKind::Context);
            let left_modified = left
                .as_ref()
                .is_some_and(|cell| cell.kind != DiffLineKind::Context);

            if left_modified && !right_modified {
                left.as_ref()
                    .and_then(|cell| cell.line_no)
                    .and_then(|line| symbols.enclosing_for_line(SymbolSide::Before, line))
                    .or_else(|| {
                        right
                            .as_ref()
                            .and_then(|cell| cell.line_no)
                            .and_then(|line| symbols.enclosing_for_line(SymbolSide::After, line))
                    })
            } else {
                right
                    .as_ref()
                    .and_then(|cell| cell.line_no)
                    .and_then(|line| symbols.enclosing_for_line(SymbolSide::After, line))
                    .or_else(|| {
                        left.as_ref()
                            .and_then(|cell| cell.line_no)
                            .and_then(|line| symbols.enclosing_for_line(SymbolSide::Before, line))
                    })
            }
        }
        DiffRow::ExpandedContext {
            old_line_no,
            new_line_no,
            ..
        }
        | DiffRow::ReindentedLine {
            old_line_no,
            new_line_no,
            ..
        } => new_line_no
            .and_then(|line| symbols.enclosing_for_line(SymbolSide::After, line))
            .or_else(|| {
                old_line_no.and_then(|line| symbols.enclosing_for_line(SymbolSide::Before, line))
            }),
        DiffRow::CollapsedReindented {
            old_line_span,
            new_line_span,
            ..
        } => new_line_span
            .and_then(|(start, _)| symbols.enclosing_for_line(SymbolSide::After, start))
            .or_else(|| {
                old_line_span
                    .and_then(|(start, _)| symbols.enclosing_for_line(SymbolSide::Before, start))
            }),
        _ => None,
    }
}

/// Returns `true` when at least one enclosing symbol in `chain` does not have its declaration
/// header line (`start_line`) visible inside `rows[scroll .. scroll + visible_height]`.
#[must_use]
pub fn should_show_sticky_breadcrumb(
    rows: &[DiffRow],
    scroll: usize,
    visible_height: usize,
    chain: &ResolvedSymbolChain,
) -> bool {
    if chain.segments.is_empty() {
        return false;
    }
    let start = scroll.min(rows.len());
    let end = start.saturating_add(visible_height).min(rows.len());
    let visible = &rows[start..end];

    chain.segments.iter().any(|seg| {
        !visible
            .iter()
            .any(|row| row_displays_line(row, chain.side, seg.start_line))
    })
}

fn row_displays_line(row: &DiffRow, side: SymbolSide, target_line: u32) -> bool {
    match row {
        DiffRow::DiffLine {
            old_line_no,
            new_line_no,
            ..
        }
        | DiffRow::ExpandedContext {
            old_line_no,
            new_line_no,
            ..
        }
        | DiffRow::ReindentedLine {
            old_line_no,
            new_line_no,
            ..
        } => match side {
            SymbolSide::After => *new_line_no == Some(target_line),
            SymbolSide::Before => *old_line_no == Some(target_line),
        },
        DiffRow::SplitLine { left, right, .. } => match side {
            SymbolSide::After => right
                .as_ref()
                .is_some_and(|cell| cell.line_no == Some(target_line)),
            SymbolSide::Before => left
                .as_ref()
                .is_some_and(|cell| cell.line_no == Some(target_line)),
        },
        DiffRow::HunkHeader { .. }
        | DiffRow::GroupedHunkSeparator { .. }
        | DiffRow::CollapsedReindented { .. }
        | DiffRow::InlineFinding { .. }
        | DiffRow::InlineComment { .. }
        | DiffRow::Notice(_) => false,
    }
}

/// Collects deduplicated modified enclosing-symbol jump targets (`]m` / `[m`) in display order
/// across the active file's rendered `rows`.
#[must_use]
pub fn collect_modified_symbol_targets(
    rows: &[DiffRow],
    symbols: &FileSymbols,
) -> Vec<ModifiedSymbolTarget> {
    if !symbols.is_active() {
        return Vec::new();
    }

    let mut targets: Vec<ModifiedSymbolTarget> = Vec::new();
    for (row_idx, row) in rows.iter().enumerate() {
        let Some(hunk_index) = modified_row_hunk_index(row) else {
            continue;
        };
        let Some(chain) = resolve_direct_code_row_symbol(row, symbols) else {
            continue;
        };

        if targets
            .iter()
            .any(|existing| existing.matches_exact(&chain))
        {
            continue;
        }

        // Pair before/after edits belonging to the same symbol within the same hunk or adjacent
        // modified run (e.g., `- old` followed by `+ new` inside the same function in unified view)
        // while keeping distinct same-named overloads at different spans separate.
        if let Some(existing) = targets.iter_mut().rev().find(|existing| {
            existing.peer_chain.is_none() && existing.matches_cross_side_in_hunk(hunk_index, &chain)
        }) {
            existing.peer_chain = Some(chain);
            continue;
        }
        if let Some(last) = targets.last_mut() {
            if last.peer_chain.is_none()
                && last.chain.side != chain.side
                && last.chain.same_qualified_names(&chain)
            {
                last.peer_chain = Some(chain);
                continue;
            }
        }

        targets.push(ModifiedSymbolTarget {
            row_index: row_idx,
            hunk_index,
            chain,
            peer_chain: None,
        });
    }

    targets
}

fn modified_row_hunk_index(row: &DiffRow) -> Option<usize> {
    match row {
        DiffRow::DiffLine {
            hunk_index,
            kind: DiffLineKind::Added | DiffLineKind::Removed,
            ..
        } => Some(*hunk_index),
        DiffRow::SplitLine {
            hunk_index,
            left,
            right,
        } if left
            .as_ref()
            .is_some_and(|cell| cell.kind != DiffLineKind::Context)
            || right
                .as_ref()
                .is_some_and(|cell| cell.kind != DiffLineKind::Context) =>
        {
            Some(*hunk_index)
        }
        _ => None,
    }
}

/// Resolves which index in `targets` the current `cursor` row belongs to, if any.
#[must_use]
pub fn find_cursor_symbol_target_index(
    rows: &[DiffRow],
    cursor: usize,
    symbols: &FileSymbols,
    targets: &[ModifiedSymbolTarget],
) -> Option<usize> {
    if let Some(exact_row_idx) = targets.iter().position(|t| t.row_index == cursor) {
        return Some(exact_row_idx);
    }

    let chain = resolve_row_symbol_chain(rows, cursor, symbols)?;
    if let Some(exact_span_idx) = targets.iter().position(|t| t.matches_exact(&chain)) {
        return Some(exact_span_idx);
    }

    if let Some(hunk_idx) = rows.get(cursor).and_then(row_hunk_index) {
        if let Some(hunk_match_idx) = targets
            .iter()
            .position(|t| t.matches_cross_side_in_hunk(hunk_idx, &chain))
        {
            return Some(hunk_match_idx);
        }
    }

    // Fallback when cursor sits on a `Before`-side line of a multi-hunk symbol recorded from the
    // `After` side (or vice versa), provided the qualified symbol name matches uniquely.
    let mut name_matches = targets
        .iter()
        .enumerate()
        .filter(|(_, t)| t.chain.same_qualified_names(&chain))
        .map(|(idx, _)| idx);
    let first = name_matches.next()?;
    if name_matches.next().is_none() {
        Some(first)
    } else {
        None
    }
}

/// Formats `segments` (outermost to innermost) into width-bounded [`BreadcrumbPart`]s fitting
/// within `max_width` terminal cells.
///
/// Prioritizes keeping the innermost (rightmost) symbol readable by eliding outer segments from
/// the left (`… › Inner › method`) before truncating the innermost symbol with a right ellipsis.
#[must_use]
pub fn format_breadcrumb_segments(
    segments: &[SymbolSegment],
    max_width: usize,
) -> Vec<BreadcrumbPart> {
    if segments.is_empty() || max_width == 0 {
        return Vec::new();
    }

    let sep_w = display_width(BREADCRUMB_SEPARATOR);
    let full_width = chain_display_width(segments, sep_w);
    if full_width <= max_width {
        return build_parts(segments, false);
    }

    let elided_w = display_width(BREADCRUMB_ELIDED_PREFIX);
    for start in 1..segments.len() {
        let suffix = &segments[start..];
        if elided_w.saturating_add(chain_display_width(suffix, sep_w)) <= max_width {
            return build_parts(suffix, true);
        }
    }

    let Some(innermost) = segments.last() else {
        return Vec::new();
    };
    if segments.len() > 1 && max_width >= elided_w.saturating_add(4) {
        let text = truncate_right(&innermost.name, max_width.saturating_sub(elided_w));
        vec![
            BreadcrumbPart {
                text: BREADCRUMB_ELIDED_PREFIX.to_owned(),
                role: BreadcrumbPartRole::Separator,
            },
            BreadcrumbPart {
                text,
                role: BreadcrumbPartRole::Symbol {
                    kind: innermost.kind,
                    is_innermost: true,
                },
            },
        ]
    } else {
        vec![BreadcrumbPart {
            text: truncate_right(&innermost.name, max_width),
            role: BreadcrumbPartRole::Symbol {
                kind: innermost.kind,
                is_innermost: true,
            },
        }]
    }
}

fn chain_display_width(segments: &[SymbolSegment], sep_w: usize) -> usize {
    let mut width = 0usize;
    for (idx, seg) in segments.iter().enumerate() {
        if idx > 0 {
            width = width.saturating_add(sep_w);
        }
        width = width.saturating_add(display_width(&seg.name));
    }
    width
}

fn build_parts(segments: &[SymbolSegment], with_elided_prefix: bool) -> Vec<BreadcrumbPart> {
    let mut parts = Vec::with_capacity(segments.len() * 2);
    if with_elided_prefix {
        parts.push(BreadcrumbPart {
            text: BREADCRUMB_ELIDED_PREFIX.to_owned(),
            role: BreadcrumbPartRole::Separator,
        });
    }
    let last_idx = segments.len().saturating_sub(1);
    for (idx, seg) in segments.iter().enumerate() {
        if idx > 0 {
            parts.push(BreadcrumbPart {
                text: BREADCRUMB_SEPARATOR.to_owned(),
                role: BreadcrumbPartRole::Separator,
            });
        }
        parts.push(BreadcrumbPart {
            text: seg.name.clone(),
            role: BreadcrumbPartRole::Symbol {
                kind: seg.kind,
                is_innermost: idx == last_idx,
            },
        });
    }
    parts
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use diffvet_core::{
        DiffLine, DiffLineKind, FileDiff, FileStatus, Hunk, HunkId, LanguagesConfig,
    };
    use diffvet_langs::{LanguageRegistry, SymbolKind};

    use super::{
        BreadcrumbPart, BreadcrumbPartRole, FileSymbols, ResolvedSymbolChain, SideSymbols,
        SymbolSegment, SymbolSide, build_file_symbols, build_file_symbols_with_languages,
        collect_modified_symbol_targets, format_breadcrumb_segments, named_segments_outer_to_inner,
        should_show_sticky_breadcrumb, to_indexed_symbol,
    };
    use crate::state::DiffRow;
    use crate::ui::display_width;

    fn make_rust_file(source: &str, hunk_start: u32, lines: Vec<DiffLine>) -> FileDiff {
        let new_count = u32::try_from(
            lines
                .iter()
                .filter(|l| l.kind != DiffLineKind::Removed)
                .count(),
        )
        .unwrap_or(0);
        let old_count = u32::try_from(
            lines
                .iter()
                .filter(|l| l.kind != DiffLineKind::Added)
                .count(),
        )
        .unwrap_or(0);
        let hunk = Hunk {
            id: HunkId::compute(
                PathBuf::from("src/service.rs").as_path(),
                hunk_start,
                old_count,
                hunk_start,
                new_count,
                &lines,
            ),
            header: format!("@@ -{hunk_start},{old_count} +{hunk_start},{new_count} @@"),
            section_header: None,
            old_start: hunk_start,
            old_count,
            new_start: hunk_start,
            new_count,
            lines,
        };
        FileDiff::new(
            PathBuf::from("src/service.rs"),
            None,
            FileStatus::Modified,
            vec![hunk],
        )
        .with_contents(
            Some(source.as_bytes().to_vec()),
            Some(source.as_bytes().to_vec()),
        )
    }

    #[test]
    fn resolves_nested_rust_symbol_chains_outermost_to_innermost() {
        let source = concat!(
            "struct Service;\n",                          // 1
            "\n",                                         // 2
            "impl Service {\n",                           // 3
            "    fn compute(&self, x: i32) -> i32 {\n",   // 4
            "        fn inner_helper(v: i32) -> i32 {\n", // 5
            "            v + 1\n",                        // 6
            "        }\n",                                // 7
            "        inner_helper(x)\n",                  // 8
            "    }\n",                                    // 9
            "}\n",                                        // 10
        );
        let file = make_rust_file(
            source,
            6,
            vec![
                DiffLine {
                    kind: DiffLineKind::Added,
                    old_line_no: None,
                    new_line_no: Some(6),
                    content: "            v + 1".to_owned(),
                },
                DiffLine {
                    kind: DiffLineKind::Context,
                    old_line_no: Some(8),
                    new_line_no: Some(8),
                    content: "        inner_helper(x)".to_owned(),
                },
            ],
        );

        let symbols = build_file_symbols(&file, &HashMap::new());
        assert!(symbols.is_active());

        let chain6 = symbols
            .enclosing_for_line(SymbolSide::After, 6)
            .expect("line 6 inside nested helper");
        assert_eq!(chain6.display_path(), "Service › compute › inner_helper");
        assert_eq!(chain6.segments[0].kind, SymbolKind::Type);
        assert_eq!(chain6.segments[0].start_line, 3);
        assert_eq!(chain6.segments[1].kind, SymbolKind::Function);
        assert_eq!(chain6.segments[1].start_line, 4);
        assert_eq!(chain6.segments[2].kind, SymbolKind::Function);
        assert_eq!(chain6.segments[2].start_line, 5);

        let chain8 = symbols
            .enclosing_for_line(SymbolSide::After, 8)
            .expect("line 8 inside compute");
        assert_eq!(chain8.display_path(), "Service › compute");

        // Blank line outside any named symbol returns None.
        assert_eq!(symbols.enclosing_for_line(SymbolSide::After, 2), None);
    }

    #[test]
    fn by_line_and_all_symbols_strategies_return_identical_chains() {
        let source = concat!(
            "struct Service;\n",
            "impl Service {\n",
            "    fn compute(&self) -> i32 {\n",
            "        fn helper() -> i32 {\n",
            "            42\n",
            "        }\n",
            "        helper()\n",
            "    }\n",
            "}\n",
        );
        let registry = LanguageRegistry::shared_defaults().unwrap();
        let parsed = registry
            .parse_with_id_for_path("rust", PathBuf::from("src/service.rs").as_path(), source)
            .unwrap();

        let mut indexed: Vec<_> = parsed
            .symbols()
            .into_iter()
            .filter_map(to_indexed_symbol)
            .collect();
        indexed.sort_by_key(|sym| sym.segment.start_line);
        let all_store = SideSymbols::AllSymbols(indexed);
        let mut by_line_map = HashMap::new();
        for line in 1..=9 {
            let chain = named_segments_outer_to_inner(parsed.enclosing_symbols(line));
            if !chain.is_empty() {
                by_line_map.insert(line, chain);
            }
        }
        let by_line_store = SideSymbols::ByLine(by_line_map);

        for line in 1..=9 {
            assert_eq!(
                by_line_store.enclosing_for_line(line),
                all_store.enclosing_for_line(line),
                "mismatch on line {line}"
            );
        }
    }

    #[test]
    fn respects_language_overrides_and_shebang_detection() {
        // Extensionless script with Python shebang.
        let py_source = concat!(
            "#!/usr/bin/env python3\n", // 1
            "class Runner:\n",          // 2
            "    def execute(self):\n", // 3
            "        return 1\n",       // 4
        );
        let py_lines = vec![DiffLine {
            kind: DiffLineKind::Added,
            old_line_no: None,
            new_line_no: Some(4),
            content: "        return 1".to_owned(),
        }];
        let py_hunk = Hunk {
            id: HunkId::compute(PathBuf::from("bin/deploy").as_path(), 4, 0, 4, 1, &py_lines),
            header: "@@ -4,0 +4,1 @@".to_owned(),
            section_header: None,
            old_start: 4,
            old_count: 0,
            new_start: 4,
            new_count: 1,
            lines: py_lines,
        };
        let py_file = FileDiff::new(
            PathBuf::from("bin/deploy"),
            None,
            FileStatus::Modified,
            vec![py_hunk],
        )
        .with_contents(None, Some(py_source.as_bytes().to_vec()));

        let py_symbols = build_file_symbols(&py_file, &HashMap::new());
        assert_eq!(
            py_symbols
                .enclosing_for_line(SymbolSide::After, 4)
                .map(|c| c.display_path()),
            Some("Runner › execute".to_owned())
        );

        // Custom extension mapped via `[languages.overrides]`.
        let rs_source = "fn custom_entry() {\n    let x = 1;\n}\n";
        let rs_lines = vec![DiffLine {
            kind: DiffLineKind::Added,
            old_line_no: None,
            new_line_no: Some(2),
            content: "    let x = 1;".to_owned(),
        }];
        let rs_hunk = Hunk {
            id: HunkId::compute(
                PathBuf::from("src/app.rscode").as_path(),
                2,
                0,
                2,
                1,
                &rs_lines,
            ),
            header: "@@ -2,0 +2,1 @@".to_owned(),
            section_header: None,
            old_start: 2,
            old_count: 0,
            new_start: 2,
            new_count: 1,
            lines: rs_lines,
        };
        let rs_file = FileDiff::new(
            PathBuf::from("src/app.rscode"),
            None,
            FileStatus::Modified,
            vec![rs_hunk],
        )
        .with_contents(None, Some(rs_source.as_bytes().to_vec()));

        assert!(!build_file_symbols(&rs_file, &HashMap::new()).is_active());

        let mut langs = LanguagesConfig::default();
        langs
            .overrides
            .insert("*.rscode".to_owned(), "rust".to_owned());
        let override_symbols = build_file_symbols_with_languages(&rs_file, &HashMap::new(), &langs);
        assert_eq!(
            override_symbols
                .enclosing_for_line(SymbolSide::After, 2)
                .map(|c| c.display_path()),
            Some("custom_entry".to_owned())
        );
    }

    #[test]
    fn omits_symbols_for_patch_only_binary_and_unsupported_files() {
        // Patch-only diff without full content.
        let lines = vec![DiffLine {
            kind: DiffLineKind::Added,
            old_line_no: None,
            new_line_no: Some(2),
            content: "    let x = 1;".to_owned(),
        }];
        let hunk = Hunk {
            id: HunkId::compute(PathBuf::from("src/lib.rs").as_path(), 2, 0, 2, 1, &lines),
            header: "@@ -2,0 +2,1 @@".to_owned(),
            section_header: None,
            old_start: 2,
            old_count: 0,
            new_start: 2,
            new_count: 1,
            lines,
        };
        let patch_only = FileDiff::new(
            PathBuf::from("src/lib.rs"),
            None,
            FileStatus::Modified,
            vec![hunk.clone()],
        );
        assert!(!build_file_symbols(&patch_only, &HashMap::new()).is_active());

        // Binary file.
        let binary = FileDiff::new(
            PathBuf::from("assets/logo.png"),
            None,
            FileStatus::Binary,
            vec![],
        );
        assert!(!build_file_symbols(&binary, &HashMap::new()).is_active());

        // Unsupported extension.
        let unsupported = FileDiff::new(
            PathBuf::from("notes.txt"),
            None,
            FileStatus::Modified,
            vec![hunk],
        )
        .with_contents(None, Some(b"hello world\n".to_vec()));
        assert!(!build_file_symbols(&unsupported, &HashMap::new()).is_active());
    }

    #[test]
    fn breadcrumb_truncation_preserves_innermost_symbol_and_respects_budget() {
        let segments = vec![
            SymbolSegment {
                kind: SymbolKind::Type,
                name: "OrderProcessingModule".to_owned(),
                start_line: 1,
                end_line: 80,
            },
            SymbolSegment {
                kind: SymbolKind::Type,
                name: "CheckoutService".to_owned(),
                start_line: 5,
                end_line: 70,
            },
            SymbolSegment {
                kind: SymbolKind::Function,
                name: "validate_cart".to_owned(),
                start_line: 20,
                end_line: 45,
            },
        ];

        let join_parts = |parts: &[BreadcrumbPart]| -> String {
            parts.iter().map(|p| p.text.as_str()).collect()
        };

        // Full budget renders complete chain.
        let full = format_breadcrumb_segments(&segments, 80);
        assert_eq!(
            join_parts(&full),
            "OrderProcessingModule › CheckoutService › validate_cart"
        );
        assert_eq!(
            full.last().map(|p| p.role),
            Some(BreadcrumbPartRole::Symbol {
                kind: SymbolKind::Function,
                is_innermost: true,
            })
        );

        // Medium budget elides outermost segment while preserving `CheckoutService › validate_cart`.
        let med = format_breadcrumb_segments(&segments, 40);
        assert_eq!(join_parts(&med), "… › CheckoutService › validate_cart");
        assert!(display_width(&join_parts(&med)) <= 40);

        // Narrow budget elides both outer segments to preserve `validate_cart`.
        let narrow = format_breadcrumb_segments(&segments, 20);
        assert_eq!(join_parts(&narrow), "… › validate_cart");
        assert!(display_width(&join_parts(&narrow)) <= 20);

        // Ultra-narrow budget truncates safely without exceeding width or panicking.
        for budget in 0..=15 {
            let parts = format_breadcrumb_segments(&segments, budget);
            let rendered = join_parts(&parts);
            assert!(
                display_width(&rendered) <= budget,
                "budget={budget} rendered={rendered:?}"
            );
        }
    }

    #[test]
    fn sticky_visibility_tracks_whether_symbol_headers_are_in_viewport() {
        let chain = ResolvedSymbolChain {
            side: SymbolSide::After,
            segments: vec![
                SymbolSegment {
                    kind: SymbolKind::Type,
                    name: "Service".to_owned(),
                    start_line: 2,
                    end_line: 20,
                },
                SymbolSegment {
                    kind: SymbolKind::Function,
                    name: "compute".to_owned(),
                    start_line: 4,
                    end_line: 15,
                },
            ],
        };

        let rows: Vec<DiffRow> = (1..=10)
            .map(|line| DiffRow::DiffLine {
                hunk_index: 0,
                line_index: usize::try_from(line - 1).unwrap_or(0),
                kind: DiffLineKind::Context,
                old_line_no: Some(line),
                new_line_no: Some(line),
                content: format!("line {line}"),
            })
            .collect();

        // Scroll at 0 shows lines 1..=6 -> both line 2 and line 4 are visible -> hide sticky bar.
        assert!(!should_show_sticky_breadcrumb(&rows, 0, 6, &chain));

        // Scroll at 2 shows lines 3..=8 -> line 2 (`Service`) scrolled out -> show sticky bar.
        assert!(should_show_sticky_breadcrumb(&rows, 2, 6, &chain));

        // Scroll at 4 shows lines 5..=10 -> both line 2 and line 4 scrolled out -> show sticky bar.
        assert!(should_show_sticky_breadcrumb(&rows, 4, 6, &chain));
    }

    #[test]
    fn modified_symbol_targets_deduplicate_before_after_pairs_within_same_function() {
        let before = concat!(
            "fn alpha() -> i32 {\n", // 1
            "    let a = 1;\n",      // 2
            "    a\n",               // 3
            "}\n",                   // 4
            "fn beta() -> i32 {\n",  // 5
            "    let b = 2;\n",      // 6
            "    b\n",               // 7
            "}\n",                   // 8
        );
        let after = concat!(
            "fn alpha() -> i32 {\n", // 1
            "    let a = 10;\n",     // 2
            "    let extra = 20;\n", // 3
            "    a + extra\n",       // 4
            "}\n",                   // 5
            "fn beta() -> i32 {\n",  // 6
            "    let b = 20;\n",     // 7
            "    b\n",               // 8
            "}\n",                   // 9
        );
        let hunk_lines = vec![
            DiffLine {
                kind: DiffLineKind::Removed,
                old_line_no: Some(2),
                new_line_no: None,
                content: "    let a = 1;".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(2),
                content: "    let a = 10;".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(3),
                content: "    let extra = 20;".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Removed,
                old_line_no: Some(6),
                new_line_no: None,
                content: "    let b = 2;".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(7),
                content: "    let b = 20;".to_owned(),
            },
        ];
        let hunk = Hunk {
            id: HunkId::compute(
                PathBuf::from("src/lib.rs").as_path(),
                2,
                2,
                2,
                3,
                &hunk_lines,
            ),
            header: "@@ -2,2 +2,3 @@".to_owned(),
            section_header: None,
            old_start: 2,
            old_count: 2,
            new_start: 2,
            new_count: 3,
            lines: hunk_lines.clone(),
        };
        let file = FileDiff::new(
            PathBuf::from("src/lib.rs"),
            None,
            FileStatus::Modified,
            vec![hunk],
        )
        .with_contents(
            Some(before.as_bytes().to_vec()),
            Some(after.as_bytes().to_vec()),
        );
        let symbols: FileSymbols = build_file_symbols(&file, &HashMap::new());
        let rows: Vec<DiffRow> = hunk_lines
            .into_iter()
            .enumerate()
            .map(|(idx, line)| DiffRow::DiffLine {
                hunk_index: 0,
                line_index: idx,
                kind: line.kind,
                old_line_no: line.old_line_no,
                new_line_no: line.new_line_no,
                content: line.content,
            })
            .collect();

        let targets = collect_modified_symbol_targets(&rows, &symbols);
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].row_index, 0);
        assert_eq!(targets[0].chain.display_path(), "alpha");
        assert_eq!(targets[1].row_index, 3);
        assert_eq!(targets[1].chain.display_path(), "beta");
    }

    #[test]
    fn preserves_distinct_same_named_overloads_and_resolves_hunk_header_comments() {
        let before = "class Parser {\n    int Parse(int x) {\n        return x + 1;\n    }\n    int Parse(string s) {\n        return s.Length;\n    }\n}\n";
        let after = "class Parser {\n    int Parse(int x) {\n        return x + 2;\n    }\n    int Parse(string s) {\n        var n = s.Length;\n        return n;\n    }\n}\n";
        let path = PathBuf::from("Parser.cs");
        let make_line = |kind, old_line_no, new_line_no, text: &str| DiffLine {
            kind,
            old_line_no,
            new_line_no,
            content: text.to_owned(),
        };
        let make_hunk = |start: u32, old_c: u32, new_c: u32, lines: Vec<DiffLine>| Hunk {
            id: HunkId::compute(path.as_path(), start, old_c, start, new_c, &lines),
            header: format!("@@ -{start},{old_c} +{start},{new_c} @@"),
            section_header: None,
            old_start: start,
            old_count: old_c,
            new_start: start,
            new_count: new_c,
            lines,
        };
        let h0 = make_hunk(
            3,
            1,
            1,
            vec![
                make_line(
                    DiffLineKind::Removed,
                    Some(3),
                    None,
                    "        return x + 1;",
                ),
                make_line(DiffLineKind::Added, None, Some(3), "        return x + 2;"),
            ],
        );
        let h1 = make_hunk(
            6,
            0,
            1,
            vec![make_line(
                DiffLineKind::Added,
                None,
                Some(6),
                "        var n = s.Length;",
            )],
        );
        let file = FileDiff::new(path, None, FileStatus::Modified, vec![h0, h1]).with_contents(
            Some(before.as_bytes().to_vec()),
            Some(after.as_bytes().to_vec()),
        );
        let symbols = build_file_symbols(&file, &HashMap::new());
        let rows = vec![
            DiffRow::InlineComment {
                hunk_index: Some(0),
                comment_id: 1,
            },
            DiffRow::DiffLine {
                hunk_index: 0,
                line_index: 0,
                kind: DiffLineKind::Removed,
                old_line_no: Some(3),
                new_line_no: None,
                content: "        return x + 1;".to_owned(),
            },
            DiffRow::DiffLine {
                hunk_index: 0,
                line_index: 1,
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(3),
                content: "        return x + 2;".to_owned(),
            },
            DiffRow::DiffLine {
                hunk_index: 1,
                line_index: 0,
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(6),
                content: "        var n = s.Length;".to_owned(),
            },
        ];

        // Hunk-level comment placed before the first code row inherits the hunk's symbol chain.
        let comment_chain = super::resolve_row_symbol_chain(&rows, 0, &symbols)
            .expect("hunk-level comment should inherit enclosing symbol");
        assert_eq!(comment_chain.display_path(), "Parser › Parse");

        // Overload 1 (paired `-`/`+` in hunk 0) and overload 2 (`+` in hunk 1) remain 2 targets.
        let targets = collect_modified_symbol_targets(&rows, &symbols);
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].row_index, 1);
        assert_eq!(targets[1].row_index, 3);
    }
}
