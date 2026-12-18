//! Bounded A* / Dijkstra edit-graph solver for simplified syntax trees.
//!
//! Modeled on Difftastic's syntax-tree graph diff:
//! - Strips unchanged common prefix/suffix siblings and matching outer containers in `O(N)`
//!   before invoking graph search on the remaining localized change window.
//! - Searches `(lhs_cursor, rhs_cursor, interned_parent_stack)` states using an admissible,
//!   consistent A* heuristic `h = |rem_lhs_atoms - rem_rhs_atoms| * NOVEL_ATOM_COST`.
//! - Strictly enforces `graph_limit` (settled vertices and bounded state-table growth) so
//!   oversized or adversarial diffs fail fast with [`GraphLimitExceeded`].

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

use super::syntax::{AtomKind, SyntaxId, SyntaxKind, SyntaxTree, nodes_structurally_equal};

/// Cost of skipping a single unmatched leaf atom on LHS or RHS.
const NOVEL_ATOM_COST: u32 = 300;
/// Cost of entering an unmatched delimited container (e.g., `(...)`, `{...}`, `[...]`).
const NOVEL_DELIM_LIST_COST: u32 = 300;
/// Cost of entering an unmatched delimiter-less AST grouping wrapper (e.g., call/binary chain).
const NOVEL_GROUP_LIST_COST: u32 = 40;
/// Cost of entering two delimiter-less grouping containers simultaneously.
const ENTER_MATCHING_GROUP_COST: u32 = 1;
/// Cost of skipping an empty delimited list on one side.
const NOVEL_EMPTY_DELIM_COST: u32 = 300;
/// Cost of skipping an empty delimiter-less list on one side.
const NOVEL_EMPTY_GROUP_COST: u32 = 20;
/// Minimum and maximum cost of pairing two modified comment atoms.
const REPLACED_COMMENT_MIN_COST: u32 = 100;
const REPLACED_COMMENT_MAX_COST: u32 = 280;

/// Per-node structural diff classification (for `List`, applies to its open/close delimiters).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeChange {
    /// Node (or list delimiter pair) matched an equivalent construct on the opposite side.
    Unchanged,
    /// Node (or list delimiter pair) exists only on this side.
    Novel,
    /// Comment atom was modified in place while remaining paired with its counterpart.
    Replaced,
}

/// Returned when the bounded graph search exceeds `graph_limit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GraphLimitExceeded {
    pub(crate) visited: usize,
    pub(crate) limit: usize,
}

/// Output of the bounded structural graph solver before slider refinement.
#[derive(Debug, Clone)]
pub(crate) struct GraphSolution {
    pub(crate) lhs_changes: Vec<NodeChange>,
    pub(crate) rhs_changes: Vec<NodeChange>,
    pub(crate) matched_pairs: Vec<(SyntaxId, SyntaxId)>,
    pub(crate) visited_states: usize,
}

/// Solves the optimal structural alignment between `lhs` and `rhs` within `graph_limit` visited states.
pub(crate) fn solve_structural_graph(
    lhs: &SyntaxTree,
    rhs: &SyntaxTree,
    graph_limit: usize,
) -> Result<GraphSolution, GraphLimitExceeded> {
    let mut lhs_changes = vec![NodeChange::Novel; lhs.nodes.len()];
    let mut rhs_changes = vec![NodeChange::Novel; rhs.nodes.len()];
    let mut matched_pairs = Vec::new();

    // Peel matching prefix/suffix siblings and single-container wrappers before graph search.
    let window = peel_unchanged_outer_regions(
        lhs,
        rhs,
        &lhs.roots,
        &rhs.roots,
        &mut lhs_changes,
        &mut rhs_changes,
        &mut matched_pairs,
    );

    let Some(window) = window else {
        return Ok(GraphSolution {
            lhs_changes,
            rhs_changes,
            matched_pairs,
            visited_states: 0,
        });
    };

    // If one side of the peeled window is empty, all nodes on the opposite side remain `Novel`.
    if window.lhs_start.is_none() || window.rhs_start.is_none() {
        return Ok(GraphSolution {
            lhs_changes,
            rhs_changes,
            matched_pairs,
            visited_states: 0,
        });
    }

    let mut solver = AStarSolver::new(lhs, rhs, window, graph_limit);
    let (goal_vertex, visited_states) = solver.run()?;
    solver.reconstruct(
        goal_vertex,
        &mut lhs_changes,
        &mut rhs_changes,
        &mut matched_pairs,
    );

    Ok(GraphSolution {
        lhs_changes,
        rhs_changes,
        matched_pairs,
        visited_states,
    })
}

