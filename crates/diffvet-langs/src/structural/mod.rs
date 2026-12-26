//! Opt-in Difftastic-style structural Tree-diff engine with strict safety valves.
//!
//! Lowers before/after Tree-sitter CSTs into a simplified language-agnostic `Syntax` tree
//! (`List` with paired delimiters + `Atom` with exact 1-based line and byte spans), computes
//! optimal subtree alignment via bounded A* / Dijkstra graph search over `(lhs, rhs)` states,
//! applies Difftastic-style slider post-refinement to resolve ambiguous boundaries, and enforces
//! strict configurable `graph_limit`, `parse_error_limit`, and `max_file_bytes` safety limits so
//! oversized, adversarial, or syntax-error-heavy files fall back immediately to standard
//! line-oriented diffing.

pub mod graph;
pub mod sliders;
pub mod syntax;

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::path::Path;

use tree_sitter::Node;

use crate::analysis::{ParsedFile, TextSpan};
use crate::registry::LanguageRegistry;

pub use graph::NodeChange;
pub use syntax::{AtomKind, SyntaxId, SyntaxKind, SyntaxNode, SyntaxTree};

/// Default maximum settled edit-graph vertices before falling back to standard line diffing.
pub const DEFAULT_STRUCTURAL_GRAPH_LIMIT: usize = 300_000;

/// Default maximum Tree-sitter `ERROR` / `MISSING` nodes allowed per side before falling back.
pub const DEFAULT_STRUCTURAL_PARSE_ERROR_LIMIT: usize = 5;

/// Default maximum file size in bytes (1 MiB) eligible for structural tree diffing.
pub const DEFAULT_STRUCTURAL_MAX_FILE_BYTES: usize = 1_048_576;

/// Configurable safety valves for structural Tree-diff computation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StructuralDiffOptions {
    /// Maximum number of settled graph vertices allowed during bounded A* / Dijkstra search.
    pub graph_limit: usize,
    /// Maximum number of Tree-sitter `ERROR` / `MISSING` nodes permitted on either file side.
    pub parse_error_limit: usize,
    /// Maximum byte length permitted for either before or after source text.
    pub max_file_bytes: usize,
}

impl Default for StructuralDiffOptions {
    fn default() -> Self {
        Self {
            graph_limit: DEFAULT_STRUCTURAL_GRAPH_LIMIT,
            parse_error_limit: DEFAULT_STRUCTURAL_PARSE_ERROR_LIMIT,
            max_file_bytes: DEFAULT_STRUCTURAL_MAX_FILE_BYTES,
        }
    }
}

/// Structured reason explaining why structural tree-diffing fell back to standard line diffing.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructuralFallbackReason {
    /// One or both file versions exceeded [`StructuralDiffOptions::max_file_bytes`].
    MaxFileBytesExceeded {
        /// Byte size of the oversized file version.
        bytes: usize,
        /// Configured byte limit.
        limit: usize,
    },
    /// Tree-sitter reported more `ERROR` / `MISSING` nodes than [`StructuralDiffOptions::parse_error_limit`].
    ParseErrorLimitExceeded {
        /// Number of parse errors observed before aborting.
        errors: usize,
        /// Configured error limit.
        limit: usize,
    },
    /// Bounded A* / Dijkstra graph search exceeded [`StructuralDiffOptions::graph_limit`].
    GraphLimitExceeded {
        /// Number of graph vertices visited before aborting.
        visited: usize,
        /// Configured graph vertex limit.
        limit: usize,
    },
    /// No Tree-sitter language pack matched the file path or content.
    UnsupportedLanguage,
    /// File is binary and cannot be structurally parsed.
    BinaryFile,
    /// Full before/after file contents were unavailable (e.g., patch-only diff).
    MissingFullContent,
    /// Tree-sitter failed to initialize or parse the source buffer.
    ParseFailed(String),
}

