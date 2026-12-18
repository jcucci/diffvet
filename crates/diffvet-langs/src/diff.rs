//! Language-agnostic before/after Tree-sitter AST equivalence and import-only classification.
//!
//! Operates purely on parsed Tree-sitter trees and [`LanguageSemantics`] so every built-in
//! and custom [`crate::LanguageSupport`] pack automatically gets formatting-only and
//! import-only hunk classification without language-specific branches in downstream crates.

use std::borrow::Cow;

use tree_sitter::Node;

use crate::analysis::TextSpan;
use crate::support::LanguageSemantics;

/// 1-based inclusive before/after line ranges describing a diff hunk for AST equivalence checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HunkLineSpan {
    /// 1-based inclusive `(start_line, end_line)` covered by this hunk in the before-file
    /// (`None` when the hunk covers zero old lines, e.g., pure insertions with zero context).
    pub old_lines: Option<(u32, u32)>,
    /// 1-based inclusive `(start_line, end_line)` covered by this hunk in the after-file
    /// (`None` when the hunk covers zero new lines, e.g., pure deletions with zero context).
    pub new_lines: Option<(u32, u32)>,
    /// 1-based anchor line in the before-file (`hunk.old_start`), used to detect pure insertions
    /// that split an existing multi-line leaf token (such as a multi-line string literal).
    pub old_anchor: u32,
    /// 1-based anchor line in the after-file (`hunk.new_start`), used to detect pure deletions
    /// that split a remaining multi-line leaf token.
    pub new_anchor: u32,
}

impl HunkLineSpan {
    /// Builds a [`HunkLineSpan`] from standard unified diff hunk header coordinates.
    #[must_use]
    pub const fn from_counts(
        old_start: u32,
        old_count: u32,
        new_start: u32,
        new_count: u32,
    ) -> Self {
        let old_lines = if old_count > 0 && old_start > 0 {
            Some((old_start, old_start.saturating_add(old_count - 1)))
        } else {
            None
        };
        let new_lines = if new_count > 0 && new_start > 0 {
            Some((new_start, new_start.saturating_add(new_count - 1)))
        } else {
            None
        };
        Self {
            old_lines,
            new_lines,
            old_anchor: old_start,
            new_anchor: new_start,
        }
    }
}

/// Semantic AST classification of a diff hunk comparing before and after Tree-sitter parse trees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HunkAstKind {
    /// Zero semantic AST difference (only whitespace, indentation, line wrapping, or optional
    /// trailing commas changed).
    FormattingOnly,
    /// Only non-exported import/using/use declarations (plus optional formatting) changed.
    ImportOnly,
    /// Substantive semantic AST change.
    SemanticChange,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CanonicalToken<'a> {
    start_line: u32,
    end_line: u32,
    ancestor_hash: u128,
    kind: &'static str,
    text: Cow<'a, str>,
    is_import: bool,
}

impl CanonicalToken<'_> {
    fn semantic_eq(&self, other: &Self) -> bool {
        self.ancestor_hash == other.ancestor_hash
            && self.kind == other.kind
            && self.text == other.text
    }

    const fn overlaps_range(&self, start: u32, end: u32) -> bool {
        self.start_line <= end && self.end_line >= start
    }

    const fn strictly_spans_anchor(&self, anchor: u32) -> bool {
        anchor > 0 && self.start_line <= anchor && self.end_line > anchor
    }
}

struct IndexedTokens<'a> {
    tokens: Vec<CanonicalToken<'a>>,
    /// Running prefix maximum of `token.end_line`, enabling `O(log N)` lower-bound search
    /// for line ranges while handling arbitrary multi-line leaf tokens.
    prefix_max_end_line: Vec<u32>,
}

impl<'a> IndexedTokens<'a> {
    fn from_tokens(tokens: Vec<CanonicalToken<'a>>) -> Self {
        let mut prefix_max_end_line = Vec::with_capacity(tokens.len());
        let mut max_end = 0u32;
        for tok in &tokens {
            max_end = max_end.max(tok.end_line);
            prefix_max_end_line.push(max_end);
        }
        Self {
            tokens,
            prefix_max_end_line,
        }
    }

    fn iter_for_side(
        &self,
        range: Option<(u32, u32)>,
        anchor: u32,
    ) -> impl Iterator<Item = &CanonicalToken<'a>> {
        let (start_idx, end_idx) = match range {
            Some((start, end)) => {
                let first = self
                    .prefix_max_end_line
                    .partition_point(|&max_end| max_end < start);
                let limit = self.tokens.partition_point(|tok| tok.start_line <= end);
                (first, limit.max(first))
            }
            None if anchor > 0 => {
                let first = self
                    .prefix_max_end_line
                    .partition_point(|&max_end| max_end <= anchor);
                let limit = self.tokens.partition_point(|tok| tok.start_line <= anchor);
                (first, limit.max(first))
            }
            None => (0, 0),
        };

