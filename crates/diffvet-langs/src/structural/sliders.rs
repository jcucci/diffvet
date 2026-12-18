//! Difftastic-style slider post-refinement for ambiguous structural diff boundaries.
//!
//! When a contiguous novel sibling region can slide across identical unchanged siblings
//! (for example, inserting a new argument/statement/function adjacent to repeated delimiters,
//! commas, semicolons, or identical expressions), this pass selects the boundary position
//! with the strongest line cohesion and blank-line alignment while keeping matched node
//! correspondences consistent.

use std::collections::HashMap;

use super::graph::NodeChange;
use super::syntax::{SyntaxId, SyntaxTree, nodes_structurally_equal};

/// Refines ambiguous slider boundaries across both `lhs` and `rhs` syntax trees, returning
/// the total number of slider shifts performed.
pub(crate) fn refine_all_sliders(
    lhs: &SyntaxTree,
    rhs: &SyntaxTree,
    lhs_changes: &mut [NodeChange],
    rhs_changes: &mut [NodeChange],
    matched_pairs: &mut [(SyntaxId, SyntaxId)],
) -> usize {
    let lhs_shifts = refine_tree_sliders(lhs, lhs_changes, matched_pairs, true);
    let rhs_shifts = refine_tree_sliders(rhs, rhs_changes, matched_pairs, false);
    lhs_shifts.saturating_add(rhs_shifts)
}

fn refine_tree_sliders(
    tree: &SyntaxTree,
    changes: &mut [NodeChange],
    matched_pairs: &mut [(SyntaxId, SyntaxId)],
    is_lhs: bool,
) -> usize {
    let mut total_shifts = 0usize;

    // Traverse top-level roots and every List node's children iteratively.
    let mut work: Vec<Vec<SyntaxId>> = vec![tree.roots.clone()];
    while let Some(siblings) = work.pop() {
        if siblings.len() >= 2 {
            total_shifts = total_shifts.saturating_add(refine_sibling_slice(
                tree,
                &siblings,
                changes,
                matched_pairs,
                is_lhs,
            ));
        }
        for &id in &siblings {
            if let Some(node) = tree.get(id) {
                let children = node.children();
                if !children.is_empty() {
                    work.push(children.to_vec());
                }
            }
        }
    }

    total_shifts
}

fn refine_sibling_slice(
    tree: &SyntaxTree,
    siblings: &[SyntaxId],
    changes: &mut [NodeChange],
    matched_pairs: &mut [(SyntaxId, SyntaxId)],
    is_lhs: bool,
) -> usize {
    let len = siblings.len();
    let mut shifts = 0usize;
    let mut i = 0usize;

    while i < len {
        if !is_subtree_uniform(tree, siblings[i], changes, NodeChange::Novel) {
            i += 1;
            continue;
        }

        let run_start = i;
        while i < len && is_subtree_uniform(tree, siblings[i], changes, NodeChange::Novel) {
            i += 1;
        }
        let run_end = i;
        let run_len = run_end - run_start;

        // Compute maximum valid slide earlier (left) over identical unchanged siblings.
        let mut min_start = run_start;
        while min_start > 0 {
            let prev_idx = min_start - 1;
            let tail_idx = min_start + run_len - 1;
            if is_subtree_uniform(tree, siblings[prev_idx], changes, NodeChange::Unchanged)
                && nodes_structurally_equal(tree, siblings[prev_idx], tree, siblings[tail_idx])
            {
                min_start -= 1;
            } else {
                break;
            }
        }

        // Compute maximum valid slide later (right) over identical unchanged siblings.
        let mut max_start = run_start;
        while max_start + run_len < len {
            let head_idx = max_start;
            let next_idx = max_start + run_len;
            if is_subtree_uniform(tree, siblings[next_idx], changes, NodeChange::Unchanged)
                && nodes_structurally_equal(tree, siblings[head_idx], tree, siblings[next_idx])
            {
                max_start += 1;
            } else {
                break;
            }
        }

        if min_start == max_start {
            continue;
        }

        let mut best_start = run_start;
        let mut best_score = score_slider_position(tree, siblings, run_start, run_start + run_len);

        for cand_start in min_start..=max_start {
            let cand_score =
                score_slider_position(tree, siblings, cand_start, cand_start + run_len);
            // Strictly better score wins; on exact ties prefer later position so appended
            // constructs stay grouped after unchanged predecessors.
            if cand_score > best_score || (cand_score == best_score && cand_start > best_start) {
                best_score = cand_score;
                best_start = cand_start;
            }
        }

        if best_start != run_start {
            apply_slider_shift(
                tree,
                siblings,
                run_start,
                best_start,
                run_len,
                changes,
                matched_pairs,
                is_lhs,
            );
            shifts = shifts.saturating_add(1);
            let new_end = best_start + run_len;
            i = i.max(new_end);
        }
    }

    shifts
}

