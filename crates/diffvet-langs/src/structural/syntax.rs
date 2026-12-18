//! Language-agnostic Tree-sitter CST lowering into a simplified `Syntax` arena.
//!
//! Converts an arbitrary Tree-sitter concrete syntax tree into a compact, arena-allocated
//! tree of [`SyntaxKind::List`] (with matched open/close delimiter tokens or grouping
//! containers) and [`SyntaxKind::Atom`] (leaf tokens, comments, and plain literals),
//! stripping layout whitespace while preserving exact 1-based line and UTF-8 byte spans.

use tree_sitter::Node;

use crate::analysis::TextSpan;

/// Compact 32-bit index into a [`SyntaxTree`] node arena.
pub type SyntaxId = u32;

/// Semantic category of a leaf [`SyntaxKind::Atom`] node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AtomKind {
    /// Identifier, keyword, operator, punctuation, or numeric literal.
    Normal,
    /// Comment token (line or block comment).
    Comment,
    /// Non-interpolated string, character, or raw literal.
    String,
}

/// Simplified language-agnostic syntax node payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyntaxKind {
    /// Composite structural container, optionally bounded by paired delimiter tokens
    /// (e.g., `(`/`)`, `[`/`]`, `{`/`}`, `<`/`>`, `do`/`end`).
    List {
        /// Opening delimiter text (empty string for delimiter-less grouping containers).
        open: String,
        /// Source span of the opening delimiter (`None` when `open` is empty).
        open_span: Option<TextSpan>,
        /// Closing delimiter text (empty string for delimiter-less grouping containers).
        close: String,
        /// Source span of the closing delimiter (`None` when `close` is empty).
        close_span: Option<TextSpan>,
        /// Ordered child node IDs within this container.
        children: Vec<SyntaxId>,
    },
    /// Indivisible leaf token with its exact source text and semantic category.
    Atom {
        /// Source text of this token.
        text: String,
        /// Semantic atom category (`Normal`, `Comment`, or `String`).
        atom_kind: AtomKind,
    },
}

/// Arena-allocated node inside a lowered [`SyntaxTree`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxNode {
    /// Unique index of this node inside its owning [`SyntaxTree`].
    pub id: SyntaxId,
    /// Simplified node payload (`List` or `Atom`).
    pub kind: SyntaxKind,
    /// Exact 1-based line and byte span in the source file.
    pub span: TextSpan,
    /// Deterministic 64-bit structural hash ignoring layout whitespace and byte offsets.
    pub content_hash: u64,
    /// Total number of [`SyntaxKind::Atom`] leaves contained in this subtree (`1` for atoms).
    pub atom_count: u32,
    /// Total number of [`SyntaxNode`]s in this subtree including `self`.
    pub descendant_count: u32,
    /// Parent list node ID (`None` for top-level roots).
    pub parent: Option<SyntaxId>,
    /// Immediately following sibling node ID within the same parent (or top-level roots).
    pub next_sibling: Option<SyntaxId>,
    /// Immediately preceding sibling node ID within the same parent (or top-level roots).
    pub prev_sibling: Option<SyntaxId>,
    /// Total [`SyntaxKind::Atom`] leaves strictly following this subtree in pre-order traversal.
    pub remaining_atoms_after: u32,
}

impl SyntaxNode {
    /// Returns `true` when this node is a [`SyntaxKind::List`] with non-empty delimiters.
    #[must_use]
    pub fn has_delimiters(&self) -> bool {
        matches!(&self.kind, SyntaxKind::List { open, close, .. } if !open.is_empty() || !close.is_empty())
    }

    /// Returns the first child ID if this node is a non-empty [`SyntaxKind::List`].
    #[must_use]
    pub fn first_child(&self) -> Option<SyntaxId> {
        match &self.kind {
            SyntaxKind::List { children, .. } => children.first().copied(),
            SyntaxKind::Atom { .. } => None,
        }
    }

    /// Returns the child slice if this node is a [`SyntaxKind::List`], or an empty slice for atoms.
    #[must_use]
    pub fn children(&self) -> &[SyntaxId] {
        match &self.kind {
            SyntaxKind::List { children, .. } => children.as_slice(),
            SyntaxKind::Atom { .. } => &[],
        }
    }

