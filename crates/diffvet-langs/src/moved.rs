//! Language-agnostic normalized AST move fingerprinting, similarity scoring, and intra-move
//! line-delta helpers.
//!
//! Operates on parsed Tree-sitter trees, `symbols.scm` / `semantic.scm` captures, and
//! [`crate::diff::extract_subtree_canonical_tokens`] so intra-file and cross-file moved/extracted
//! functions, types, and substantial statement blocks are detected deterministically across
//! all supported language packs while ignoring whitespace, indentation, and formatting-only
//! differences.

use std::collections::{HashMap, HashSet};

use tree_sitter::{Node, Query, QueryCursor, StreamingIterator};

use crate::analysis::TextSpan;
use crate::ast::{
    SymbolNode, collapse_whitespace, collect_symbol_nodes, enclosing_scope_names,
    find_function_body, is_block_node_kind, is_comment_node, match_symbol_name_for_span,
};
use crate::diff::{CanonicalToken, DiffEquivalenceOptions, extract_subtree_canonical_tokens};
use crate::queries::{CaptureKind, SymbolKind};
use crate::support::LanguageSemantics;

/// Default minimum spanned lines for a move-detection candidate block.
pub const DEFAULT_MOVE_MIN_LINES: usize = 4;

/// Default minimum normalized non-comment AST leaf tokens for a move-detection candidate block.
pub const DEFAULT_MOVE_MIN_TOKENS: usize = 20;

/// Default minimum normalized token similarity (`0.0..=1.0`) required to match a modified move.
pub const DEFAULT_MOVE_SIMILARITY_THRESHOLD: f64 = 0.75;

/// Default minimum distinctive (identifier/literal) overlap required for fuzzy modified moves
/// to prevent false positives on unrelated boilerplate sharing only syntax keywords.
pub const DEFAULT_MIN_DISTINCTIVE_OVERLAP: f64 = 0.45;

/// Maximum dynamic-programming cell budget (`a.len() * b.len()`) for exact token LCS before
/// falling back to multiset Dice similarity on very large blocks.
const MAX_LCS_DP_CELLS: usize = 250_000;

/// Maximum dynamic-programming cell budget for line-delta LCS before falling back to
/// multiset line matching on huge blocks.
const MAX_LINE_LCS_CELLS: usize = 160_000;

/// Category of AST construct fingerprinted for move/extraction detection.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MoveBlockKind {
    /// Top-level function, method, or named function expression.
    Function,
    /// Type or implementation container declaration (class, struct, enum, interface, trait, impl, mod).
    Type,
    /// Substantial multi-line compound statement block (e.g., extracted loop, branch, match, or try block).
    StatementBlock,
}

impl MoveBlockKind {
    /// Canonical lowercase identifier for reports and serialization.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Type => "type",
            Self::StatementBlock => "statement_block",
        }
    }
}

/// Options controlling [`crate::ParsedFile::move_blocks`] candidate extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoveFingerprintOptions {
    /// Minimum spanned lines required for a block to be eligible for move detection.
    pub min_lines: usize,
    /// Minimum normalized non-comment AST leaf tokens required for a block to be eligible.
    pub min_tokens: usize,
}

impl Default for MoveFingerprintOptions {
    fn default() -> Self {
        Self {
            min_lines: DEFAULT_MOVE_MIN_LINES,
            min_tokens: DEFAULT_MOVE_MIN_TOKENS,
        }
    }
}