#[derive(Debug, Clone, Copy)]
struct SearchWindow {
    lhs_start: Option<SyntaxId>,
    lhs_end: Option<SyntaxId>,
    lhs_stop_atoms: u32,
    rhs_start: Option<SyntaxId>,
    rhs_end: Option<SyntaxId>,
    rhs_stop_atoms: u32,
}

fn peel_unchanged_outer_regions(
    lhs: &SyntaxTree,
    rhs: &SyntaxTree,
    initial_lhs: &[SyntaxId],
    initial_rhs: &[SyntaxId],
    lhs_changes: &mut [NodeChange],
    rhs_changes: &mut [NodeChange],
    matched_pairs: &mut Vec<(SyntaxId, SyntaxId)>,
) -> Option<SearchWindow> {
    let mut lhs_slice = initial_lhs;
    let mut rhs_slice = initial_rhs;
    let mut before_parent_after = 0u32;
    let mut after_parent_after = 0u32;

    loop {
        // Strip identical leading siblings.
        while let (Some(&l_id), Some(&r_id)) = (lhs_slice.first(), rhs_slice.first()) {
            if !nodes_structurally_equal(lhs, l_id, rhs, r_id) {
                break;
            }
            mark_subtree_pair_unchanged(
                lhs,
                l_id,
                rhs,
                r_id,
                lhs_changes,
                rhs_changes,
                matched_pairs,
            );
            lhs_slice = &lhs_slice[1..];
            rhs_slice = &rhs_slice[1..];
        }

        // Strip identical trailing siblings.
        while let (Some(&l_id), Some(&r_id)) = (lhs_slice.last(), rhs_slice.last()) {
            if !nodes_structurally_equal(lhs, l_id, rhs, r_id) {
                break;
            }
            mark_subtree_pair_unchanged(
                lhs,
                l_id,
                rhs,
                r_id,
                lhs_changes,
                rhs_changes,
                matched_pairs,
            );
            lhs_slice = &lhs_slice[..lhs_slice.len() - 1];
            rhs_slice = &rhs_slice[..rhs_slice.len() - 1];
        }

        if lhs_slice.is_empty() && rhs_slice.is_empty() {
            return None;
        }

        // If exactly one composite list remains on each side with matching delimiters,
        // peel it and continue stripping inside its children.
        if lhs_slice.len() == 1 && rhs_slice.len() == 1 {
            let l_id = lhs_slice[0];
            let r_id = rhs_slice[0];
            if let (Some(l_node), Some(r_node)) = (lhs.get(l_id), rhs.get(r_id)) {
                if let (
                    SyntaxKind::List {
                        open: lo,
                        close: lc,
                        children: l_children,
                        ..
                    },
                    SyntaxKind::List {
                        open: ro,
                        close: rc,
                        children: r_children,
                        ..
                    },
                ) = (&l_node.kind, &r_node.kind)
                {
                    if lo == ro && lc == rc {
                        if let Some(slot) = lhs_changes.get_mut(l_id as usize) {
                            *slot = NodeChange::Unchanged;
                        }
                        if let Some(slot) = rhs_changes.get_mut(r_id as usize) {
                            *slot = NodeChange::Unchanged;
                        }
                        matched_pairs.push((l_id, r_id));
                        before_parent_after = l_node.remaining_atoms_after;
                        after_parent_after = r_node.remaining_atoms_after;
                        lhs_slice = l_children.as_slice();
                        rhs_slice = r_children.as_slice();
                        continue;
                    }
                }
            }
        }

        let lhs_start = lhs_slice.first().copied();
        let lhs_end = lhs_slice
            .last()
            .and_then(|&id| lhs.get(id).and_then(|n| n.next_sibling));
        let lhs_stop_atoms = lhs_end.map_or(before_parent_after, |id| lhs.atoms_from(id));

        let rhs_start = rhs_slice.first().copied();
        let rhs_end = rhs_slice
            .last()
            .and_then(|&id| rhs.get(id).and_then(|n| n.next_sibling));
        let rhs_stop_atoms = rhs_end.map_or(after_parent_after, |id| rhs.atoms_from(id));

        return Some(SearchWindow {
            lhs_start,
            lhs_end,
            lhs_stop_atoms,
            rhs_start,
            rhs_end,
            rhs_stop_atoms,
        });
    }
}