impl fmt::Display for StructuralFallbackReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MaxFileBytesExceeded { bytes, limit } => {
                write!(
                    f,
                    "file size ({bytes} B) exceeded max_file_bytes ({limit} B)"
                )
            }
            Self::ParseErrorLimitExceeded { errors, limit } => {
                write!(
                    f,
                    "parse errors ({errors}) exceeded parse_error_limit ({limit})"
                )
            }
            Self::GraphLimitExceeded { visited, limit } => {
                write!(f, "exceeded graph_limit ({limit}; visited {visited})")
            }
            Self::UnsupportedLanguage => f.write_str("unsupported language"),
            Self::BinaryFile => f.write_str("binary file"),
            Self::MissingFullContent => f.write_str("full file contents unavailable"),
            Self::ParseFailed(msg) => write!(f, "parse failed: {msg}"),
        }
    }
}

/// A single changed (novel or replaced) AST token or delimiter with exact source coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuralTokenChange {
    /// Source text of the changed token or delimiter.
    pub text: String,
    /// Exact 1-based line and byte span in the source file.
    pub span: TextSpan,
    /// Classification (`NodeChange::Novel` or `NodeChange::Replaced`).
    pub change: NodeChange,
    /// `true` when this token is an opening or closing list delimiter rather than an atom.
    pub is_delimiter: bool,
}

/// A sorted, non-overlapping changed UTF-8 byte span relative to a single 1-based source line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StructuralLineSpan {
    /// Inclusive 0-based UTF-8 byte offset within the line.
    pub start_byte: usize,
    /// Exclusive 0-based UTF-8 byte offset within the line.
    pub end_byte: usize,
    /// Classification (`NodeChange::Novel` or `NodeChange::Replaced`).
    pub change: NodeChange,
}

/// Diagnostic and performance telemetry produced by a structural tree-diff run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StructuralStats {
    /// Number of lowered syntax nodes on the before (LHS) side.
    pub lhs_syntax_nodes: usize,
    /// Number of lowered syntax nodes on the after (RHS) side.
    pub rhs_syntax_nodes: usize,
    /// Total Tree-sitter parse errors counted across both sides.
    pub parse_errors: usize,
    /// Number of graph vertices settled during A* / Dijkstra search.
    pub graph_nodes_visited: usize,
    /// Number of slider boundary shifts performed during post-refinement.
    pub sliders_shifted: usize,
}

/// Complete result of a structural tree-diff comparing before (LHS) and after (RHS) trees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuralDiff {
    /// Canonical language pack identifier used to parse both sides.
    pub language_id: &'static str,
    /// Changed (novel/replaced) tokens and delimiters on the before (LHS) side.
    pub lhs_changes: Vec<StructuralTokenChange>,
    /// Changed (novel/replaced) tokens and delimiters on the after (RHS) side.
    pub rhs_changes: Vec<StructuralTokenChange>,
    /// Per-line novel/replaced byte spans on the before (LHS) side, keyed by 1-based line number.
    pub lhs_line_spans: BTreeMap<u32, Vec<StructuralLineSpan>>,
    /// Per-line novel/replaced byte spans on the after (RHS) side, keyed by 1-based line number.
    pub rhs_line_spans: BTreeMap<u32, Vec<StructuralLineSpan>>,
    /// 1-based before (LHS) lines containing at least one AST token whose tokens are all unchanged.
    pub lhs_unchanged_lines: HashSet<u32>,
    /// 1-based after (RHS) lines containing at least one AST token whose tokens are all unchanged.
    pub rhs_unchanged_lines: HashSet<u32>,
    /// Sorted unique `(lhs_1based_line, rhs_1based_line)` pairs linked by matched unchanged AST
    /// tokens/delimiters, enabling accurate cross-line alignment in side-by-side views.
    pub matched_line_pairs: Vec<(u32, u32)>,
    /// Diagnostic and telemetry metrics for this run.
    pub stats: StructuralStats,
}

impl StructuralDiff {
    /// Returns `true` when both files are structurally identical (zero novel or replaced tokens).
    #[must_use]
    pub fn is_structurally_identical(&self) -> bool {
        self.lhs_changes.is_empty() && self.rhs_changes.is_empty()
    }