    /// Returns the total number of [`SyntaxKind::Atom`] leaves remaining from this node through EOF.
    #[must_use]
    pub const fn atoms_from_here(&self) -> u32 {
        self.atom_count.saturating_add(self.remaining_atoms_after)
    }
}

/// Complete lowered simplified syntax tree for one side of a structural diff.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyntaxTree {
    /// Arena of all lowered syntax nodes, indexed by [`SyntaxId`].
    pub nodes: Vec<SyntaxNode>,
    /// Top-level sibling node IDs representing the document body.
    pub roots: Vec<SyntaxId>,
    /// Number of Tree-sitter `ERROR` / `MISSING` nodes encountered during lowering.
    pub parse_errors: usize,
    /// Total [`SyntaxKind::Atom`] leaves in the entire tree.
    pub total_atoms: u32,
}

impl SyntaxTree {
    /// Returns the [`SyntaxNode`] for `id`, if valid.
    #[must_use]
    pub fn get(&self, id: SyntaxId) -> Option<&SyntaxNode> {
        self.nodes.get(id as usize)
    }

    /// Returns the total remaining [`SyntaxKind::Atom`] leaves from `id` through EOF.
    #[must_use]
    pub fn atoms_from(&self, id: SyntaxId) -> u32 {
        self.get(id).map_or(0, SyntaxNode::atoms_from_here)
    }

    /// Returns the total remaining [`SyntaxKind::Atom`] leaves strictly after `id`.
    #[must_use]
    pub fn atoms_after(&self, id: SyntaxId) -> u32 {
        self.get(id).map_or(0, |n| n.remaining_atoms_after)
    }
}

/// Lowers a Tree-sitter CST rooted at `root` into a language-agnostic [`SyntaxTree`], enforcing
/// `parse_error_limit` while counting `ERROR` / `MISSING` nodes iteratively.
///
/// # Errors
/// Returns `Err(errors)` if the count of Tree-sitter `ERROR`/`MISSING` nodes exceeds
/// `parse_error_limit`.
pub(crate) fn lower_cst(
    root: Node<'_>,
    source: &str,
    parse_error_limit: usize,
) -> Result<SyntaxTree, usize> {
    let mut builder = LowerBuilder {
        nodes: Vec::new(),
        parse_errors: 0,
        parse_error_limit,
        line_starts: None,
    };

    let roots = builder.lower_root_children(root, source)?;
    let mut tree = SyntaxTree {
        nodes: builder.nodes,
        roots,
        parse_errors: builder.parse_errors,
        total_atoms: 0,
    };
    finalize_tree_links_and_counts(&mut tree);
    Ok(tree)
}

