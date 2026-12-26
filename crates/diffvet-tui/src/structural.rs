//! Cached per-file structural tree-diff state, AST-driven line pairing, and fallback notices
//! for `diffvet-tui`.
//!
//! Bridges [`diffvet_langs::structural`] into the interactive review pane while preserving
//! exact 1-based before/after line coordinates for comments (`path:Lstart-Lend`), inline smell
//! triage (`f`/`d`), Gate Verdict prompt compilation, and `--since-last` checkpoints.

use std::collections::{HashMap, HashSet};

use diffvet_core::{CompiledLanguageOverrides, DiffLineKind, FileDiff, FileStatus};
use diffvet_langs::{
    LanguageRegistry, StructuralDiff, StructuralDiffOptions, StructuralFallbackReason,
    StructuralLineSpan, StructuralStats, diff_renamed_sources_with_registry,
};

use crate::intraline::{IntralineSpan, IntralineSpanKind};
use crate::state::{DiffRow, SplitCell};

/// Maximum `removed_len * added_len` product for DP AST-anchor pairing before falling back to
/// linear greedy AST pairing.
const MAX_STRUCTURAL_PAIR_CELLS: usize = 4_096;

/// Cached structural tree-diff outcome for a single [`FileDiff`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileStructuralDiff {
    /// Structural AST diff succeeded and is ready for rendering.
    Ready(Box<StructuralFileView>),
    /// Structural AST diff hit a safety valve or unsupported file and fell back to standard diffing.
    Fallback(StructuralFallbackReason),
}

impl FileStructuralDiff {
    /// Returns the active [`StructuralFileView`] if structural diffing succeeded.
    #[must_use]
    pub fn as_ready(&self) -> Option<&StructuralFileView> {
        match self {
            Self::Ready(view) => Some(view),
            Self::Fallback(_) => None,
        }
    }

    /// Returns the [`StructuralFallbackReason`] if this file fell back to standard diffing.
    #[must_use]
    pub const fn fallback_reason(&self) -> Option<&StructuralFallbackReason> {
        match self {
            Self::Ready(_) => None,
            Self::Fallback(reason) => Some(reason),
        }
    }
}

/// Pre-projected structural tree-diff metadata for a single file, keyed by exact 1-based line numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuralFileView {
    /// Canonical Tree-sitter language pack identifier used for structural parsing.
    pub language_id: &'static str,
    /// Novel/replaced token emphasis spans on before (old) lines, keyed by 1-based line number.
    old_spans: HashMap<u32, Vec<IntralineSpan>>,
    /// Novel/replaced token emphasis spans on after (new) lines, keyed by 1-based line number.
    new_spans: HashMap<u32, Vec<IntralineSpan>>,
    /// 1-based before (old) lines whose AST tokens are 100% structurally unchanged.
    old_unchanged_lines: HashSet<u32>,
    /// 1-based after (new) lines whose AST tokens are 100% structurally unchanged.
    new_unchanged_lines: HashSet<u32>,
    /// Fast membership set of matched `(old_1based_line, new_1based_line)` pairs from the AST diff.
    matched_line_set: HashSet<(u32, u32)>,
    /// Ordered matched `(old_1based_line, new_1based_line)` pairs from the AST diff.
    matched_line_pairs: Vec<(u32, u32)>,
    /// Diagnostic stats from the structural diff engine.
    pub stats: StructuralStats,
    /// `true` when both files are structurally identical (zero novel AST tokens).
    pub is_structurally_identical: bool,
}

impl StructuralFileView {
    /// Builds a [`StructuralFileView`] from a completed [`StructuralDiff`].
    #[must_use]
    pub fn from_structural_diff(diff: StructuralDiff) -> Self {
        let is_structurally_identical = diff.is_structurally_identical();
        let old_spans = project_intraline_map(&diff.lhs_line_spans);
        let new_spans = project_intraline_map(&diff.rhs_line_spans);
        let matched_line_set: HashSet<(u32, u32)> =
            diff.matched_line_pairs.iter().copied().collect();

        Self {
            language_id: diff.language_id,
            old_spans,
            new_spans,
            old_unchanged_lines: diff.lhs_unchanged_lines,
            new_unchanged_lines: diff.rhs_unchanged_lines,
            matched_line_set,
            matched_line_pairs: diff.matched_line_pairs,
            stats: diff.stats,
            is_structurally_identical,
        }
    }

