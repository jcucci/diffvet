//! AST-aware slider boundary refinement, re-indented unchanged-interior detection,
//! and orphan-delimiter hunk grouping.
//!
//! Operates on before/after Tree-sitter syntax trees so wrapped blocks, split closing
//! delimiters (`}`, `)`, `]`, `end`), and ambiguous diff boundaries align cleanly to
//! enclosing AST constructs while preserving exact 1-based line coordinates and respecting
//! indentation-sensitive languages such as Python.

use std::collections::{HashMap, HashSet};

use tree_sitter::{Node, Point};

use crate::analysis::TextSpan;

/// Maximum `removed_len * added_len` product for quadratic LCS alignment of re-indented lines
/// before falling back to linear diagonal/prefix-suffix matching.
const MAX_REINDENT_LCS_CELLS: usize = 16_384;

/// Maximum lines on each side for linear fallback pairing when an edit block exceeds
/// [`MAX_REINDENT_LCS_CELLS`].
const MAX_REINDENT_LINEAR_LINES: usize = 1_024;

/// Kind of line inside a diff hunk passed to AST grouping and collapsing analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupingLineKind {
    /// Unchanged context line present in both before and after files.
    Context,
    /// Line present only in the after-file.
    Added,
    /// Line present only in the before-file.
    Removed,
}

/// Borrowed view of a single unified diff line for AST slider, re-indentation, and grouping analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupingDiffLine<'a> {
    /// Line classification (`Context`, `Added`, or `Removed`).
    pub kind: GroupingLineKind,
    /// 1-based line number in the before-file (`None` for [`GroupingLineKind::Added`]).
    pub old_line_no: Option<u32>,
    /// 1-based line number in the after-file (`None` for [`GroupingLineKind::Removed`]).
    pub new_line_no: Option<u32>,
    /// Line text without unified diff prefix or trailing newline.
    pub content: &'a str,
}

/// Borrowed view of a single diff hunk passed into [`analyze_file_hunk_grouping`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupingHunkInput<'a> {
    /// 1-based inclusive before-file line span covered by this hunk, if any.
    pub old_lines: Option<(u32, u32)>,
    /// 1-based inclusive after-file line span covered by this hunk, if any.
    pub new_lines: Option<(u32, u32)>,
    /// Ordered diff lines within this hunk.
    pub lines: &'a [GroupingDiffLine<'a>],
}

/// Configuration flags controlling AST slider refinement, re-indentation collapsing,
/// and orphan-delimiter hunk grouping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HunkGroupingOptions {
    /// Whether to link orphan-delimiter / wrapped-continuation hunks with their enclosing parent hunk.
    pub group_delimiter_hunks: bool,
    /// Whether to detect semantically unchanged re-indented interior blocks inside wrapped hunks.
    pub collapse_reindented_lines: bool,
    /// Whether to run the AST-aware slider boundary refinement post-pass.
    pub refine_sliders: bool,
}

impl Default for HunkGroupingOptions {
    fn default() -> Self {
        Self {
            group_delimiter_hunks: true,
            collapse_reindented_lines: true,
            refine_sliders: true,
        }
    }
}

/// A pure-insertion or pure-deletion boundary shift recommended by the AST slider heuristic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SliderShift {
    /// Original inclusive start index of the pure-`Added` or pure-`Removed` run in `hunk.lines`.
    pub original_start: usize,
    /// Original exclusive end index of the pure-`Added` or pure-`Removed` run in `hunk.lines`.
    pub original_end: usize,
    /// Signed line shift within `hunk.lines` (`< 0` slides up, `> 0` slides down).
    pub delta: isize,
}

/// A single semantically unchanged re-indented (or bridging blank) line inside a [`ReindentedBlock`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReindentedLinePair {
    /// Index in the slider-refined hunk lines for the removed side (`None` for a bridging blank context line).
    pub removed_line_index: Option<usize>,
    /// Index in the slider-refined hunk lines for the added (or bridging blank context) side.
    pub added_line_index: usize,
    /// Exact 1-based line number in the before-file.
    pub old_line_no: Option<u32>,
    /// Exact 1-based line number in the after-file.
    pub new_line_no: Option<u32>,
}

/// Contiguous run of semantically unchanged re-indented interior lines inside a single hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReindentedBlock {
    /// Ordered line pairs belonging to this collapsible interior block.
    pub lines: Vec<ReindentedLinePair>,
    /// 1-based inclusive before-file line span covered by this block, if available.
    pub old_line_span: Option<(u32, u32)>,
    /// 1-based inclusive after-file line span covered by this block, if available.
    pub new_line_span: Option<(u32, u32)>,
}

/// Why an orphan hunk was grouped with an earlier primary hunk.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HunkGroupReason {
    /// Non-whitespace diff consists solely of unmatched delimiters closing/opening the enclosing AST node.
    OrphanDelimiter,
    /// Non-whitespace diff consists solely of unmatched delimiters plus verified unchanged re-indentation.
    OrphanDelimiterAndReindent,
    /// Pure re-indented continuation of a wrapper construct opened or removed in the primary hunk.
    ReindentedContinuation,
}

/// Explicit grouping link connecting one or more orphan-delimiter hunks to their enclosing primary hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HunkGroup {
    /// Index of the primary (opening/enclosing) hunk in the file's hunk list.
    pub primary_hunk_index: usize,
    /// Sorted indices of orphan-delimiter / wrapped-continuation member hunks grouped into `primary_hunk_index`.
    pub member_hunk_indices: Vec<usize>,
    /// Tree-sitter node kind of the enclosing construct (e.g., `"if_statement"`, `"try_statement"`).
    pub enclosing_node_kind: &'static str,
    /// 1-based inclusive `(start_line, end_line)` of the enclosing AST construct.
    pub enclosing_line_span: (u32, u32),
    /// Classification explaining why the member hunk(s) were linked.
    pub reason: HunkGroupReason,
}

/// Per-hunk AST slider and re-indentation metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HunkGrouping {
    /// Index of this hunk in the file's hunk list.
    pub hunk_index: usize,
    /// AST-guided boundary shifts applied to pure-insertion/pure-deletion runs in this hunk.
    pub slider_shifts: Vec<SliderShift>,
    /// Semantically unchanged re-indented interior blocks inside this hunk.
    pub reindented_blocks: Vec<ReindentedBlock>,
}

/// Complete AST-aware slider, re-indentation, and orphan-delimiter hunk grouping analysis for one file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileHunkGrouping {
    /// Per-hunk slider shifts and collapsible re-indented interior blocks (indexed by `hunk_index`).
    pub hunks: Vec<HunkGrouping>,
    /// Logical hunk groups pairing orphan-delimiter hunks with their enclosing primary hunk.
    pub groups: Vec<HunkGroup>,
}

/// Reason a slider run could not advance one more line in a given direction inside the hunk window.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlideBlocker {
    /// Reached the start or end of the unified diff hunk window (`hunk.lines`).
    HunkBoundary,
    /// Adjacent line in the hunk was another changed line rather than unchanged context.
    NonContextLine,
    /// Adjacent context line did not match the edge line of the run byte-for-byte.
    LineMismatch {
        /// Edge line of the changed run being slid.
        run_edge_line: String,
        /// Adjacent context line that failed byte-for-byte equality.
        adjacent_context_line: String,
    },
}

/// Outcome chosen by the AST slider pass for a single contiguous changed-line run.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SliderDecision {
    /// Run was shifted by `delta` lines (`< 0` slides up, `> 0` slides down).
    Shifted {
        /// Applied signed shift delta.
        delta: isize,
    },
    /// Run touches an opposite-kind changed line (`-` adjacent to `+`), so pure-run sliding was skipped.
    SkippedAdjacentOppositeKind,
    /// Neither sliding up nor sliding down was possible inside the hunk context window.
    NoSlideRoom,
    /// Valid alternate positions existed, but the original placement (`delta = 0`) scored highest
    /// (or tied with a smaller shift).
    BaselineWon,
    /// Run contained only blank lines or lacked line numbers needed for AST scoring.
    UnscorableRun,
}

/// How a candidate slider placement aligns with Tree-sitter AST node boundaries.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliderBoundaryMatch {
    /// Candidate `(first, last)` matches an exact named AST node span (`+1000`).
    ExactSpan,
    /// Candidate `first` and `last` share an AST parent (`+800`).
    SharedParent,
    /// Partial alignment where named AST nodes start at `first` and/or end at `last`.
    Partial {
        /// Whether a named AST node starts on `first` (`+200`).
        starts_at_first: bool,
        /// Whether a named AST node ends on `last` (`+200`).
        ends_at_last: bool,
    },
    /// No named AST boundary matched either edge (`0`).
    None,
}

/// Detailed AST score breakdown for a single candidate slider placement `delta`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliderCandidateScore {
    /// Candidate signed shift delta (`0` is the unshifted baseline placement).
    pub delta: isize,
    /// Composite score for this candidate.
    pub total_score: i32,
    /// 1-based line number of the first non-blank line in the candidate run.
    pub first_non_blank_line: u32,
    /// 1-based line number of the last non-blank line in the candidate run.
    pub last_non_blank_line: u32,
    /// Text of the first non-blank line in the candidate run.
    pub first_non_blank_content: String,
    /// Tree-sitter AST boundary alignment achieved by this placement.
    pub boundary_match: SliderBoundaryMatch,
    /// Whether `first` was penalized for starting on a closing delimiter
    /// (`-400` for delimiter-only lines, `-250` for closing delimiters with trailing syntax).
    pub penalized_closing_start: bool,
    /// Whether `last` was recognized as an opening-delimiter-only line (`-150`).
    pub penalized_opening_end: bool,
    /// Blank-line boundary polish bonus (`+40`, `+30`, or `0`).
    pub blank_line_bonus: i32,
}

/// Diagnostic trace for a single contiguous changed-line run inside a hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliderRunTrace {
    /// Inclusive start index of the run in `hunk.lines` when inspected.
    pub run_start: usize,
    /// Exclusive end index of the run in `hunk.lines` when inspected.
    pub run_end: usize,
    /// Kind of changed run (`Added` or `Removed`).
    pub kind: GroupingLineKind,
    /// First non-blank line content of the run prior to any shift.
    pub first_non_blank_content: String,
    /// Maximum lines the run could slide up within the hunk window.
    pub max_up: usize,
    /// Maximum lines the run could slide down within the hunk window.
    pub max_down: usize,
    /// Why sliding up stopped after `max_up` steps (when evaluated).
    pub up_blocker: Option<SlideBlocker>,
    /// Why sliding down stopped after `max_down` steps (when evaluated).
    pub down_blocker: Option<SlideBlocker>,
    /// Decision made by the AST slider pass for this run.
    pub decision: SliderDecision,
    /// Scored candidate placements (including `delta = 0` when scorable).
    pub candidates: Vec<SliderCandidateScore>,
}

/// Complete AST slider diagnostic trace for a single hunk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HunkSliderTrace {
    /// Index of this hunk in the file's hunk list.
    pub hunk_index: usize,
    /// Ordered traces for every contiguous `Added` or `Removed` run in the hunk.
    pub runs: Vec<SliderRunTrace>,
}

impl FileHunkGrouping {
    /// Returns `true` when no sliders, re-indented blocks, or hunk groups were detected.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
            && self
                .hunks
                .iter()
                .all(|h| h.slider_shifts.is_empty() && h.reindented_blocks.is_empty())
    }

    /// Returns the primary hunk index if `hunk_index` was grouped as an orphan member hunk.
    #[must_use]
    pub fn primary_for_member(&self, hunk_index: usize) -> Option<&HunkGroup> {
        self.groups
            .iter()
            .find(|group| group.member_hunk_indices.contains(&hunk_index))
    }

    /// Returns the [`HunkGroup`] owned by `primary_hunk_index`, if any.
    #[must_use]
    pub fn group_for_primary(&self, primary_hunk_index: usize) -> Option<&HunkGroup> {
        self.groups
            .iter()
            .find(|group| group.primary_hunk_index == primary_hunk_index)
    }
}

/// Applies `shifts` to `lines`, returning slider-refined [`GroupingDiffLine`]s while preserving
/// exact 1-based `old_line_no` and `new_line_no` coordinates.
#[must_use]
pub fn apply_slider_shifts_to_lines<'a>(
    lines: &[GroupingDiffLine<'a>],
    shifts: &[SliderShift],
) -> Vec<GroupingDiffLine<'a>> {
    let mut out = lines.to_vec();
    for &shift in shifts {
        apply_single_shift_in_place(&mut out, shift);
    }
    out
}