        self.tokens[start_idx..end_idx]
            .iter()
            .filter(move |tok| match range {
                Some((start, end)) => tok.overlaps_range(start, end),
                None => tok.strictly_spans_anchor(anchor),
            })
    }
}

/// Classifies each hunk in `hunks` by comparing canonical AST token streams extracted once
/// from `before_root` and `after_root`.
#[must_use]
pub(crate) fn classify_hunks(
    before_source: &str,
    before_root: Node<'_>,
    before_semantics: LanguageSemantics,
    after_source: &str,
    after_root: Node<'_>,
    after_semantics: LanguageSemantics,
    hunks: &[HunkLineSpan],
) -> Vec<HunkAstKind> {
    if hunks.is_empty() {
        return Vec::new();
    }

    let before_tokens = extract_canonical_tokens(before_root, before_source, before_semantics);
    let after_tokens = extract_canonical_tokens(after_root, after_source, after_semantics);

    // Whole-file fast path: if the entire before and after ASTs are semantically identical,
    // every hunk in the file is guaranteed formatting-only.
    if token_slices_semantic_eq(&before_tokens, &after_tokens) {
        return vec![HunkAstKind::FormattingOnly; hunks.len()];
    }

    let before_indexed = IndexedTokens::from_tokens(before_tokens);
    let after_indexed = IndexedTokens::from_tokens(after_tokens);

    hunks
        .iter()
        .map(|hunk| classify_single_hunk(&before_indexed, &after_indexed, *hunk))
        .collect()
}

fn classify_single_hunk(
    before_tokens: &IndexedTokens<'_>,
    after_tokens: &IndexedTokens<'_>,
    hunk: HunkLineSpan,
) -> HunkAstKind {
    let mut before_iter = before_tokens.iter_for_side(hunk.old_lines, hunk.old_anchor);
    let mut after_iter = after_tokens.iter_for_side(hunk.new_lines, hunk.new_anchor);

    let all_equal = loop {
        match (before_iter.next(), after_iter.next()) {
            (Some(a), Some(b)) if a.semantic_eq(b) => {}
            (None, None) => break true,
            _ => break false,
        }
    };
    if all_equal {
        return HunkAstKind::FormattingOnly;
    }

    let has_import_tokens = before_tokens
        .iter_for_side(hunk.old_lines, hunk.old_anchor)
        .any(|t| t.is_import)
        || after_tokens
            .iter_for_side(hunk.new_lines, hunk.new_anchor)
            .any(|t| t.is_import);
    if has_import_tokens {
        let mut before_non_import = before_tokens
            .iter_for_side(hunk.old_lines, hunk.old_anchor)
            .filter(|t| !t.is_import);
        let mut after_non_import = after_tokens
            .iter_for_side(hunk.new_lines, hunk.new_anchor)
            .filter(|t| !t.is_import);
        let non_import_equal = loop {
            match (before_non_import.next(), after_non_import.next()) {
                (Some(a), Some(b)) if a.semantic_eq(b) => {}
                (None, None) => break true,
                _ => break false,
            }
        };
        if non_import_equal {
            return HunkAstKind::ImportOnly;
        }
    }

    HunkAstKind::SemanticChange
}

fn token_slices_semantic_eq(a: &[CanonicalToken<'_>], b: &[CanonicalToken<'_>]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.semantic_eq(y))
}

enum ExtractStep<'tree> {
    Enter(Node<'tree>),
    Gap {
        start_byte: usize,
        end_byte: usize,
        start_line: u32,
        end_line: u32,
        kind: &'static str,
    },
    Exit {
        popped_ancestor: bool,
        exited_import: bool,
    },
}