/// Checks exact structural equality between `lhs_id` in `lhs_tree` and `rhs_id` in `rhs_tree`
/// iteratively (zero recursion, `O(1)` fast-path rejection via hash and subtree counts).
#[must_use]
pub(crate) fn nodes_structurally_equal(
    lhs_tree: &SyntaxTree,
    lhs_id: SyntaxId,
    rhs_tree: &SyntaxTree,
    rhs_id: SyntaxId,
) -> bool {
    let (Some(l0), Some(r0)) = (lhs_tree.get(lhs_id), rhs_tree.get(rhs_id)) else {
        return false;
    };
    if l0.content_hash != r0.content_hash
        || l0.atom_count != r0.atom_count
        || l0.descendant_count != r0.descendant_count
    {
        return false;
    }

    let mut stack = vec![(lhs_id, rhs_id)];
    while let Some((lid, rid)) = stack.pop() {
        let (Some(l), Some(r)) = (lhs_tree.get(lid), rhs_tree.get(rid)) else {
            return false;
        };
        if l.content_hash != r.content_hash
            || l.atom_count != r.atom_count
            || l.descendant_count != r.descendant_count
        {
            return false;
        }
        match (&l.kind, &r.kind) {
            (
                SyntaxKind::Atom {
                    text: lt,
                    atom_kind: lk,
                },
                SyntaxKind::Atom {
                    text: rt,
                    atom_kind: rk,
                },
            ) => {
                if lk != rk || lt != rt {
                    return false;
                }
            }
            (
                SyntaxKind::List {
                    open: lo,
                    close: lc,
                    children: lch,
                    ..
                },
                SyntaxKind::List {
                    open: ro,
                    close: rc,
                    children: rch,
                    ..
                },
            ) => {
                if lo != ro || lc != rc || lch.len() != rch.len() {
                    return false;
                }
                for (&lc_id, &rc_id) in lch.iter().zip(rch.iter()) {
                    stack.push((lc_id, rc_id));
                }
            }
            _ => return false,
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Iterative CST lowering
// ---------------------------------------------------------------------------

struct LowerFrame {
    open: String,
    open_span: Option<TextSpan>,
    close: String,
    close_span: Option<TextSpan>,
    span: TextSpan,
    is_root: bool,
    children: Vec<SyntaxId>,
}

enum LowerWork<'tree> {
    Visit(Node<'tree>),
    Gap { text: String, span: TextSpan },
    FinishList,
}

struct LowerBuilder {
    nodes: Vec<SyntaxNode>,
    parse_errors: usize,
    parse_error_limit: usize,
    line_starts: Option<Vec<usize>>,
}

impl LowerBuilder {
    fn lower_root_children(
        &mut self,
        root: Node<'_>,
        source: &str,
    ) -> Result<Vec<SyntaxId>, usize> {
        self.record_error_if_needed(root)?;

        let mut frames = vec![LowerFrame {
            open: String::new(),
            open_span: None,
            close: String::new(),
            close_span: None,
            span: TextSpan::from_node_in_source(root, source),
            is_root: true,
            children: Vec::new(),
        }];

        let mut work = Vec::new();
        self.push_children_with_gaps(root, source, 0, root.child_count(), &mut work);

        while let Some(item) = work.pop() {
            match item {
                LowerWork::Gap { text, span } => {
                    let id = self.push_atom(text, AtomKind::Normal, span);
                    if let Some(frame) = frames.last_mut() {
                        frame.children.push(id);
                    }
                }
                LowerWork::FinishList => {
                    if let Some(frame) = frames.pop() {
                        let emitted = self.finish_frame(frame);
                        if let Some(parent_frame) = frames.last_mut() {
                            parent_frame.children.extend(emitted);
                        }
                    }
                }
                LowerWork::Visit(node) => {
                    self.visit_node(node, source, &mut frames, &mut work)?;
                }
            }
        }

        Ok(frames.pop().map_or_else(Vec::new, |f| f.children))
    }

    fn record_error_if_needed(&mut self, node: Node<'_>) -> Result<(), usize> {
        if node.is_error() || node.is_missing() {
            self.parse_errors = self.parse_errors.saturating_add(1);
            if self.parse_errors > self.parse_error_limit {
                return Err(self.parse_errors);
            }
        }
        Ok(())
    }

    fn visit_node<'tree>(
        &mut self,
        node: Node<'tree>,
        source: &str,
        frames: &mut Vec<LowerFrame>,
        work: &mut Vec<LowerWork<'tree>>,
    ) -> Result<(), usize> {
        self.record_error_if_needed(node)?;

        let start = node.start_byte();
        let end = node.end_byte();
        if start >= end {
            return Ok(());
        }

        let raw = source.get(start..end).unwrap_or("");
        if raw.trim().is_empty() {
            return Ok(());
        }

        // Atomic comments.
        if is_comment_node(node) {
            if node.has_error() {
                self.count_errors_in_subtree(node)?;
            }
            let span = TextSpan::from_node_in_source(node, source);
            let id = self.push_atom(raw.to_owned(), AtomKind::Comment, span);
            if let Some(frame) = frames.last_mut() {
                frame.children.push(id);
            }
            return Ok(());
        }

        // Plain non-interpolated string/char/regex literals stay atomic for crisp diffs.
        if is_atomic_literal_node(node) {
            // Still count any parse errors inside the literal subtree before collapsing it.
            if node.has_error() {
                self.count_errors_in_subtree(node)?;
            }
            let span = TextSpan::from_node_in_source(node, source);
            let id = self.push_atom(raw.to_owned(), AtomKind::String, span);
            if let Some(frame) = frames.last_mut() {
                frame.children.push(id);
            }
            return Ok(());
        }

        let child_count = node.child_count();
        if child_count == 0 {
            let span = TextSpan::from_node_in_source(node, source);
            let id = self.push_atom(raw.to_owned(), AtomKind::Normal, span);
            if let Some(frame) = frames.last_mut() {
                frame.children.push(id);
            }
            return Ok(());
        }

        // Composite node: detect paired open/close delimiter children.
        let (open, open_span, close, close_span, inner_start, inner_end) =
            detect_delimiters(node, source, child_count);

        frames.push(LowerFrame {
            open,
            open_span,
            close,
            close_span,
            span: TextSpan::from_node_in_source(node, source),
            is_root: false,
            children: Vec::new(),
        });
        work.push(LowerWork::FinishList);
        self.push_children_with_gaps(node, source, inner_start, inner_end, work);
        Ok(())
    }

    fn push_children_with_gaps<'tree>(
        &mut self,
        node: Node<'tree>,
        source: &str,
        start_idx: usize,
        end_idx: usize,
        work: &mut Vec<LowerWork<'tree>>,
    ) {
        if start_idx >= end_idx {
            return;
        }

        let mut items: Vec<LowerWork<'tree>> = Vec::with_capacity(end_idx - start_idx);
        let mut prev_end: Option<usize> = None;

        for idx in start_idx..end_idx {
            let Ok(u32_idx) = u32::try_from(idx) else {
                break;
            };
            let Some(child) = node.child(u32_idx) else {
                continue;
            };

            if let Some(gap_start) = prev_end {
                let gap_end = child.start_byte();
                if gap_start < gap_end {
                    if let Some(raw_gap) = source.get(gap_start..gap_end) {
                        let trimmed = raw_gap.trim();
                        if !trimmed.is_empty() {
                            let lead = raw_gap.len() - raw_gap.trim_start().len();
                            let abs_start = gap_start + lead;
                            let abs_end = abs_start + trimmed.len();
                            let line_starts = self
                                .line_starts
                                .get_or_insert_with(|| build_line_starts(source));
                            items.push(LowerWork::Gap {
                                text: trimmed.to_owned(),
                                span: byte_range_to_span_indexed(
                                    line_starts,
                                    source.len(),
                                    abs_start,
                                    abs_end,
                                ),
                            });
                        }
                    }
                }
            }
            prev_end = Some(child.end_byte());
            items.push(LowerWork::Visit(child));
        }

        for item in items.into_iter().rev() {
            work.push(item);
        }
    }

    fn count_errors_in_subtree(&mut self, node: Node<'_>) -> Result<(), usize> {
        let mut stack = vec![node];
        while let Some(cur) = stack.pop() {
            let count = u32::try_from(cur.child_count()).unwrap_or(u32::MAX);
            for idx in (0..count).rev() {
                if let Some(child) = cur.child(idx) {
                    if child.is_error() || child.is_missing() {
                        self.parse_errors = self.parse_errors.saturating_add(1);
                        if self.parse_errors > self.parse_error_limit {
                            return Err(self.parse_errors);
                        }
                    }
                    if child.has_error() {
                        stack.push(child);
                    }
                }
            }
        }
        Ok(())
    }

    fn push_atom(&mut self, text: String, atom_kind: AtomKind, span: TextSpan) -> SyntaxId {
        let id = u32::try_from(self.nodes.len()).unwrap_or(u32::MAX);
        let content_hash = hash_atom(atom_kind, &text);
        self.nodes.push(SyntaxNode {
            id,
            kind: SyntaxKind::Atom { text, atom_kind },
            span,
            content_hash,
            atom_count: 1,
            descendant_count: 1,
            parent: None,
            next_sibling: None,
            prev_sibling: None,
            remaining_atoms_after: 0,
        });
        id
    }

    fn finish_frame(&mut self, frame: LowerFrame) -> Vec<SyntaxId> {
        let has_delims = !frame.open.is_empty() || !frame.close.is_empty();
        if !has_delims && !frame.is_root {
            // Collapse empty or single-child delimiter-less wrappers so expressions stay lean.
            if frame.children.is_empty() {
                return Vec::new();
            }
            if frame.children.len() == 1 {
                return frame.children;
            }
        }

        let mut atom_count = 0u32;
        let mut descendant_count = 1u32;
        let mut hash = hash_list_start(&frame.open, &frame.close);
        for &child_id in &frame.children {
            if let Some(child) = self.nodes.get(child_id as usize) {
                atom_count = atom_count.saturating_add(child.atom_count);
                descendant_count = descendant_count.saturating_add(child.descendant_count);
                hash = fnv1a_mix_u64(hash, child.content_hash);
            }
        }

        let id = u32::try_from(self.nodes.len()).unwrap_or(u32::MAX);
        self.nodes.push(SyntaxNode {
            id,
            kind: SyntaxKind::List {
                open: frame.open,
                open_span: frame.open_span,
                close: frame.close,
                close_span: frame.close_span,
                children: frame.children,
            },
            span: frame.span,
            content_hash: hash,
            atom_count,
            descendant_count,
            parent: None,
            next_sibling: None,
            prev_sibling: None,
            remaining_atoms_after: 0,
        });
        vec![id]
    }
}

fn detect_delimiters(
    node: Node<'_>,
    source: &str,
    child_count: usize,
) -> (
    String,
    Option<TextSpan>,
    String,
    Option<TextSpan>,
    usize,
    usize,
) {
    if child_count < 2 {
        return (String::new(), None, String::new(), None, 0, child_count);
    }

    let Some(first) = node.child(0) else {
        return (String::new(), None, String::new(), None, 0, child_count);
    };
    let last_idx = u32::try_from(child_count - 1).unwrap_or(u32::MAX);
    let Some(last) = node.child(last_idx) else {
        return (String::new(), None, String::new(), None, 0, child_count);
    };

    if first.child_count() > 0
        || last.child_count() > 0
        || first.is_error()
        || first.is_missing()
        || last.is_error()
        || last.is_missing()
    {
        return (String::new(), None, String::new(), None, 0, child_count);
    }

    let first_text = source
        .get(first.start_byte()..first.end_byte())
        .map_or("", str::trim);
    let last_text = source
        .get(last.start_byte()..last.end_byte())
        .map_or("", str::trim);

    if is_matching_delimiter_pair(node.kind(), first_text, last_text) {
        (
            first_text.to_owned(),
            Some(TextSpan::from_node_in_source(first, source)),
            last_text.to_owned(),
            Some(TextSpan::from_node_in_source(last, source)),
            1,
            child_count - 1,
        )
    } else {
        (String::new(), None, String::new(), None, 0, child_count)
    }
}

fn is_matching_delimiter_pair(parent_kind: &str, open: &str, close: &str) -> bool {
    match (open, close) {
        ("(" | "#(" | "%(", ")")
        | ("[" | "#[", "]")
        | ("{" | "#{" | "%{" | "@{" | "${", "}")
        | ("begin" | "do", "end") => true,
        ("<", ">") => {
            parent_kind.contains("type")
                || parent_kind.contains("generic")
                || parent_kind.contains("angle")
                || parent_kind.contains("tag")
                || parent_kind.contains("element")
        }
        ("|", "|") => parent_kind.contains("closure") || parent_kind.contains("param"),
        _ => false,
    }
}

fn is_comment_node(node: Node<'_>) -> bool {
    let kind = node.kind();
    kind.contains("comment")
}

fn is_atomic_literal_node(node: Node<'_>) -> bool {
    let kind = node.kind();
    if !matches!(
        kind,
        "string_literal"
            | "raw_string_literal"
            | "char_literal"
            | "character_literal"
            | "interpreted_string_literal"
            | "rune_literal"
            | "verbatim_string_literal"
            | "string"
            | "regex"
            | "regex_literal"
    ) {
        return false;
    }

    // Only keep string/literal atomic when it has no embedded interpolation expression children.
    let count = u32::try_from(node.child_count()).unwrap_or(u32::MAX);
    for idx in 0..count {
        let Some(child) = node.child(idx) else {
            continue;
        };
        let ck = child.kind();
        if ck.contains("interpolation")
            || ck.contains("substitution")
            || ck.contains("template")
            || ck.contains("expression")
        {
            return false;
        }
    }
    true
}

fn finalize_tree_links_and_counts(tree: &mut SyntaxTree) {
    // 1. Wire parent/prev_sibling/next_sibling links iteratively.
    wire_siblings(&mut tree.nodes, None, &tree.roots.clone());

    let mut stack: Vec<SyntaxId> = tree.roots.iter().rev().copied().collect();
    while let Some(id) = stack.pop() {
        let children = tree
            .nodes
            .get(id as usize)
            .map(|n| n.children().to_vec())
            .unwrap_or_default();
        if !children.is_empty() {
            wire_siblings(&mut tree.nodes, Some(id), &children);
            for &child in children.iter().rev() {
                stack.push(child);
            }
        }
    }

    // 2. Compute `total_atoms` and `remaining_atoms_after` in reverse pre-order (top-down from roots).
    let mut total = 0u32;
    for &r in &tree.roots {
        if let Some(n) = tree.nodes.get(r as usize) {
            total = total.saturating_add(n.atom_count);
        }
    }
    tree.total_atoms = total;

    let mut work: Vec<(Vec<SyntaxId>, u32)> = vec![(tree.roots.clone(), 0)];
    while let Some((siblings, parent_after)) = work.pop() {
        let mut suffix_atoms = parent_after;
        for &sib_id in siblings.iter().rev() {
            let (sib_atoms, children) = {
                let Some(node) = tree.nodes.get_mut(sib_id as usize) else {
                    continue;
                };
                node.remaining_atoms_after = suffix_atoms;
                (node.atom_count, node.children().to_vec())
            };
            if !children.is_empty() {
                work.push((children, suffix_atoms));
            }
            suffix_atoms = suffix_atoms.saturating_add(sib_atoms);
        }
    }
}

fn wire_siblings(nodes: &mut [SyntaxNode], parent: Option<SyntaxId>, children: &[SyntaxId]) {
    for (idx, &child_id) in children.iter().enumerate() {
        let prev = idx.checked_sub(1).and_then(|p| children.get(p).copied());
        let next = children.get(idx + 1).copied();
        if let Some(node) = nodes.get_mut(child_id as usize) {
            node.parent = parent;
            node.prev_sibling = prev;
            node.next_sibling = next;
        }
    }
}

fn build_line_starts(source: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (idx, &b) in source.as_bytes().iter().enumerate() {
        if b == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

fn byte_range_to_span_indexed(
    line_starts: &[usize],
    source_len: usize,
    start_byte: usize,
    end_byte: usize,
) -> TextSpan {
    let clamped_start = start_byte.min(source_len);
    let clamped_end = end_byte.clamp(clamped_start, source_len);

    let start_line_idx = line_starts
        .partition_point(|&line_start| line_start <= clamped_start)
        .saturating_sub(1);
    let start_col =
        clamped_start.saturating_sub(line_starts.get(start_line_idx).copied().unwrap_or(0));

    let end_probe = if clamped_end > clamped_start {
        clamped_end - 1
    } else {
        clamped_start
    };
    let end_line_idx = line_starts
        .partition_point(|&line_start| line_start <= end_probe)
        .saturating_sub(1);
    let end_col = clamped_end.saturating_sub(line_starts.get(end_line_idx).copied().unwrap_or(0));

    TextSpan {
        start_line: u32::try_from(start_line_idx.saturating_add(1)).unwrap_or(u32::MAX),
        end_line: u32::try_from(end_line_idx.saturating_add(1)).unwrap_or(u32::MAX),
        start_col: u32::try_from(start_col).unwrap_or(u32::MAX),
        end_col: u32::try_from(end_col).unwrap_or(u32::MAX),
        start_byte: clamped_start,
        end_byte: clamped_end,
    }
}

// ---------------------------------------------------------------------------
// Deterministic FNV-1a 64-bit structural hashing
// ---------------------------------------------------------------------------

const FNV1A_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_PRIME: u64 = 0x0100_0000_01b3;

fn fnv1a_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV1A_PRIME);
    }
    hash
}

fn fnv1a_mix_u64(hash: u64, value: u64) -> u64 {
    fnv1a_bytes(hash, &value.to_le_bytes())
}

fn hash_atom(atom_kind: AtomKind, text: &str) -> u64 {
    let tag: u8 = match atom_kind {
        AtomKind::Normal => 1,
        AtomKind::Comment => 2,
        AtomKind::String => 3,
    };
    let h = fnv1a_bytes(FNV1A_OFFSET, &[tag]);
    fnv1a_bytes(h, text.as_bytes())
}

fn hash_list_start(open: &str, close: &str) -> u64 {
    let h = fnv1a_bytes(FNV1A_OFFSET, &[0x10]);
    let h = fnv1a_bytes(h, open.as_bytes());
    let h = fnv1a_bytes(h, &[0xff]);
    fnv1a_bytes(h, close.as_bytes())
}
