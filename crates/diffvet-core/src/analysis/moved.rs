//! Whole-diff intra-file and cross-file moved/extracted code detection.
//!
//! Correlates deleted and added [`diffvet_langs::MoveBlock`] candidates across every file in a
//! [`DiffSet`] (including newly added and completely deleted files), distinguishing:
//! - **Exact moves** (`MoveKind::Exact`): semantically identical functions, types, or statement
//!   blocks relocated within a file or across files (ignoring whitespace, indentation, and
//!   formatting-only differences), eligible for `MechanicalReason::MovedCode`.
//! - **Modified moves / extractions** (`MoveKind::Modified`): high-similarity relocated or
//!   extracted blocks above `[mechanical].move_similarity_threshold`, retaining exact intra-move
//!   line deltas while staying out of the `Mechanical` lane so reviewers inspect the edits.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use diffvet_langs::{
    DEFAULT_MIN_DISTINCTIVE_OVERLAP, MoveBlock, MoveBlockKind, MoveLineDelta, TextSpan,
    compute_move_line_delta, distinctive_token_overlap, token_similarity_with_floor,
};
use serde::Serialize;

use crate::config::MechanicalConfig;
use crate::diff::{DiffLineKind, DiffSet, FileDiff, FileStatus, Hunk, HunkId};
use crate::prompt::format_line_anchor;
use crate::rules::{AstDiffSet, AstFileDiff};

/// Direction of a detected move relative to the annotated hunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MoveDirection {
    /// Code added in this hunk was moved here from `counterpart_path`.
    MovedFrom,
    /// Code removed in this hunk was moved to `counterpart_path`.
    MovedTo,
}

/// Whether a relocated code block arrived semantically unchanged or with intra-move edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MoveKind {
    /// Semantically identical move (whitespace, indentation, and formatting-only differences ignored).
    Exact,
    /// High-similarity move or extraction with substantive intra-move edits.
    Modified,
}

/// Structural category of a moved/extracted AST block.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MovedBlockKind {
    /// Function, method, or named function expression.
    Function,
    /// Type or implementation container declaration (struct, class, trait, impl, interface, mod).
    Type,
    /// Substantial multi-line compound statement block.
    StatementBlock,
}

impl MovedBlockKind {
    /// Canonical lowercase label for reports and display.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Type => "type",
            Self::StatementBlock => "statement_block",
        }
    }
}

impl From<MoveBlockKind> for MovedBlockKind {
    fn from(kind: MoveBlockKind) -> Self {
        match kind {
            MoveBlockKind::Function => Self::Function,
            MoveBlockKind::Type => Self::Type,
            MoveBlockKind::StatementBlock | _ => Self::StatementBlock,
        }
    }
}

/// Summary record for a detected intra-file or cross-file moved/extracted code block attached to
/// [`super::AnalysisReport::moved_blocks`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MovedBlockRecord {
    /// Whether this move is exact (`unchanged`) or modified (`edited_lines > 0`).
    pub kind: MoveKind,
    /// AST category of the moved block (`function`, `type`, or `statement_block`).
    pub block_kind: MovedBlockKind,
    /// `true` when source and destination belong to different files.
    pub is_cross_file: bool,
    /// Optional declared or enclosing symbol name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol_name: Option<String>,
    /// Repository-relative path where the block was removed.
    pub source_path: PathBuf,
    /// 1-based inclusive start line in `source_path`.
    pub source_line_start: u32,
    /// 1-based inclusive end line in `source_path`.
    pub source_line_end: u32,
    /// Repository-relative path where the block was added.
    pub target_path: PathBuf,
    /// 1-based inclusive start line in `target_path`.
    pub target_line_start: u32,
    /// 1-based inclusive end line in `target_path`.
    pub target_line_end: u32,
    /// Normalized token similarity in basis points (`0..=10000`, `10000` for exact moves).
    pub similarity_bps: u16,
    /// Number of substantively edited lines inside the moved block (`0` for exact moves).
    pub edited_lines: usize,
}

impl MovedBlockRecord {
    /// Formats the source anchor (`path:Lstart-Lend`).
    #[must_use]
    pub fn moved_from_anchor(&self) -> String {
        format_line_anchor(
            &self.source_path,
            self.source_line_start,
            self.source_line_end,
        )
    }

    /// Formats the destination anchor (`path:Lstart-Lend`).
    #[must_use]
    pub fn moved_to_anchor(&self) -> String {
        format_line_anchor(
            &self.target_path,
            self.target_line_start,
            self.target_line_end,
        )
    }

    /// Returns the similarity ratio in `0.0..=1.0`.
    #[must_use]
    pub fn similarity(&self) -> f64 {
        f64::from(self.similarity_bps) / 10_000.0
    }