    /// Returns the sorted novel/replaced line-relative byte spans for a 1-based before (LHS) line.
    #[must_use]
    pub fn lhs_spans_for_line(&self, line_no: u32) -> &[StructuralLineSpan] {
        self.lhs_line_spans.get(&line_no).map_or(&[], Vec::as_slice)
    }

    /// Returns the sorted novel/replaced line-relative byte spans for a 1-based after (RHS) line.
    #[must_use]
    pub fn rhs_spans_for_line(&self, line_no: u32) -> &[StructuralLineSpan] {
        self.rhs_line_spans.get(&line_no).map_or(&[], Vec::as_slice)
    }

    /// Returns `true` when 1-based before (LHS) `line_no` contains zero novel or replaced AST tokens.
    #[must_use]
    pub fn is_lhs_line_unchanged(&self, line_no: u32) -> bool {
        !self.lhs_line_spans.contains_key(&line_no)
    }

    /// Returns `true` when 1-based after (RHS) `line_no` contains zero novel or replaced AST tokens.
    #[must_use]
    pub fn is_rhs_line_unchanged(&self, line_no: u32) -> bool {
        !self.rhs_line_spans.contains_key(&line_no)
    }
}

/// Computes a structural tree-diff between two already-parsed [`ParsedFile`] instances.
///
/// # Errors
/// Returns [`StructuralFallbackReason`] when safety limits (`max_file_bytes`,
/// `parse_error_limit`, or `graph_limit`) are exceeded.
pub fn diff_parsed_files(
    before: &ParsedFile<'_>,
    after: &ParsedFile<'_>,
    options: StructuralDiffOptions,
) -> Result<StructuralDiff, StructuralFallbackReason> {
    diff_trees(
        after.language_id(),
        before.source(),
        before.root_node(),
        after.source(),
        after.root_node(),
        options,
    )
}

/// Computes a structural tree-diff directly from raw Tree-sitter root nodes and source strings.
///
/// # Errors
/// Returns [`StructuralFallbackReason`] when safety limits (`max_file_bytes`,
/// `parse_error_limit`, or `graph_limit`) are exceeded.
pub fn diff_trees(
    language_id: &'static str,
    before_source: &str,
    before_root: Node<'_>,
    after_source: &str,
    after_root: Node<'_>,
    options: StructuralDiffOptions,
) -> Result<StructuralDiff, StructuralFallbackReason> {
    let max_bytes = before_source.len().max(after_source.len());
    if max_bytes > options.max_file_bytes {
        return Err(StructuralFallbackReason::MaxFileBytesExceeded {
            bytes: max_bytes,
            limit: options.max_file_bytes,
        });
    }

    let lhs_tree = syntax::lower_cst(before_root, before_source, options.parse_error_limit)
        .map_err(|errors| StructuralFallbackReason::ParseErrorLimitExceeded {
            errors,
            limit: options.parse_error_limit,
        })?;
    let rhs_tree = syntax::lower_cst(after_root, after_source, options.parse_error_limit).map_err(
        |errors| StructuralFallbackReason::ParseErrorLimitExceeded {
            errors,
            limit: options.parse_error_limit,
        },
    )?;

    let mut solution = graph::solve_structural_graph(&lhs_tree, &rhs_tree, options.graph_limit)
        .map_err(|err| StructuralFallbackReason::GraphLimitExceeded {
            visited: err.visited,
            limit: err.limit,
        })?;

    let sliders_shifted = sliders::refine_all_sliders(
        &lhs_tree,
        &rhs_tree,
        &mut solution.lhs_changes,
        &mut solution.rhs_changes,
        &mut solution.matched_pairs,
    );

    let (lhs_changes, lhs_line_spans, lhs_unchanged_lines) =
        project_side_changes(&lhs_tree, &solution.lhs_changes, before_source);
    let (rhs_changes, rhs_line_spans, rhs_unchanged_lines) =
        project_side_changes(&rhs_tree, &solution.rhs_changes, after_source);

    let matched_line_pairs =
        extract_matched_line_pairs(&lhs_tree, &rhs_tree, &solution.matched_pairs);

    Ok(StructuralDiff {
        language_id,
        lhs_changes,
        rhs_changes,
        lhs_line_spans,
        rhs_line_spans,
        lhs_unchanged_lines,
        rhs_unchanged_lines,
        matched_line_pairs,
        stats: StructuralStats {
            lhs_syntax_nodes: lhs_tree.nodes.len(),
            rhs_syntax_nodes: rhs_tree.nodes.len(),
            parse_errors: lhs_tree.parse_errors.saturating_add(rhs_tree.parse_errors),
            graph_nodes_visited: solution.visited_states,
            sliders_shifted,
        },
    })
}