/// Higher score is better: favors keeping novel nodes on contiguous lines, avoiding splitting
/// a single source line between unchanged and novel siblings, and aligning to blank lines.
fn score_slider_position(
    tree: &SyntaxTree,
    siblings: &[SyntaxId],
    start: usize,
    end: usize,
) -> i32 {
    let mut score = 0i32;

    let first_span = siblings
        .get(start)
        .and_then(|&id| tree.get(id))
        .map(|n| n.span);
    let last_span = end
        .checked_sub(1)
        .and_then(|idx| siblings.get(idx))
        .and_then(|&id| tree.get(id))
        .map(|n| n.span);

    // 1. Boundary cohesion with preceding sibling.
    if let (Some(prev), Some(first)) = (
        start
            .checked_sub(1)
            .and_then(|idx| siblings.get(idx))
            .and_then(|&id| tree.get(id))
            .map(|n| n.span),
        first_span,
    ) {
        if prev.end_line == first.start_line {
            // Splitting a single line between unchanged and novel is penalized.
            score -= 10;
        } else if first.start_line > prev.end_line.saturating_add(1) {
            // Clean blank-line separation before the novel region.
            score += 6;
        } else {
            // Clean newline boundary between unchanged and novel.
            score += 3;
        }
    } else {
        // Starts cleanly at the beginning of the enclosing list.
        score += 4;
    }

    // 2. Boundary cohesion with following sibling.
    if let (Some(last), Some(next)) = (
        last_span,
        siblings
            .get(end)
            .and_then(|&id| tree.get(id))
            .map(|n| n.span),
    ) {
        if last.end_line == next.start_line {
            score -= 10;
        } else if next.start_line > last.end_line.saturating_add(1) {
            score += 6;
        } else {
            score += 3;
        }
    } else {
        // Ends cleanly at the end of the enclosing list.
        score += 4;
    }

    // 3. Internal line continuity inside the novel run (avoid spanning across blank lines).
    let mut prev_end_line: Option<u32> = None;
    for &id in &siblings[start..end] {
        if let Some(node) = tree.get(id) {
            if let Some(pe) = prev_end_line {
                if node.span.start_line > pe.saturating_add(1) {
                    score -= 4;
                } else if node.span.start_line == pe {
                    // Novel siblings sharing the same line (e.g., `arg,`) stay tightly bound.
                    score += 4;
                }
            }
            prev_end_line = Some(node.span.end_line);
        }
    }

    score
}

#[expect(
    clippy::too_many_arguments,
    reason = "Applies one slider shift and updates matched_pairs with its exact single-step permutation"
)]
fn apply_slider_shift(
    tree: &SyntaxTree,
    siblings: &[SyntaxId],
    orig_start: usize,
    new_start: usize,
    run_len: usize,
    changes: &mut [NodeChange],
    matched_pairs: &mut [(SyntaxId, SyntaxId)],
    is_lhs: bool,
) {
    // 1. Update node change states directly without intermediate overwrites when `delta > run_len`.
    for &id in &siblings[orig_start..orig_start + run_len] {
        set_subtree_change(tree, id, changes, NodeChange::Unchanged);
    }
    for &id in &siblings[new_start..new_start + run_len] {
        set_subtree_change(tree, id, changes, NodeChange::Novel);
    }

    // 2. Build the exact 1-step bijection for shifted unchanged siblings and apply once.
    let mut step_remap: HashMap<SyntaxId, SyntaxId> = HashMap::new();
    if new_start > orig_start {
        let delta = new_start - orig_start;
        for step in 0..delta {
            let old_matched = siblings[orig_start + run_len + step];
            let new_matched = siblings[orig_start + step];
            record_subtree_remap(tree, old_matched, new_matched, &mut step_remap);
        }
    } else {
        let delta = orig_start - new_start;
        for step in 0..delta {
            let old_matched = siblings[new_start + step];
            let new_matched = siblings[new_start + run_len + step];
            record_subtree_remap(tree, old_matched, new_matched, &mut step_remap);
        }
    }

    if !step_remap.is_empty() {
        for (l_id, r_id) in matched_pairs.iter_mut() {
            let slot = if is_lhs { l_id } else { r_id };
            if let Some(&mapped) = step_remap.get(slot) {
                *slot = mapped;
            }
        }
    }
}

fn is_subtree_uniform(
    tree: &SyntaxTree,
    root_id: SyntaxId,
    changes: &[NodeChange],
    expected: NodeChange,
) -> bool {
    let mut stack = vec![root_id];
    while let Some(id) = stack.pop() {
        if changes.get(id as usize).copied() != Some(expected) {
            return false;
        }
        if let Some(node) = tree.get(id) {
            for &child in node.children() {
                stack.push(child);
            }
        }
    }
    true
}

fn set_subtree_change(
    tree: &SyntaxTree,
    root_id: SyntaxId,
    changes: &mut [NodeChange],
    change: NodeChange,
) {
    let mut stack = vec![root_id];
    while let Some(id) = stack.pop() {
        if let Some(slot) = changes.get_mut(id as usize) {
            *slot = change;
        }
        if let Some(node) = tree.get(id) {
            for &child in node.children() {
                stack.push(child);
            }
        }
    }
}