/// Normalized AST fingerprint and token signature for a movable function, type, or statement block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveBlock {
    /// Canonical language pack identifier (e.g., `"rust"`, `"typescript"`).
    pub language_id: &'static str,
    /// Structural category of this block (`Function`, `Type`, or `StatementBlock`).
    pub kind: MoveBlockKind,
    /// Declared or enclosing symbol name, when available.
    pub name: Option<String>,
    /// Enclosing type/function scope chain (outermost to innermost).
    pub scope: Vec<String>,
    /// 1-based line and byte span of this block in its source file.
    pub span: TextSpan,
    /// Number of lines spanned (`end_line - start_line + 1`).
    pub line_count: usize,
    /// Number of normalized non-comment AST leaf tokens in this block.
    pub token_count: usize,
    /// Deterministic 128-bit exact AST/token hash (rooted at this block, ignoring whitespace,
    /// indentation, and formatting-only differences while preserving exact identifiers,
    /// literals, and normalized comments).
    pub exact_hash: u128,
    /// For [`MoveBlockKind::Function`], the exact hash of the function's body subtree alone,
    /// enabling exact detection when a statement block is extracted into a helper function.
    pub body_exact_hash: Option<u128>,
    /// Compact 64-bit hashed sequence of meaningful (non-delimiter) non-comment canonical tokens
    /// for order-preserving similarity scoring of modified moves.
    pub similarity_tokens: Vec<u64>,
    /// For [`MoveBlockKind::Function`], meaningful canonical tokens of the function body alone.
    pub body_similarity_tokens: Option<Vec<u64>>,
    /// Sorted, deduplicated 64-bit hashes of distinctive identifier and literal tokens in this
    /// block, used for fast pre-filtering and boilerplate false-positive rejection.
    pub distinctive_tokens: Vec<u64>,
    /// Whitespace-collapsed source lines covering `span.start_line..=span.end_line`, used to
    /// compute exact intra-move line deltas.
    pub normalized_lines: Vec<String>,
}

/// Line-level diff summary between a moved block's source and destination locations.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MoveLineDelta {
    /// Substantive edited line count (`sum(max(removed_gap, added_gap))` over non-empty lines).
    pub edited_lines: usize,
    /// Sorted 1-based line numbers in the source block that matched unchanged in the destination.
    pub unchanged_source_lines: Vec<u32>,
    /// Sorted 1-based line numbers in the destination block that matched unchanged from the source.
    pub unchanged_target_lines: Vec<u32>,
    /// Sorted 1-based line numbers in the source block that were removed or modified.
    pub edited_source_lines: Vec<u32>,
    /// Sorted 1-based line numbers in the destination block that were added or modified.
    pub edited_target_lines: Vec<u32>,
}

/// Extracts all qualifying [`MoveBlock`] candidates from a parsed syntax tree, optionally
/// restricting extraction to AST nodes whose 1-based line span overlaps at least one inclusive
/// `(start_line, end_line)` range in `line_ranges`.
#[expect(
    clippy::too_many_arguments,
    reason = "Internal AST extraction entrypoint receives parsed tree, queries, semantics, options, and optional changed-line filter"
)]
#[must_use]
pub(crate) fn extract_move_blocks(
    language_id: &'static str,
    source: &str,
    root: Node<'_>,
    semantic_query: Option<&Query>,
    symbols_query: Option<&Query>,
    semantics: LanguageSemantics,
    options: MoveFingerprintOptions,
    line_ranges: Option<&[(u32, u32)]>,
) -> Vec<MoveBlock> {
    if line_ranges.is_some_and(<[(u32, u32)]>::is_empty) {
        return Vec::new();
    }

    let min_lines = options.min_lines.max(1);
    let min_tokens = options.min_tokens.max(1);

    let symbol_nodes = symbols_query
        .map(|q| collect_symbol_nodes(root, source, q))
        .unwrap_or_default();
    let fn_def_nodes = semantic_query
        .map(|q| collect_function_def_nodes(root, source, q))
        .unwrap_or_default();

    let source_lines: Vec<&str> = source.lines().collect();
    let mut blocks = Vec::new();
    let mut claimed_body_ids: HashSet<usize> = HashSet::new();
    let mut seen_symbol_spans: HashSet<(usize, usize)> = HashSet::new();

    for sn in &symbol_nodes {
        if sn.node.has_error() {
            continue;
        }
        let kind = match sn.symbol.kind {
            SymbolKind::Function => MoveBlockKind::Function,
            SymbolKind::Type => MoveBlockKind::Type,
        };
        if let Some(body) = find_move_symbol_body(sn.node, kind) {
            claimed_body_ids.insert(body.id());
        }
        seen_symbol_spans.insert((sn.symbol.span.start_byte, sn.symbol.span.end_byte));
        if !span_overlaps_line_ranges(sn.symbol.span, line_ranges) {
            continue;
        }
        let scope = enclosing_scope_names(sn.symbol.span, &symbol_nodes, true);
        if let Some(block) = build_move_block(
            language_id,
            source,
            &source_lines,
            sn.node,
            sn.symbol.span,
            kind,
            sn.symbol.name.clone(),
            scope,
            semantics,
            min_lines,
            min_tokens,
        ) {
            blocks.push(block);
        }
    }

    for (node, span) in fn_def_nodes {
        if node.has_error() || seen_symbol_spans.contains(&(span.start_byte, span.end_byte)) {
            continue;
        }
        if let Some(body) = find_move_symbol_body(node, MoveBlockKind::Function) {
            claimed_body_ids.insert(body.id());
        }
        if !span_overlaps_line_ranges(span, line_ranges) {
            continue;
        }
        let name = match_symbol_name_for_span(span, node, &symbol_nodes);
        let scope = enclosing_scope_names(span, &symbol_nodes, true);
        if let Some(block) = build_move_block(
            language_id,
            source,
            &source_lines,
            node,
            span,
            MoveBlockKind::Function,
            name,
            scope,
            semantics,
            min_lines,
            min_tokens,
        ) {
            blocks.push(block);
        }
    }

    collect_statement_blocks(
        language_id,
        source,
        &source_lines,
        root,
        &symbol_nodes,
        &claimed_body_ids,
        &seen_symbol_spans,
        semantics,
        min_lines,
        min_tokens,
        line_ranges,
        &mut blocks,
    );

    blocks.sort_by(|a, b| {
        a.span
            .start_byte
            .cmp(&b.span.start_byte)
            .then_with(|| a.span.end_byte.cmp(&b.span.end_byte))
            .then_with(|| a.kind.cmp(&b.kind))
    });
    blocks.dedup_by(|a, b| {
        a.span.start_byte == b.span.start_byte && a.span.end_byte == b.span.end_byte
    });

    blocks
}