    /// Returns the novel AST token emphasis spans for 1-based `old_line_no` (before side).
    #[must_use]
    pub fn spans_for_old_line(&self, old_line_no: u32) -> &[IntralineSpan] {
        self.old_spans.get(&old_line_no).map_or(&[], Vec::as_slice)
    }

    /// Returns the novel AST token emphasis spans for 1-based `new_line_no` (after side).
    #[must_use]
    pub fn spans_for_new_line(&self, new_line_no: u32) -> &[IntralineSpan] {
        self.new_spans.get(&new_line_no).map_or(&[], Vec::as_slice)
    }

    /// Returns the novel AST token emphasis spans for a diff line given its `kind` and 1-based coordinates.
    #[must_use]
    pub fn spans_for_diff_line(
        &self,
        kind: DiffLineKind,
        old_line_no: Option<u32>,
        new_line_no: Option<u32>,
    ) -> &[IntralineSpan] {
        match kind {
            DiffLineKind::Removed => old_line_no.map_or(&[], |n| self.spans_for_old_line(n)),
            DiffLineKind::Added => new_line_no.map_or(&[], |n| self.spans_for_new_line(n)),
            DiffLineKind::Context => &[],
        }
    }

    /// Returns `true` when an `Added` or `Removed` line contains at least one matched unchanged
    /// AST token and zero novel AST tokens (for example, purely reformatted, re-wrapped, or
    /// re-indented code). Blank lines with no AST tokens return `false` so newly added/removed
    /// blank lines retain their normal `+`/`-` diff signifier.
    #[must_use]
    pub fn is_line_structurally_unchanged(
        &self,
        kind: DiffLineKind,
        old_line_no: Option<u32>,
        new_line_no: Option<u32>,
    ) -> bool {
        match kind {
            DiffLineKind::Context => true,
            DiffLineKind::Removed => {
                old_line_no.is_some_and(|n| self.old_unchanged_lines.contains(&n))
            }
            DiffLineKind::Added => {
                new_line_no.is_some_and(|n| self.new_unchanged_lines.contains(&n))
            }
        }
    }

    /// Returns `true` when 1-based `old_line_no` contains at least one AST token and zero novel tokens.
    #[must_use]
    pub fn is_old_line_matched_unchanged(&self, old_line_no: u32) -> bool {
        self.old_unchanged_lines.contains(&old_line_no)
    }

    /// Returns `true` when 1-based `new_line_no` contains at least one AST token and zero novel tokens.
    #[must_use]
    pub fn is_new_line_matched_unchanged(&self, new_line_no: u32) -> bool {
        self.new_unchanged_lines.contains(&new_line_no)
    }

    /// Returns the sorted `(old_1based_line, new_1based_line)` pairs linked by matched AST nodes.
    #[must_use]
    pub fn matched_line_pairs(&self) -> &[(u32, u32)] {
        &self.matched_line_pairs
    }

    /// Pairs removed and added line numbers within a hunk change run using AST node correspondence
    /// from the structural tree-diff (strictly order-preserving `(rem_offset, add_offset)` pairs).
    #[must_use]
    pub fn pair_hunk_lines(
        &self,
        removed_lines: &[Option<u32>],
        added_lines: &[Option<u32>],
    ) -> Vec<(usize, usize)> {
        let m = removed_lines.len();
        let n = added_lines.len();
        if m == 0 || n == 0 {
            return Vec::new();
        }

        if m.saturating_mul(n) > MAX_STRUCTURAL_PAIR_CELLS {
            return self.pair_hunk_lines_linear(removed_lines, added_lines);
        }

        let cols = n + 1;
        let mut dp = vec![0u32; (m + 1) * cols];
        for r in 1..=m {
            for a in 1..=n {
                let mut best = dp[(r - 1) * cols + a].max(dp[r * cols + (a - 1)]);
                if let (Some(old_ln), Some(new_ln)) = (removed_lines[r - 1], added_lines[a - 1]) {
                    if self.matched_line_set.contains(&(old_ln, new_ln)) {
                        let diag_bonus = u32::from(r == a);
                        let score = dp[(r - 1) * cols + (a - 1)]
                            .saturating_add(10)
                            .saturating_add(diag_bonus);
                        best = best.max(score);
                    }
                }
                dp[r * cols + a] = best;
            }
        }

        let mut pairs = Vec::new();
        let mut r = m;
        let mut a = n;
        while r > 0 && a > 0 {
            if let (Some(old_ln), Some(new_ln)) = (removed_lines[r - 1], added_lines[a - 1]) {
                if self.matched_line_set.contains(&(old_ln, new_ln)) {
                    let diag_bonus = u32::from(r == a);
                    let expected = dp[(r - 1) * cols + (a - 1)]
                        .saturating_add(10)
                        .saturating_add(diag_bonus);
                    if dp[r * cols + a] == expected {
                        pairs.push((r - 1, a - 1));
                        r -= 1;
                        a -= 1;
                        continue;
                    }
                }
            }
            if dp[(r - 1) * cols + a] >= dp[r * cols + (a - 1)] {
                r -= 1;
            } else {
                a -= 1;
            }
        }
        pairs.reverse();
        pairs
    }