/// Parses and structurally diffs `before_source` and `after_source` for `path` using `registry`
/// (with optional explicit `language_id_override` honoring `[languages.overrides]`).
///
/// Enforces `max_file_bytes` **before** invoking Tree-sitter so oversized files return
/// immediately in `O(1)` without parsing overhead.
///
/// # Errors
/// Returns [`StructuralFallbackReason`] when the file exceeds `max_file_bytes`, no language pack
/// matches, parsing fails, or `parse_error_limit` / `graph_limit` is exceeded.
pub fn diff_sources_with_registry(
    registry: &LanguageRegistry,
    path: &Path,
    language_id_override: Option<&str>,
    before_source: &str,
    after_source: &str,
    options: StructuralDiffOptions,
) -> Result<StructuralDiff, StructuralFallbackReason> {
    diff_renamed_sources_with_registry(
        registry,
        path,
        language_id_override,
        before_source,
        path,
        language_id_override,
        after_source,
        options,
    )
}

/// Parses and structurally diffs `before_source` (at `before_path`) against `after_source`
/// (at `after_path`), honoring independent per-side `[languages.overrides]` and dialect paths
/// so cross-extension renames (e.g., `old.js` -> `new.ts`, `old.c` -> `new.cpp`) parse each
/// side with its own Tree-sitter grammar/dialect.
///
/// Enforces `max_file_bytes` **before** invoking Tree-sitter so oversized files return
/// immediately in `O(1)` without parsing overhead.
///
/// # Errors
/// Returns [`StructuralFallbackReason`] when either side exceeds `max_file_bytes`, either
/// non-empty side has no matching language pack, parsing fails, or `parse_error_limit` /
/// `graph_limit` is exceeded.
#[expect(
    clippy::too_many_arguments,
    reason = "Public cross-extension rename entrypoint takes explicit before/after paths, language overrides, sources, and options"
)]
pub fn diff_renamed_sources_with_registry(
    registry: &LanguageRegistry,
    before_path: &Path,
    before_language_override: Option<&str>,
    before_source: &str,
    after_path: &Path,
    after_language_override: Option<&str>,
    after_source: &str,
    options: StructuralDiffOptions,
) -> Result<StructuralDiff, StructuralFallbackReason> {
    let max_bytes = before_source.len().max(after_source.len());
    if max_bytes > options.max_file_bytes {
        return Err(StructuralFallbackReason::MaxFileBytesExceeded {
            bytes: max_bytes,
            limit: options.max_file_bytes,
        });
    }

    let resolve_pack = |path: &Path, override_id: Option<&str>, source: &str| {
        if let Some(lang_id) = override_id {
            registry.get(lang_id)
        } else {
            registry.for_path_and_content(path, source)
        }
    };

    let after_pack = resolve_pack(after_path, after_language_override, after_source);
    let before_pack = resolve_pack(before_path, before_language_override, before_source);

    let (before_id, after_id) = match (before_source.is_empty(), after_source.is_empty()) {
        (true, false) => {
            let id = after_pack
                .ok_or(StructuralFallbackReason::UnsupportedLanguage)?
                .id();
            (id, id)
        }
        (false, true) => {
            let id = before_pack
                .ok_or(StructuralFallbackReason::UnsupportedLanguage)?
                .id();
            (id, id)
        }
        _ => {
            let b_id = before_pack
                .ok_or(StructuralFallbackReason::UnsupportedLanguage)?
                .id();
            let a_id = after_pack
                .ok_or(StructuralFallbackReason::UnsupportedLanguage)?
                .id();
            (b_id, a_id)
        }
    };

    let before_parsed = registry
        .parse_with_id_for_path(before_id, before_path, before_source)
        .map_err(|err| StructuralFallbackReason::ParseFailed(err.to_string()))?;
    let after_parsed = registry
        .parse_with_id_for_path(after_id, after_path, after_source)
        .map_err(|err| StructuralFallbackReason::ParseFailed(err.to_string()))?;

    diff_parsed_files(&before_parsed, &after_parsed, options)
}