fn span_overlaps_line_ranges(span: TextSpan, line_ranges: Option<&[(u32, u32)]>) -> bool {
    let Some(ranges) = line_ranges else {
        return true;
    };
    node_rows_overlap_line_ranges(span.start_line, span.end_line, ranges)
}

fn node_rows_overlap_line_ranges(start_line: u32, end_line: u32, ranges: &[(u32, u32)]) -> bool {
    ranges
        .iter()
        .any(|&(r_start, r_end)| start_line <= r_end && end_line >= r_start)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal AST walk collects substantial statement-block candidates without intermediate allocations"
)]
fn collect_statement_blocks(
    language_id: &'static str,
    source: &str,
    source_lines: &[&str],
    root: Node<'_>,
    symbol_nodes: &[SymbolNode<'_>],
    claimed_body_ids: &HashSet<usize>,
    seen_symbol_spans: &HashSet<(usize, usize)>,
    semantics: LanguageSemantics,
    min_lines: usize,
    min_tokens: usize,
    line_ranges: Option<&[(u32, u32)]>,
    out: &mut Vec<MoveBlock>,
) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.has_error() {
            continue;
        }
        if let Some(ranges) = line_ranges {
            let start_line =
                u32::try_from(node.start_position().row.saturating_add(1)).unwrap_or(u32::MAX);
            let end_line =
                u32::try_from(node.end_position().row.saturating_add(1)).unwrap_or(u32::MAX);
            if !node_rows_overlap_line_ranges(start_line, end_line, ranges) {
                continue;
            }
        }
        let kind = node.kind();
        let is_candidate = (is_compound_statement_kind(kind) || is_block_node_kind(kind))
            && !claimed_body_ids.contains(&node.id())
            && !seen_symbol_spans.contains(&(node.start_byte(), node.end_byte()));
        if is_candidate {
            let span = TextSpan::from_node_in_source(node, source);
            let line_count = usize::try_from(span.line_count()).unwrap_or(usize::MAX);
            if line_count >= min_lines && span_overlaps_line_ranges(span, line_ranges) {
                let mut scope = enclosing_scope_names(span, symbol_nodes, true);
                let enclosing_name = scope.pop();
                if let Some(block) = build_move_block(
                    language_id,
                    source,
                    source_lines,
                    node,
                    span,
                    MoveBlockKind::StatementBlock,
                    enclosing_name,
                    scope,
                    semantics,
                    min_lines,
                    min_tokens,
                ) {
                    out.push(block);
                }
            }
        }

        let count = u32::try_from(node.named_child_count()).unwrap_or(u32::MAX);
        for idx in (0..count).rev() {
            if let Some(child) = node.named_child(idx) {
                if !child.is_extra() && !is_comment_node(child) {
                    stack.push(child);
                }
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal MoveBlock builder computes exact hash, similarity tokens, and normalized lines in one pass"
)]
fn build_move_block(
    language_id: &'static str,
    source: &str,
    source_lines: &[&str],
    node: Node<'_>,
    span: TextSpan,
    kind: MoveBlockKind,
    name: Option<String>,
    scope: Vec<String>,
    semantics: LanguageSemantics,
    min_lines: usize,
    min_tokens: usize,
) -> Option<MoveBlock> {
    let line_count = usize::try_from(span.line_count()).unwrap_or(usize::MAX);
    if line_count < min_lines {
        return None;
    }

    let summary = summarize_subtree(language_id, node, source, semantics);
    if summary.token_count < min_tokens {
        return None;
    }

    let (body_exact_hash, body_similarity_tokens) = if kind == MoveBlockKind::Function {
        find_move_symbol_body(node, kind)
            .filter(|body| body.id() != node.id())
            .map_or((None, None), |body| {
                let body_summary = summarize_subtree(language_id, body, source, semantics);
                if body_summary.token_count >= min_tokens {
                    (
                        Some(body_summary.exact_hash),
                        Some(body_summary.similarity_tokens),
                    )
                } else {
                    (None, None)
                }
            })
    } else {
        (None, None)
    };

    let normalized_lines = extract_normalized_lines(source_lines, span.start_line, span.end_line);
    let non_empty_lines = normalized_lines.iter().filter(|l| !l.is_empty()).count();
    if non_empty_lines < min_lines {
        return None;
    }

    Some(MoveBlock {
        language_id,
        kind,
        name,
        scope,
        span,
        line_count,
        token_count: summary.token_count,
        exact_hash: summary.exact_hash,
        body_exact_hash,
        similarity_tokens: summary.similarity_tokens,
        body_similarity_tokens,
        distinctive_tokens: summary.distinctive_tokens,
        normalized_lines,
    })
}

struct SubtreeSummary {
    token_count: usize,
    exact_hash: u128,
    similarity_tokens: Vec<u64>,
    distinctive_tokens: Vec<u64>,
}

fn summarize_subtree(
    language_id: &str,
    node: Node<'_>,
    source: &str,
    semantics: LanguageSemantics,
) -> SubtreeSummary {
    let tokens = extract_subtree_canonical_tokens(
        node,
        source,
        semantics,
        DiffEquivalenceOptions::default(),
    );

    let mut exact_hasher = Fnv1a128::new();
    exact_hasher.write_tag_str(0x00, language_id);

    let mut token_count = 0usize;
    let mut similarity_tokens = Vec::with_capacity(tokens.len());
    let mut distinctive_tokens = Vec::new();

    for tok in &tokens {
        hash_canonical_token_exact(&mut exact_hasher, tok);
        if tok.is_comment {
            continue;
        }
        token_count = token_count.saturating_add(1);

        let text = tok.text.as_ref();
        if !is_delimiter_token(text) {
            let tok_hash = hash_token_64(tok.kind, text);
            similarity_tokens.push(tok_hash);
            if is_distinctive_token(tok.kind, text) {
                distinctive_tokens.push(tok_hash);
            }
        }
    }

    distinctive_tokens.sort_unstable();
    distinctive_tokens.dedup();

    SubtreeSummary {
        token_count,
        exact_hash: exact_hasher.finish(),
        similarity_tokens,
        distinctive_tokens,
    }
}

fn hash_canonical_token_exact(hasher: &mut Fnv1a128, tok: &CanonicalToken<'_>) {
    let tag = if tok.is_comment { 0x05 } else { 0x01 };
    hasher.write_byte(tag);
    hasher.write_bytes(&tok.ancestor_hash.to_le_bytes());
    hasher.write_tag_str(0x02, tok.kind);
    hasher.write_tag_str(0x03, tok.text.as_ref());
}

fn hash_token_64(kind: &str, text: &str) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    let mut h = OFFSET_BASIS;
    for byte in kind.bytes() {
        h ^= u64::from(byte);
        h = h.wrapping_mul(PRIME);
    }
    h ^= 0xff;
    h = h.wrapping_mul(PRIME);
    for byte in text.bytes() {
        h ^= u64::from(byte);
        h = h.wrapping_mul(PRIME);
    }
    h
}