fn apply_single_shift_in_place(lines: &mut [GroupingDiffLine<'_>], shift: SliderShift) {
    if shift.delta == 0
        || shift.original_start >= shift.original_end
        || shift.original_end > lines.len()
    {
        return;
    }

    let len = shift.original_end - shift.original_start;
    let run_kind = lines[shift.original_start].kind;
    if run_kind == GroupingLineKind::Context {
        return;
    }

    let steps = shift.delta.unsigned_abs();
    if shift.delta > 0 {
        shift_run_down(lines, shift.original_start, len, run_kind, steps);
    } else {
        shift_run_up(lines, shift.original_start, len, run_kind, steps);
    }
}

fn shift_run_down(
    lines: &mut [GroupingDiffLine<'_>],
    mut pos: usize,
    len: usize,
    run_kind: GroupingLineKind,
    steps: usize,
) {
    for _ in 0..steps {
        let next_ctx_idx = pos.saturating_add(len);
        if next_ctx_idx >= lines.len() {
            break;
        }
        let first = lines[pos];
        let ctx = lines[next_ctx_idx];
        if first.kind != run_kind
            || ctx.kind != GroupingLineKind::Context
            || first.content != ctx.content
        {
            break;
        }
        match run_kind {
            GroupingLineKind::Added => {
                lines[pos] = GroupingDiffLine {
                    kind: GroupingLineKind::Context,
                    old_line_no: ctx.old_line_no,
                    new_line_no: first.new_line_no,
                    content: first.content,
                };
                lines[next_ctx_idx] = GroupingDiffLine {
                    kind: GroupingLineKind::Added,
                    old_line_no: None,
                    new_line_no: ctx.new_line_no,
                    content: ctx.content,
                };
            }
            GroupingLineKind::Removed => {
                lines[pos] = GroupingDiffLine {
                    kind: GroupingLineKind::Context,
                    old_line_no: first.old_line_no,
                    new_line_no: ctx.new_line_no,
                    content: first.content,
                };
                lines[next_ctx_idx] = GroupingDiffLine {
                    kind: GroupingLineKind::Removed,
                    old_line_no: ctx.old_line_no,
                    new_line_no: None,
                    content: ctx.content,
                };
            }
            GroupingLineKind::Context => break,
        }
        pos += 1;
    }
}

fn shift_run_up(
    lines: &mut [GroupingDiffLine<'_>],
    mut pos: usize,
    len: usize,
    run_kind: GroupingLineKind,
    steps: usize,
) {
    for _ in 0..steps {
        if pos == 0 {
            break;
        }
        let prev_ctx_idx = pos - 1;
        let last_run_idx = pos + len - 1;
        let ctx = lines[prev_ctx_idx];
        let last = lines[last_run_idx];
        if last.kind != run_kind
            || ctx.kind != GroupingLineKind::Context
            || ctx.content != last.content
        {
            break;
        }
        match run_kind {
            GroupingLineKind::Added => {
                lines[prev_ctx_idx] = GroupingDiffLine {
                    kind: GroupingLineKind::Added,
                    old_line_no: None,
                    new_line_no: ctx.new_line_no,
                    content: ctx.content,
                };
                lines[last_run_idx] = GroupingDiffLine {
                    kind: GroupingLineKind::Context,
                    old_line_no: ctx.old_line_no,
                    new_line_no: last.new_line_no,
                    content: last.content,
                };
            }
            GroupingLineKind::Removed => {
                lines[prev_ctx_idx] = GroupingDiffLine {
                    kind: GroupingLineKind::Removed,
                    old_line_no: ctx.old_line_no,
                    new_line_no: None,
                    content: ctx.content,
                };
                lines[last_run_idx] = GroupingDiffLine {
                    kind: GroupingLineKind::Context,
                    old_line_no: last.old_line_no,
                    new_line_no: ctx.new_line_no,
                    content: last.content,
                };
            }
            GroupingLineKind::Context => break,
        }
        pos -= 1;
    }
}

/// Runs read-only AST slider diagnostic tracing for every hunk in a parsed before/after file pair.
///
/// Mirrors the exact slider pass run by [`analyze_file_hunk_grouping`] while recording why each
/// changed-line run shifted, stayed at baseline, or was skipped.
#[must_use]
pub(crate) fn trace_file_hunk_sliders(
    before_source: &str,
    before_root: Node<'_>,
    after_source: &str,
    after_root: Node<'_>,
    hunks: &[GroupingHunkInput<'_>],
) -> Vec<HunkSliderTrace> {
    if hunks.is_empty() {
        return Vec::new();
    }

    let before_bounds = compute_line_bounds(hunks, false);
    let after_bounds = compute_line_bounds(hunks, true);
    let before_boundaries = before_bounds.map(|(lo, hi)| {
        AstBoundaryIndex::build(before_root, before_source, lo.saturating_sub(2), hi + 2)
    });
    let after_boundaries = after_bounds.map(|(lo, hi)| {
        AstBoundaryIndex::build(after_root, after_source, lo.saturating_sub(2), hi + 2)
    });

    hunks
        .iter()
        .enumerate()
        .map(|(hunk_index, hunk)| {
            let mut runs = Vec::new();
            let _ = refine_hunk_sliders_inner(
                hunk.lines,
                before_boundaries.as_ref(),
                after_boundaries.as_ref(),
                Some(&mut runs),
            );
            HunkSliderTrace { hunk_index, runs }
        })
        .collect()
}

/// Runs AST-aware slider refinement, re-indented unchanged-interior detection, and
/// orphan-delimiter hunk grouping for a single parsed before/after file pair.
#[must_use]
pub(crate) fn analyze_file_hunk_grouping(
    language_id: &'static str,
    before_source: &str,
    before_root: Node<'_>,
    after_source: &str,
    after_root: Node<'_>,
    hunks: &[GroupingHunkInput<'_>],
    options: HunkGroupingOptions,
) -> FileHunkGrouping {
    if hunks.is_empty()
        || (!options.refine_sliders
            && !options.collapse_reindented_lines
            && !options.group_delimiter_hunks)
    {
        return FileHunkGrouping::default();
    }

    let before_bounds = compute_line_bounds(hunks, false);
    let after_bounds = compute_line_bounds(hunks, true);

    let (refined_hunks, mut slider_shifts_per_hunk) = run_slider_refinement_pass(
        before_source,
        before_root,
        after_source,
        after_root,
        hunks,
        before_bounds,
        after_bounds,
        options.refine_sliders,
    );

    let need_reindent = options.collapse_reindented_lines || options.group_delimiter_hunks;
    let (mut reindented_per_hunk, reindent_wrappers_per_hunk) = if need_reindent {
        run_reindent_detection_pass(
            language_id,
            before_source,
            before_root,
            after_source,
            after_root,
            &refined_hunks,
            before_bounds,
            after_bounds,
        )
    } else {
        (vec![Vec::new(); hunks.len()], vec![Vec::new(); hunks.len()])
    };

    let groups = if options.group_delimiter_hunks && hunks.len() > 1 {
        detect_hunk_groups(
            before_source,
            before_root,
            after_source,
            after_root,
            &refined_hunks,
            &reindented_per_hunk,
            &reindent_wrappers_per_hunk,
        )
    } else {
        Vec::new()
    };

    let hunks_out = (0..hunks.len())
        .map(|hunk_idx| HunkGrouping {
            hunk_index: hunk_idx,
            slider_shifts: std::mem::take(&mut slider_shifts_per_hunk[hunk_idx]),
            reindented_blocks: if options.collapse_reindented_lines {
                std::mem::take(&mut reindented_per_hunk[hunk_idx])
            } else {
                Vec::new()
            },
        })
        .collect();

    FileHunkGrouping {
        hunks: hunks_out,
        groups,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal pass receives before/after AST roots, bounded line ranges, and hunk slices"
)]
fn run_slider_refinement_pass<'a>(
    before_source: &str,
    before_root: Node<'_>,
    after_source: &str,
    after_root: Node<'_>,
    hunks: &[GroupingHunkInput<'a>],
    before_bounds: Option<(u32, u32)>,
    after_bounds: Option<(u32, u32)>,
    enabled: bool,
) -> (Vec<Vec<GroupingDiffLine<'a>>>, Vec<Vec<SliderShift>>) {
    let mut refined_hunks = Vec::with_capacity(hunks.len());
    let mut shifts_per_hunk = Vec::with_capacity(hunks.len());

    if !enabled {
        for hunk in hunks {
            refined_hunks.push(hunk.lines.to_vec());
            shifts_per_hunk.push(Vec::new());
        }
        return (refined_hunks, shifts_per_hunk);
    }

    let before_boundaries = before_bounds.map(|(lo, hi)| {
        AstBoundaryIndex::build(before_root, before_source, lo.saturating_sub(2), hi + 2)
    });
    let after_boundaries = after_bounds.map(|(lo, hi)| {
        AstBoundaryIndex::build(after_root, after_source, lo.saturating_sub(2), hi + 2)
    });

    for hunk in hunks {
        let (refined, shifts) = refine_hunk_sliders(
            hunk.lines,
            before_boundaries.as_ref(),
            after_boundaries.as_ref(),
        );
        refined_hunks.push(refined);
        shifts_per_hunk.push(shifts);
    }

    (refined_hunks, shifts_per_hunk)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal pass receives before/after AST roots, language metadata, and slider-refined hunks"
)]
fn run_reindent_detection_pass(
    language_id: &'static str,
    before_source: &str,
    before_root: Node<'_>,
    after_source: &str,
    after_root: Node<'_>,
    refined_hunks: &[Vec<GroupingDiffLine<'_>>],
    before_bounds: Option<(u32, u32)>,
    after_bounds: Option<(u32, u32)>,
) -> (Vec<Vec<ReindentedBlock>>, Vec<Vec<WrapperOrigin>>) {
    let is_indent_sensitive = is_indentation_sensitive_language(language_id);
    let before_line_tokens = before_bounds
        .map(|(lo, hi)| extract_line_tokens(before_root, before_source, lo, hi))
        .unwrap_or_default();
    let after_line_tokens = after_bounds
        .map(|(lo, hi)| extract_line_tokens(after_root, after_source, lo, hi))
        .unwrap_or_default();

    let line_mapper = FileLineMapper::from_refined_hunks(refined_hunks);
    let mut candidates_per_hunk = Vec::with_capacity(refined_hunks.len());
    let mut all_added_lines = HashSet::new();
    let mut all_removed_lines = HashSet::new();
    let mut candidate_matched_old = HashSet::new();
    let mut candidate_matched_new = HashSet::new();
    let mut candidate_old_to_new = HashMap::new();

    for lines in refined_hunks {
        for line in lines {
            match line.kind {
                GroupingLineKind::Added => {
                    if let Some(n) = line.new_line_no {
                        all_added_lines.insert(n);
                    }
                }
                GroupingLineKind::Removed => {
                    if let Some(o) = line.old_line_no {
                        all_removed_lines.insert(o);
                    }
                }
                GroupingLineKind::Context => {}
            }
        }

        let edit_blocks = collect_edit_block_candidates(
            lines,
            &before_line_tokens,
            &after_line_tokens,
            is_indent_sensitive,
        );
        for block in &edit_blocks {
            for pair in &block.pairs {
                if let (Some(o), Some(n)) = (pair.old_line_no, pair.new_line_no) {
                    candidate_matched_old.insert(o);
                    candidate_matched_new.insert(n);
                    candidate_old_to_new.insert(o, n);
                }
            }
        }
        candidates_per_hunk.push(edit_blocks);
    }

    let unmatched_added: HashSet<u32> = all_added_lines
        .difference(&candidate_matched_new)
        .copied()
        .collect();
    let unmatched_removed: HashSet<u32> = all_removed_lines
        .difference(&candidate_matched_old)
        .copied()
        .collect();

    let verify_ctx = AncestorVerifyContext {
        before_source,
        before_root,
        after_source,
        after_root,
        unmatched_added: &unmatched_added,
        unmatched_removed: &unmatched_removed,
        candidate_old_to_new: &candidate_old_to_new,
        line_mapper: &line_mapper,
    };

    let mut reindented_per_hunk = Vec::with_capacity(refined_hunks.len());
    let mut wrappers_per_hunk = Vec::with_capacity(refined_hunks.len());
    for (lines, edit_blocks) in refined_hunks.iter().zip(candidates_per_hunk) {
        let (blocks, wrappers) =
            finalize_hunk_reindented_blocks(lines, edit_blocks, &verify_ctx, is_indent_sensitive);
        reindented_per_hunk.push(blocks);
        wrappers_per_hunk.push(wrappers);
    }
    (reindented_per_hunk, wrappers_per_hunk)
}

fn is_indentation_sensitive_language(language_id: &str) -> bool {
    matches!(
        language_id,
        "python" | "yaml" | "nim" | "haskell" | "fsharp" | "coffeescript" | "pug"
    )
}

fn compute_line_bounds(hunks: &[GroupingHunkInput<'_>], is_after: bool) -> Option<(u32, u32)> {
    let mut min_line = u32::MAX;
    let mut max_line = 0u32;

    for hunk in hunks {
        let range = if is_after {
            hunk.new_lines
        } else {
            hunk.old_lines
        };
        if let Some((start, end)) = range {
            min_line = min_line.min(start);
            max_line = max_line.max(end);
        }
        for line in hunk.lines {
            let ln = if is_after {
                line.new_line_no
            } else {
                line.old_line_no
            };
            if let Some(n) = ln {
                min_line = min_line.min(n);
                max_line = max_line.max(n);
            }
        }
    }

    (min_line <= max_line && max_line > 0).then_some((min_line, max_line))
}

// ---------------------------------------------------------------------------
// Step 1: AST-Aware Slider Boundary Refinement
// ---------------------------------------------------------------------------

struct AstBoundaryIndex {
    /// Exact `(start_line, end_line)` spans of named non-root, non-comment AST nodes.
    exact_spans: HashSet<(u32, u32)>,
    /// Parent node IDs of named children starting on `line`.
    start_parents: HashMap<u32, Vec<usize>>,
    /// Parent node IDs of named children ending on `line`.
    end_parents: HashMap<u32, Vec<usize>>,
    /// 1-based lines covered by comment AST nodes within the indexed window.
    comment_lines: HashSet<u32>,
}

impl AstBoundaryIndex {
    fn build(root: Node<'_>, source: &str, min_line: u32, max_line: u32) -> Self {
        let mut exact_spans = HashSet::new();
        let mut start_parents: HashMap<u32, Vec<usize>> = HashMap::new();
        let mut end_parents: HashMap<u32, Vec<usize>> = HashMap::new();
        let mut comment_lines = HashSet::new();

        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            let span = TextSpan::from_node_in_source(node, source);
            if span.end_line < min_line || span.start_line > max_line {
                continue;
            }

            if is_comment_node(node) {
                let lo = span.start_line.max(min_line);
                let hi = span.end_line.min(max_line);
                for ln in lo..=hi {
                    comment_lines.insert(ln);
                }
                continue;
            }

            if node.is_named() && node.parent().is_some() {
                exact_spans.insert((span.start_line, span.end_line));
                if let Some(parent) = node.parent() {
                    let parent_id = parent.id();
                    let starts = start_parents.entry(span.start_line).or_default();
                    if !starts.contains(&parent_id) {
                        starts.push(parent_id);
                    }
                    let ends = end_parents.entry(span.end_line).or_default();
                    if !ends.contains(&parent_id) {
                        ends.push(parent_id);
                    }
                }
            }

            let count = u32::try_from(node.child_count()).unwrap_or(u32::MAX);
            for idx in (0..count).rev() {
                if let Some(child) = node.child(idx) {
                    stack.push(child);
                }
            }
        }

        Self {
            exact_spans,
            start_parents,
            end_parents,
            comment_lines,
        }
    }

    fn has_shared_parent(&self, start_line: u32, end_line: u32) -> bool {
        let (Some(starts), Some(ends)) = (
            self.start_parents.get(&start_line),
            self.end_parents.get(&end_line),
        ) else {
            return false;
        };
        starts.iter().any(|pid| ends.contains(pid))
    }

    fn has_node_starting_at(&self, line: u32) -> bool {
        self.start_parents.contains_key(&line)
    }

    fn has_node_ending_at(&self, line: u32) -> bool {
        self.end_parents.contains_key(&line)
    }

    fn is_comment_only_line(&self, line: u32) -> bool {
        self.comment_lines.contains(&line)
            && !self.start_parents.contains_key(&line)
            && !self.end_parents.contains_key(&line)
    }
}

fn refine_hunk_sliders<'a>(
    lines: &[GroupingDiffLine<'a>],
    before_boundaries: Option<&AstBoundaryIndex>,
    after_boundaries: Option<&AstBoundaryIndex>,
) -> (Vec<GroupingDiffLine<'a>>, Vec<SliderShift>) {
    refine_hunk_sliders_inner(lines, before_boundaries, after_boundaries, None)
}

#[expect(
    clippy::too_many_lines,
    reason = "Coordinates slider run detection, optional diagnostic tracing, and in-place shift advancement"
)]
fn refine_hunk_sliders_inner<'a>(
    lines: &[GroupingDiffLine<'a>],
    before_boundaries: Option<&AstBoundaryIndex>,
    after_boundaries: Option<&AstBoundaryIndex>,
    mut trace_out: Option<&mut Vec<SliderRunTrace>>,
) -> (Vec<GroupingDiffLine<'a>>, Vec<SliderShift>) {
    let mut working = lines.to_vec();
    let mut shifts = Vec::new();
    let mut i = 0usize;

    while i < working.len() {
        let kind = working[i].kind;
        if kind == GroupingLineKind::Context {
            i += 1;
            continue;
        }

        let run_start = i;
        while i < working.len() && working[i].kind == kind {
            i += 1;
        }
        let run_end = i;

        let first_non_blank_content = working[run_start..run_end]
            .iter()
            .find(|l| !l.content.trim().is_empty())
            .map(|l| l.content.to_owned())
            .unwrap_or_default();

        // Only slide pure-insertion or pure-deletion runs (never runs directly touching the opposite kind).
        let prev_is_other =
            run_start > 0 && working[run_start - 1].kind != GroupingLineKind::Context;
        let next_is_other =
            run_end < working.len() && working[run_end].kind != GroupingLineKind::Context;
        if prev_is_other || next_is_other {
            if let Some(traces) = trace_out.as_deref_mut() {
                traces.push(SliderRunTrace {
                    run_start,
                    run_end,
                    kind,
                    first_non_blank_content,
                    max_up: 0,
                    max_down: 0,
                    up_blocker: None,
                    down_blocker: None,
                    decision: SliderDecision::SkippedAdjacentOppositeKind,
                    candidates: Vec::new(),
                });
            }
            continue;
        }

        let boundaries = match kind {
            GroupingLineKind::Added => after_boundaries,
            GroupingLineKind::Removed => before_boundaries,
            GroupingLineKind::Context => None,
        };
        let Some(boundaries) = boundaries else {
            if let Some(traces) = trace_out.as_deref_mut() {
                traces.push(SliderRunTrace {
                    run_start,
                    run_end,
                    kind,
                    first_non_blank_content,
                    max_up: 0,
                    max_down: 0,
                    up_blocker: None,
                    down_blocker: None,
                    decision: SliderDecision::UnscorableRun,
                    candidates: Vec::new(),
                });
            }
            continue;
        };

        let eval = evaluate_slider_run(
            &working,
            run_start,
            run_end,
            kind,
            boundaries,
            trace_out.is_some(),
        );

        if let Some(traces) = trace_out.as_deref_mut() {
            traces.push(SliderRunTrace {
                run_start,
                run_end,
                kind,
                first_non_blank_content,
                max_up: eval.max_up,
                max_down: eval.max_down,
                up_blocker: eval.up_blocker,
                down_blocker: eval.down_blocker,
                decision: eval.decision,
                candidates: eval.candidates,
            });
        }

        if let Some(best_delta) = eval.best_delta {
            if best_delta != 0 {
                let shift = SliderShift {
                    original_start: run_start,
                    original_end: run_end,
                    delta: best_delta,
                };
                apply_single_shift_in_place(&mut working, shift);
                shifts.push(shift);
                // Advance past the shifted run so we never re-inspect it.
                let shifted_end = if best_delta > 0 {
                    run_end.saturating_add(best_delta.unsigned_abs())
                } else {
                    run_end
                };
                i = shifted_end.min(working.len());
            }
        }
    }

    (working, shifts)
}

struct SliderRunEvaluation {
    best_delta: Option<isize>,
    max_up: usize,
    max_down: usize,
    up_blocker: Option<SlideBlocker>,
    down_blocker: Option<SlideBlocker>,
    decision: SliderDecision,
    candidates: Vec<SliderCandidateScore>,
}

#[expect(
    clippy::too_many_lines,
    reason = "Computes exact up/down slide bounds, blockers, and candidate AST scores in one pass"
)]
fn evaluate_slider_run(
    lines: &[GroupingDiffLine<'_>],
    run_start: usize,
    run_end: usize,
    kind: GroupingLineKind,
    boundaries: &AstBoundaryIndex,
    collect_trace: bool,
) -> SliderRunEvaluation {
    let len = run_end.saturating_sub(run_start);
    if len == 0 {
        return SliderRunEvaluation {
            best_delta: None,
            max_up: 0,
            max_down: 0,
            up_blocker: None,
            down_blocker: None,
            decision: SliderDecision::UnscorableRun,
            candidates: Vec::new(),
        };
    }

    // Compute maximum valid slide up (`max_up`) without crossing any non-context line.
    let mut max_up = 0usize;
    let mut up_blocker = None;
    {
        let mut scratch = lines.to_vec();
        let mut pos = run_start;
        loop {
            if pos == 0 {
                if collect_trace {
                    up_blocker = Some(SlideBlocker::HunkBoundary);
                }
                break;
            }
            let prev = scratch[pos - 1];
            let last = scratch[pos + len - 1];
            if prev.kind != GroupingLineKind::Context {
                if collect_trace {
                    up_blocker = Some(SlideBlocker::NonContextLine);
                }
                break;
            }
            if prev.content != last.content {
                if collect_trace {
                    up_blocker = Some(SlideBlocker::LineMismatch {
                        run_edge_line: last.content.to_owned(),
                        adjacent_context_line: prev.content.to_owned(),
                    });
                }
                break;
            }
            apply_single_shift_in_place(
                &mut scratch,
                SliderShift {
                    original_start: pos,
                    original_end: pos + len,
                    delta: -1,
                },
            );
            pos -= 1;
            max_up += 1;
        }
    }

    // Compute maximum valid slide down (`max_down`) without crossing any non-context line.
    let mut max_down = 0usize;
    let mut down_blocker = None;
    {
        let mut scratch = lines.to_vec();
        let mut pos = run_start;
        loop {
            if pos + len >= scratch.len() {
                if collect_trace {
                    down_blocker = Some(SlideBlocker::HunkBoundary);
                }
                break;
            }
            let first = scratch[pos];
            let next = scratch[pos + len];
            if next.kind != GroupingLineKind::Context {
                if collect_trace {
                    down_blocker = Some(SlideBlocker::NonContextLine);
                }
                break;
            }
            if first.content != next.content {
                if collect_trace {
                    down_blocker = Some(SlideBlocker::LineMismatch {
                        run_edge_line: first.content.to_owned(),
                        adjacent_context_line: next.content.to_owned(),
                    });
                }
                break;
            }
            apply_single_shift_in_place(
                &mut scratch,
                SliderShift {
                    original_start: pos,
                    original_end: pos + len,
                    delta: 1,
                },
            );
            pos += 1;
            max_down += 1;
        }
    }

    if max_up == 0 && max_down == 0 {
        let mut candidates = Vec::new();
        if collect_trace {
            if let Some(baseline) =
                score_slider_placement_detail(lines, run_start, run_end, kind, boundaries, 0)
            {
                candidates.push(baseline);
            }
        }
        return SliderRunEvaluation {
            best_delta: None,
            max_up,
            max_down,
            up_blocker,
            down_blocker,
            decision: SliderDecision::NoSlideRoom,
            candidates,
        };
    }

    let min_delta = -isize::try_from(max_up).unwrap_or(isize::MAX);
    let max_delta = isize::try_from(max_down).unwrap_or(isize::MAX);

    let Some(baseline) =
        score_slider_placement_detail(lines, run_start, run_end, kind, boundaries, 0)
    else {
        return SliderRunEvaluation {
            best_delta: None,
            max_up,
            max_down,
            up_blocker,
            down_blocker,
            decision: SliderDecision::UnscorableRun,
            candidates: Vec::new(),
        };
    };

    let mut best_delta = 0isize;
    let mut best_score = baseline.total_score;
    let mut candidates = Vec::new();
    if collect_trace {
        candidates.push(baseline);
    }

    for delta in min_delta..=max_delta {
        if delta == 0 {
            continue;
        }
        let mut candidate = lines.to_vec();
        apply_single_shift_in_place(
            &mut candidate,
            SliderShift {
                original_start: run_start,
                original_end: run_end,
                delta,
            },
        );
        let shifted_start = if delta > 0 {
            run_start.saturating_add(delta.unsigned_abs())
        } else {
            run_start.saturating_sub(delta.unsigned_abs())
        };
        let shifted_end = shifted_start + len;
        if let Some(detail) = score_slider_placement_detail(
            &candidate,
            shifted_start,
            shifted_end,
            kind,
            boundaries,
            delta,
        ) {
            let score = detail.total_score;
            if score > best_score
                || (score == best_score && delta.unsigned_abs() < best_delta.unsigned_abs())
            {
                best_score = score;
                best_delta = delta;
            }
            if collect_trace {
                candidates.push(detail);
            }
        }
    }

    if collect_trace {
        candidates.sort_by_key(|c| c.delta);
    }

    let decision = if best_delta != 0 {
        SliderDecision::Shifted { delta: best_delta }
    } else {
        SliderDecision::BaselineWon
    };

    SliderRunEvaluation {
        best_delta: Some(best_delta),
        max_up,
        max_down,
        up_blocker,
        down_blocker,
        decision,
        candidates,
    }
}

fn score_ast_boundary(
    boundaries: &AstBoundaryIndex,
    first_line: u32,
    last_line: u32,
) -> (i32, SliderBoundaryMatch) {
    if boundaries.exact_spans.contains(&(first_line, last_line)) {
        (1_000, SliderBoundaryMatch::ExactSpan)
    } else if boundaries.has_shared_parent(first_line, last_line) {
        (800, SliderBoundaryMatch::SharedParent)
    } else {
        let starts_at_first = boundaries.has_node_starting_at(first_line);
        let ends_at_last = boundaries.has_node_ending_at(last_line);
        let mut score = 0i32;
        if starts_at_first {
            score += 200;
        }
        if ends_at_last {
            score += 200;
        }
        let boundary_match = if starts_at_first || ends_at_last {
            SliderBoundaryMatch::Partial {
                starts_at_first,
                ends_at_last,
            }
        } else {
            SliderBoundaryMatch::None
        };
        (score, boundary_match)
    }
}

fn score_slider_placement_detail(
    lines: &[GroupingDiffLine<'_>],
    start: usize,
    end: usize,
    kind: GroupingLineKind,
    boundaries: &AstBoundaryIndex,
    delta: isize,
) -> Option<SliderCandidateScore> {
    let slice = lines.get(start..end)?;
    let first_nb_idx = slice.iter().position(|l| !l.content.trim().is_empty())?;
    let first_nb = &slice[first_nb_idx];
    let last_nb = slice.iter().rev().find(|l| !l.content.trim().is_empty())?;

    let line_no_for = |line: &GroupingDiffLine<'_>| match kind {
        GroupingLineKind::Added => line.new_line_no,
        GroupingLineKind::Removed => line.old_line_no,
        GroupingLineKind::Context => None,
    };

    let first_line = line_no_for(first_nb)?;
    let last_line = line_no_for(last_nb)?;

    let (mut score, mut boundary_match) = score_ast_boundary(boundaries, first_line, last_line);

    // When a newly inserted/deleted item begins with contiguous leading doc/line comments
    // (e.g. `/// ...` directly above an item, with no intervening blank line), recognize the
    // attached AST construct immediately following those comments while keeping a slight
    // preference (-50) for direct non-comment exact spans when both are valid.
    if boundaries.is_comment_only_line(first_line) {
        let first_code_line = slice[first_nb_idx..]
            .iter()
            .take_while(|l| !l.content.trim().is_empty())
            .filter_map(line_no_for)
            .find(|&ln| !boundaries.is_comment_only_line(ln));
        if let Some(first_code_line) = first_code_line {
            if first_code_line <= last_line {
                let (code_score, code_match) =
                    score_ast_boundary(boundaries, first_code_line, last_line);
                let adjusted = code_score - 50;
                if adjusted > score {
                    score = adjusted;
                    boundary_match = code_match;
                }
            }
        }
    }

    let penalized_closing_start = if is_closing_delimiter_only(first_nb.content) {
        score -= 400;
        true
    } else if starts_with_closing_delimiter(first_nb.content) {
        score -= 250;
        true
    } else {
        false
    };
    let penalized_opening_end = is_opening_delimiter_only(last_nb.content);
    if penalized_opening_end {
        score -= 150;
    }

    // Blank-line placement polish (prefer clean blank separators around AST nodes).
    let starts_blank = slice.first().is_some_and(|l| l.content.trim().is_empty());
    let ends_blank = slice.last().is_some_and(|l| l.content.trim().is_empty());
    let blank_line_bonus = if starts_blank && !ends_blank {
        40
    } else if !starts_blank && ends_blank {
        30
    } else {
        0
    };
    score += blank_line_bonus;

    Some(SliderCandidateScore {
        delta,
        total_score: score,
        first_non_blank_line: first_line,
        last_non_blank_line: last_line,
        first_non_blank_content: first_nb.content.to_owned(),
        boundary_match,
        penalized_closing_start,
        penalized_opening_end,
        blank_line_bonus,
    })
}

// ---------------------------------------------------------------------------
// Step 2: AST-Verified Re-indented Unchanged-Interior Detection
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct LineToken<'a> {
    kind: &'static str,
    text: &'a str,
}

#[derive(Debug, Clone, Default)]
struct LineTokenInfo<'a> {
    tokens: Vec<LineToken<'a>>,
    in_multiline_literal: bool,
}