    /// Returns a concise human-readable edit summary (`"unchanged"`, `"1 line edited"`, or
    /// `"N lines edited"`).
    #[must_use]
    pub fn edit_summary(&self) -> String {
        format_edit_summary(self.kind, self.edited_lines)
    }
}

/// Structured move provenance attached to a [`super::HunkAnalysis`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HunkMoveProvenance {
    /// Whether this hunk is the destination (`moved_from`) or source (`moved_to`) of the move.
    pub direction: MoveDirection,
    /// Whether the move was exact (`unchanged`) or modified (`edited_lines > 0`).
    pub kind: MoveKind,
    /// AST category of the moved block (`function`, `type`, or `statement_block`).
    pub block_kind: MovedBlockKind,
    /// Counterpart file path (source for `MovedFrom`, destination for `MovedTo`).
    pub counterpart_path: PathBuf,
    /// 1-based inclusive start line in `counterpart_path`.
    pub counterpart_line_start: u32,
    /// 1-based inclusive end line in `counterpart_path`.
    pub counterpart_line_end: u32,
    /// 1-based inclusive start line of the moved block in this hunk's file.
    pub local_line_start: u32,
    /// 1-based inclusive end line of the moved block in this hunk's file.
    pub local_line_end: u32,
    /// Optional declared or enclosing symbol name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol_name: Option<String>,
    /// Normalized token similarity in basis points (`0..=10000`, `10000` for exact moves).
    pub similarity_bps: u16,
    /// Number of substantively edited lines inside the moved block (`0` for exact moves).
    pub edited_lines: usize,
    /// Sorted 1-based line numbers in this hunk's file belonging to the moved block that arrived
    /// unchanged across the move (used to de-emphasize unchanged lines in modified moves).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unchanged_local_lines: Vec<u32>,
    /// Sorted 1-based line numbers in this hunk's file belonging to the moved block that were
    /// substantively edited during the move.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edited_local_lines: Vec<u32>,
}

impl HunkMoveProvenance {
    /// Formats the counterpart location anchor (`path:Lstart-Lend`).
    #[must_use]
    pub fn counterpart_anchor(&self) -> String {
        format_line_anchor(
            &self.counterpart_path,
            self.counterpart_line_start,
            self.counterpart_line_end,
        )
    }

    /// Returns the similarity ratio in `0.0..=1.0`.
    #[must_use]
    pub fn similarity(&self) -> f64 {
        f64::from(self.similarity_bps) / 10_000.0
    }

    /// Formats a concise human-readable move provenance badge such as
    /// `"Moved from src/old.rs:L42-L88 (unchanged)"` or
    /// `"Moved from src/old.rs:L42-L88 (3 lines edited)"`.
    #[must_use]
    pub fn badge_label(&self) -> String {
        let verb = match self.direction {
            MoveDirection::MovedFrom => "Moved from",
            MoveDirection::MovedTo => "Moved to",
        };
        let anchor = self.counterpart_anchor();
        let summary = format_edit_summary(self.kind, self.edited_lines);
        format!("{verb} {anchor} ({summary})")
    }
}

fn format_edit_summary(kind: MoveKind, edited_lines: usize) -> String {
    match kind {
        MoveKind::Exact => "unchanged".to_owned(),
        MoveKind::Modified => {
            let noun = if edited_lines == 1 { "line" } else { "lines" };
            format!("{edited_lines} {noun} edited")
        }
    }
}

/// Complete move-detection results for a [`DiffSet`].
#[derive(Debug, Default)]
pub(crate) struct MovedCodeAnalysis {
    pub(crate) moved_blocks: Vec<MovedBlockRecord>,
    pub(crate) hunk_provenance: HashMap<HunkId, Vec<HunkMoveProvenance>>,
    pub(crate) pure_exact_move_hunks: HashSet<HunkId>,
}

impl MovedCodeAnalysis {
    #[must_use]
    pub(crate) fn provenance_for_hunk(&self, hunk_id: &HunkId) -> Vec<HunkMoveProvenance> {
        self.hunk_provenance
            .get(hunk_id)
            .cloned()
            .unwrap_or_default()
    }

    #[must_use]
    pub(crate) fn is_pure_exact_move_hunk(&self, hunk_id: &HunkId) -> bool {
        self.pure_exact_move_hunks.contains(hunk_id)
    }
}

struct Candidate<'a> {
    file_index: usize,
    path: &'a Path,
    block: &'a MoveBlock,
}

struct MatchedPair {
    del_idx: usize,
    add_idx: usize,
    kind: MoveKind,
    similarity_bps: u16,
    delta: MoveLineDelta,
}