fn is_delimiter_token(text: &str) -> bool {
    matches!(
        text,
        "{" | "}" | "(" | ")" | "[" | "]" | ";" | "," | "." | ":" | "::" | "->" | "=>"
    )
}

fn is_distinctive_token(kind: &str, text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    kind.contains("ident")
        || kind.contains("string")
        || kind.contains("literal")
        || kind.contains("number")
        || kind.contains("integer")
        || kind.contains("float")
        || kind.contains("char")
        || kind.contains("template")
        || matches!(
            kind,
            "name" | "variable_name" | "constant" | "symbol" | "atom" | "int" | "real" | "decimal"
        )
}

fn find_move_symbol_body(node: Node<'_>, kind: MoveBlockKind) -> Option<Node<'_>> {
    match kind {
        MoveBlockKind::Function => find_function_body(node).or_else(|| {
            node.child_by_field_name("value")
                .and_then(find_function_body)
        }),
        MoveBlockKind::Type => node.child_by_field_name("body").or_else(|| {
            let mut cursor = node.walk();
            node.named_children(&mut cursor)
                .find(|child| is_block_node_kind(child.kind()))
        }),
        MoveBlockKind::StatementBlock => None,
    }
}

fn collect_function_def_nodes<'tree>(
    root: Node<'tree>,
    source: &str,
    semantic_query: &Query,
) -> Vec<(Node<'tree>, TextSpan)> {
    let capture_names = semantic_query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(semantic_query, root, source.as_bytes());
    let mut out = Vec::new();

    while let Some(query_match) = matches.next() {
        for capture in query_match.captures {
            let Some(name) = capture_names.get(capture.index as usize) else {
                continue;
            };
            if CaptureKind::from_capture_name(name) == Some(CaptureKind::FunctionDef) {
                let span = TextSpan::from_node_in_source(capture.node, source);
                out.push((capture.node, span));
            }
        }
    }

    out.sort_by_key(|(_, span)| (span.start_byte, span.end_byte));
    out.dedup_by(|(_, a), (_, b)| a.start_byte == b.start_byte && a.end_byte == b.end_byte);
    out
}