fn extract_line_tokens<'a>(
    root: Node<'_>,
    source: &'a str,
    min_line: u32,
    max_line: u32,
) -> HashMap<u32, LineTokenInfo<'a>> {
    let mut map: HashMap<u32, LineTokenInfo<'a>> = HashMap::new();
    let mut stack = vec![root];

    while let Some(node) = stack.pop() {
        let span = TextSpan::from_node_in_source(node, source);
        if span.end_line < min_line || span.start_line > max_line {
            continue;
        }

        let kind = node.kind();
        if kind == "line_continuation" {
            continue;
        }

        if is_comment_node(node) {
            let raw = source.get(node.start_byte()..node.end_byte()).unwrap_or("");
            if span.start_line == span.end_line {
                map.entry(span.start_line)
                    .or_default()
                    .tokens
                    .push(LineToken {
                        kind: "comment",
                        text: raw.trim(),
                    });
            } else {
                for (offset, line_text) in raw.lines().enumerate() {
                    let ln = span
                        .start_line
                        .saturating_add(u32::try_from(offset).unwrap_or(u32::MAX));
                    if ln >= min_line && ln <= max_line {
                        map.entry(ln).or_default().tokens.push(LineToken {
                            kind: "comment",
                            text: line_text.trim(),
                        });
                    }
                }
            }
            continue;
        }

        // Protect multi-line string/template/raw literals: changing indentation inside them
        // changes runtime string content, so they must never be treated as unchanged re-indentation.
        if span.start_line < span.end_line && is_string_literal_node(kind) {
            let start = span.start_line.max(min_line);
            let end = span.end_line.min(max_line);
            for ln in start..=end {
                map.entry(ln).or_default().in_multiline_literal = true;
            }
            continue;
        }

        let child_count = node.child_count();
        if child_count == 0 {
            let raw = source.get(node.start_byte()..node.end_byte()).unwrap_or("");
            if !node.is_named() && raw.trim().is_empty() {
                continue;
            }

            if span.start_line < span.end_line {
                let start = span.start_line.max(min_line);
                let end = span.end_line.min(max_line);
                for ln in start..=end {
                    map.entry(ln).or_default().in_multiline_literal = true;
                }
                continue;
            }

            if span.start_line >= min_line && span.start_line <= max_line {
                map.entry(span.start_line)
                    .or_default()
                    .tokens
                    .push(LineToken { kind, text: raw });
            }
            continue;
        }

        let count = u32::try_from(child_count).unwrap_or(u32::MAX);
        for idx in (0..count).rev() {
            if let Some(child) = node.child(idx) {
                stack.push(child);
            }
        }
    }

    map
}