/// Detects intra-file and cross-file exact and modified code moves across `diff` using precomputed
/// [`AstDiffSet`] move-candidate fingerprints.
#[must_use]
pub(crate) fn detect_moved_code(
    diff: &DiffSet,
    ast: Option<&AstDiffSet>,
    config: &MechanicalConfig,
) -> MovedCodeAnalysis {
    let Some(ast) = ast else {
        return MovedCodeAnalysis::default();
    };

    let ast_by_index: HashMap<usize, &AstFileDiff> =
        ast.files.iter().map(|af| (af.file_index, af)).collect();

    let (deleted, added) = collect_candidates(diff, ast, config.move_min_lines);
    if deleted.is_empty() || added.is_empty() {
        return MovedCodeAnalysis::default();
    }

    let threshold = config.move_similarity_threshold();
    let matches = match_candidates(&deleted, &added, &ast_by_index, threshold);
    if matches.is_empty() {
        return MovedCodeAnalysis::default();
    }

    build_moved_code_analysis(diff, &deleted, &added, matches)
}

fn collect_candidates<'a>(
    diff: &'a DiffSet,
    ast: &'a AstDiffSet,
    min_lines: usize,
) -> (Vec<Candidate<'a>>, Vec<Candidate<'a>>) {
    let mut deleted = Vec::new();
    let mut added = Vec::new();

    for ast_file in &ast.files {
        let Some(file_diff) = diff.files.get(ast_file.file_index) else {
            continue;
        };

        if file_diff.status == FileStatus::Added {
            for block in &ast_file.after_move_blocks {
                added.push(Candidate {
                    file_index: ast_file.file_index,
                    path: file_diff.path.as_path(),
                    block,
                });
            }
            continue;
        }

        let (removed_lines, added_lines) = collect_non_empty_changed_lines(file_diff);
        let before_path = file_diff
            .old_path
            .as_deref()
            .unwrap_or(file_diff.path.as_path());

        if !removed_lines.is_empty() {
            for block in &ast_file.before_move_blocks {
                if block_covered_by_lines(block, &removed_lines, min_lines)
                    && !type_container_remains_in_place(block, ast_file, file_diff, true)
                {
                    deleted.push(Candidate {
                        file_index: ast_file.file_index,
                        path: before_path,
                        block,
                    });
                }
            }
        }

        if !added_lines.is_empty() {
            for block in &ast_file.after_move_blocks {
                if block_covered_by_lines(block, &added_lines, min_lines)
                    && !type_container_remains_in_place(block, ast_file, file_diff, false)
                {
                    added.push(Candidate {
                        file_index: ast_file.file_index,
                        path: file_diff.path.as_path(),
                        block,
                    });
                }
            }
        }
    }

    for del_file in &ast.deleted_move_blocks {
        let path = diff
            .files
            .get(del_file.file_index)
            .map_or(del_file.path.as_path(), |f| {
                f.old_path.as_deref().unwrap_or(f.path.as_path())
            });
        for block in &del_file.blocks {
            deleted.push(Candidate {
                file_index: del_file.file_index,
                path,
                block,
            });
        }
    }

    (deleted, added)
}

fn collect_non_empty_changed_lines(file: &FileDiff) -> (HashSet<u32>, HashSet<u32>) {
    let mut removed = HashSet::new();
    let mut added = HashSet::new();
    for hunk in &file.hunks {
        for line in &hunk.lines {
            if line.content.trim().is_empty() {
                continue;
            }
            match line.kind {
                DiffLineKind::Removed => {
                    if let Some(old_no) = line.old_line_no {
                        removed.insert(old_no);
                    }
                }
                DiffLineKind::Added => {
                    if let Some(new_no) = line.new_line_no {
                        added.insert(new_no);
                    }
                }
                DiffLineKind::Context => {}
            }
        }
    }
    (removed, added)
}

fn block_covered_by_lines(
    block: &MoveBlock,
    changed_lines: &HashSet<u32>,
    min_lines: usize,
) -> bool {
    let mut total_non_empty = 0usize;
    let mut covered_non_empty = 0usize;
    for (idx, norm_line) in block.normalized_lines.iter().enumerate() {
        if norm_line.is_empty() {
            continue;
        }
        total_non_empty = total_non_empty.saturating_add(1);
        let line_no = block
            .span
            .start_line
            .saturating_add(u32::try_from(idx).unwrap_or(u32::MAX));
        if changed_lines.contains(&line_no) {
            covered_non_empty = covered_non_empty.saturating_add(1);
        }
    }

    // Require at least `min_lines` non-empty code lines so blank-line padding cannot bypass the floor.
    if total_non_empty < min_lines {
        return false;
    }

    covered_non_empty >= min_lines
        && covered_non_empty.saturating_mul(100) >= total_non_empty.saturating_mul(85)
}