    fn pair_hunk_lines_linear(
        &self,
        removed_lines: &[Option<u32>],
        added_lines: &[Option<u32>],
    ) -> Vec<(usize, usize)> {
        let mut add_pos: HashMap<u32, usize> = HashMap::with_capacity(added_lines.len());
        for (idx, line_no) in added_lines.iter().enumerate() {
            if let Some(ln) = line_no {
                add_pos.entry(*ln).or_insert(idx);
            }
        }
        let mut pairs = Vec::new();
        let mut next_add_min = 0usize;
        for (r_idx, old_opt) in removed_lines.iter().enumerate() {
            let Some(old_ln) = *old_opt else {
                continue;
            };
            let start = self
                .matched_line_pairs
                .partition_point(|&(l, _)| l < old_ln);
            let mut best_a: Option<usize> = None;
            for &(l, r) in &self.matched_line_pairs[start..] {
                if l != old_ln {
                    break;
                }
                if let Some(&a_idx) = add_pos.get(&r) {
                    if a_idx >= next_add_min {
                        best_a = Some(best_a.map_or(a_idx, |prev| prev.min(a_idx)));
                    }
                }
            }
            if let Some(a_idx) = best_a {
                pairs.push((r_idx, a_idx));
                next_add_min = a_idx + 1;
            }
        }
        pairs
    }
}

/// Computes and caches the structural tree-diff for `file_diff`, respecting configured safety
/// limits and `[languages.overrides]` glob mappings.
#[must_use]
pub fn build_file_structural_diff(
    file_diff: &FileDiff,
    options: StructuralDiffOptions,
    overrides: &CompiledLanguageOverrides,
) -> FileStructuralDiff {
    if file_diff.status == FileStatus::Binary {
        return FileStructuralDiff::Fallback(StructuralFallbackReason::BinaryFile);
    }

    let before_opt = file_diff.before_content();
    let after_opt = file_diff.after_content();

    let (before_source, after_source): (&str, &str) = match file_diff.status {
        FileStatus::Added => match after_opt.as_deref() {
            Some(after) => ("", after),
            None => {
                return FileStructuralDiff::Fallback(StructuralFallbackReason::MissingFullContent);
            }
        },
        FileStatus::Deleted => match before_opt.as_deref() {
            Some(before) => (before, ""),
            None => {
                return FileStructuralDiff::Fallback(StructuralFallbackReason::MissingFullContent);
            }
        },
        FileStatus::Modified | FileStatus::Renamed => {
            match (before_opt.as_deref(), after_opt.as_deref()) {
                (Some(before), Some(after)) => (before, after),
                _ => {
                    return FileStructuralDiff::Fallback(
                        StructuralFallbackReason::MissingFullContent,
                    );
                }
            }
        }
        FileStatus::Binary => {
            return FileStructuralDiff::Fallback(StructuralFallbackReason::BinaryFile);
        }
        _ => {
            return FileStructuralDiff::Fallback(StructuralFallbackReason::MissingFullContent);
        }
    };

    let Ok(registry) = LanguageRegistry::shared_defaults() else {
        return FileStructuralDiff::Fallback(StructuralFallbackReason::UnsupportedLanguage);
    };

    let after_path = file_diff.path.as_path();
    let before_path = file_diff.old_path.as_deref().unwrap_or(after_path);
    let before_override = overrides.resolve(before_path);
    let after_override = overrides.resolve(after_path);
    match diff_renamed_sources_with_registry(
        registry,
        before_path,
        before_override,
        before_source,
        after_path,
        after_override,
        after_source,
        options,
    ) {
        Ok(diff) => {
            FileStructuralDiff::Ready(Box::new(StructuralFileView::from_structural_diff(diff)))
        }
        Err(reason) => FileStructuralDiff::Fallback(reason),
    }
}