// ---------------------------------------------------------------------------
// Exact 1-based line coordinate projection
// ---------------------------------------------------------------------------

struct LineIndex {
    /// `(line_start_byte, line_end_byte_without_newline)` for each 0-based line index.
    lines: Vec<(usize, usize)>,
}

impl LineIndex {
    fn build(source: &str) -> Self {
        let mut lines = Vec::new();
        let bytes = source.as_bytes();
        let mut start = 0usize;
        for (idx, &b) in bytes.iter().enumerate() {
            if b == b'\n' {
                let end = if idx > start && bytes[idx - 1] == b'\r' {
                    idx - 1
                } else {
                    idx
                };
                lines.push((start, end));
                start = idx + 1;
            }
        }
        if start <= bytes.len() {
            let end = if bytes.len() > start && bytes[bytes.len() - 1] == b'\r' {
                bytes.len() - 1
            } else {
                bytes.len()
            };
            lines.push((start, end));
        }
        Self { lines }
    }

    fn project_span(
        &self,
        span: TextSpan,
        change: NodeChange,
        out: &mut BTreeMap<u32, Vec<StructuralLineSpan>>,
    ) {
        if span.start_byte >= span.end_byte || span.start_line == 0 || self.lines.is_empty() {
            return;
        }
        let start_idx = (span.start_line as usize).saturating_sub(1);
        let end_idx = (span.end_line as usize)
            .saturating_sub(1)
            .min(self.lines.len().saturating_sub(1));
        if start_idx > end_idx {
            return;
        }

        for line_idx in start_idx..=end_idx {
            let Some(&(line_start, line_end)) = self.lines.get(line_idx) else {
                continue;
            };
            let seg_start = span.start_byte.max(line_start);
            let seg_end = span.end_byte.min(line_end);
            if seg_start < seg_end {
                let line_no = u32::try_from(line_idx + 1).unwrap_or(u32::MAX);
                out.entry(line_no).or_default().push(StructuralLineSpan {
                    start_byte: seg_start - line_start,
                    end_byte: seg_end - line_start,
                    change,
                });
            }
        }
    }
}