fn is_compound_statement_kind(kind: &str) -> bool {
    matches!(
        kind,
        "if_statement"
            | "if_expression"
            | "for_statement"
            | "for_in_statement"
            | "for_each_statement"
            | "foreach_statement"
            | "enhanced_for_statement"
            | "for_range_loop"
            | "for_expression"
            | "while_statement"
            | "while_expression"
            | "loop_expression"
            | "match_expression"
            | "match_statement"
            | "switch_statement"
            | "switch_expression"
            | "expression_switch_statement"
            | "when_expression"
            | "try_statement"
            | "try_with_resources_statement"
            | "try_expression"
            | "with_statement"
            | "using_statement"
            | "lock_statement"
            | "synchronized_statement"
    )
}

fn extract_normalized_lines(source_lines: &[&str], start_line: u32, end_line: u32) -> Vec<String> {
    if start_line == 0 || end_line < start_line {
        return Vec::new();
    }
    let start_idx = usize::try_from(start_line - 1).unwrap_or(usize::MAX);
    let end_idx = usize::try_from(end_line)
        .unwrap_or(usize::MAX)
        .min(source_lines.len());
    if start_idx >= end_idx {
        return Vec::new();
    }
    source_lines[start_idx..end_idx]
        .iter()
        .map(|line| collapse_whitespace(line))
        .collect()
}

/// Computes normalized order-preserving token similarity (`0.0..=1.0`) between two hashed token
/// sequences using Sørensen–Dice over their longest common subsequence.
///
/// Uses a fast `O(|a| + |b|)` multiset upper-bound check against `min_threshold` to reject
/// low-similarity candidates without allocating DP rows.
#[must_use]
pub fn token_similarity_with_floor(a: &[u64], b: &[u64], min_threshold: f64) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }

    let total = a.len().saturating_add(b.len());
    let min_len = a.len().min(b.len());
    let length_upper_bound = ratio_2x(min_len, total);
    if length_upper_bound < min_threshold {
        return length_upper_bound;
    }

    let bag_overlap = multiset_overlap_u64(a, b);
    let bag_sim = ratio_2x(bag_overlap, total);
    if bag_sim < min_threshold {
        return bag_sim;
    }

    if a.len().saturating_mul(b.len()) > MAX_LCS_DP_CELLS {
        return bag_sim;
    }

    let lcs = lcs_len_u64(a, b);
    ratio_2x(lcs, total)
}

/// Computes normalized order-preserving token similarity (`0.0..=1.0`) between two hashed token
/// sequences.
#[must_use]
pub fn token_similarity(a: &[u64], b: &[u64]) -> f64 {
    token_similarity_with_floor(a, b, 0.0)
}