fn record_subtree_remap(
    tree: &SyntaxTree,
    old_matched: SyntaxId,
    new_matched: SyntaxId,
    remaps: &mut HashMap<SyntaxId, SyntaxId>,
) {
    let mut stack = vec![(old_matched, new_matched)];
    while let Some((old_id, new_id)) = stack.pop() {
        remaps.insert(old_id, new_id);
        if let (Some(old_node), Some(new_node)) = (tree.get(old_id), tree.get(new_id)) {
            let old_ch = old_node.children();
            let new_ch = new_node.children();
            if old_ch.len() == new_ch.len() {
                for (&oc, &nc) in old_ch.iter().zip(new_ch.iter()) {
                    stack.push((oc, nc));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::TextSpan;
    use crate::structural::syntax::{AtomKind, SyntaxKind, SyntaxNode};

    fn make_flat_atom_tree(lines: &[u32]) -> SyntaxTree {
        let len = lines.len();
        let mut nodes = Vec::with_capacity(len);
        let mut roots = Vec::with_capacity(len);
        for (idx, &line) in lines.iter().enumerate() {
            let id = u32::try_from(idx).unwrap();
            let start_byte = idx * 4;
            let remaining = u32::try_from(len - idx - 1).unwrap();
            nodes.push(SyntaxNode {
                id,
                parent: None,
                next_sibling: (idx + 1 < len).then(|| id + 1),
                prev_sibling: id.checked_sub(1),
                span: TextSpan {
                    start_byte,
                    end_byte: start_byte + 3,
                    start_line: line,
                    start_col: 0,
                    end_line: line,
                    end_col: 3,
                },
                kind: SyntaxKind::Atom {
                    text: "dup".to_owned(),
                    atom_kind: AtomKind::Normal,
                },
                content_hash: 0xDEAD_BEEF,
                atom_count: 1,
                descendant_count: 1,
                remaining_atoms_after: remaining,
            });
            roots.push(id);
        }
        SyntaxTree {
            nodes,
            roots,
            parse_errors: 0,
            total_atoms: u32::try_from(len).unwrap(),
        }
    }

    #[test]
    fn slider_left_shift_with_delta_gt_run_len_preserves_changes_and_matched_pairs() {
        // Line 1 is separated from lines 3..=6 by a blank line, so shifting the single novel
        // sibling from index 3 left by delta=3 to index 0 yields the strictly highest score.
        let lhs = make_flat_atom_tree(&[1, 2, 3, 4]);
        let rhs = make_flat_atom_tree(&[1, 3, 4, 5, 6]);
        let mut lhs_changes = vec![NodeChange::Unchanged; 4];
        let mut rhs_changes = vec![
            NodeChange::Unchanged,
            NodeChange::Unchanged,
            NodeChange::Unchanged,
            NodeChange::Novel,
            NodeChange::Unchanged,
        ];
        let mut matched_pairs = vec![(0, 0), (1, 1), (2, 2), (3, 4)];

        let shifts = refine_all_sliders(
            &lhs,
            &rhs,
            &mut lhs_changes,
            &mut rhs_changes,
            &mut matched_pairs,
        );
        assert_eq!(shifts, 1);
        assert_eq!(
            rhs_changes,
            vec![
                NodeChange::Novel,
                NodeChange::Unchanged,
                NodeChange::Unchanged,
                NodeChange::Unchanged,
                NodeChange::Unchanged,
            ]
        );
        assert_eq!(matched_pairs, vec![(0, 1), (1, 2), (2, 3), (3, 4)]);
    }

    #[test]
    fn slider_right_shift_with_delta_gt_run_len_preserves_changes_and_matched_pairs() {
        // Line 6 is separated from lines 1..=4 by a blank line, so shifting the single novel
        // sibling from index 0 right by delta=4 to index 4 yields the strictly highest score.
        let lhs = make_flat_atom_tree(&[1, 2, 3, 4]);
        let rhs = make_flat_atom_tree(&[1, 2, 3, 4, 6]);
        let mut lhs_changes = vec![NodeChange::Unchanged; 4];
        let mut rhs_changes = vec![
            NodeChange::Novel,
            NodeChange::Unchanged,
            NodeChange::Unchanged,
            NodeChange::Unchanged,
            NodeChange::Unchanged,
        ];
        let mut matched_pairs = vec![(0, 1), (1, 2), (2, 3), (3, 4)];

        let shifts = refine_all_sliders(
            &lhs,
            &rhs,
            &mut lhs_changes,
            &mut rhs_changes,
            &mut matched_pairs,
        );
        assert_eq!(shifts, 1);
        assert_eq!(
            rhs_changes,
            vec![
                NodeChange::Unchanged,
                NodeChange::Unchanged,
                NodeChange::Unchanged,
                NodeChange::Unchanged,
                NodeChange::Novel,
            ]
        );
        assert_eq!(matched_pairs, vec![(0, 0), (1, 1), (2, 2), (3, 3)]);
    }
}