/// Returns `true` when a `Type` container (`impl Foo { ... }`, `class Foo { ... }`, etc.) was
/// merely emptied or populated in place (e.g., `impl Foo { ... }` <-> `impl Foo {}`) rather than
/// genuinely deleted or added.
fn type_container_remains_in_place(
    block: &MoveBlock,
    ast_file: &AstFileDiff,
    file_diff: &FileDiff,
    is_before_side: bool,
) -> bool {
    if block.kind != MoveBlockKind::Type {
        return false;
    }
    let Some(name) = block.name.as_deref() else {
        return false;
    };

    if is_before_side {
        if ast_file
            .after
            .symbol_visibilities
            .iter()
            .any(|sym| sym.name == name && ast_file.hunks.spans_correspond(block.span, sym.span))
        {
            return true;
        }
    } else if let Some(before) = &ast_file.before {
        if before
            .symbol_visibilities
            .iter()
            .any(|sym| sym.name == name && ast_file.hunks.spans_correspond(sym.span, block.span))
        {
            return true;
        }
    }

    // Also handle containers like Rust `impl Foo {}` that are excluded from `symbol_visibilities`
    // and too short to appear in `move_blocks` on the counterpart side. Scope strictly to the
    // same contiguous non-context edit block so intra-file moves within a merged hunk are never
    // confused with in-place edits.
    let header_first_word = block
        .normalized_lines
        .first()
        .and_then(|line| line.split_whitespace().next())
        .unwrap_or("");
    if header_first_word.is_empty() {
        return false;
    }
    let opposite_kind = if is_before_side {
        DiffLineKind::Added
    } else {
        DiffLineKind::Removed
    };
    file_diff.hunks.iter().any(|hunk| {
        edit_block_contains_opposite_header(
            hunk,
            block.span,
            is_before_side,
            opposite_kind,
            header_first_word,
            name,
        )
    })
}

fn edit_block_contains_opposite_header(
    hunk: &Hunk,
    span: TextSpan,
    is_before_side: bool,
    opposite_kind: DiffLineKind,
    header_first_word: &str,
    name: &str,
) -> bool {
    let mut overlaps_local = false;
    let mut saw_opposite_header = false;

    for line in &hunk.lines {
        if line.kind == DiffLineKind::Context {
            if overlaps_local && saw_opposite_header {
                return true;
            }
            overlaps_local = false;
            saw_opposite_header = false;
            continue;
        }

        let local_line_no = if is_before_side {
            line.old_line_no
        } else {
            line.new_line_no
        };
        if local_line_no.is_some_and(|n| n >= span.start_line && n <= span.end_line) {
            overlaps_local = true;
        }

        if line.kind == opposite_kind {
            let trimmed = line.content.trim();
            if trimmed.starts_with(header_first_word)
                && trimmed
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|tok| tok == name)
            {
                saw_opposite_header = true;
            }
        }
    }

    overlaps_local && saw_opposite_header
}