/// Computes Sørensen–Dice overlap (`0.0..=1.0`) between two sorted, deduplicated distinctive-token
/// slices in `O(|a| + |b|)` time with zero heap allocations.
#[must_use]
pub fn distinctive_token_overlap(a: &[u64], b: &[u64]) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }

    let mut i = 0usize;
    let mut j = 0usize;
    let mut shared = 0usize;
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Equal => {
                shared = shared.saturating_add(1);
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
        }
    }

    ratio_2x(shared, a.len().saturating_add(b.len()))
}

/// Computes exact intra-move line deltas between `source_lines` (starting at 1-based
/// `source_start_line`) and `target_lines` (starting at 1-based `target_start_line`).
#[must_use]
pub fn compute_move_line_delta(
    source_lines: &[String],
    source_start_line: u32,
    target_lines: &[String],
    target_start_line: u32,
) -> MoveLineDelta {
    let anchors = if source_lines.len().saturating_mul(target_lines.len()) <= MAX_LINE_LCS_CELLS {
        line_lcs_anchors(source_lines, target_lines)
    } else {
        greedy_line_anchors(source_lines, target_lines)
    };

    let mut unchanged_source_lines = Vec::with_capacity(anchors.len());
    let mut unchanged_target_lines = Vec::with_capacity(anchors.len());
    let mut edited_source_lines = Vec::new();
    let mut edited_target_lines = Vec::new();
    let mut edited_lines = 0usize;

    let mut s_pos = 0usize;
    let mut t_pos = 0usize;

    for (s_match, t_match) in anchors {
        record_delta_gap(
            source_lines,
            source_start_line,
            s_pos..s_match,
            target_lines,
            target_start_line,
            t_pos..t_match,
            &mut edited_source_lines,
            &mut edited_target_lines,
            &mut edited_lines,
        );
        unchanged_source_lines.push(offset_line(source_start_line, s_match));
        unchanged_target_lines.push(offset_line(target_start_line, t_match));
        s_pos = s_match + 1;
        t_pos = t_match + 1;
    }

    record_delta_gap(
        source_lines,
        source_start_line,
        s_pos..source_lines.len(),
        target_lines,
        target_start_line,
        t_pos..target_lines.len(),
        &mut edited_source_lines,
        &mut edited_target_lines,
        &mut edited_lines,
    );

    MoveLineDelta {
        edited_lines,
        unchanged_source_lines,
        unchanged_target_lines,
        edited_source_lines,
        edited_target_lines,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal gap recorder accumulates per-side edited line numbers and combined edit count"
)]
fn record_delta_gap(
    source_lines: &[String],
    source_start_line: u32,
    source_range: std::ops::Range<usize>,
    target_lines: &[String],
    target_start_line: u32,
    target_range: std::ops::Range<usize>,
    edited_source_lines: &mut Vec<u32>,
    edited_target_lines: &mut Vec<u32>,
    edited_lines: &mut usize,
) {
    let mut non_empty_del = 0usize;
    for idx in source_range {
        if !source_lines[idx].is_empty() {
            non_empty_del = non_empty_del.saturating_add(1);
            edited_source_lines.push(offset_line(source_start_line, idx));
        }
    }
    let mut non_empty_add = 0usize;
    for idx in target_range {
        if !target_lines[idx].is_empty() {
            non_empty_add = non_empty_add.saturating_add(1);
            edited_target_lines.push(offset_line(target_start_line, idx));
        }
    }
    *edited_lines = edited_lines.saturating_add(non_empty_del.max(non_empty_add));
}

fn offset_line(base: u32, offset: usize) -> u32 {
    base.saturating_add(u32::try_from(offset).unwrap_or(u32::MAX))
}

fn line_lcs_anchors(src: &[String], dst: &[String]) -> Vec<(usize, usize)> {
    let src_len = src.len();
    let dst_len = dst.len();
    if src_len == 0 || dst_len == 0 {
        return Vec::new();
    }

    let width = dst_len + 1;
    let mut dp = vec![0u32; (src_len + 1) * width];
    for row in (0..src_len).rev() {
        for col in (0..dst_len).rev() {
            dp[row * width + col] = if src[row] == dst[col] {
                dp[(row + 1) * width + (col + 1)].saturating_add(1)
            } else {
                dp[(row + 1) * width + col].max(dp[row * width + (col + 1)])
            };
        }
    }

    let mut anchors = Vec::new();
    let mut row = 0usize;
    let mut col = 0usize;
    while row < src_len && col < dst_len {
        if src[row] == dst[col] {
            anchors.push((row, col));
            row += 1;
            col += 1;
        } else if dp[(row + 1) * width + col] >= dp[row * width + (col + 1)] {
            row += 1;
        } else {
            col += 1;
        }
    }
    anchors
}