fn extract_canonical_tokens<'a>(
    root: Node<'_>,
    source: &'a str,
    semantics: LanguageSemantics,
) -> Vec<CanonicalToken<'a>> {
    let mut tokens = Vec::new();
    let mut ancestor_hashes: Vec<u128> = vec![FNV_OFFSET_BASIS];
    let mut import_depth: usize = 0;

    let mut stack = vec![ExtractStep::Enter(root)];
    while let Some(step) = stack.pop() {
        match step {
            ExtractStep::Exit {
                popped_ancestor,
                exited_import,
            } => {
                if popped_ancestor {
                    let _ = ancestor_hashes.pop();
                }
                if exited_import {
                    import_depth = import_depth.saturating_sub(1);
                }
            }
            ExtractStep::Gap {
                start_byte,
                end_byte,
                start_line,
                end_line,
                kind,
            } => {
                let raw = source.get(start_byte..end_byte).unwrap_or("");
                let ancestor_hash = *ancestor_hashes.last().unwrap_or(&FNV_OFFSET_BASIS);
                tokens.push(CanonicalToken {
                    start_line,
                    end_line,
                    ancestor_hash,
                    kind,
                    text: Cow::Borrowed(raw),
                    is_import: import_depth > 0,
                });
            }
            ExtractStep::Enter(node) => {
                let kind = node.kind();

                // Skip line-continuation layout markers (e.g., Python `\` line continuations).
                if kind == "line_continuation" {
                    continue;
                }

                // Treat every comment node as a single normalized leaf so re-indentation is
                // formatting-only while adding, removing, or editing comments stays semantic.
                if is_comment_node(node) {
                    let raw = source.get(node.start_byte()..node.end_byte()).unwrap_or("");
                    let normalized = normalize_comment_text(raw);
                    let span = TextSpan::from_node_in_source(node, source);
                    let ancestor_hash = *ancestor_hashes.last().unwrap_or(&FNV_OFFSET_BASIS);
                    tokens.push(CanonicalToken {
                        start_line: span.start_line,
                        end_line: span.end_line,
                        ancestor_hash,
                        kind: "comment",
                        text: normalized,
                        is_import: false,
                    });
                    continue;
                }

                let child_count = node.child_count();
                if child_count == 0 {
                    let raw = source.get(node.start_byte()..node.end_byte()).unwrap_or("");

                    // Skip pure-whitespace unnamed layout tokens emitted by external scanners
                    // (e.g., implicit newlines/terminators). Structural nesting changes (such as
                    // Python block indentation changes) are already captured by `ancestor_hash`.
                    if !node.is_named() && raw.trim().is_empty() {
                        continue;
                    }

                    // Normalize optional formatting-only trailing commas in non-tuple containers
                    // (e.g., `foo(a, b)` reformatted to `foo(\n  a,\n  b,\n)`).
                    if !node.is_named() && raw == "," && is_optional_trailing_comma(node) {
                        continue;
                    }

                    let span = TextSpan::from_node_in_source(node, source);
                    let ancestor_hash = *ancestor_hashes.last().unwrap_or(&FNV_OFFSET_BASIS);
                    tokens.push(CanonicalToken {
                        start_line: span.start_line,
                        end_line: span.end_line,
                        ancestor_hash,
                        kind,
                        text: Cow::Borrowed(raw),
                        is_import: import_depth > 0,
                    });
                    continue;
                }

                let entered_import = is_plain_import_node(node, semantics);
                if entered_import {
                    import_depth = import_depth.saturating_add(1);
                }

                let pushed_ancestor = node.is_named();
                if pushed_ancestor {
                    let parent_hash = *ancestor_hashes.last().unwrap_or(&FNV_OFFSET_BASIS);
                    ancestor_hashes.push(extend_hash(parent_hash, kind));
                }

                stack.push(ExtractStep::Exit {
                    popped_ancestor: pushed_ancestor,
                    exited_import: entered_import,
                });

                push_children_with_gaps(&mut stack, node, source, kind, child_count);
            }
        }
    }

    tokens
}

/// Pushes a composite node's children onto `stack` in reverse traversal order, interleaving
/// [`ExtractStep::Gap`] items for any significant uncovered byte ranges between children
/// (e.g., CSS `color_value`, YAML quoted scalars, or TOML strings that omit inner text nodes).
fn push_children_with_gaps<'tree>(
    stack: &mut Vec<ExtractStep<'tree>>,
    node: Node<'tree>,
    source: &str,
    kind: &'static str,
    child_count: usize,
) {
    let preserve_ws = is_whitespace_significant_literal(kind);
    let count = u32::try_from(child_count).unwrap_or(u32::MAX);
    let mut child_steps = Vec::with_capacity(child_count.saturating_add(2));
    let mut cursor_byte = node.start_byte();
    let mut cursor_line = u32::try_from(node.start_position().row.saturating_add(1)).unwrap_or(1);

    for idx in 0..count {
        if let Some(child) = node.child(idx) {
            let c_start = child.start_byte();
            if c_start > cursor_byte {
                push_gap_step(
                    &mut child_steps,
                    source,
                    cursor_byte,
                    c_start,
                    cursor_line,
                    kind,
                    preserve_ws,
                );
            }
            child_steps.push(ExtractStep::Enter(child));
            if child.end_byte() >= cursor_byte {
                cursor_byte = child.end_byte();
                cursor_line =
                    u32::try_from(child.end_position().row.saturating_add(1)).unwrap_or(1);
            }
        }
    }
    if node.end_byte() > cursor_byte {
        push_gap_step(
            &mut child_steps,
            source,
            cursor_byte,
            node.end_byte(),
            cursor_line,
            kind,
            preserve_ws,
        );
    }
    for child_step in child_steps.into_iter().rev() {
        stack.push(child_step);
    }
}