fn match_candidates(
    deleted: &[Candidate<'_>],
    added: &[Candidate<'_>],
    ast_by_index: &HashMap<usize, &AstFileDiff>,
    similarity_threshold: f64,
) -> Vec<MatchedPair> {
    let mut claimed_del_spans: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
    let mut claimed_add_spans: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
    let mut matches = Vec::new();

    match_exact_candidates(
        deleted,
        added,
        ast_by_index,
        &mut claimed_del_spans,
        &mut claimed_add_spans,
        &mut matches,
    );
    match_modified_candidates(
        deleted,
        added,
        ast_by_index,
        similarity_threshold,
        &mut claimed_del_spans,
        &mut claimed_add_spans,
        &mut matches,
    );

    matches
}

fn match_exact_candidates(
    deleted: &[Candidate<'_>],
    added: &[Candidate<'_>],
    ast_by_index: &HashMap<usize, &AstFileDiff>,
    claimed_del_spans: &mut HashMap<usize, Vec<(usize, usize)>>,
    claimed_add_spans: &mut HashMap<usize, Vec<(usize, usize)>>,
    matches: &mut Vec<MatchedPair>,
) {
    let mut exact_candidates: Vec<(bool, usize, usize)> = Vec::new();
    let mut deleted_by_hash: HashMap<(&'static str, u128), Vec<usize>> = HashMap::new();
    for (d_idx, del) in deleted.iter().enumerate() {
        deleted_by_hash
            .entry((del.block.language_id, del.block.exact_hash))
            .or_default()
            .push(d_idx);
    }

    for (a_idx, add) in added.iter().enumerate() {
        if let Some(del_indices) =
            deleted_by_hash.get(&(add.block.language_id, add.block.exact_hash))
        {
            for &d_idx in del_indices {
                if !is_in_place_edit(&deleted[d_idx], add, ast_by_index) {
                    exact_candidates.push((true, d_idx, a_idx));
                }
            }
        }
        if let Some(body_hash) = add.block.body_exact_hash {
            if let Some(del_indices) = deleted_by_hash.get(&(add.block.language_id, body_hash)) {
                for &d_idx in del_indices {
                    if deleted[d_idx].block.kind == MoveBlockKind::StatementBlock
                        && !is_in_place_edit(&deleted[d_idx], add, ast_by_index)
                    {
                        exact_candidates.push((false, d_idx, a_idx));
                    }
                }
            }
        }
    }

    exact_candidates.sort_by_key(|&(is_full_exact, d_idx, a_idx)| {
        let del = &deleted[d_idx];
        let add = &added[a_idx];
        let same_kind = del.block.kind == add.block.kind;
        let same_name = del.block.name.is_some() && del.block.name == add.block.name;
        let same_file = del.file_index == add.file_index;
        (
            Reverse(is_full_exact),
            Reverse(add.block.token_count.max(del.block.token_count)),
            Reverse(same_kind),
            Reverse(same_name),
            Reverse(same_file),
            Reverse(add.block.line_count),
            del.file_index,
            del.block.span.start_line,
            add.file_index,
            add.block.span.start_line,
        )
    });

    for (is_full_exact, d_idx, a_idx) in exact_candidates {
        let del = &deleted[d_idx];
        let add = &added[a_idx];
        if overlaps_claimed(claimed_del_spans, del.file_index, del.block.span)
            || overlaps_claimed(claimed_add_spans, add.file_index, add.block.span)
        {
            continue;
        }
        claim_span(claimed_del_spans, del.file_index, del.block.span);
        claim_span(claimed_add_spans, add.file_index, add.block.span);

        if is_full_exact {
            matches.push(MatchedPair {
                del_idx: d_idx,
                add_idx: a_idx,
                kind: MoveKind::Exact,
                similarity_bps: 10_000,
                delta: exact_move_delta(del.block, add.block),
            });
        } else {
            let mut delta = compute_move_line_delta(
                &del.block.normalized_lines,
                del.block.span.start_line,
                &add.block.normalized_lines,
                add.block.span.start_line,
            );
            delta.edited_lines = delta.edited_lines.max(1);
            let sim_bps = ratio_to_bps(token_similarity_with_floor(
                &del.block.similarity_tokens,
                &add.block.similarity_tokens,
                0.0,
            ));
            matches.push(MatchedPair {
                del_idx: d_idx,
                add_idx: a_idx,
                kind: MoveKind::Modified,
                similarity_bps: sim_bps.min(9999),
                delta,
            });
        }
    }
}

/// Maximum number of top-ranked deleted candidates scored per added block during fuzzy move
/// matching after inverted-index pre-filtering, guaranteeing bounded latency on huge refactors.
const MAX_FUZZY_CANDIDATES_PER_ADDED: usize = 64;

fn match_modified_candidates(
    deleted: &[Candidate<'_>],
    added: &[Candidate<'_>],
    ast_by_index: &HashMap<usize, &AstFileDiff>,
    similarity_threshold: f64,
    claimed_del_spans: &mut HashMap<usize, Vec<(usize, usize)>>,
    claimed_add_spans: &mut HashMap<usize, Vec<(usize, usize)>>,
    matches: &mut Vec<MatchedPair>,
) {
    // Inverted index per language: distinctive token hash -> deleted candidate indices.
    let mut del_token_index: HashMap<&'static str, HashMap<u64, Vec<usize>>> = HashMap::new();
    for (d_idx, del) in deleted.iter().enumerate() {
        if overlaps_claimed(claimed_del_spans, del.file_index, del.block.span)
            || del.block.distinctive_tokens.is_empty()
        {
            continue;
        }
        let lang_index = del_token_index.entry(del.block.language_id).or_default();
        for &tok in &del.block.distinctive_tokens {
            lang_index.entry(tok).or_default().push(d_idx);
        }
    }

    let mut fuzzy_candidates: Vec<(u16, usize, usize)> = Vec::new();
    let mut shared_counts: HashMap<usize, usize> = HashMap::new();
    let mut shortlisted: Vec<(u16, usize)> = Vec::new();

    for (a_idx, add) in added.iter().enumerate() {
        if overlaps_claimed(claimed_add_spans, add.file_index, add.block.span)
            || add.block.distinctive_tokens.is_empty()
        {
            continue;
        }
        let Some(lang_index) = del_token_index.get(add.block.language_id) else {
            continue;
        };

        shared_counts.clear();
        for &tok in &add.block.distinctive_tokens {
            if let Some(postings) = lang_index.get(&tok) {
                for &d_idx in postings {
                    *shared_counts.entry(d_idx).or_insert(0) += 1;
                }
            }
        }

        shortlisted.clear();
        let add_distinct_len = add.block.distinctive_tokens.len();
        for (&d_idx, &shared) in &shared_counts {
            let del = &deleted[d_idx];
            let denom = add_distinct_len.saturating_add(del.block.distinctive_tokens.len());
            #[expect(
                clippy::cast_precision_loss,
                reason = "Distinctive token counts are well below f64's exact integer range"
            )]
            let distinct_ratio = (shared.saturating_mul(2) as f64) / (denom.max(1) as f64);
            if distinct_ratio >= DEFAULT_MIN_DISTINCTIVE_OVERLAP
                && !is_in_place_edit(del, add, ast_by_index)
            {
                shortlisted.push((ratio_to_bps(distinct_ratio), d_idx));
            }
        }

        if shortlisted.len() > MAX_FUZZY_CANDIDATES_PER_ADDED {
            shortlisted.sort_by_key(|&(distinct_bps, d_idx)| (Reverse(distinct_bps), d_idx));
            shortlisted.truncate(MAX_FUZZY_CANDIDATES_PER_ADDED);
        }

        for &(_, d_idx) in &shortlisted {
            let del = &deleted[d_idx];
            if let Some(sim_bps) = score_modified_pair(del.block, add.block, similarity_threshold) {
                fuzzy_candidates.push((sim_bps, d_idx, a_idx));
            }
        }
    }

    fuzzy_candidates.sort_by_key(|&(sim_bps, d_idx, a_idx)| {
        let del = &deleted[d_idx];
        let add = &added[a_idx];
        let same_name = del.block.name.is_some() && del.block.name == add.block.name;
        let same_kind = del.block.kind == add.block.kind;
        (
            Reverse(sim_bps),
            Reverse(same_name),
            Reverse(same_kind),
            Reverse(add.block.token_count.max(del.block.token_count)),
            del.file_index,
            del.block.span.start_line,
            add.file_index,
            add.block.span.start_line,
        )
    });

    for (sim_bps, d_idx, a_idx) in fuzzy_candidates {
        let del = &deleted[d_idx];
        let add = &added[a_idx];
        if overlaps_claimed(claimed_del_spans, del.file_index, del.block.span)
            || overlaps_claimed(claimed_add_spans, add.file_index, add.block.span)
        {
            continue;
        }
        claim_span(claimed_del_spans, del.file_index, del.block.span);
        claim_span(claimed_add_spans, add.file_index, add.block.span);

        let mut delta = compute_move_line_delta(
            &del.block.normalized_lines,
            del.block.span.start_line,
            &add.block.normalized_lines,
            add.block.span.start_line,
        );
        delta.edited_lines = delta.edited_lines.max(1);

        matches.push(MatchedPair {
            del_idx: d_idx,
            add_idx: a_idx,
            kind: MoveKind::Modified,
            similarity_bps: sim_bps.min(9999),
            delta,
        });
    }
}

fn score_modified_pair(del: &MoveBlock, add: &MoveBlock, similarity_threshold: f64) -> Option<u16> {
    if del.distinctive_tokens.is_empty() && add.distinctive_tokens.is_empty() {
        return None;
    }
    let distinct = distinctive_token_overlap(&del.distinctive_tokens, &add.distinctive_tokens);
    if distinct < DEFAULT_MIN_DISTINCTIVE_OVERLAP {
        return None;
    }

    let mut best_sim = token_similarity_with_floor(
        &del.similarity_tokens,
        &add.similarity_tokens,
        similarity_threshold,
    );

    // Allow matching a deleted compound statement block against a newly extracted function's body.
    if del.kind == MoveBlockKind::StatementBlock && add.kind == MoveBlockKind::Function {
        if let Some(body_tokens) = &add.body_similarity_tokens {
            let body_sim = token_similarity_with_floor(
                &del.similarity_tokens,
                body_tokens,
                similarity_threshold,
            );
            if body_sim > best_sim {
                best_sim = body_sim;
            }
        }
    }

    (best_sim >= similarity_threshold).then(|| ratio_to_bps(best_sim))
}

fn is_in_place_edit(
    del: &Candidate<'_>,
    add: &Candidate<'_>,
    ast_by_index: &HashMap<usize, &AstFileDiff>,
) -> bool {
    if del.file_index != add.file_index {
        return false;
    }
    ast_by_index
        .get(&del.file_index)
        .is_some_and(|af| af.hunks.spans_correspond(del.block.span, add.block.span))
}

fn overlaps_claimed(
    claimed: &HashMap<usize, Vec<(usize, usize)>>,
    file_index: usize,
    span: TextSpan,
) -> bool {
    claimed.get(&file_index).is_some_and(|spans| {
        spans
            .iter()
            .any(|&(start, end)| span.start_byte < end && span.end_byte > start)
    })
}

fn claim_span(
    claimed: &mut HashMap<usize, Vec<(usize, usize)>>,
    file_index: usize,
    span: TextSpan,
) {
    claimed
        .entry(file_index)
        .or_default()
        .push((span.start_byte, span.end_byte));
}

fn exact_move_delta(del: &MoveBlock, add: &MoveBlock) -> MoveLineDelta {
    let unchanged_source_lines = (del.span.start_line..=del.span.end_line).collect();
    let unchanged_target_lines = (add.span.start_line..=add.span.end_line).collect();
    MoveLineDelta {
        edited_lines: 0,
        unchanged_source_lines,
        unchanged_target_lines,
        edited_source_lines: Vec::new(),
        edited_target_lines: Vec::new(),
    }
}

fn build_moved_code_analysis(
    diff: &DiffSet,
    deleted: &[Candidate<'_>],
    added: &[Candidate<'_>],
    matches: Vec<MatchedPair>,
) -> MovedCodeAnalysis {
    let mut moved_blocks = Vec::with_capacity(matches.len());
    let mut hunk_provenance: HashMap<HunkId, Vec<HunkMoveProvenance>> = HashMap::new();

    for matched in matches {
        attach_match_provenance(
            diff,
            &deleted[matched.del_idx],
            &added[matched.add_idx],
            &matched,
            &mut moved_blocks,
            &mut hunk_provenance,
        );
    }

    moved_blocks.sort_by(|a, b| {
        a.target_path
            .cmp(&b.target_path)
            .then_with(|| a.target_line_start.cmp(&b.target_line_start))
            .then_with(|| a.source_path.cmp(&b.source_path))
            .then_with(|| a.source_line_start.cmp(&b.source_line_start))
    });

    for entries in hunk_provenance.values_mut() {
        entries.sort_by(|a, b| {
            a.direction
                .cmp(&b.direction)
                .then_with(|| a.local_line_start.cmp(&b.local_line_start))
                .then_with(|| a.counterpart_path.cmp(&b.counterpart_path))
                .then_with(|| a.counterpart_line_start.cmp(&b.counterpart_line_start))
        });
    }

    let mut pure_exact_move_hunks = HashSet::new();
    for file in &diff.files {
        for hunk in &file.hunks {
            if let Some(entries) = hunk_provenance.get(&hunk.id) {
                if is_hunk_pure_exact_move(hunk, entries) {
                    pure_exact_move_hunks.insert(hunk.id.clone());
                }
            }
        }
    }

    MovedCodeAnalysis {
        moved_blocks,
        hunk_provenance,
        pure_exact_move_hunks,
    }
}

fn attach_match_provenance(
    diff: &DiffSet,
    del: &Candidate<'_>,
    add: &Candidate<'_>,
    matched: &MatchedPair,
    moved_blocks: &mut Vec<MovedBlockRecord>,
    hunk_provenance: &mut HashMap<HunkId, Vec<HunkMoveProvenance>>,
) {
    let block_kind = MovedBlockKind::from(add.block.kind);
    let symbol_name = add.block.name.clone().or_else(|| del.block.name.clone());
    let is_cross_file = del.file_index != add.file_index;

    moved_blocks.push(MovedBlockRecord {
        kind: matched.kind,
        block_kind,
        is_cross_file,
        symbol_name: symbol_name.clone(),
        source_path: del.path.to_path_buf(),
        source_line_start: del.block.span.start_line,
        source_line_end: del.block.span.end_line,
        target_path: add.path.to_path_buf(),
        target_line_start: add.block.span.start_line,
        target_line_end: add.block.span.end_line,
        similarity_bps: matched.similarity_bps,
        edited_lines: matched.delta.edited_lines,
    });

    if let Some(target_file) = diff.files.get(add.file_index) {
        for hunk in &target_file.hunks {
            if hunk_overlaps_added_span(hunk, add.block.span) {
                hunk_provenance
                    .entry(hunk.id.clone())
                    .or_default()
                    .push(HunkMoveProvenance {
                        direction: MoveDirection::MovedFrom,
                        kind: matched.kind,
                        block_kind,
                        counterpart_path: del.path.to_path_buf(),
                        counterpart_line_start: del.block.span.start_line,
                        counterpart_line_end: del.block.span.end_line,
                        local_line_start: add.block.span.start_line,
                        local_line_end: add.block.span.end_line,
                        symbol_name: symbol_name.clone(),
                        similarity_bps: matched.similarity_bps,
                        edited_lines: matched.delta.edited_lines,
                        unchanged_local_lines: matched.delta.unchanged_target_lines.clone(),
                        edited_local_lines: matched.delta.edited_target_lines.clone(),
                    });
            }
        }
    }

    if let Some(source_file) = diff.files.get(del.file_index) {
        for hunk in &source_file.hunks {
            if hunk_overlaps_removed_span(hunk, del.block.span) {
                hunk_provenance
                    .entry(hunk.id.clone())
                    .or_default()
                    .push(HunkMoveProvenance {
                        direction: MoveDirection::MovedTo,
                        kind: matched.kind,
                        block_kind,
                        counterpart_path: add.path.to_path_buf(),
                        counterpart_line_start: add.block.span.start_line,
                        counterpart_line_end: add.block.span.end_line,
                        local_line_start: del.block.span.start_line,
                        local_line_end: del.block.span.end_line,
                        symbol_name: symbol_name.clone(),
                        similarity_bps: matched.similarity_bps,
                        edited_lines: matched.delta.edited_lines,
                        unchanged_local_lines: matched.delta.unchanged_source_lines.clone(),
                        edited_local_lines: matched.delta.edited_source_lines.clone(),
                    });
            }
        }
    }
}

fn hunk_overlaps_added_span(hunk: &Hunk, span: TextSpan) -> bool {
    hunk.lines.iter().any(|line| {
        line.kind == DiffLineKind::Added
            && !line.content.trim().is_empty()
            && line
                .new_line_no
                .is_some_and(|ln| ln >= span.start_line && ln <= span.end_line)
    })
}

fn hunk_overlaps_removed_span(hunk: &Hunk, span: TextSpan) -> bool {
    hunk.lines.iter().any(|line| {
        line.kind == DiffLineKind::Removed
            && !line.content.trim().is_empty()
            && line
                .old_line_no
                .is_some_and(|ln| ln >= span.start_line && ln <= span.end_line)
    })
}

/// Returns `true` when every non-blank added/removed line in `hunk` is covered by an exact
/// (`MoveKind::Exact`) moved block, with at least one non-blank changed line covered.
fn is_hunk_pure_exact_move(hunk: &Hunk, provenance: &[HunkMoveProvenance]) -> bool {
    let mut saw_changed_line = false;

    for line in &hunk.lines {
        if line.content.trim().is_empty() {
            continue;
        }
        match line.kind {
            DiffLineKind::Added => {
                saw_changed_line = true;
                let covered = line.new_line_no.is_some_and(|ln| {
                    provenance.iter().any(|p| {
                        p.direction == MoveDirection::MovedFrom
                            && p.kind == MoveKind::Exact
                            && ln >= p.local_line_start
                            && ln <= p.local_line_end
                    })
                });
                if !covered {
                    return false;
                }
            }
            DiffLineKind::Removed => {
                saw_changed_line = true;
                let covered = line.old_line_no.is_some_and(|ln| {
                    provenance.iter().any(|p| {
                        p.direction == MoveDirection::MovedTo
                            && p.kind == MoveKind::Exact
                            && ln >= p.local_line_start
                            && ln <= p.local_line_end
                    })
                });
                if !covered {
                    return false;
                }
            }
            DiffLineKind::Context => {}
        }
    }

    saw_changed_line
}

fn ratio_to_bps(ratio: f64) -> u16 {
    let clamped = if ratio.is_finite() {
        ratio.clamp(0.0, 1.0)
    } else {
        0.0
    };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped is guaranteed finite and in 0.0..=1.0 so (clamped * 10_000.0).round() is always in 0..=10000"
    )]
    let bps = (clamped * 10_000.0).round() as u16;
    bps.min(10_000)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{HunkMoveProvenance, MoveDirection, MoveKind, MovedBlockKind};

    #[test]
    fn badge_label_formats_unchanged_and_edited_variants() {
        let exact = HunkMoveProvenance {
            direction: MoveDirection::MovedFrom,
            kind: MoveKind::Exact,
            block_kind: MovedBlockKind::Function,
            counterpart_path: PathBuf::from("src/old.rs"),
            counterpart_line_start: 42,
            counterpart_line_end: 88,
            local_line_start: 10,
            local_line_end: 56,
            symbol_name: Some("compute_tax".to_owned()),
            similarity_bps: 10_000,
            edited_lines: 0,
            unchanged_local_lines: Vec::new(),
            edited_local_lines: Vec::new(),
        };
        assert_eq!(
            exact.badge_label(),
            "Moved from src/old.rs:L42-L88 (unchanged)"
        );

        let modified_many = HunkMoveProvenance {
            kind: MoveKind::Modified,
            edited_lines: 3,
            ..exact.clone()
        };
        assert_eq!(
            modified_many.badge_label(),
            "Moved from src/old.rs:L42-L88 (3 lines edited)"
        );

        let modified_one = HunkMoveProvenance {
            direction: MoveDirection::MovedTo,
            kind: MoveKind::Modified,
            counterpart_path: PathBuf::from("src/new.rs"),
            counterpart_line_start: 10,
            counterpart_line_end: 56,
            edited_lines: 1,
            ..exact
        };
        assert_eq!(
            modified_one.badge_label(),
            "Moved to src/new.rs:L10-L56 (1 line edited)"
        );
    }
}