fn greedy_line_anchors(a: &[String], b: &[String]) -> Vec<(usize, usize)> {
    let mut positions: HashMap<&str, Vec<usize>> = HashMap::new();
    for (idx, line) in b.iter().enumerate() {
        positions.entry(line.as_str()).or_default().push(idx);
    }

    let mut anchors = Vec::new();
    let mut next_b = 0usize;
    for (i, line) in a.iter().enumerate() {
        if let Some(list) = positions.get(line.as_str()) {
            let pos = list.partition_point(|&j| j < next_b);
            if let Some(&j) = list.get(pos) {
                anchors.push((i, j));
                next_b = j + 1;
            }
        }
    }
    anchors
}

fn multiset_overlap_u64(a: &[u64], b: &[u64]) -> usize {
    let (smaller, larger) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let mut counts: HashMap<u64, usize> = HashMap::with_capacity(smaller.len());
    for &tok in smaller {
        *counts.entry(tok).or_insert(0) += 1;
    }

    let mut overlap = 0usize;
    for &tok in larger {
        if let Some(count) = counts.get_mut(&tok) {
            if *count > 0 {
                *count -= 1;
                overlap = overlap.saturating_add(1);
            }
        }
    }
    overlap
}

fn lcs_len_u64(a: &[u64], b: &[u64]) -> usize {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let mut prev = vec![0usize; short.len() + 1];
    let mut curr = vec![0usize; short.len() + 1];

    for &x in long {
        curr[0] = 0;
        for (j, &y) in short.iter().enumerate() {
            curr[j + 1] = if x == y {
                prev[j].saturating_add(1)
            } else {
                prev[j + 1].max(curr[j])
            };
        }
        std::mem::swap(&mut prev, &mut curr);
    }

    prev[short.len()]
}

#[expect(
    clippy::cast_precision_loss,
    reason = "Token and line counts in source blocks are well below f64's 2^53 exact integer range"
)]
fn ratio_2x(numerator: usize, denominator: usize) -> f64 {
    if denominator == 0 {
        return 0.0;
    }
    ((numerator.saturating_mul(2)) as f64) / (denominator as f64)
}

/// Deterministic 128-bit FNV-1a hasher (stable across runs, platforms, and Rust versions).
struct Fnv1a128(u128);

impl Fnv1a128 {
    const OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

    const fn new() -> Self {
        Self(Self::OFFSET_BASIS)
    }