#[derive(Debug, Clone, Copy)]
struct CandidatePair {
    removed_line_index: usize,
    added_line_index: usize,
    old_line_no: Option<u32>,
    new_line_no: Option<u32>,
    is_blank: bool,
    indent_delta: i32,
}

struct EditBlockCandidates {
    rem_start: usize,
    rem_end: usize,
    add_start: usize,
    add_end: usize,
    pairs: Vec<CandidatePair>,
}

fn collect_edit_block_candidates(
    lines: &[GroupingDiffLine<'_>],
    before_tokens: &HashMap<u32, LineTokenInfo<'_>>,
    after_tokens: &HashMap<u32, LineTokenInfo<'_>>,
    is_indent_sensitive: bool,
) -> Vec<EditBlockCandidates> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let total = lines.len();

    while i < total {
        if lines[i].kind != GroupingLineKind::Removed {
            i += 1;
            continue;
        }
        let rem_start = i;
        while i < total && lines[i].kind == GroupingLineKind::Removed {
            i += 1;
        }
        let rem_end = i;

        let add_start = i;
        while i < total && lines[i].kind == GroupingLineKind::Added {
            i += 1;
        }
        let add_end = i;

        if add_start == add_end {
            continue;
        }

        let pairs = align_reindented_run(
            lines,
            rem_start,
            rem_end,
            add_start,
            add_end,
            before_tokens,
            after_tokens,
            is_indent_sensitive,
        );
        if !pairs.is_empty() {
            out.push(EditBlockCandidates {
                rem_start,
                rem_end,
                add_start,
                add_end,
                pairs,
            });
        }
    }

    out
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal edit-block alignment helper takes slice bounds and pre-extracted AST token maps"
)]
fn align_reindented_run(
    lines: &[GroupingDiffLine<'_>],
    rem_start: usize,
    rem_end: usize,
    add_start: usize,
    add_end: usize,
    before_tokens: &HashMap<u32, LineTokenInfo<'_>>,
    after_tokens: &HashMap<u32, LineTokenInfo<'_>>,
    _is_indent_sensitive: bool,
) -> Vec<CandidatePair> {
    let m = rem_end - rem_start;
    let n = add_end - add_start;
    if m == 0 || n == 0 {
        return Vec::new();
    }

    if m.saturating_mul(n) > MAX_REINDENT_LCS_CELLS {
        return align_reindented_linear(
            lines,
            rem_start,
            rem_end,
            add_start,
            add_end,
            before_tokens,
            after_tokens,
        );
    }

    // Score table: `dp[r][a]` stores maximum `(matched_non_blank, total_matched)` pairs in
    // `rem[..r]` vs `add[..a]`.
    let cols = n + 1;
    let mut dp = vec![0u32; (m + 1) * cols];
    let mut matches = vec![false; m * n];

    for r in 0..m {
        let old_line = &lines[rem_start + r];
        for a in 0..n {
            let new_line = &lines[add_start + a];
            if lines_reindent_token_match(old_line, new_line, before_tokens, after_tokens) {
                matches[r * n + a] = true;
            }
        }
    }

    for r in 1..=m {
        for a in 1..=n {
            let mut best = dp[(r - 1) * cols + a].max(dp[r * cols + (a - 1)]);
            if matches[(r - 1) * n + (a - 1)] {
                let is_blank = lines[rem_start + r - 1].content.trim().is_empty();
                let weight = if is_blank { 1u32 } else { 4u32 };
                // Prefer contiguous diagonal runs so wrapped interior blocks stay intact.
                let diag_bonus = u32::from(r >= 2 && a >= 2 && matches[(r - 2) * n + (a - 2)]);
                best = best.max(
                    dp[(r - 1) * cols + (a - 1)]
                        .saturating_add(weight)
                        .saturating_add(diag_bonus),
                );
            }
            dp[r * cols + a] = best;
        }
    }

    let mut pairs = Vec::new();
    let mut r = m;
    let mut a = n;
    while r > 0 && a > 0 {
        let cur = dp[r * cols + a];
        if matches[(r - 1) * n + (a - 1)] {
            let is_blank = lines[rem_start + r - 1].content.trim().is_empty();
            let weight = if is_blank { 1u32 } else { 4u32 };
            let diag_bonus = u32::from(r >= 2 && a >= 2 && matches[(r - 2) * n + (a - 2)]);
            if cur
                == dp[(r - 1) * cols + (a - 1)]
                    .saturating_add(weight)
                    .saturating_add(diag_bonus)
            {
                let old_idx = rem_start + r - 1;
                let new_idx = add_start + a - 1;
                pairs.push(make_candidate_pair(
                    old_idx,
                    new_idx,
                    &lines[old_idx],
                    &lines[new_idx],
                ));
                r -= 1;
                a -= 1;
                continue;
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

fn align_reindented_linear(
    lines: &[GroupingDiffLine<'_>],
    rem_start: usize,
    rem_end: usize,
    add_start: usize,
    add_end: usize,
    before_tokens: &HashMap<u32, LineTokenInfo<'_>>,
    after_tokens: &HashMap<u32, LineTokenInfo<'_>>,
) -> Vec<CandidatePair> {
    let m = rem_end - rem_start;
    let n = add_end - add_start;
    if m > MAX_REINDENT_LINEAR_LINES || n > MAX_REINDENT_LINEAR_LINES {
        return Vec::new();
    }

    // Fast wrapped-block offset probe: test small wrapper header offsets (0..=8) on either side.
    let mut best_pairs: Vec<CandidatePair> = Vec::new();
    for offset in 0..=8usize {
        if offset < n {
            let limit = m.min(n - offset);
            let mut cur = Vec::new();
            for k in 0..limit {
                let oi = rem_start + k;
                let ni = add_start + offset + k;
                if lines_reindent_token_match(&lines[oi], &lines[ni], before_tokens, after_tokens) {
                    cur.push(make_candidate_pair(oi, ni, &lines[oi], &lines[ni]));
                }
            }
            if cur.len() > best_pairs.len() {
                best_pairs = cur;
            }
        }
        if offset > 0 && offset < m {
            let limit = (m - offset).min(n);
            let mut cur = Vec::new();
            for k in 0..limit {
                let oi = rem_start + offset + k;
                let ni = add_start + k;
                if lines_reindent_token_match(&lines[oi], &lines[ni], before_tokens, after_tokens) {
                    cur.push(make_candidate_pair(oi, ni, &lines[oi], &lines[ni]));
                }
            }
            if cur.len() > best_pairs.len() {
                best_pairs = cur;
            }
        }
    }
    best_pairs
}

fn make_candidate_pair(
    removed_line_index: usize,
    added_line_index: usize,
    old_line: &GroupingDiffLine<'_>,
    new_line: &GroupingDiffLine<'_>,
) -> CandidatePair {
    let is_blank = old_line.content.trim().is_empty() && new_line.content.trim().is_empty();
    let old_indent = leading_indent_columns(old_line.content);
    let new_indent = leading_indent_columns(new_line.content);
    CandidatePair {
        removed_line_index,
        added_line_index,
        old_line_no: old_line.old_line_no,
        new_line_no: new_line.new_line_no,
        is_blank,
        indent_delta: new_indent - old_indent,
    }
}

fn lines_reindent_token_match(
    old_line: &GroupingDiffLine<'_>,
    new_line: &GroupingDiffLine<'_>,
    before_tokens: &HashMap<u32, LineTokenInfo<'_>>,
    after_tokens: &HashMap<u32, LineTokenInfo<'_>>,
) -> bool {
    let (old_ws, old_rest) = split_leading_ws(old_line.content);
    let (new_ws, new_rest) = split_leading_ws(new_line.content);

    // Blank lines can bridge inside a re-indented block (trimmed off edges later).
    if old_rest.trim().is_empty() && new_rest.trim().is_empty() {
        return true;
    }
    if old_rest.trim().is_empty() || new_rest.trim().is_empty() {
        return false;
    }

    // Require an actual leading-indentation shift so newly added outer closing braces at the
    // exact same indentation never steal matches from re-indented inner braces.
    if old_ws == new_ws {
        return false;
    }

    let (Some(old_no), Some(new_no)) = (old_line.old_line_no, new_line.new_line_no) else {
        return false;
    };
    let (Some(old_info), Some(new_info)) = (before_tokens.get(&old_no), after_tokens.get(&new_no))
    else {
        return false;
    };

    if old_info.in_multiline_literal || new_info.in_multiline_literal {
        return false;
    }
    if old_info.tokens.is_empty() || old_info.tokens.len() != new_info.tokens.len() {
        return false;
    }

    old_info
        .tokens
        .iter()
        .zip(new_info.tokens.iter())
        .all(|(a, b)| a.kind == b.kind && a.text == b.text)
}

#[derive(Debug, Clone, Copy)]
struct AncestorInfo {
    kind: &'static str,
    start_line: u32,
    end_line: u32,
}

#[derive(Debug, Clone, Copy)]
struct WrapperOrigin {
    is_added: bool,
    kind: &'static str,
    start_line: u32,
    end_line: u32,
}

struct AncestorVerifyContext<'a> {
    before_source: &'a str,
    before_root: Node<'a>,
    after_source: &'a str,
    after_root: Node<'a>,
    unmatched_added: &'a HashSet<u32>,
    unmatched_removed: &'a HashSet<u32>,
    candidate_old_to_new: &'a HashMap<u32, u32>,
    line_mapper: &'a FileLineMapper,
}

fn finalize_hunk_reindented_blocks(
    lines: &[GroupingDiffLine<'_>],
    edit_blocks: Vec<EditBlockCandidates>,
    ctx: &AncestorVerifyContext<'_>,
    is_indent_sensitive: bool,
) -> (Vec<ReindentedBlock>, Vec<WrapperOrigin>) {
    let mut raw_blocks: Vec<(usize, usize, usize, usize, ReindentedBlock)> = Vec::new();
    let mut wrapper_origins: Vec<WrapperOrigin> = Vec::new();

    for edit_block in edit_blocks {
        let verified = verify_edit_block_pairs(&edit_block.pairs, ctx, &mut wrapper_origins);
        extract_contiguous_reindented_runs(
            &verified,
            edit_block.rem_start,
            edit_block.rem_end,
            edit_block.add_start,
            edit_block.add_end,
            is_indent_sensitive,
            &mut raw_blocks,
        );
    }

    let blocks = merge_blocks_across_blank_context(lines, raw_blocks);
    (blocks, wrapper_origins)
}

fn verify_edit_block_pairs(
    pairs: &[CandidatePair],
    ctx: &AncestorVerifyContext<'_>,
    wrapper_origins: &mut Vec<WrapperOrigin>,
) -> Vec<CandidatePair> {
    let mut verified = Vec::with_capacity(pairs.len());
    for &pair in pairs {
        if pair.is_blank {
            verified.push(pair);
            continue;
        }
        let (Some(old_no), Some(new_no)) = (pair.old_line_no, pair.new_line_no) else {
            continue;
        };
        if let Some(origins) = verify_pair_ancestors(old_no, new_no, ctx) {
            wrapper_origins.extend(origins);
            verified.push(pair);
        }
    }
    verified
}

fn extract_contiguous_reindented_runs(
    verified: &[CandidatePair],
    rem_start: usize,
    rem_end: usize,
    add_start: usize,
    add_end: usize,
    is_indent_sensitive: bool,
    out: &mut Vec<(usize, usize, usize, usize, ReindentedBlock)>,
) {
    let mut start = 0usize;
    while start < verified.len() {
        let mut end = start + 1;
        let mut run_delta: Option<i32> =
            (!verified[start].is_blank).then_some(verified[start].indent_delta);

        while end < verified.len() {
            let prev = verified[end - 1];
            let cur = verified[end];
            if cur.removed_line_index != prev.removed_line_index + 1
                || cur.added_line_index != prev.added_line_index + 1
            {
                break;
            }
            if !cur.is_blank {
                if let Some(expected_delta) = run_delta {
                    let compatible = if is_indent_sensitive {
                        cur.indent_delta == expected_delta
                    } else {
                        cur.indent_delta.signum() == expected_delta.signum()
                    };
                    if !compatible {
                        break;
                    }
                } else {
                    run_delta = Some(cur.indent_delta);
                }
            }
            end += 1;
        }

        let mut lo = start;
        let mut hi = end;
        while lo < hi && verified[lo].is_blank {
            lo += 1;
        }
        while hi > lo && verified[hi - 1].is_blank {
            hi -= 1;
        }

        if lo < hi {
            let block = build_reindented_block(&verified[lo..hi]);
            out.push((rem_start, rem_end, add_start, add_end, block));
        }

        start = end;
    }
}

fn merge_blocks_across_blank_context(
    lines: &[GroupingDiffLine<'_>],
    raw_blocks: Vec<(usize, usize, usize, usize, ReindentedBlock)>,
) -> Vec<ReindentedBlock> {
    let mut merged: Vec<(usize, usize, usize, usize, ReindentedBlock)> = Vec::new();
    for item in raw_blocks {
        let can_merge = merged
            .last()
            .is_some_and(|prev| can_merge_across_blank_context(lines, prev, &item));

        if can_merge {
            if let Some(prev) = merged.last_mut() {
                let ctx_start = prev.3;
                let ctx_end = item.0;
                for (idx, ctx_line) in lines.iter().enumerate().take(ctx_end).skip(ctx_start) {
                    prev.4.lines.push(ReindentedLinePair {
                        removed_line_index: None,
                        added_line_index: idx,
                        old_line_no: ctx_line.old_line_no,
                        new_line_no: ctx_line.new_line_no,
                    });
                }
                prev.4.lines.extend(item.4.lines);
                prev.4.old_line_span = recompute_line_span(&prev.4.lines, false);
                prev.4.new_line_span = recompute_line_span(&prev.4.lines, true);
                prev.1 = item.1;
                prev.2 = item.2;
                prev.3 = item.3;
            }
        } else {
            merged.push(item);
        }
    }

    merged
        .into_iter()
        .map(|(_, _, _, _, block)| block)
        .collect()
}

fn can_merge_across_blank_context(
    lines: &[GroupingDiffLine<'_>],
    prev: &(usize, usize, usize, usize, ReindentedBlock),
    next: &(usize, usize, usize, usize, ReindentedBlock),
) -> bool {
    let (_, prev_rem_end, _, prev_add_end, ref prev_block) = *prev;
    let (next_rem_start, _, next_add_start, _, ref next_block) = *next;

    // Must be two distinct edit blocks separated by context lines.
    if prev_add_end >= next_rem_start {
        return false;
    }

    // Prev block must finish at the very end of both its Removed and Added runs (no trailing unmatched lines).
    let (Some(prev_last_rem), Some(prev_last_add)) = (
        prev_block
            .lines
            .iter()
            .rev()
            .find_map(|p| p.removed_line_index),
        prev_block.lines.last().map(|p| p.added_line_index),
    ) else {
        return false;
    };
    if prev_last_rem + 1 != prev_rem_end || prev_last_add + 1 != prev_add_end {
        return false;
    }

    // Next block must start at the very beginning of both its Removed and Added runs (no leading unmatched lines).
    let (Some(next_first_rem), Some(next_first_add)) = (
        next_block.lines.iter().find_map(|p| p.removed_line_index),
        next_block.lines.first().map(|p| p.added_line_index),
    ) else {
        return false;
    };
    if next_first_rem != next_rem_start || next_first_add != next_add_start {
        return false;
    }

    // Every line between `prev_add_end` and `next_rem_start` must be a blank Context line.
    lines[prev_add_end..next_rem_start]
        .iter()
        .all(|l| l.kind == GroupingLineKind::Context && l.content.trim().is_empty())
}

fn build_reindented_block(slice: &[CandidatePair]) -> ReindentedBlock {
    let lines: Vec<ReindentedLinePair> = slice
        .iter()
        .map(|p| ReindentedLinePair {
            removed_line_index: Some(p.removed_line_index),
            added_line_index: p.added_line_index,
            old_line_no: p.old_line_no,
            new_line_no: p.new_line_no,
        })
        .collect();
    let old_line_span = recompute_line_span(&lines, false);
    let new_line_span = recompute_line_span(&lines, true);
    ReindentedBlock {
        lines,
        old_line_span,
        new_line_span,
    }
}

fn recompute_line_span(lines: &[ReindentedLinePair], is_after: bool) -> Option<(u32, u32)> {
    let mut min_no = u32::MAX;
    let mut max_no = 0u32;
    for pair in lines {
        let ln = if is_after {
            pair.new_line_no
        } else {
            pair.old_line_no
        };
        if let Some(n) = ln {
            min_no = min_no.min(n);
            max_no = max_no.max(n);
        }
    }
    (min_no <= max_no && max_no > 0).then_some((min_no, max_no))
}

fn verify_pair_ancestors(
    old_line_no: u32,
    new_line_no: u32,
    ctx: &AncestorVerifyContext<'_>,
) -> Option<Vec<WrapperOrigin>> {
    let before_anc = extract_line_ancestors(ctx.before_root, ctx.before_source, old_line_no);
    let after_anc = extract_line_ancestors(ctx.after_root, ctx.after_source, new_line_no);

    let mut origins = Vec::new();
    let residual_before = filter_wrapper_ancestors(
        &before_anc,
        old_line_no,
        ctx.unmatched_removed,
        false,
        &mut origins,
    );
    let residual_after = filter_wrapper_ancestors(
        &after_anc,
        new_line_no,
        ctx.unmatched_added,
        true,
        &mut origins,
    );

    if residual_before.len() != residual_after.len() {
        return None;
    }

    for (b, a) in residual_before.iter().zip(residual_after.iter()) {
        if b.kind != a.kind {
            return None;
        }
        // Root node always matches itself.
        if b.start_line == 1 && a.start_line == 1 {
            continue;
        }
        // Check that `b` and `a` represent the same original enclosing AST node (either via
        // matched re-indented header line or via exact file-level unchanged line correspondence).
        let matched_pair = ctx
            .candidate_old_to_new
            .get(&b.start_line)
            .is_some_and(|&mapped_new| mapped_new == a.start_line);
        let mapped_unchanged = ctx
            .line_mapper
            .old_corresponds_to_new(b.start_line, a.start_line);
        if !matched_pair && !mapped_unchanged {
            // For body/block containers (e.g. Python `block` starting on the first statement inside
            // a function), if a new line was inserted at the very top of the block, `block.start_line`
            // shifts to the newly inserted line while its parent construct still matches!
            if is_block_container_kind(b.kind) {
                continue;
            }
            return None;
        }
    }

    Some(origins)
}

fn filter_wrapper_ancestors(
    ancestors: &[AncestorInfo],
    line_no: u32,
    unmatched_lines: &HashSet<u32>,
    is_added: bool,
    origins: &mut Vec<WrapperOrigin>,
) -> Vec<AncestorInfo> {
    let mut residual = Vec::with_capacity(ancestors.len());
    let mut idx = 0usize;

    while idx < ancestors.len() {
        let anc = ancestors[idx];
        // Never treat the file root (idx == 0) as a wrapper node.
        if idx > 0
            && anc.start_line < line_no
            && unmatched_lines.contains(&anc.start_line)
            && !is_block_container_kind(anc.kind)
        {
            origins.push(WrapperOrigin {
                is_added,
                kind: anc.kind,
                start_line: anc.start_line,
                end_line: anc.end_line,
            });
            idx += 1;
            // Skip immediate body/block container(s) belonging to the added/removed wrapper
            // (e.g. `if_statement` -> `block` or `arrow_function` -> `statement_block`).
            while idx < ancestors.len() && is_block_container_kind(ancestors[idx].kind) {
                idx += 1;
            }
            continue;
        }

        // Also handle standalone block wrappers (e.g., Rust `{ ... }` or C# bare `{ ... }` block
        // nested inside another block, whose `{` line itself is an unmatched added/removed line).
        // Never treat a compound construct's own body `block` (e.g., `function_definition -> block`
        // in Python, which starts on its first statement line) as a standalone wrapper.
        let parent_is_block = idx > 0 && is_block_container_kind(ancestors[idx - 1].kind);
        if idx > 0
            && parent_is_block
            && anc.start_line < line_no
            && is_block_container_kind(anc.kind)
            && unmatched_lines.contains(&anc.start_line)
        {
            origins.push(WrapperOrigin {
                is_added,
                kind: anc.kind,
                start_line: anc.start_line,
                end_line: anc.end_line,
            });
            idx += 1;
            continue;
        }

        residual.push(anc);
        idx += 1;
    }

    residual
}

fn extract_line_ancestors(root: Node<'_>, source: &str, line_no: u32) -> Vec<AncestorInfo> {
    let Some(row) = line_no.checked_sub(1).and_then(|r| usize::try_from(r).ok()) else {
        return Vec::new();
    };
    let line_text = source.lines().nth(row).unwrap_or("");
    let col = line_text
        .bytes()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(0);
    let point = Point::new(row, col);

    let Some(mut node) = root.descendant_for_point_range(point, point) else {
        return Vec::new();
    };

    let mut chain = Vec::new();
    loop {
        if node.is_named() {
            let span = TextSpan::from_node_in_source(node, source);
            // Exclude the innermost single-line leaf/expression node itself; keep enclosing
            // scopes/statements strictly above or spanning the line's statement, plus any
            // single-line block container (e.g. a 1-statement Python function/if `block`).
            if span.start_line < line_no
                || span.end_line > line_no
                || node.parent().is_none()
                || is_block_container_kind(node.kind())
            {
                chain.push(AncestorInfo {
                    kind: node.kind(),
                    start_line: span.start_line,
                    end_line: span.end_line,
                });
            }
        }
        let Some(parent) = node.parent() else {
            break;
        };
        node = parent;
    }

    chain.reverse();
    chain
}

// ---------------------------------------------------------------------------
// File-Level Exact Line Mapping Helper
// ---------------------------------------------------------------------------

struct FileLineMapper {
    context_old_to_new: HashMap<u32, u32>,
    hunk_ranges: Vec<(u32, u32, i64)>, // (old_start, old_end, cumulative_delta_before_hunk)
    final_delta: i64,
}

impl FileLineMapper {
    fn from_refined_hunks(hunks: &[Vec<GroupingDiffLine<'_>>]) -> Self {
        let mut context_old_to_new = HashMap::new();
        let mut hunk_ranges = Vec::with_capacity(hunks.len());
        let mut cumulative_delta = 0i64;

        for lines in hunks {
            let mut old_min = u32::MAX;
            let mut old_max = 0u32;
            let mut added_count = 0i64;
            let mut removed_count = 0i64;

            for line in lines {
                match line.kind {
                    GroupingLineKind::Context => {
                        if let (Some(o), Some(n)) = (line.old_line_no, line.new_line_no) {
                            context_old_to_new.insert(o, n);
                            old_min = old_min.min(o);
                            old_max = old_max.max(o);
                        }
                    }
                    GroupingLineKind::Removed => {
                        removed_count += 1;
                        if let Some(o) = line.old_line_no {
                            old_min = old_min.min(o);
                            old_max = old_max.max(o);
                        }
                    }
                    GroupingLineKind::Added => {
                        added_count += 1;
                    }
                }
            }

            if old_min <= old_max {
                hunk_ranges.push((old_min, old_max, cumulative_delta));
            } else {
                // Pure insertion hunk: infer old anchor from surrounding lines if available.
                hunk_ranges.push((0, 0, cumulative_delta));
            }
            cumulative_delta += added_count - removed_count;
        }

        Self {
            context_old_to_new,
            hunk_ranges,
            final_delta: cumulative_delta,
        }
    }

    fn old_corresponds_to_new(&self, old_line: u32, new_line: u32) -> bool {
        if let Some(&mapped) = self.context_old_to_new.get(&old_line) {
            return mapped == new_line;
        }

        for &(old_start, old_end, delta_before) in &self.hunk_ranges {
            if old_start == 0 {
                continue;
            }
            if old_line < old_start {
                return i64::from(old_line) + delta_before == i64::from(new_line);
            }
            if old_line <= old_end {
                return false;
            }
        }

        i64::from(old_line) + self.final_delta == i64::from(new_line)
    }
}

// ---------------------------------------------------------------------------
// Step 3: Orphan-Delimiter Hunk Grouping
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct OrphanMatch {
    primary_hunk_index: usize,
    enclosing_node_kind: &'static str,
    enclosing_line_span: (u32, u32),
    reason: HunkGroupReason,
}

fn detect_hunk_groups(
    before_source: &str,
    before_root: Node<'_>,
    after_source: &str,
    after_root: Node<'_>,
    refined_hunks: &[Vec<GroupingDiffLine<'_>>],
    reindented_per_hunk: &[Vec<ReindentedBlock>],
    reindent_wrappers_per_hunk: &[Vec<WrapperOrigin>],
) -> Vec<HunkGroup> {
    let (added_line_to_hunk, removed_line_to_hunk) = index_changed_lines_by_hunk(refined_hunks);
    let mut raw_links: HashMap<usize, OrphanMatch> = HashMap::new();

    for (hunk_idx, lines) in refined_hunks.iter().enumerate() {
        if let Some(orphan_match) = match_orphan_hunk(
            hunk_idx,
            lines,
            &reindented_per_hunk[hunk_idx],
            &reindent_wrappers_per_hunk[hunk_idx],
            before_source,
            before_root,
            after_source,
            after_root,
            &added_line_to_hunk,
            &removed_line_to_hunk,
        ) {
            raw_links.insert(hunk_idx, orphan_match);
        }
    }

    flatten_hunk_group_links(&raw_links)
}

fn index_changed_lines_by_hunk(
    refined_hunks: &[Vec<GroupingDiffLine<'_>>],
) -> (HashMap<u32, usize>, HashMap<u32, usize>) {
    let mut added_line_to_hunk = HashMap::new();
    let mut removed_line_to_hunk = HashMap::new();

    for (hunk_idx, lines) in refined_hunks.iter().enumerate() {
        for line in lines {
            match line.kind {
                GroupingLineKind::Added => {
                    if let Some(n) = line.new_line_no {
                        added_line_to_hunk.insert(n, hunk_idx);
                    }
                }
                GroupingLineKind::Removed => {
                    if let Some(o) = line.old_line_no {
                        removed_line_to_hunk.insert(o, hunk_idx);
                    }
                }
                GroupingLineKind::Context => {}
            }
        }
    }

    (added_line_to_hunk, removed_line_to_hunk)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal orphan-hunk matcher takes before/after trees and pre-indexed line maps"
)]
fn match_orphan_hunk(
    hunk_idx: usize,
    lines: &[GroupingDiffLine<'_>],
    reindented_blocks: &[ReindentedBlock],
    reindent_wrappers: &[WrapperOrigin],
    before_source: &str,
    before_root: Node<'_>,
    after_source: &str,
    after_root: Node<'_>,
    added_line_to_hunk: &HashMap<u32, usize>,
    removed_line_to_hunk: &HashMap<u32, usize>,
) -> Option<OrphanMatch> {
    let reindented_indices = collect_reindented_line_indices(reindented_blocks);
    let has_reindented = !reindented_indices.is_empty();

    let remaining_changed: Vec<&GroupingDiffLine<'_>> = lines
        .iter()
        .enumerate()
        .filter(|(idx, line)| {
            line.kind != GroupingLineKind::Context
                && !reindented_indices.contains(idx)
                && !line.content.trim().is_empty()
        })
        .map(|(_, line)| line)
        .collect();

    if remaining_changed.is_empty() {
        return has_reindented
            .then(|| {
                find_continuation_primary(
                    hunk_idx,
                    reindent_wrappers,
                    added_line_to_hunk,
                    removed_line_to_hunk,
                )
            })
            .flatten();
    }

    let (is_added, delimiter_line) = resolve_orphan_delimiter_side(&remaining_changed)?;
    let (root, source, line_to_hunk) = if is_added {
        (after_root, after_source, added_line_to_hunk)
    } else {
        (before_root, before_source, removed_line_to_hunk)
    };

    let (primary_idx, kind, span) =
        find_enclosing_parent_hunk(root, source, delimiter_line, hunk_idx, line_to_hunk)?;
    let reason = if has_reindented {
        HunkGroupReason::OrphanDelimiterAndReindent
    } else {
        HunkGroupReason::OrphanDelimiter
    };

    Some(OrphanMatch {
        primary_hunk_index: primary_idx,
        enclosing_node_kind: kind,
        enclosing_line_span: span,
        reason,
    })
}

/// Resolves whether a set of remaining non-blank changed lines forms a pure closing-delimiter
/// orphan (either uniform `Added`/`Removed` closing delimiters, or delimiter-only replacement
/// wrapping/unwrapping such as `- })` / `+ }))` whose net delimiter balance strictly closes).
fn resolve_orphan_delimiter_side(
    remaining_changed: &[&GroupingDiffLine<'_>],
) -> Option<(bool, u32)> {
    let first_kind = remaining_changed.first()?.kind;
    if remaining_changed.iter().all(|l| l.kind == first_kind) {
        let balance = unmatched_delimiter_balance(remaining_changed)?;
        if balance >= 0 {
            return None;
        }
        let is_added = first_kind == GroupingLineKind::Added;
        let delimiter_line = remaining_changed.iter().rev().find_map(|l| {
            if is_added {
                l.new_line_no
            } else {
                l.old_line_no
            }
        })?;
        return Some((is_added, delimiter_line));
    }

    let mut added_bal = 0i32;
    let mut removed_bal = 0i32;
    let mut last_added_line = None;
    let mut last_removed_line = None;

    for line in remaining_changed {
        let bal = line_delimiter_only_balance(line.content)?;
        match line.kind {
            GroupingLineKind::Added => {
                added_bal = added_bal.saturating_add(bal);
                if let Some(n) = line.new_line_no {
                    last_added_line = Some(n);
                }
            }
            GroupingLineKind::Removed => {
                removed_bal = removed_bal.saturating_add(bal);
                if let Some(o) = line.old_line_no {
                    last_removed_line = Some(o);
                }
            }
            GroupingLineKind::Context => {}
        }
    }

    match added_bal.cmp(&removed_bal) {
        std::cmp::Ordering::Less if added_bal < 0 && removed_bal <= 0 => {
            Some((true, last_added_line?))
        }
        std::cmp::Ordering::Greater if removed_bal < 0 && added_bal <= 0 => {
            Some((false, last_removed_line?))
        }
        std::cmp::Ordering::Less | std::cmp::Ordering::Greater | std::cmp::Ordering::Equal => None,
    }
}

fn flatten_hunk_group_links(raw_links: &HashMap<usize, OrphanMatch>) -> Vec<HunkGroup> {
    if raw_links.is_empty() {
        return Vec::new();
    }

    let mut grouped: HashMap<usize, HunkGroup> = HashMap::new();
    let mut member_indices: Vec<usize> = raw_links.keys().copied().collect();
    member_indices.sort_unstable();

    for member_idx in member_indices {
        let link = raw_links[&member_idx];
        let mut root_primary = link.primary_hunk_index;
        let mut guard = 0usize;
        while let Some(parent_link) = raw_links.get(&root_primary) {
            if parent_link.primary_hunk_index >= root_primary || guard > raw_links.len() {
                break;
            }
            root_primary = parent_link.primary_hunk_index;
            guard += 1;
        }
        if root_primary >= member_idx {
            continue;
        }

        let entry = grouped.entry(root_primary).or_insert_with(|| HunkGroup {
            primary_hunk_index: root_primary,
            member_hunk_indices: Vec::new(),
            enclosing_node_kind: link.enclosing_node_kind,
            enclosing_line_span: link.enclosing_line_span,
            reason: link.reason,
        });
        entry.member_hunk_indices.push(member_idx);
        entry.enclosing_line_span.1 = entry.enclosing_line_span.1.max(link.enclosing_line_span.1);
    }

    let mut groups: Vec<HunkGroup> = grouped.into_values().collect();
    for group in &mut groups {
        group.member_hunk_indices.sort_unstable();
        group.member_hunk_indices.dedup();
    }
    groups.sort_by_key(|g| g.primary_hunk_index);
    groups
}

fn collect_reindented_line_indices(blocks: &[ReindentedBlock]) -> HashSet<usize> {
    let mut out = HashSet::new();
    for block in blocks {
        for pair in &block.lines {
            if let Some(rem) = pair.removed_line_index {
                out.insert(rem);
            }
            out.insert(pair.added_line_index);
        }
    }
    out
}

fn find_continuation_primary(
    hunk_idx: usize,
    wrappers: &[WrapperOrigin],
    added_line_to_hunk: &HashMap<u32, usize>,
    removed_line_to_hunk: &HashMap<u32, usize>,
) -> Option<OrphanMatch> {
    for wrapper in wrappers {
        let map = if wrapper.is_added {
            added_line_to_hunk
        } else {
            removed_line_to_hunk
        };
        if let Some(&primary_idx) = map.get(&wrapper.start_line) {
            if primary_idx < hunk_idx {
                return Some(OrphanMatch {
                    primary_hunk_index: primary_idx,
                    enclosing_node_kind: wrapper.kind,
                    enclosing_line_span: (wrapper.start_line, wrapper.end_line),
                    reason: HunkGroupReason::ReindentedContinuation,
                });
            }
        }
    }
    None
}

fn find_enclosing_parent_hunk(
    root: Node<'_>,
    source: &str,
    delimiter_line: u32,
    orphan_hunk_idx: usize,
    line_to_hunk: &HashMap<u32, usize>,
) -> Option<(usize, &'static str, (u32, u32))> {
    let row = usize::try_from(delimiter_line.checked_sub(1)?).ok()?;
    let line_text = source.lines().nth(row)?;
    let col = line_text
        .bytes()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(0);
    let point = Point::new(row, col);

    let mut node = root.descendant_for_point_range(point, point)?;
    let mut best: Option<(usize, &'static str, (u32, u32))> = None;

    loop {
        if node.is_named() && node.parent().is_some() {
            let span = TextSpan::from_node_in_source(node, source);
            if span.end_line == delimiter_line && span.start_line < delimiter_line {
                if let Some(&candidate_hunk) = line_to_hunk.get(&span.start_line) {
                    if candidate_hunk < orphan_hunk_idx {
                        // Prefer semantic parent construct (e.g., `if_statement`) over bare `block`.
                        let is_better = match best {
                            None => true,
                            Some((prev_hunk, prev_kind, _)) => {
                                candidate_hunk == prev_hunk
                                    && is_block_container_kind(prev_kind)
                                    && !is_block_container_kind(node.kind())
                            }
                        };
                        if is_better {
                            best = Some((
                                candidate_hunk,
                                node.kind(),
                                (span.start_line, span.end_line),
                            ));
                        }
                    }
                }
            } else if span.end_line > delimiter_line {
                break;
            }
        }

        let Some(parent) = node.parent() else {
            break;
        };
        node = parent;
    }

    best
}

/// Checks whether every line in `lines` consists strictly of delimiter tokens (`{`, `}`, `(`, `)`,
/// `[`, `]`, `end`, plus optional `;` / `,` attached to a delimiter on the same line) and returns
/// the net `(open_count - close_count)` delimiter balance, or `None` if any non-delimiter token exists.
fn unmatched_delimiter_balance(lines: &[&GroupingDiffLine<'_>]) -> Option<i32> {
    let mut balance = 0i32;
    let mut saw_delimiter = false;

    for line in lines {
        let line_balance = line_delimiter_only_balance(line.content)?;
        saw_delimiter = true;
        balance += line_balance;
    }

    saw_delimiter.then_some(balance)
}

fn line_delimiter_only_balance(content: &str) -> Option<i32> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return None;
    }

    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    let mut balance = 0i32;
    let mut saw_delim = false;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match b {
            b'{' | b'(' | b'[' => {
                balance += 1;
                saw_delim = true;
                i += 1;
            }
            b'}' | b')' | b']' => {
                balance -= 1;
                saw_delim = true;
                i += 1;
            }
            b';' | b',' => {
                // Allow trivial terminator punctuation (e.g., `};`, `});`, `],`) only alongside a delimiter.
                i += 1;
            }
            b'e' if trimmed[i..].starts_with("end")
                && bytes
                    .get(i + 3)
                    .is_none_or(|&next| !next.is_ascii_alphanumeric() && next != b'_') =>
            {
                balance -= 1;
                saw_delim = true;
                i += 3;
            }
            _ => return None,
        }
    }

    saw_delim.then_some(balance)
}

fn is_closing_delimiter_only(content: &str) -> bool {
    line_delimiter_only_balance(content).is_some_and(|bal| bal < 0)
}

fn starts_with_closing_delimiter(content: &str) -> bool {
    matches!(
        content.trim_start().bytes().next(),
        Some(b'}' | b')' | b']')
    )
}

fn is_opening_delimiter_only(content: &str) -> bool {
    line_delimiter_only_balance(content).is_some_and(|bal| bal > 0)
}

fn split_leading_ws(line: &str) -> (&str, &str) {
    let idx = line
        .bytes()
        .position(|b| !matches!(b, b' ' | b'\t'))
        .unwrap_or(line.len());
    (&line[..idx], &line[idx..])
}

fn leading_indent_columns(line: &str) -> i32 {
    let mut cols = 0i32;
    for b in line.bytes() {
        match b {
            b' ' => cols = cols.saturating_add(1),
            b'\t' => cols = cols.saturating_add(4),
            _ => break,
        }
    }
    cols
}

fn is_comment_node(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "comment" | "line_comment" | "block_comment" | "doc_comment"
    )
}

fn is_string_literal_node(kind: &str) -> bool {
    matches!(
        kind,
        "string"
            | "string_literal"
            | "raw_string_literal"
            | "template_string"
            | "verbatim_string_literal"
            | "interpolated_string_expression"
            | "interpreted_string_literal"
            | "multiline_string_literal"
            | "heredoc_body"
    )
}

fn is_block_container_kind(kind: &str) -> bool {
    matches!(
        kind,
        "block"
            | "statement_block"
            | "compound_statement"
            | "suite"
            | "declaration_list"
            | "field_declaration_list"
            | "class_body"
            | "interface_body"
            | "match_block"
            | "switch_body"
    )
}

#[cfg(all(test, any(feature = "lang-rust", feature = "lang-python")))]
mod tests {
    use std::path::Path;

    use crate::LanguageRegistry;

    use super::{GroupingDiffLine, GroupingHunkInput, GroupingLineKind, HunkGroupingOptions};
    #[cfg(feature = "lang-rust")]
    use super::{HunkGroupReason, apply_slider_shifts_to_lines};

    fn ctx(old: u32, new: u32, content: &str) -> GroupingDiffLine<'_> {
        GroupingDiffLine {
            kind: GroupingLineKind::Context,
            old_line_no: Some(old),
            new_line_no: Some(new),
            content,
        }
    }

    fn add(new: u32, content: &str) -> GroupingDiffLine<'_> {
        GroupingDiffLine {
            kind: GroupingLineKind::Added,
            old_line_no: None,
            new_line_no: Some(new),
            content,
        }
    }

    fn rem(old: u32, content: &str) -> GroupingDiffLine<'_> {
        GroupingDiffLine {
            kind: GroupingLineKind::Removed,
            old_line_no: Some(old),
            new_line_no: None,
            content,
        }
    }

    #[cfg(feature = "lang-rust")]
    #[test]
    fn slider_refinement_aligns_misaligned_closing_brace_in_rust() {
        let before = "fn first() {\n    a();\n}\n\nfn third() {\n    c();\n}\n";
        let after = "fn first() {\n    a();\n}\n\nfn second() {\n    b();\n}\n\nfn third() {\n    c();\n}\n";

        let reg = LanguageRegistry::shared_defaults().unwrap();
        let before_parsed = reg
            .parse_for_path(Path::new("lib.rs"), before)
            .unwrap()
            .unwrap();
        let after_parsed = reg
            .parse_for_path(Path::new("lib.rs"), after)
            .unwrap()
            .unwrap();

        // Misaligned Myers-style diff puts `+}` at the top of the insertion block.
        let hunk_lines = vec![
            ctx(1, 1, "fn first() {"),
            ctx(2, 2, "    a();"),
            add(3, "}"),
            add(4, ""),
            add(5, "fn second() {"),
            add(6, "    b();"),
            ctx(3, 7, "}"),
            ctx(4, 8, ""),
            ctx(5, 9, "fn third() {"),
        ];
        let hunk = GroupingHunkInput {
            old_lines: Some((1, 5)),
            new_lines: Some((1, 9)),
            lines: &hunk_lines,
        };

        let result = before_parsed.analyze_hunk_grouping_against(
            &after_parsed,
            &[hunk],
            HunkGroupingOptions::default(),
        );
        assert_eq!(result.hunks[0].slider_shifts.len(), 1);
        assert_eq!(result.hunks[0].slider_shifts[0].delta, 1);

        let refined = apply_slider_shifts_to_lines(&hunk_lines, &result.hunks[0].slider_shifts);
        assert_eq!(refined[2], ctx(3, 3, "}"));
        assert_eq!(refined[3], add(4, ""));
        assert_eq!(refined[4], add(5, "fn second() {"));
        assert_eq!(refined[5], add(6, "    b();"));
        assert_eq!(refined[6], add(7, "}"));
    }

    #[cfg(feature = "lang-rust")]
    #[test]
    fn wrapped_block_collapses_reindented_interior_in_rust_and_preserves_line_numbers() {
        let before =
            "fn process(x: i32) {\n    step_one(x);\n    step_two(x);\n    step_three(x);\n}\n";
        let after = "fn process(x: i32) {\n    if x > 0 {\n        step_one(x);\n        step_two(x);\n        step_three(x);\n    }\n}\n";

        let reg = LanguageRegistry::shared_defaults().unwrap();
        let before_parsed = reg
            .parse_for_path(Path::new("lib.rs"), before)
            .unwrap()
            .unwrap();
        let after_parsed = reg
            .parse_for_path(Path::new("lib.rs"), after)
            .unwrap()
            .unwrap();

        let hunk_lines = vec![
            ctx(1, 1, "fn process(x: i32) {"),
            rem(2, "    step_one(x);"),
            rem(3, "    step_two(x);"),
            rem(4, "    step_three(x);"),
            add(2, "    if x > 0 {"),
            add(3, "        step_one(x);"),
            add(4, "        step_two(x);"),
            add(5, "        step_three(x);"),
            add(6, "    }"),
            ctx(5, 7, "}"),
        ];
        let hunk = GroupingHunkInput {
            old_lines: Some((1, 5)),
            new_lines: Some((1, 7)),
            lines: &hunk_lines,
        };

        let result = before_parsed.analyze_hunk_grouping_against(
            &after_parsed,
            &[hunk],
            HunkGroupingOptions::default(),
        );
        assert_eq!(result.hunks[0].reindented_blocks.len(), 1);
        let block = &result.hunks[0].reindented_blocks[0];
        assert_eq!(block.lines.len(), 3);
        assert_eq!(block.old_line_span, Some((2, 4)));
        assert_eq!(block.new_line_span, Some((3, 5)));
    }

    #[cfg(feature = "lang-python")]
    #[test]
    fn python_semantic_indentation_shift_is_never_collapsed() {
        // Indenting `save_all(items)` moves it INTO the existing `for` loop — a semantic change!
        let before = "def process(items):\n    for item in items:\n        validate(item)\n    save_all(items)\n";
        let after = "def process(items):\n    for item in items:\n        validate(item)\n        save_all(items)\n";

        let reg = LanguageRegistry::shared_defaults().unwrap();
        let before_parsed = reg
            .parse_for_path(Path::new("worker.py"), before)
            .unwrap()
            .unwrap();
        let after_parsed = reg
            .parse_for_path(Path::new("worker.py"), after)
            .unwrap()
            .unwrap();

        let hunk_lines = vec![
            ctx(1, 1, "def process(items):"),
            ctx(2, 2, "    for item in items:"),
            ctx(3, 3, "        validate(item)"),
            rem(4, "    save_all(items)"),
            add(4, "        save_all(items)"),
        ];
        let hunk = GroupingHunkInput {
            old_lines: Some((1, 4)),
            new_lines: Some((1, 4)),
            lines: &hunk_lines,
        };

        let result = before_parsed.analyze_hunk_grouping_against(
            &after_parsed,
            &[hunk],
            HunkGroupingOptions::default(),
        );
        assert!(
            result.hunks[0].reindented_blocks.is_empty(),
            "Python indentation change that moves a statement into an existing loop must NOT collapse"
        );
    }

    #[cfg(feature = "lang-python")]
    #[test]
    fn python_wrapping_in_new_if_collapses_unchanged_interior() {
        let before =
            "def process(order):\n    validate(order)\n    charge(order)\n    notify(order)\n";
        let after = "def process(order):\n    if order.is_valid:\n        validate(order)\n        charge(order)\n        notify(order)\n";

        let reg = LanguageRegistry::shared_defaults().unwrap();
        let before_parsed = reg
            .parse_for_path(Path::new("worker.py"), before)
            .unwrap()
            .unwrap();
        let after_parsed = reg
            .parse_for_path(Path::new("worker.py"), after)
            .unwrap()
            .unwrap();

        let hunk_lines = vec![
            ctx(1, 1, "def process(order):"),
            rem(2, "    validate(order)"),
            rem(3, "    charge(order)"),
            rem(4, "    notify(order)"),
            add(2, "    if order.is_valid:"),
            add(3, "        validate(order)"),
            add(4, "        charge(order)"),
            add(5, "        notify(order)"),
        ];
        let hunk = GroupingHunkInput {
            old_lines: Some((1, 4)),
            new_lines: Some((1, 5)),
            lines: &hunk_lines,
        };

        let result = before_parsed.analyze_hunk_grouping_against(
            &after_parsed,
            &[hunk],
            HunkGroupingOptions::default(),
        );
        assert_eq!(result.hunks[0].reindented_blocks.len(), 1);
        assert_eq!(result.hunks[0].reindented_blocks[0].lines.len(), 3);
        assert_eq!(
            result.hunks[0].reindented_blocks[0].old_line_span,
            Some((2, 4))
        );
        assert_eq!(
            result.hunks[0].reindented_blocks[0].new_line_span,
            Some((3, 5))
        );
    }

    #[cfg(feature = "lang-rust")]
    #[test]
    fn orphan_closing_brace_hunk_groups_with_opening_if_hunk() {
        let before = "fn run(ok: bool) {\n    a();\n    b();\n    c();\n    d();\n    e();\n    f();\n    g();\n    h();\n}\n";
        let after = "fn run(ok: bool) {\n    if ok {\n    a();\n    b();\n    c();\n    d();\n    e();\n    f();\n    g();\n    h();\n    }\n}\n";

        let reg = LanguageRegistry::shared_defaults().unwrap();
        let before_parsed = reg
            .parse_for_path(Path::new("run.rs"), before)
            .unwrap()
            .unwrap();
        let after_parsed = reg
            .parse_for_path(Path::new("run.rs"), after)
            .unwrap()
            .unwrap();

        let hunk0_lines = vec![
            ctx(1, 1, "fn run(ok: bool) {"),
            add(2, "    if ok {"),
            ctx(2, 3, "    a();"),
        ];
        let hunk1_lines = vec![ctx(9, 10, "    h();"), add(11, "    }"), ctx(10, 12, "}")];
        let hunks = vec![
            GroupingHunkInput {
                old_lines: Some((1, 2)),
                new_lines: Some((1, 3)),
                lines: &hunk0_lines,
            },
            GroupingHunkInput {
                old_lines: Some((9, 10)),
                new_lines: Some((10, 12)),
                lines: &hunk1_lines,
            },
        ];

        let result = before_parsed.analyze_hunk_grouping_against(
            &after_parsed,
            &hunks,
            HunkGroupingOptions::default(),
        );
        assert_eq!(result.groups.len(), 1);
        assert_eq!(result.groups[0].primary_hunk_index, 0);
        assert_eq!(result.groups[0].member_hunk_indices, vec![1]);
        assert_eq!(result.groups[0].enclosing_node_kind, "if_expression");
        assert_eq!(result.groups[0].reason, HunkGroupReason::OrphanDelimiter);
    }

    #[cfg(feature = "lang-rust")]
    #[test]
    fn multiline_string_literal_reindent_is_not_collapsed() {
        let before = "fn msg() -> &'static str {\n    let s = \"\nhello\nworld\n\";\n    s\n}\n";
        let after = "fn msg() -> &'static str {\n    if true {\n        let s = \"\n        hello\n        world\n        \";\n        s\n    }\n}\n";

        let reg = LanguageRegistry::shared_defaults().unwrap();
        let before_parsed = reg
            .parse_for_path(Path::new("msg.rs"), before)
            .unwrap()
            .unwrap();
        let after_parsed = reg
            .parse_for_path(Path::new("msg.rs"), after)
            .unwrap()
            .unwrap();

        let hunk_lines = vec![
            ctx(1, 1, "fn msg() -> &'static str {"),
            rem(2, "    let s = \""),
            rem(3, "hello"),
            rem(4, "world"),
            rem(5, "\";"),
            rem(6, "    s"),
            add(2, "    if true {"),
            add(3, "        let s = \""),
            add(4, "        hello"),
            add(5, "        world"),
            add(6, "        \";"),
            add(7, "        s"),
            add(8, "    }"),
            ctx(7, 9, "}"),
        ];
        let hunk = GroupingHunkInput {
            old_lines: Some((1, 7)),
            new_lines: Some((1, 9)),
            lines: &hunk_lines,
        };

        let result = before_parsed.analyze_hunk_grouping_against(
            &after_parsed,
            &[hunk],
            HunkGroupingOptions::default(),
        );
        // Only `s` (line 6 -> 7) is semantically unchanged; the multi-line string literal lines MUST NOT collapse!
        let collapsed_new_lines: Vec<u32> = result.hunks[0]
            .reindented_blocks
            .iter()
            .flat_map(|b| b.lines.iter().filter_map(|p| p.new_line_no))
            .collect();
        assert!(!collapsed_new_lines.contains(&4));
        assert!(!collapsed_new_lines.contains(&5));
        assert_eq!(collapsed_new_lines, vec![7]);
    }

    #[cfg(feature = "lang-rust")]
    #[test]
    fn slider_trace_reports_shifted_candidates_and_blockers() {
        let before = "fn a() {\n    first();\n}\n";
        let after = "fn a() {\n    first();\n}\n\nfn b() {\n    second();\n}\n";

        let reg = LanguageRegistry::shared_defaults().unwrap();
        let before_parsed = reg
            .parse_for_path(Path::new("lib.rs"), before)
            .unwrap()
            .unwrap();
        let after_parsed = reg
            .parse_for_path(Path::new("lib.rs"), after)
            .unwrap()
            .unwrap();

        let hunk_lines = vec![
            ctx(1, 1, "fn a() {"),
            ctx(2, 2, "    first();"),
            add(3, "}"),
            add(4, ""),
            add(5, "fn b() {"),
            add(6, "    second();"),
            ctx(3, 7, "}"),
        ];
        let hunk = GroupingHunkInput {
            old_lines: Some((1, 3)),
            new_lines: Some((1, 7)),
            lines: &hunk_lines,
        };

        let traces = before_parsed.trace_hunk_sliders_against(&after_parsed, &[hunk]);
        assert_eq!(traces.len(), 1);
        assert_eq!(traces[0].runs.len(), 1);

        let run = &traces[0].runs[0];
        assert_eq!(run.decision, super::SliderDecision::Shifted { delta: 1 });
        assert_eq!(run.max_up, 0);
        assert_eq!(run.max_down, 1);
        assert!(matches!(
            run.down_blocker,
            Some(super::SlideBlocker::HunkBoundary)
        ));
        assert_eq!(run.candidates.len(), 2);
        let baseline = &run.candidates[0];
        let shifted = &run.candidates[1];
        assert_eq!(baseline.delta, 0);
        assert!(baseline.penalized_closing_start);
        assert_eq!(shifted.delta, 1);
        assert!(!shifted.penalized_closing_start);
        assert!(shifted.total_score > baseline.total_score);
    }

    #[cfg(feature = "lang-rust")]
    #[test]
    fn slider_trace_reports_skipped_adjacent_opposite_kind() {
        let before = "fn demo() -> i32 {\n    1\n}\n";
        let after = "fn demo() -> i32 {\n    2\n}\n";

        let reg = LanguageRegistry::shared_defaults().unwrap();
        let before_parsed = reg
            .parse_for_path(Path::new("demo.rs"), before)
            .unwrap()
            .unwrap();
        let after_parsed = reg
            .parse_for_path(Path::new("demo.rs"), after)
            .unwrap()
            .unwrap();

        let hunk_lines = vec![
            ctx(1, 1, "fn demo() -> i32 {"),
            rem(2, "    1"),
            add(2, "    2"),
            ctx(3, 3, "}"),
        ];
        let hunk = GroupingHunkInput {
            old_lines: Some((1, 3)),
            new_lines: Some((1, 3)),
            lines: &hunk_lines,
        };

        let traces = before_parsed.trace_hunk_sliders_against(&after_parsed, &[hunk]);
        assert_eq!(traces[0].runs.len(), 2);
        assert_eq!(
            traces[0].runs[0].decision,
            super::SliderDecision::SkippedAdjacentOppositeKind
        );
        assert_eq!(
            traces[0].runs[1].decision,
            super::SliderDecision::SkippedAdjacentOppositeKind
        );
    }

    #[cfg(feature = "lang-rust")]
    #[test]
    fn slider_refinement_shifts_closing_paren_with_return_type_suffix() {
        let before = "\
impl Builder {
    pub fn build(
        alpha: usize,
        beta: usize,
    ) -> Self {
        Self { alpha, beta }
    }
}
";
        let after = "\
impl Builder {
    pub fn build(
        alpha: usize,
        beta: usize,
    ) -> Self {
        Self::build_with(alpha, beta, false)
    }

    fn build_with(
        alpha: usize,
        beta: usize,
        strict: bool,
    ) -> Self {
        Self { alpha, beta }
    }
}
";

        let reg = LanguageRegistry::shared_defaults().unwrap();
        let before_parsed = reg
            .parse_for_path(Path::new("builder.rs"), before)
            .unwrap()
            .unwrap();
        let after_parsed = reg
            .parse_for_path(Path::new("builder.rs"), after)
            .unwrap()
            .unwrap();

        let hunk_lines = vec![
            ctx(3, 3, "        alpha: usize,"),
            ctx(4, 4, "        beta: usize,"),
            add(5, "    ) -> Self {"),
            add(6, "        Self::build_with(alpha, beta, false)"),
            add(7, "    }"),
            add(8, ""),
            add(9, "    fn build_with("),
            add(10, "        alpha: usize,"),
            add(11, "        beta: usize,"),
            add(12, "        strict: bool,"),
            ctx(5, 13, "    ) -> Self {"),
            ctx(6, 14, "        Self { alpha, beta }"),
        ];
        let hunk = GroupingHunkInput {
            old_lines: Some((3, 6)),
            new_lines: Some((3, 14)),
            lines: &hunk_lines,
        };

        let result = before_parsed.analyze_hunk_grouping_against(
            &after_parsed,
            &[hunk],
            HunkGroupingOptions::default(),
        );
        assert_eq!(result.hunks[0].slider_shifts.len(), 1);
        assert_eq!(result.hunks[0].slider_shifts[0].delta, 1);

        let refined = apply_slider_shifts_to_lines(&hunk_lines, &result.hunks[0].slider_shifts);
        let first_added = refined
            .iter()
            .find(|l| l.kind == GroupingLineKind::Added)
            .unwrap();
        assert_eq!(
            first_added.content,
            "        Self::build_with(alpha, beta, false)"
        );
        assert_eq!(first_added.new_line_no, Some(6));
    }

    #[cfg(feature = "lang-rust")]
    #[test]
    fn slider_refinement_recognizes_leading_doc_comments_above_ast_node() {
        let before = "fn a() {\n    first();\n}\n";
        let after = "fn a() {\n    first();\n}\n\n/// Helper doc.\nfn b() {\n    second();\n}\n";

        let reg = LanguageRegistry::shared_defaults().unwrap();
        let before_parsed = reg
            .parse_for_path(Path::new("lib.rs"), before)
            .unwrap()
            .unwrap();
        let after_parsed = reg
            .parse_for_path(Path::new("lib.rs"), after)
            .unwrap()
            .unwrap();

        let hunk_lines = vec![
            ctx(1, 1, "fn a() {"),
            ctx(2, 2, "    first();"),
            add(3, "}"),
            add(4, ""),
            add(5, "/// Helper doc."),
            add(6, "fn b() {"),
            add(7, "    second();"),
            ctx(3, 8, "}"),
        ];
        let hunk = GroupingHunkInput {
            old_lines: Some((1, 3)),
            new_lines: Some((1, 8)),
            lines: &hunk_lines,
        };

        let traces = before_parsed.trace_hunk_sliders_against(&after_parsed, &[hunk]);
        let run = &traces[0].runs[0];
        assert_eq!(run.decision, super::SliderDecision::Shifted { delta: 1 });
        let shifted_cand = run.candidates.iter().find(|c| c.delta == 1).unwrap();
        assert_eq!(
            shifted_cand.boundary_match,
            super::SliderBoundaryMatch::ExactSpan
        );
        assert!(shifted_cand.total_score >= 950);
    }

    #[cfg(feature = "lang-rust")]
    #[test]
    fn delimiter_only_replacement_wrap_groups_with_enclosing_hunk() {
        let before_wrap = "\
fn demo() {
    check(
        Item {
            a: 1,
            b: 2,
            c: 3,
            d: 4,
            e: 5,
            f: 6,
            g: 7,
        }
    );
}
";
        let after_wrap = "\
fn demo() {
    check(
        Some(Item {
            a: 1,
            b: 2,
            c: 3,
            d: 4,
            e: 5,
            f: 6,
            g: 7,
        })
    );
}
";
        let reg = LanguageRegistry::shared_defaults().unwrap();
        let before_parsed = reg
            .parse_for_path(Path::new("wrap.rs"), before_wrap)
            .unwrap()
            .unwrap();
        let after_parsed = reg
            .parse_for_path(Path::new("wrap.rs"), after_wrap)
            .unwrap()
            .unwrap();

        let h0_lines = vec![
            ctx(2, 2, "    check("),
            rem(3, "        Item {"),
            add(3, "        Some(Item {"),
            ctx(4, 4, "            a: 1,"),
        ];
        let h1_lines = vec![
            ctx(10, 10, "            g: 7,"),
            rem(11, "        }"),
            add(11, "        })"),
            ctx(12, 12, "    );"),
        ];
        let hunks = vec![
            GroupingHunkInput {
                old_lines: Some((2, 4)),
                new_lines: Some((2, 4)),
                lines: &h0_lines,
            },
            GroupingHunkInput {
                old_lines: Some((10, 12)),
                new_lines: Some((10, 12)),
                lines: &h1_lines,
            },
        ];

        let grouped = before_parsed.analyze_hunk_grouping_against(
            &after_parsed,
            &hunks,
            HunkGroupingOptions::default(),
        );
        assert_eq!(grouped.groups.len(), 1);
        assert_eq!(grouped.groups[0].primary_hunk_index, 0);
        assert_eq!(grouped.groups[0].member_hunk_indices, vec![1]);
        assert_eq!(grouped.groups[0].reason, HunkGroupReason::OrphanDelimiter);
    }

    #[cfg(feature = "lang-rust")]
    #[test]
    fn delimiter_semicolon_replacement_does_not_group_as_orphan() {
        let reg = LanguageRegistry::shared_defaults().unwrap();
        let before_semi = "fn f() -> i32 {\n    let x = {\n        1\n    };\n    x\n}\n";
        let after_semi = "fn f() -> i32 {\n    let x = {\n        2\n    }\n}\n";
        let b_semi = reg
            .parse_for_path(Path::new("semi.rs"), before_semi)
            .unwrap()
            .unwrap();
        let a_semi = reg
            .parse_for_path(Path::new("semi.rs"), after_semi)
            .unwrap()
            .unwrap();
        let s0 = vec![rem(3, "        1"), add(3, "        2")];
        let s1 = vec![rem(4, "    };"), add(4, "    }")];
        let semi_res = b_semi.analyze_hunk_grouping_against(
            &a_semi,
            &[
                GroupingHunkInput {
                    old_lines: Some((3, 3)),
                    new_lines: Some((3, 3)),
                    lines: &s0,
                },
                GroupingHunkInput {
                    old_lines: Some((4, 4)),
                    new_lines: Some((4, 4)),
                    lines: &s1,
                },
            ],
            HunkGroupingOptions::default(),
        );
        assert_eq!(semi_res.groups.len(), 0);
    }

    #[cfg(feature = "lang-rust")]
    #[test]
    fn opening_delimiter_replacement_does_not_group_as_closing_orphan() {
        let reg = LanguageRegistry::shared_defaults().unwrap();
        let before = "fn f() {\n    let x = 1;\n    {\n        {\n            work();\n        }\n    }\n}\n";
        let after = "fn f() {\n    let x = 2;\n    {\n        work();\n    }\n}\n";
        let b_parsed = reg
            .parse_for_path(Path::new("open.rs"), before)
            .unwrap()
            .unwrap();
        let a_parsed = reg
            .parse_for_path(Path::new("open.rs"), after)
            .unwrap()
            .unwrap();
        let h0 = vec![rem(2, "    let x = 1;"), add(2, "    let x = 2;")];
        let h1 = vec![rem(3, "    {"), rem(4, "        {"), add(3, "    {")];
        let res = b_parsed.analyze_hunk_grouping_against(
            &a_parsed,
            &[
                GroupingHunkInput {
                    old_lines: Some((2, 2)),
                    new_lines: Some((2, 2)),
                    lines: &h0,
                },
                GroupingHunkInput {
                    old_lines: Some((3, 4)),
                    new_lines: Some((3, 3)),
                    lines: &h1,
                },
            ],
            HunkGroupingOptions::default(),
        );
        assert_eq!(res.groups.len(), 0);
    }

    #[cfg(feature = "lang-rust")]
    #[test]
    fn detached_comment_before_blank_line_does_not_inherit_following_exact_span() {
        let before = "fn a() {\n    first();\n}\n// end\n";
        let after = "fn a() {\n    first();\n}\n// end\n\nfn b() {\n    second();\n}\n// end\n";
        let reg = LanguageRegistry::shared_defaults().unwrap();
        let b_parsed = reg
            .parse_for_path(Path::new("detached.rs"), before)
            .unwrap()
            .unwrap();
        let a_parsed = reg
            .parse_for_path(Path::new("detached.rs"), after)
            .unwrap()
            .unwrap();
        let hunk_lines = vec![
            ctx(3, 3, "}"),
            add(4, "// end"),
            add(5, ""),
            add(6, "fn b() {"),
            add(7, "    second();"),
            add(8, "}"),
            ctx(4, 9, "// end"),
        ];
        let hunk = GroupingHunkInput {
            old_lines: Some((3, 4)),
            new_lines: Some((3, 9)),
            lines: &hunk_lines,
        };
        let traces = b_parsed.trace_hunk_sliders_against(&a_parsed, &[hunk]);
        let baseline = traces[0].runs[0]
            .candidates
            .iter()
            .find(|c| c.delta == 0)
            .unwrap();
        assert_ne!(
            baseline.boundary_match,
            super::SliderBoundaryMatch::ExactSpan
        );
    }
}