fn project_side_changes(
    tree: &SyntaxTree,
    changes: &[NodeChange],
    source: &str,
) -> (
    Vec<StructuralTokenChange>,
    BTreeMap<u32, Vec<StructuralLineSpan>>,
    HashSet<u32>,
) {
    let line_index = LineIndex::build(source);
    let mut token_changes = Vec::new();
    let mut line_spans: BTreeMap<u32, Vec<StructuralLineSpan>> = BTreeMap::new();
    let mut all_token_lines: HashSet<u32> = HashSet::new();

    for (idx, node) in tree.nodes.iter().enumerate() {
        let change = changes.get(idx).copied().unwrap_or(NodeChange::Novel);
        match &node.kind {
            SyntaxKind::Atom { text, .. } => {
                mark_span_lines(node.span, &mut all_token_lines);
                if change != NodeChange::Unchanged {
                    token_changes.push(StructuralTokenChange {
                        text: text.clone(),
                        span: node.span,
                        change,
                        is_delimiter: false,
                    });
                    line_index.project_span(node.span, change, &mut line_spans);
                }
            }
            SyntaxKind::List {
                open,
                open_span,
                close,
                close_span,
                ..
            } => {
                if let Some(o_span) = *open_span {
                    if !open.is_empty() {
                        mark_span_lines(o_span, &mut all_token_lines);
                        if change != NodeChange::Unchanged {
                            token_changes.push(StructuralTokenChange {
                                text: open.clone(),
                                span: o_span,
                                change,
                                is_delimiter: true,
                            });
                            line_index.project_span(o_span, change, &mut line_spans);
                        }
                    }
                }
                if let Some(c_span) = *close_span {
                    if !close.is_empty() {
                        mark_span_lines(c_span, &mut all_token_lines);
                        if change != NodeChange::Unchanged {
                            token_changes.push(StructuralTokenChange {
                                text: close.clone(),
                                span: c_span,
                                change,
                                is_delimiter: true,
                            });
                            line_index.project_span(c_span, change, &mut line_spans);
                        }
                    }
                }
            }
        }
    }

    token_changes.sort_by_key(|tc| (tc.span.start_byte, tc.span.end_byte));
    for spans in line_spans.values_mut() {
        merge_line_spans(spans);
    }

    let unchanged_lines: HashSet<u32> = all_token_lines
        .into_iter()
        .filter(|line| !line_spans.contains_key(line))
        .collect();

    (token_changes, line_spans, unchanged_lines)
}

fn mark_span_lines(span: TextSpan, out: &mut HashSet<u32>) {
    if span.start_line == 0 || span.end_line < span.start_line {
        return;
    }
    for line in span.start_line..=span.end_line {
        out.insert(line);
    }
}

fn merge_line_spans(spans: &mut Vec<StructuralLineSpan>) {
    if spans.len() <= 1 {
        return;
    }
    spans.sort_by_key(|s| (s.start_byte, s.end_byte));
    let mut merged: Vec<StructuralLineSpan> = Vec::with_capacity(spans.len());
    for span in spans.drain(..) {
        if let Some(last) = merged.last_mut() {
            if span.start_byte <= last.end_byte && span.change == last.change {
                last.end_byte = last.end_byte.max(span.end_byte);
                continue;
            }
            if span.start_byte < last.end_byte {
                let prev_end = last.end_byte;
                // Clamp partial overlap from distinct change kinds deterministically.
                if span.end_byte > prev_end {
                    merged.push(StructuralLineSpan {
                        start_byte: prev_end,
                        end_byte: span.end_byte,
                        change: span.change,
                    });
                }
                continue;
            }
        }
        merged.push(span);
    }
    *spans = merged;
}

fn extract_matched_line_pairs(
    lhs: &SyntaxTree,
    rhs: &SyntaxTree,
    matched_pairs: &[(SyntaxId, SyntaxId)],
) -> Vec<(u32, u32)> {
    let mut pairs: Vec<(u32, u32)> = Vec::new();
    for &(l_id, r_id) in matched_pairs {
        let (Some(l_node), Some(r_node)) = (lhs.get(l_id), rhs.get(r_id)) else {
            continue;
        };
        match (&l_node.kind, &r_node.kind) {
            (SyntaxKind::Atom { .. }, SyntaxKind::Atom { .. }) => {
                if l_node.span.start_line > 0 && r_node.span.start_line > 0 {
                    pairs.push((l_node.span.start_line, r_node.span.start_line));
                }
            }
            (
                SyntaxKind::List {
                    open_span: Some(lo),
                    close_span: Some(lc),
                    ..
                },
                SyntaxKind::List {
                    open_span: Some(ro),
                    close_span: Some(rc),
                    ..
                },
            ) => {
                if lo.start_line > 0 && ro.start_line > 0 {
                    pairs.push((lo.start_line, ro.start_line));
                }
                if lc.start_line > 0 && rc.start_line > 0 {
                    pairs.push((lc.start_line, rc.start_line));
                }
            }
            _ => {}
        }
    }
    pairs.sort_unstable();
    pairs.dedup();
    pairs
}