fn is_whitespace_significant_literal(kind: &str) -> bool {
    matches!(
        kind,
        "string"
            | "string_literal"
            | "string_value"
            | "double_quote_scalar"
            | "single_quote_scalar"
            | "block_scalar"
            | "color_value"
            | "raw_string"
            | "ansi_c_string"
            | "heredoc_body"
            | "literal"
    )
}

fn push_gap_step(
    steps: &mut Vec<ExtractStep<'_>>,
    source: &str,
    start_byte: usize,
    end_byte: usize,
    start_line: u32,
    kind: &'static str,
    preserve_ws: bool,
) {
    let Some(raw) = source.get(start_byte..end_byte) else {
        return;
    };
    let keep = if preserve_ws {
        !raw.is_empty()
    } else {
        !raw.trim().is_empty()
    };
    if !keep {
        return;
    }

    let span_newlines = raw.bytes().filter(|&b| b == b'\n').count();
    let end_line = start_line.saturating_add(u32::try_from(span_newlines).unwrap_or(u32::MAX));

    steps.push(ExtractStep::Gap {
        start_byte,
        end_byte,
        start_line,
        end_line,
        kind,
    });
}

fn is_plain_import_node(node: Node<'_>, semantics: LanguageSemantics) -> bool {
    if !semantics.import_node_kinds.contains(&node.kind()) {
        return false;
    }

    // Re-exports (e.g., Rust `pub use ...` or JS/TS `export ...`) are part of the module's
    // API surface, not private import churn.
    if node
        .parent()
        .is_some_and(|parent| parent.kind() == "export_statement")
    {
        return false;
    }

    // Only module/namespace-level imports are mechanical; conditional or function-local
    // imports (e.g., Python `if debug: import pdb` or Rust function-local `use`) can affect
    // runtime/control-flow behavior and must remain substantive.
    let mut ancestor = node.parent();
    while let Some(parent) = ancestor {
        // The parse tree root is always module/file scope regardless of grammar naming.
        if parent.parent().is_none() {
            break;
        }
        if !is_module_scope_container(parent.kind()) {
            return false;
        }
        ancestor = parent.parent();
    }

    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if matches!(
            child.kind(),
            "visibility_modifier" | "accessibility_modifier"
        ) {
            return false;
        }
    }

    true
}

fn is_module_scope_container(kind: &str) -> bool {
    matches!(
        kind,
        "source_file"
            | "program"
            | "module"
            | "compilation_unit"
            | "namespace_declaration"
            | "file_scoped_namespace_declaration"
            | "mod_item"
            | "declaration_list"
    )
}

fn is_optional_trailing_comma(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };

    // Never drop trailing commas in tuple/parenthesized constructs where `(x,)` differs
    // semantically from `(x)`.
    if matches!(
        parent.kind(),
        "tuple"
            | "tuple_expression"
            | "tuple_pattern"
            | "tuple_type"
            | "parenthesized_expression"
            | "expression_list"
            | "pattern_list"
    ) {
        return false;
    }

    // Must have at least one preceding named sibling (avoid empty `,)` syntax oddities).
    let mut has_prev_named = false;
    let mut prev = node.prev_sibling();
    while let Some(sib) = prev {
        if sib.is_named() && !sib.is_extra() && !is_comment_node(sib) {
            has_prev_named = true;
            break;
        }
        prev = sib.prev_sibling();
    }
    if !has_prev_named {
        return false;
    }

    // Next non-comment, non-extra sibling must be a closing delimiter.
    let mut next = node.next_sibling();
    while let Some(sib) = next {
        if sib.is_extra() || is_comment_node(sib) {
            next = sib.next_sibling();
            continue;
        }
        return !sib.is_named() && matches!(sib.kind(), ")" | "]" | "}");
    }

    false
}

fn is_comment_node(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "comment" | "line_comment" | "block_comment" | "doc_comment" | "marginalia" | "js_comment"
    )
}

fn normalize_comment_text(raw: &str) -> Cow<'_, str> {
    if !raw.contains('\n') {
        return Cow::Borrowed(raw.trim());
    }
    let normalized = raw.lines().map(str::trim).collect::<Vec<_>>().join("\n");
    Cow::Owned(normalized)
}

const FNV_OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
const FNV_PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

fn extend_hash(mut hash: u128, kind: &str) -> u128 {
    for &byte in kind.as_bytes() {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash ^= 0xff;
    hash.wrapping_mul(FNV_PRIME)
}