    fn write_byte(&mut self, byte: u8) {
        self.0 ^= u128::from(byte);
        self.0 = self.0.wrapping_mul(Self::PRIME);
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_byte(byte);
        }
    }

    fn write_tag_str(&mut self, tag: u8, text: &str) {
        self.write_byte(tag);
        self.write_bytes(text.as_bytes());
        self.write_byte(0xff);
    }

    const fn finish(self) -> u128 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::LanguageRegistry;

    use super::{
        MoveBlockKind, MoveFingerprintOptions, compute_move_line_delta, distinctive_token_overlap,
        token_similarity, token_similarity_with_floor,
    };

    #[cfg(feature = "lang-rust")]
    #[test]
    fn reindented_and_rewrapped_rust_function_preserves_exact_hash() {
        let reg = LanguageRegistry::shared_defaults().expect("registry");
        let original = r"
fn compute_tax(subtotal: f64, rate: f64) -> f64 {
    let clamped = rate.clamp(0.0, 1.0);
    let tax = subtotal * clamped;
    (tax * 100.0).round() / 100.0
}
";
        let relocated = r"
mod billing {
    pub struct Calc;
    impl Calc {
        fn compute_tax(
            subtotal: f64,
            rate: f64,
        ) -> f64 {
            let clamped = rate.clamp(0.0, 1.0);
            let tax = subtotal * clamped;
            (tax * 100.0).round() / 100.0
        }
    }
}
";
        let parsed_a = reg
            .parse_for_path(Path::new("src/old.rs"), original)
            .expect("parse")
            .expect("rust");
        let parsed_b = reg
            .parse_for_path(Path::new("src/new.rs"), relocated)
            .expect("parse")
            .expect("rust");

        let blocks_a = parsed_a.move_blocks(MoveFingerprintOptions::default());
        let blocks_b = parsed_b.move_blocks(MoveFingerprintOptions::default());

        let fn_a = blocks_a
            .iter()
            .find(|b| b.kind == MoveBlockKind::Function && b.name.as_deref() == Some("compute_tax"))
            .expect("compute_tax in original");
        let fn_b = blocks_b
            .iter()
            .find(|b| b.kind == MoveBlockKind::Function && b.name.as_deref() == Some("compute_tax"))
            .expect("compute_tax in relocated");

        assert_eq!(fn_a.exact_hash, fn_b.exact_hash);
        assert_eq!(fn_a.similarity_tokens, fn_b.similarity_tokens);
    }

    #[cfg(feature = "lang-rust")]
    #[test]
    fn modified_function_changes_exact_hash_but_keeps_high_similarity() {
        let reg = LanguageRegistry::shared_defaults().expect("registry");
        let original = r"
fn process_invoice(items: &[f64], tax_rate: f64, discount: f64) -> f64 {
    let mut subtotal = 0.0;
    for price in items {
        if *price > 0.0 {
            subtotal += *price;
        }
    }
    let discounted = (subtotal - discount).max(0.0);
    let tax = discounted * tax_rate.clamp(0.0, 1.0);
    (discounted + tax).round()
}
";
        let modified = r"
fn process_invoice(items: &[f64], tax_rate: f64, discount: f64) -> f64 {
    let mut subtotal = 0.0;
    for price in items {
        if *price > 0.0 {
            subtotal += *price;
        }
    }
    let discounted = (subtotal - discount).max(0.0);
    let tax = discounted * tax_rate.clamp(0.0, 0.5);
    (discounted + tax).ceil()
}
";
        let parsed_a = reg
            .parse_for_path(Path::new("src/old.rs"), original)
            .expect("parse")
            .expect("rust");
        let parsed_b = reg
            .parse_for_path(Path::new("src/new.rs"), modified)
            .expect("parse")
            .expect("rust");

        let fn_a = parsed_a
            .move_blocks(MoveFingerprintOptions::default())
            .into_iter()
            .find(|b| b.kind == MoveBlockKind::Function)
            .expect("fn_a");
        let fn_b = parsed_b
            .move_blocks(MoveFingerprintOptions::default())
            .into_iter()
            .find(|b| b.kind == MoveBlockKind::Function)
            .expect("fn_b");

        assert_ne!(fn_a.exact_hash, fn_b.exact_hash);
        let sim = token_similarity(&fn_a.similarity_tokens, &fn_b.similarity_tokens);
        assert!(sim > 0.85, "expected high similarity, got {sim}");
        let distinct =
            distinctive_token_overlap(&fn_a.distinctive_tokens, &fn_b.distinctive_tokens);
        assert!(
            distinct > 0.75,
            "expected high distinctive overlap, got {distinct}"
        );

        let delta = compute_move_line_delta(
            &fn_a.normalized_lines,
            fn_a.span.start_line,
            &fn_b.normalized_lines,
            fn_b.span.start_line,
        );
        assert_eq!(delta.edited_lines, 2);
        assert_eq!(delta.edited_target_lines.len(), 2);
    }

    #[cfg(feature = "lang-rust")]
    #[test]
    fn short_boilerplate_functions_are_filtered_out() {
        let reg = LanguageRegistry::shared_defaults().expect("registry");
        let src = r"
fn get_id(&self) -> u64 {
    self.id
}

fn set_name(&mut self, name: String) {
    self.name = name;
}
";
        let parsed = reg
            .parse_for_path(Path::new("src/model.rs"), src)
            .expect("parse")
            .expect("rust");
        let blocks = parsed.move_blocks(MoveFingerprintOptions::default());
        assert!(
            blocks.is_empty(),
            "short boilerplate functions should not produce MoveBlocks: {blocks:?}"
        );
    }

    #[test]
    fn token_similarity_floor_short_circuits_low_overlap() {
        let a = vec![1, 2, 3, 4, 5, 6, 7, 8];
        let b = vec![1, 2, 9, 10, 11, 12, 13, 14];
        assert!((token_similarity(&a, &b) - 0.25).abs() < 1e-6);
        assert!(token_similarity_with_floor(&a, &b, 0.75) < 0.75);
    }
}