/// Formats a concise, user-facing fallback notice explaining why a file reverted to standard diffing.
#[must_use]
pub fn format_fallback_notice(reason: &StructuralFallbackReason) -> String {
    format!("Structural diff fallback: {reason} — showing standard diff")
}

/// Transforms a hunk's unified body rows into AST-aligned side-by-side [`DiffRow::SplitLine`] rows
/// using [`StructuralFileView::pair_hunk_lines`], preserving exact 1-based line numbers and all
/// inline finding/comment annotations.
#[must_use]
pub(crate) fn transform_hunk_rows_structural(
    hunk_rows: Vec<DiffRow>,
    view: &StructuralFileView,
) -> (Vec<DiffRow>, bool) {
    let has_removed = hunk_rows.iter().any(|r| {
        matches!(
            r,
            DiffRow::DiffLine {
                kind: DiffLineKind::Removed,
                ..
            }
        )
    });
    let has_added = hunk_rows.iter().any(|r| {
        matches!(
            r,
            DiffRow::DiffLine {
                kind: DiffLineKind::Added,
                ..
            }
        )
    });
    if !has_removed || !has_added {
        return (hunk_rows, false);
    }

    let mut out = Vec::with_capacity(hunk_rows.len());
    let mut iter = hunk_rows.into_iter().peekable();

    while let Some(row) = iter.next() {
        match row {
            DiffRow::DiffLine {
                hunk_index,
                line_index,
                kind: DiffLineKind::Context,
                old_line_no,
                new_line_no,
                content,
            } => {
                out.push(DiffRow::SplitLine {
                    hunk_index,
                    left: Some(SplitCell {
                        line_index,
                        kind: DiffLineKind::Context,
                        line_no: old_line_no,
                        content: content.clone(),
                    }),
                    right: Some(SplitCell {
                        line_index,
                        kind: DiffLineKind::Context,
                        line_no: new_line_no,
                        content,
                    }),
                });
            }
            DiffRow::DiffLine {
                hunk_index,
                line_index,
                kind: DiffLineKind::Removed,
                old_line_no,
                content,
                ..
            } => {
                let first = LineWithAnnotations {
                    hunk_index,
                    cell: SplitCell {
                        line_index,
                        kind: DiffLineKind::Removed,
                        line_no: old_line_no,
                        content,
                    },
                    annotations: drain_annotations(&mut iter),
                };
                let mut removed_run = vec![first];
                drain_kind(DiffLineKind::Removed, &mut iter, &mut removed_run);
                let mut added_run = Vec::new();
                drain_kind(DiffLineKind::Added, &mut iter, &mut added_run);
                emit_structural_paired_run(removed_run, added_run, view, &mut out);
            }
            DiffRow::DiffLine {
                hunk_index,
                line_index,
                kind: DiffLineKind::Added,
                new_line_no,
                content,
                ..
            } => {
                let annotations = drain_annotations(&mut iter);
                out.push(DiffRow::SplitLine {
                    hunk_index,
                    left: None,
                    right: Some(SplitCell {
                        line_index,
                        kind: DiffLineKind::Added,
                        line_no: new_line_no,
                        content,
                    }),
                });
                out.extend(annotations);
            }
            other => out.push(other),
        }
    }

    (out, true)
}

struct LineWithAnnotations {
    hunk_index: usize,
    cell: SplitCell,
    annotations: Vec<DiffRow>,
}

fn drain_kind<I>(
    target: DiffLineKind,
    iter: &mut std::iter::Peekable<I>,
    out: &mut Vec<LineWithAnnotations>,
) where
    I: Iterator<Item = DiffRow>,
{
    while let Some(DiffRow::DiffLine { kind, .. }) = iter.peek() {
        if *kind != target {
            break;
        }
        if let Some(DiffRow::DiffLine {
            hunk_index,
            line_index,
            old_line_no,
            new_line_no,
            content,
            ..
        }) = iter.next()
        {
            let line_no = if target == DiffLineKind::Removed {
                old_line_no
            } else {
                new_line_no
            };
            out.push(LineWithAnnotations {
                hunk_index,
                cell: SplitCell {
                    line_index,
                    kind: target,
                    line_no,
                    content,
                },
                annotations: drain_annotations(iter),
            });
        }
    }
}