pub(crate) fn mark_subtree_pair_unchanged(
    lhs: &SyntaxTree,
    lhs_root: SyntaxId,
    rhs: &SyntaxTree,
    rhs_root: SyntaxId,
    lhs_changes: &mut [NodeChange],
    rhs_changes: &mut [NodeChange],
    matched_pairs: &mut Vec<(SyntaxId, SyntaxId)>,
) {
    let mut stack = vec![(lhs_root, rhs_root)];
    while let Some((lid, rid)) = stack.pop() {
        if let Some(slot) = lhs_changes.get_mut(lid as usize) {
            *slot = NodeChange::Unchanged;
        }
        if let Some(slot) = rhs_changes.get_mut(rid as usize) {
            *slot = NodeChange::Unchanged;
        }
        matched_pairs.push((lid, rid));

        if let (Some(l_node), Some(r_node)) = (lhs.get(lid), rhs.get(rid)) {
            let l_ch = l_node.children();
            let r_ch = r_node.children();
            if l_ch.len() == r_ch.len() && !l_ch.is_empty() {
                for (&lc, &rc) in l_ch.iter().zip(r_ch.iter()).rev() {
                    stack.push((lc, rc));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Interned Parent Stack & A* Graph Search
// ---------------------------------------------------------------------------

type ParentStackId = u32;
const ROOT_STACK: ParentStackId = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum FrameKind {
    Root,
    Paired {
        lhs_parent: SyntaxId,
        rhs_parent: SyntaxId,
    },
    NovelLhs {
        lhs_parent: SyntaxId,
    },
    NovelRhs {
        rhs_parent: SyntaxId,
    },
}

#[derive(Debug, Clone, Copy)]
struct ParentFrame {
    prev: ParentStackId,
    kind: FrameKind,
    lhs_depth: u16,
    rhs_depth: u16,
    lhs_atoms_after: u32,
    rhs_atoms_after: u32,
}

struct ParentStackArena {
    frames: Vec<ParentFrame>,
    intern: HashMap<(ParentStackId, FrameKind), ParentStackId>,
}

impl ParentStackArena {
    fn new(lhs_stop_atoms: u32, rhs_stop_atoms: u32) -> Self {
        Self {
            frames: vec![ParentFrame {
                prev: ROOT_STACK,
                kind: FrameKind::Root,
                lhs_depth: 0,
                rhs_depth: 0,
                lhs_atoms_after: lhs_stop_atoms,
                rhs_atoms_after: rhs_stop_atoms,
            }],
            intern: HashMap::new(),
        }
    }

    fn get(&self, id: ParentStackId) -> ParentFrame {
        self.frames
            .get(id as usize)
            .copied()
            .unwrap_or(self.frames[0])
    }

    fn push(
        &mut self,
        prev: ParentStackId,
        kind: FrameKind,
        lhs: &SyntaxTree,
        rhs: &SyntaxTree,
    ) -> ParentStackId {
        if let Some(&existing) = self.intern.get(&(prev, kind)) {
            return existing;
        }
        let parent_frame = self.get(prev);
        let (lhs_depth, rhs_depth, lhs_atoms_after, rhs_atoms_after) = match kind {
            FrameKind::Root => (
                0,
                0,
                parent_frame.lhs_atoms_after,
                parent_frame.rhs_atoms_after,
            ),
            FrameKind::Paired {
                lhs_parent,
                rhs_parent,
            } => (
                parent_frame.lhs_depth.saturating_add(1),
                parent_frame.rhs_depth.saturating_add(1),
                lhs.atoms_after(lhs_parent),
                rhs.atoms_after(rhs_parent),
            ),
            FrameKind::NovelLhs { lhs_parent } => (
                parent_frame.lhs_depth.saturating_add(1),
                parent_frame.rhs_depth,
                lhs.atoms_after(lhs_parent),
                parent_frame.rhs_atoms_after,
            ),
            FrameKind::NovelRhs { rhs_parent } => (
                parent_frame.lhs_depth,
                parent_frame.rhs_depth.saturating_add(1),
                parent_frame.lhs_atoms_after,
                rhs.atoms_after(rhs_parent),
            ),
        };

        let id = u32::try_from(self.frames.len()).unwrap_or(u32::MAX);
        self.frames.push(ParentFrame {
            prev,
            kind,
            lhs_depth,
            rhs_depth,
            lhs_atoms_after,
            rhs_atoms_after,
        });
        self.intern.insert((prev, kind), id);
        id
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Vertex {
    lhs: Option<SyntaxId>,
    rhs: Option<SyntaxId>,
    stack: ParentStackId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edge {
    UnchangedNode { lhs: SyntaxId, rhs: SyntaxId },
    EnterUnchangedList { lhs: SyntaxId, rhs: SyntaxId },
    ReplacedComment { lhs: SyntaxId, rhs: SyntaxId },
    NovelLhsNode,
    NovelRhsNode,
    EnterNovelLhsList,
    EnterNovelRhsList,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct QueueItem {
    f_score: u32,
    g_score: u32,
    vertex: Vertex,
}

impl Ord for QueueItem {
    fn cmp(&self, other: &Self) -> Ordering {
        // Min-heap by `f_score`, breaking ties by higher `g_score` (closer to goal)
        // and deterministic vertex order.
        other
            .f_score
            .cmp(&self.f_score)
            .then_with(|| self.g_score.cmp(&other.g_score))
            .then_with(|| other.vertex.lhs.cmp(&self.vertex.lhs))
            .then_with(|| other.vertex.rhs.cmp(&self.vertex.rhs))
            .then_with(|| other.vertex.stack.cmp(&self.vertex.stack))
    }
}

impl PartialOrd for QueueItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, Copy)]
struct StateEntry {
    g_score: u32,
    prev: Option<(Vertex, Edge)>,
}

struct AStarSolver<'a> {
    lhs: &'a SyntaxTree,
    rhs: &'a SyntaxTree,
    window: SearchWindow,
    graph_limit: usize,
    max_states: usize,
    stacks: ParentStackArena,
    states: HashMap<Vertex, StateEntry>,
    open: BinaryHeap<QueueItem>,
}

impl<'a> AStarSolver<'a> {
    fn new(
        lhs: &'a SyntaxTree,
        rhs: &'a SyntaxTree,
        window: SearchWindow,
        graph_limit: usize,
    ) -> Self {
        let initial_cap = graph_limit.min(4_096);
        let max_states = graph_limit.saturating_mul(4).max(graph_limit);
        Self {
            lhs,
            rhs,
            window,
            graph_limit,
            max_states,
            stacks: ParentStackArena::new(window.lhs_stop_atoms, window.rhs_stop_atoms),
            states: HashMap::with_capacity(initial_cap),
            open: BinaryHeap::with_capacity(initial_cap),
        }
    }

    fn run(&mut self) -> Result<(Vertex, usize), GraphLimitExceeded> {
        let start = self.normalize_vertex(self.window.lhs_start, self.window.rhs_start, ROOT_STACK);
        let h0 = self.heuristic(start);
        self.states.insert(
            start,
            StateEntry {
                g_score: 0,
                prev: None,
            },
        );
        self.open.push(QueueItem {
            f_score: h0,
            g_score: 0,
            vertex: start,
        });

        let mut visited = 0usize;
        while let Some(item) = self.open.pop() {
            let best_g = self
                .states
                .get(&item.vertex)
                .map_or(u32::MAX, |entry| entry.g_score);
            if item.g_score > best_g {
                continue;
            }

            if item.vertex.lhs.is_none()
                && item.vertex.rhs.is_none()
                && item.vertex.stack == ROOT_STACK
            {
                return Ok((item.vertex, visited));
            }

            visited = visited.saturating_add(1);
            if visited > self.graph_limit || self.states.len() > self.max_states {
                return Err(GraphLimitExceeded {
                    visited,
                    limit: self.graph_limit,
                });
            }

            self.expand(item.vertex, item.g_score);
        }

        // Unreachable for valid finite trees since novel skips always reach the goal.
        Err(GraphLimitExceeded {
            visited,
            limit: self.graph_limit,
        })
    }

    fn heuristic(&self, v: Vertex) -> u32 {
        let frame = self.stacks.get(v.stack);
        let lhs_abs = v
            .lhs
            .map_or(frame.lhs_atoms_after, |id| self.lhs.atoms_from(id));
        let rhs_abs = v
            .rhs
            .map_or(frame.rhs_atoms_after, |id| self.rhs.atoms_from(id));

        let rem_lhs = lhs_abs.saturating_sub(self.window.lhs_stop_atoms);
        let rem_rhs = rhs_abs.saturating_sub(self.window.rhs_stop_atoms);
        rem_lhs.abs_diff(rem_rhs).saturating_mul(NOVEL_ATOM_COST)
    }

    fn next_sibling_bounded(
        &self,
        id: SyntaxId,
        is_lhs: bool,
        stack: ParentStackId,
    ) -> Option<SyntaxId> {
        let next = if is_lhs {
            self.lhs.get(id).and_then(|n| n.next_sibling)
        } else {
            self.rhs.get(id).and_then(|n| n.next_sibling)
        };
        if stack == ROOT_STACK {
            let stop = if is_lhs {
                self.window.lhs_end
            } else {
                self.window.rhs_end
            };
            if next == stop {
                return None;
            }
        }
        next
    }

    fn normalize_vertex(
        &self,
        mut lhs: Option<SyntaxId>,
        mut rhs: Option<SyntaxId>,
        mut stack: ParentStackId,
    ) -> Vertex {
        loop {
            let frame = self.stacks.get(stack);
            match frame.kind {
                FrameKind::NovelLhs { lhs_parent } if lhs.is_none() => {
                    stack = frame.prev;
                    lhs = self.next_sibling_bounded(lhs_parent, true, stack);
                }
                FrameKind::NovelRhs { rhs_parent } if rhs.is_none() => {
                    stack = frame.prev;
                    rhs = self.next_sibling_bounded(rhs_parent, false, stack);
                }
                FrameKind::Paired {
                    lhs_parent,
                    rhs_parent,
                } if lhs.is_none() && rhs.is_none() => {
                    stack = frame.prev;
                    lhs = self.next_sibling_bounded(lhs_parent, true, stack);
                    rhs = self.next_sibling_bounded(rhs_parent, false, stack);
                }
                FrameKind::Root
                | FrameKind::NovelLhs { .. }
                | FrameKind::NovelRhs { .. }
                | FrameKind::Paired { .. } => break,
            }
        }
        Vertex { lhs, rhs, stack }
    }

    fn relax(&mut self, from: Vertex, to: Vertex, edge: Edge, new_g: u32) {
        let should_update = self
            .states
            .get(&to)
            .is_none_or(|existing| new_g < existing.g_score);
        if should_update {
            self.states.insert(
                to,
                StateEntry {
                    g_score: new_g,
                    prev: Some((from, edge)),
                },
            );
            let f_score = new_g.saturating_add(self.heuristic(to));
            self.open.push(QueueItem {
                f_score,
                g_score: new_g,
                vertex: to,
            });
        }
    }

    fn expand(&mut self, v: Vertex, g: u32) {
        if let (Some(l_id), Some(r_id)) = (v.lhs, v.rhs) {
            if self.expand_paired(v, g, l_id, r_id) {
                return;
            }
        }
        if let Some(l_id) = v.lhs {
            self.expand_novel_lhs(v, g, l_id);
        }
        if let Some(r_id) = v.rhs {
            self.expand_novel_rhs(v, g, r_id);
        }
    }

    /// Expands matched/paired transitions when both sides point to a node.
    /// Returns `true` if a zero-cost exact match at equal depth short-circuited expansion.
    fn expand_paired(&mut self, v: Vertex, g: u32, l_id: SyntaxId, r_id: SyntaxId) -> bool {
        let frame = self.stacks.get(v.stack);
        if nodes_structurally_equal(self.lhs, l_id, self.rhs, r_id) {
            let depth_diff = u32::from(frame.lhs_depth.abs_diff(frame.rhs_depth));
            let next_l = self.next_sibling_bounded(l_id, true, v.stack);
            let next_r = self.next_sibling_bounded(r_id, false, v.stack);
            let to = self.normalize_vertex(next_l, next_r, v.stack);
            let cost = if depth_diff == 0 {
                0
            } else {
                1 + depth_diff.min(20)
            };
            self.relax(
                v,
                to,
                Edge::UnchangedNode {
                    lhs: l_id,
                    rhs: r_id,
                },
                g.saturating_add(cost),
            );
            // Zero-cost exact subtree match at matching nesting depth is strictly optimal.
            if depth_diff == 0 {
                return true;
            }
        }

        if let (Some(l_node), Some(r_node)) = (self.lhs.get(l_id), self.rhs.get(r_id)) {
            match (&l_node.kind, &r_node.kind) {
                (
                    SyntaxKind::List {
                        open: lo,
                        close: lc,
                        children: l_ch,
                        ..
                    },
                    SyntaxKind::List {
                        open: ro,
                        close: rc,
                        children: r_ch,
                        ..
                    },
                ) if lo == ro && lc == rc => {
                    let cost = if !lo.is_empty() || !lc.is_empty() {
                        0
                    } else {
                        ENTER_MATCHING_GROUP_COST
                    };
                    let next_stack = self.stacks.push(
                        v.stack,
                        FrameKind::Paired {
                            lhs_parent: l_id,
                            rhs_parent: r_id,
                        },
                        self.lhs,
                        self.rhs,
                    );
                    let to = self.normalize_vertex(
                        l_ch.first().copied(),
                        r_ch.first().copied(),
                        next_stack,
                    );
                    self.relax(
                        v,
                        to,
                        Edge::EnterUnchangedList {
                            lhs: l_id,
                            rhs: r_id,
                        },
                        g.saturating_add(cost),
                    );
                }
                (
                    SyntaxKind::Atom {
                        text: lt,
                        atom_kind: AtomKind::Comment,
                    },
                    SyntaxKind::Atom {
                        text: rt,
                        atom_kind: AtomKind::Comment,
                    },
                ) => {
                    let cost = comment_replace_cost(lt, rt);
                    let next_l = self.next_sibling_bounded(l_id, true, v.stack);
                    let next_r = self.next_sibling_bounded(r_id, false, v.stack);
                    let to = self.normalize_vertex(next_l, next_r, v.stack);
                    self.relax(
                        v,
                        to,
                        Edge::ReplacedComment {
                            lhs: l_id,
                            rhs: r_id,
                        },
                        g.saturating_add(cost),
                    );
                }
                _ => {}
            }
        }
        false
    }

    fn expand_novel_lhs(&mut self, v: Vertex, g: u32, l_id: SyntaxId) {
        let Some(l_node) = self.lhs.get(l_id) else {
            return;
        };
        match &l_node.kind {
            SyntaxKind::Atom { .. } => {
                let next_l = self.next_sibling_bounded(l_id, true, v.stack);
                let to = self.normalize_vertex(next_l, v.rhs, v.stack);
                self.relax(v, to, Edge::NovelLhsNode, g.saturating_add(NOVEL_ATOM_COST));
            }
            SyntaxKind::List { children, .. } => {
                let has_delims = l_node.has_delimiters();
                if let Some(&first_child) = children.first() {
                    let cost = if has_delims {
                        NOVEL_DELIM_LIST_COST
                    } else {
                        NOVEL_GROUP_LIST_COST
                    };
                    let next_stack = self.stacks.push(
                        v.stack,
                        FrameKind::NovelLhs { lhs_parent: l_id },
                        self.lhs,
                        self.rhs,
                    );
                    let to = self.normalize_vertex(Some(first_child), v.rhs, next_stack);
                    self.relax(v, to, Edge::EnterNovelLhsList, g.saturating_add(cost));
                } else {
                    let cost = if has_delims {
                        NOVEL_EMPTY_DELIM_COST
                    } else {
                        NOVEL_EMPTY_GROUP_COST
                    };
                    let next_l = self.next_sibling_bounded(l_id, true, v.stack);
                    let to = self.normalize_vertex(next_l, v.rhs, v.stack);
                    self.relax(v, to, Edge::NovelLhsNode, g.saturating_add(cost));
                }
            }
        }
    }

    fn expand_novel_rhs(&mut self, v: Vertex, g: u32, r_id: SyntaxId) {
        let Some(r_node) = self.rhs.get(r_id) else {
            return;
        };
        match &r_node.kind {
            SyntaxKind::Atom { .. } => {
                let next_r = self.next_sibling_bounded(r_id, false, v.stack);
                let to = self.normalize_vertex(v.lhs, next_r, v.stack);
                self.relax(v, to, Edge::NovelRhsNode, g.saturating_add(NOVEL_ATOM_COST));
            }
            SyntaxKind::List { children, .. } => {
                let has_delims = r_node.has_delimiters();
                if let Some(&first_child) = children.first() {
                    let cost = if has_delims {
                        NOVEL_DELIM_LIST_COST
                    } else {
                        NOVEL_GROUP_LIST_COST
                    };
                    let next_stack = self.stacks.push(
                        v.stack,
                        FrameKind::NovelRhs { rhs_parent: r_id },
                        self.lhs,
                        self.rhs,
                    );
                    let to = self.normalize_vertex(v.lhs, Some(first_child), next_stack);
                    self.relax(v, to, Edge::EnterNovelRhsList, g.saturating_add(cost));
                } else {
                    let cost = if has_delims {
                        NOVEL_EMPTY_DELIM_COST
                    } else {
                        NOVEL_EMPTY_GROUP_COST
                    };
                    let next_r = self.next_sibling_bounded(r_id, false, v.stack);
                    let to = self.normalize_vertex(v.lhs, next_r, v.stack);
                    self.relax(v, to, Edge::NovelRhsNode, g.saturating_add(cost));
                }
            }
        }
    }

    fn reconstruct(
        &self,
        goal: Vertex,
        lhs_changes: &mut [NodeChange],
        rhs_changes: &mut [NodeChange],
        matched_pairs: &mut Vec<(SyntaxId, SyntaxId)>,
    ) {
        let mut edges = Vec::new();
        let mut cursor = goal;
        while let Some(entry) = self.states.get(&cursor) {
            let Some((prev_v, edge)) = entry.prev else {
                break;
            };
            edges.push(edge);
            cursor = prev_v;
        }

        for edge in edges.into_iter().rev() {
            match edge {
                Edge::UnchangedNode { lhs, rhs } => {
                    mark_subtree_pair_unchanged(
                        self.lhs,
                        lhs,
                        self.rhs,
                        rhs,
                        lhs_changes,
                        rhs_changes,
                        matched_pairs,
                    );
                }
                Edge::EnterUnchangedList { lhs, rhs } => {
                    if let Some(slot) = lhs_changes.get_mut(lhs as usize) {
                        *slot = NodeChange::Unchanged;
                    }
                    if let Some(slot) = rhs_changes.get_mut(rhs as usize) {
                        *slot = NodeChange::Unchanged;
                    }
                    matched_pairs.push((lhs, rhs));
                }
                Edge::ReplacedComment { lhs, rhs } => {
                    if let Some(slot) = lhs_changes.get_mut(lhs as usize) {
                        *slot = NodeChange::Replaced;
                    }
                    if let Some(slot) = rhs_changes.get_mut(rhs as usize) {
                        *slot = NodeChange::Replaced;
                    }
                    matched_pairs.push((lhs, rhs));
                }
                Edge::NovelLhsNode
                | Edge::NovelRhsNode
                | Edge::EnterNovelLhsList
                | Edge::EnterNovelRhsList => {}
            }
        }
    }
}

fn comment_replace_cost(lhs_text: &str, rhs_text: &str) -> u32 {
    if lhs_text == rhs_text {
        return 0;
    }
    let lhs_words: Vec<&str> = lhs_text.split_whitespace().collect();
    let rhs_words: Vec<&str> = rhs_text.split_whitespace().collect();
    let denom = lhs_words.len().max(rhs_words.len());
    if denom == 0 {
        return REPLACED_COMMENT_MIN_COST;
    }
    let shared = lhs_words.iter().filter(|w| rhs_words.contains(w)).count();
    let span = REPLACED_COMMENT_MAX_COST.saturating_sub(REPLACED_COMMENT_MIN_COST);
    let shared_u32 = u32::try_from(shared).unwrap_or(u32::MAX);
    let denom_u32 = u32::try_from(denom).unwrap_or(u32::MAX).max(1);
    let discount = span
        .saturating_mul(shared_u32.min(denom_u32))
        .saturating_div(denom_u32);
    REPLACED_COMMENT_MAX_COST.saturating_sub(discount)
}