fn drain_annotations<I>(iter: &mut std::iter::Peekable<I>) -> Vec<DiffRow>
where
    I: Iterator<Item = DiffRow>,
{
    let mut annotations = Vec::new();
    while matches!(
        iter.peek(),
        Some(DiffRow::InlineFinding { .. } | DiffRow::InlineComment { .. })
    ) {
        if let Some(row) = iter.next() {
            annotations.push(row);
        }
    }
    annotations
}

fn emit_structural_paired_run(
    removed_run: Vec<LineWithAnnotations>,
    added_run: Vec<LineWithAnnotations>,
    view: &StructuralFileView,
    out: &mut Vec<DiffRow>,
) {
    let rem_lines: Vec<Option<u32>> = removed_run.iter().map(|item| item.cell.line_no).collect();
    let add_lines: Vec<Option<u32>> = added_run.iter().map(|item| item.cell.line_no).collect();
    let anchors = view.pair_hunk_lines(&rem_lines, &add_lines);

    let mut rem_slots: Vec<Option<LineWithAnnotations>> =
        removed_run.into_iter().map(Some).collect();
    let mut add_slots: Vec<Option<LineWithAnnotations>> = added_run.into_iter().map(Some).collect();

    let mut r_pos = 0usize;
    let mut a_pos = 0usize;
    for (anchor_r, anchor_a) in anchors {
        emit_gap(
            &mut rem_slots,
            r_pos..anchor_r,
            &mut add_slots,
            a_pos..anchor_a,
            out,
        );
        emit_pair(rem_slots[anchor_r].take(), add_slots[anchor_a].take(), out);
        r_pos = anchor_r + 1;
        a_pos = anchor_a + 1;
    }

    let rem_len = rem_slots.len();
    let add_len = add_slots.len();
    emit_gap(
        &mut rem_slots,
        r_pos..rem_len,
        &mut add_slots,
        a_pos..add_len,
        out,
    );
}

fn emit_gap(
    rem_slots: &mut [Option<LineWithAnnotations>],
    rem_range: std::ops::Range<usize>,
    add_slots: &mut [Option<LineWithAnnotations>],
    add_range: std::ops::Range<usize>,
    out: &mut Vec<DiffRow>,
) {
    let rem_count = rem_range.end.saturating_sub(rem_range.start);
    let add_count = add_range.end.saturating_sub(add_range.start);
    let steps = rem_count.max(add_count);
    for offset in 0..steps {
        let left = if offset < rem_count {
            rem_slots[rem_range.start + offset].take()
        } else {
            None
        };
        let right = if offset < add_count {
            add_slots[add_range.start + offset].take()
        } else {
            None
        };
        emit_pair(left, right, out);
    }
}

fn emit_pair(
    left: Option<LineWithAnnotations>,
    right: Option<LineWithAnnotations>,
    out: &mut Vec<DiffRow>,
) {
    let Some(hunk_index) = left
        .as_ref()
        .map(|l| l.hunk_index)
        .or_else(|| right.as_ref().map(|r| r.hunk_index))
    else {
        return;
    };
    let (left_cell, left_ann) = match left {
        Some(item) => (Some(item.cell), item.annotations),
        None => (None, Vec::new()),
    };
    let (right_cell, right_ann) = match right {
        Some(item) => (Some(item.cell), item.annotations),
        None => (None, Vec::new()),
    };
    out.push(DiffRow::SplitLine {
        hunk_index,
        left: left_cell,
        right: right_cell,
    });
    let mut seen_findings = Vec::new();
    let mut seen_comments = Vec::new();
    for ann in left_ann.into_iter().chain(right_ann) {
        match ann {
            DiffRow::InlineFinding { finding_index, .. } => {
                if !seen_findings.contains(&finding_index) {
                    seen_findings.push(finding_index);
                    out.push(ann);
                }
            }
            DiffRow::InlineComment { comment_id, .. } => {
                if !seen_comments.contains(&comment_id) {
                    seen_comments.push(comment_id);
                    out.push(ann);
                }
            }
            other => out.push(other),
        }
    }
}

fn project_intraline_map(
    source: &std::collections::BTreeMap<u32, Vec<StructuralLineSpan>>,
) -> HashMap<u32, Vec<IntralineSpan>> {
    source
        .iter()
        .map(|(&line_no, spans)| {
            let converted = spans
                .iter()
                .map(|span| IntralineSpan {
                    start_byte: span.start_byte,
                    end_byte: span.end_byte,
                    kind: IntralineSpanKind::Emphasis,
                })
                .collect();
            (line_no, converted)
        })
        .collect()
}
