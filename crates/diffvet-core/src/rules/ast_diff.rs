//! Reusable before/after Tree-sitter AST diff runner and hunk-line correlation.
//!
//! [`AstDiffRunner`] parses only modified/added supported files in a [`DiffSet`] once per
//! analysis pass, maps changed hunk line spans to before/after AST captures, and gracefully
//! skips unsupported extensions, missing contents, binary files, and syntax-broken inputs
//! without failing the analysis run.

use std::path::{Path, PathBuf};

use diffvet_langs::{
    AstAnalysisOptions, DEFAULT_MOVE_MIN_LINES, DEFAULT_MOVE_MIN_TOKENS, DiffEquivalenceOptions,
    FileAstAnalysis, FileHunkGrouping, GroupingDiffLine, GroupingHunkInput, GroupingLineKind,
    HunkAstKind, HunkGroupingOptions, HunkLineSpan, LangError, LanguageRegistry, MoveBlock,
    MoveFingerprintOptions, ParsedFile, TextSpan,
};

use crate::config::CompiledLanguageOverrides;
use crate::diff::{DiffLineKind, DiffSet, FileDiff, FileStatus, HunkId};

use super::helpers::is_test_file;
use super::heuristics::HeuristicRegistry;

/// Reason a file in a [`DiffSet`] was gracefully skipped by [`AstDiffRunner`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AstSkipReason {
    /// File is binary and cannot be parsed as source text.
    BinaryFile,
    /// File was deleted (no after-tree to analyze).
    DeletedFile,
    /// Modified/renamed file had no text hunks (pure rename or file-mode change).
    NoContentChanges,
    /// Before or after UTF-8 source contents were not attached to the [`FileDiff`].
    MissingContent,
    /// File extension/filename is not handled by any registered language pack.
    UnsupportedLanguage,
    /// Tree-sitter parser returned a hard parse/grammar error.
    ParseFailed,
    /// Tree-sitter syntax tree contained `ERROR`/`MISSING` nodes; skipped to avoid
    /// false positives from partial error recovery.
    SyntaxErrors,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EditBlock {
    old_range: Option<(u32, u32)>,
    new_range: Option<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HunkRange {
    old_start: u32,
    old_count: u32,
    new_start: u32,
    new_count: u32,
    id: HunkId,
    /// Sorted `(new_line_no, old_line_no)` pairs for unchanged context lines within this hunk.
    context_lines: Vec<(u32, u32)>,
    /// Contiguous non-context edit blocks (replacements, pure insertions, pure deletions).
    edit_blocks: Vec<EditBlock>,
}

/// Line-span correlation and before/after coordinate map built from a [`FileDiff`]'s hunks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HunkLineMap {
    is_new_file: bool,
    added_lines: Vec<(u32, HunkId)>,
    removed_lines: Vec<(u32, HunkId)>,
    hunks: Vec<HunkRange>,
}

impl HunkLineMap {
    /// Builds a [`HunkLineMap`] from all hunks in `file`.
    #[must_use]
    pub fn from_file(file: &FileDiff) -> Self {
        let mut added_lines = Vec::new();
        let mut removed_lines = Vec::new();
        let mut hunks = Vec::with_capacity(file.hunks.len());

        for hunk in &file.hunks {
            let mut context_lines = Vec::new();
            let mut edit_blocks = Vec::new();
            let mut cur_old: Option<(u32, u32)> = None;
            let mut cur_new: Option<(u32, u32)> = None;

            for line in &hunk.lines {
                match line.kind {
                    DiffLineKind::Added => {
                        if let Some(new_no) = line.new_line_no {
                            added_lines.push((new_no, hunk.id.clone()));
                            extend_range(&mut cur_new, new_no);
                        }
                    }
                    DiffLineKind::Removed => {
                        if let Some(old_no) = line.old_line_no {
                            removed_lines.push((old_no, hunk.id.clone()));
                            extend_range(&mut cur_old, old_no);
                        }
                    }
                    DiffLineKind::Context => {
                        if cur_old.is_some() || cur_new.is_some() {
                            edit_blocks.push(EditBlock {
                                old_range: cur_old.take(),
                                new_range: cur_new.take(),
                            });
                        }
                        if let (Some(new_no), Some(old_no)) = (line.new_line_no, line.old_line_no) {
                            context_lines.push((new_no, old_no));
                        }
                    }
                }
            }
            if cur_old.is_some() || cur_new.is_some() {
                edit_blocks.push(EditBlock {
                    old_range: cur_old,
                    new_range: cur_new,
                });
            }

            context_lines.sort_by_key(|&(new_no, _)| new_no);
            hunks.push(HunkRange {
                old_start: hunk.old_start,
                old_count: hunk.old_count,
                new_start: hunk.new_start,
                new_count: hunk.new_count,
                id: hunk.id.clone(),
                context_lines,
                edit_blocks,
            });
        }

        added_lines.sort_by_key(|&(line_no, _)| line_no);
        removed_lines.sort_by_key(|&(line_no, _)| line_no);
        hunks.sort_by_key(|h| h.new_start);

        Self {
            is_new_file: file.status == FileStatus::Added,
            added_lines,
            removed_lines,
            hunks,
        }
    }

    /// Returns `true` if any added line in the diff falls within `after_span` (1-based inclusive).
    #[must_use]
    pub fn overlaps_added(&self, after_span: TextSpan) -> bool {
        if self.is_new_file && self.added_lines.is_empty() {
            return true;
        }
        has_line_in_range(
            &self.added_lines,
            after_span.start_line,
            after_span.end_line,
        )
    }

    /// Returns the number of added diff lines falling within `after_span` (1-based inclusive).
    #[must_use]
    pub fn added_line_count(&self, after_span: TextSpan) -> usize {
        if self.is_new_file && self.added_lines.is_empty() {
            return after_span.line_count() as usize;
        }
        let start = self
            .added_lines
            .partition_point(|&(line_no, _)| line_no < after_span.start_line);
        let end = self
            .added_lines
            .partition_point(|&(line_no, _)| line_no <= after_span.end_line);
        end.saturating_sub(start)
    }

    /// Returns `true` if any removed line in the diff falls within `before_span` (1-based inclusive).
    #[must_use]
    pub fn overlaps_removed(&self, before_span: TextSpan) -> bool {
        has_line_in_range(
            &self.removed_lines,
            before_span.start_line,
            before_span.end_line,
        )
    }

    /// Collects all distinct [`HunkId`]s containing an added line within `after_span`
    /// (1-based inclusive) via binary search.
    pub fn collect_hunks_overlapping_added(
        &self,
        after_span: TextSpan,
        out: &mut std::collections::HashSet<HunkId>,
    ) {
        collect_hunks_in_range(
            &self.added_lines,
            after_span.start_line,
            after_span.end_line,
            out,
        );
    }

    /// Collects all distinct [`HunkId`]s containing a removed line within `before_span`
    /// (1-based inclusive) via binary search.
    pub fn collect_hunks_overlapping_removed(
        &self,
        before_span: TextSpan,
        out: &mut std::collections::HashSet<HunkId>,
    ) {
        collect_hunks_in_range(
            &self.removed_lines,
            before_span.start_line,
            before_span.end_line,
            out,
        );
    }

    /// Returns `true` if the AST construct spanning `after_span` (and optionally `before_span`)
    /// was touched by at least one added or removed diff line.
    #[must_use]
    pub fn is_modified(&self, before_span: Option<TextSpan>, after_span: TextSpan) -> bool {
        self.overlaps_added(after_span)
            || before_span.is_some_and(|before| self.overlaps_removed(before))
    }

    /// Finds the most specific [`HunkId`] covering a change spanning `after_span` (and
    /// optionally `before_span` for deletion-only edits).
    #[must_use]
    pub fn hunk_for_change(
        &self,
        before_span: Option<TextSpan>,
        after_span: TextSpan,
    ) -> Option<HunkId> {
        if let Some(id) = first_hunk_in_range(
            &self.added_lines,
            after_span.start_line,
            after_span.end_line,
        ) {
            return Some(id);
        }

        if let Some(before) = before_span {
            if let Some(id) =
                first_hunk_in_range(&self.removed_lines, before.start_line, before.end_line)
            {
                return Some(id);
            }
        }

        self.hunks.iter().find_map(|hunk| {
            let new_end = hunk
                .new_start
                .saturating_add(hunk.new_count.saturating_sub(1));
            if hunk.new_count > 0
                && after_span.start_line <= new_end
                && after_span.end_line >= hunk.new_start
            {
                Some(hunk.id.clone())
            } else {
                None
            }
        })
    }

    /// Maps a 1-based line number in the `after` file back to its approximate corresponding
    /// 1-based line number in the `before` file using cumulative hunk line deltas.
    #[must_use]
    pub fn map_new_line_to_old(&self, new_line: u32) -> u32 {
        let mut delta: i64 = 0;

        for hunk in &self.hunks {
            if hunk.new_count == 0 {
                if new_line <= hunk.new_start {
                    return apply_signed_delta(new_line, delta);
                }
                delta += i64::from(hunk.old_count);
                continue;
            }

            let hunk_new_end = hunk
                .new_start
                .saturating_add(hunk.new_count.saturating_sub(1));

            if new_line < hunk.new_start {
                return apply_signed_delta(new_line, delta);
            }

            if new_line <= hunk_new_end {
                if let Ok(idx) = hunk
                    .context_lines
                    .binary_search_by_key(&new_line, |&(n, _)| n)
                {
                    return hunk.context_lines[idx].1;
                }
                if let Some((old_s, _)) = hunk.edit_blocks.iter().find_map(|block| {
                    let (ns, ne) = block.new_range?;
                    (new_line >= ns && new_line <= ne).then_some(block.old_range)?
                }) {
                    return old_s;
                }
                return apply_signed_delta(new_line, delta);
            }

            delta += i64::from(hunk.old_count) - i64::from(hunk.new_count);
        }

        apply_signed_delta(new_line, delta)
    }

    /// Returns `true` when `after_span` genuinely corresponds to `before_span` across the
    /// diff—either via unchanged/context lines that map into `before_span`, or via an
    /// in-place replacement block whose removed lines overlap `before_span`.
    ///
    /// Pure insertions (added lines with no paired removed lines or unchanged context lines)
    /// return `false` so newly added constructs inside a hunk never falsely match unrelated
    /// pre-existing constructs.
    #[must_use]
    pub fn spans_correspond(&self, before_span: TextSpan, after_span: TextSpan) -> bool {
        let (a_start, a_end) = (after_span.start_line, after_span.end_line);
        let (b_start, b_end) = (before_span.start_line, before_span.end_line);
        let mut cursor_new = 1u32;
        let mut delta: i64 = 0;

        for hunk in &self.hunks {
            if hunk.new_count == 0 {
                // Pure deletion hunk immediately after `hunk.new_start`.
                let gap_end = hunk.new_start;
                if unchanged_gap_overlaps(
                    cursor_new, gap_end, a_start, a_end, b_start, b_end, delta,
                ) {
                    return true;
                }
                cursor_new = hunk.new_start.saturating_add(1);
                delta += i64::from(hunk.old_count);
                continue;
            }

            if hunk.new_start > cursor_new {
                let gap_end = hunk.new_start.saturating_sub(1);
                if unchanged_gap_overlaps(
                    cursor_new, gap_end, a_start, a_end, b_start, b_end, delta,
                ) {
                    return true;
                }
            }

            let hunk_new_end = hunk
                .new_start
                .saturating_add(hunk.new_count.saturating_sub(1));
            if a_start <= hunk_new_end && a_end >= hunk.new_start {
                let ctx_idx = hunk
                    .context_lines
                    .partition_point(|&(new_no, _)| new_no < a_start);
                for &(new_no, old_no) in &hunk.context_lines[ctx_idx..] {
                    if new_no > a_end {
                        break;
                    }
                    if old_no >= b_start && old_no <= b_end {
                        return true;
                    }
                }

                for block in &hunk.edit_blocks {
                    if let (Some((old_s, old_e)), Some((new_s, new_e))) =
                        (block.old_range, block.new_range)
                    {
                        if new_s <= a_end && new_e >= a_start && old_s <= b_end && old_e >= b_start
                        {
                            return true;
                        }
                    }
                }
            }

            cursor_new = hunk_new_end.saturating_add(1);
            delta += i64::from(hunk.old_count) - i64::from(hunk.new_count);
        }

        unchanged_gap_overlaps(cursor_new, u32::MAX, a_start, a_end, b_start, b_end, delta)
    }
}

/// Before/after parsed AST summary and hunk map for a single supported changed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AstFileDiff {
    /// Index of this file in [`DiffSet::files`].
    pub file_index: usize,
    /// Repository-relative current path of the file.
    pub path: PathBuf,
    /// File change status (`Added`, `Modified`, or `Renamed`).
    pub status: FileStatus,
    /// Canonical language pack identifier (e.g., `"rust"`, `"csharp"`, `"typescript"`).
    pub language_id: &'static str,
    /// Parsed AST summary for the before-file content (`None` for newly added files).
    pub before: Option<FileAstAnalysis>,
    /// Parsed AST summary for the after-file content.
    pub after: FileAstAnalysis,
    /// Hunk line-span correlation and coordinate mapping.
    pub hunks: HunkLineMap,
    /// Per-hunk semantic AST classifications (`FormattingOnly`, `ImportOnly`, `SemanticChange`)
    /// computed when both `before` and `after` parsed cleanly without syntax errors.
    pub hunk_ast_kinds: Vec<(HunkId, HunkAstKind)>,
    /// AST-aware slider boundary shifts, collapsible re-indented interior blocks, and
    /// orphan-delimiter hunk grouping metadata computed when both trees parsed cleanly.
    pub hunk_grouping: FileHunkGrouping,
    /// Normalized AST move-candidate blocks extracted from the before-file (empty for newly added files).
    pub before_move_blocks: Vec<MoveBlock>,
    /// Normalized AST move-candidate blocks extracted from the after-file.
    pub after_move_blocks: Vec<MoveBlock>,
}

impl AstFileDiff {
    /// Looks up the precomputed [`HunkAstKind`] for `hunk_id`, if both before and after trees
    /// were parsed cleanly.
    #[must_use]
    pub fn hunk_ast_kind(&self, hunk_id: &HunkId) -> Option<HunkAstKind> {
        self.hunk_ast_kinds
            .iter()
            .find(|(id, _)| id == hunk_id)
            .map(|(_, kind)| *kind)
    }
}

/// Extracted before-side [`MoveBlock`]s for a [`FileStatus::Deleted`] file so cross-file moves
/// out of completely deleted files are detected without re-parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedFileMoveBlocks {
    /// Index of this deleted file in [`DiffSet::files`].
    pub file_index: usize,
    /// Repository-relative path of the deleted file.
    pub path: PathBuf,
    /// Canonical language pack identifier (e.g., `"rust"`, `"typescript"`).
    pub language_id: &'static str,
    /// Move-candidate blocks extracted from the deleted file's before-content.
    pub blocks: Vec<MoveBlock>,
}

/// Collection of before/after AST summaries produced by [`AstDiffRunner::run`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AstDiffSet {
    /// Successfully parsed before/after AST summaries in diff file order.
    pub files: Vec<AstFileDiff>,
    /// Files skipped gracefully during AST parsing, paired with their [`AstSkipReason`].
    pub skipped: Vec<(PathBuf, AstSkipReason)>,
    /// Move-candidate blocks extracted from completely deleted files (`FileStatus::Deleted`)
    /// whose before-content parsed cleanly.
    pub deleted_move_blocks: Vec<DeletedFileMoveBlocks>,
}

impl AstDiffSet {
    /// Looks up the [`AstFileDiff`] for `path`, if parsed.
    #[must_use]
    pub fn file_for_path(&self, path: &Path) -> Option<&AstFileDiff> {
        self.files.iter().find(|file| file.path == path)
    }

    /// Returns `true` if the diff modifies or adds any test file or any `@test_fn` scope
    /// (including inline test modules such as Rust `#[cfg(test)] mod tests`).
    #[must_use]
    pub fn diff_modifies_tests(&self, diff: &DiffSet, heuristics: &HeuristicRegistry) -> bool {
        if diff.files.iter().any(|file| {
            file.status != FileStatus::Deleted
                && is_test_file(&file.path, heuristics.language_for_path(&file.path))
        }) {
            return true;
        }

        self.files.iter().any(|ast_file| {
            ast_file
                .after
                .test_functions
                .iter()
                .any(|tf| ast_file.hunks.overlaps_added(tf.span))
                || ast_file.before.as_ref().is_some_and(|before| {
                    before
                        .test_functions
                        .iter()
                        .any(|tf| ast_file.hunks.overlaps_removed(tf.span))
                })
        })
    }
}

#[derive(Default)]
struct BeforeSideAnalysis {
    analysis: Option<FileAstAnalysis>,
    hunk_ast_kinds: Vec<(HunkId, HunkAstKind)>,
    hunk_grouping: FileHunkGrouping,
    move_blocks: Vec<MoveBlock>,
}

/// Reusable before/after Tree-sitter AST diff runner backed by a [`LanguageRegistry`].
#[derive(Debug, Clone, Copy)]
pub struct AstDiffRunner<'a> {
    registry: &'a LanguageRegistry,
    options: AstAnalysisOptions,
    equivalence_options: DiffEquivalenceOptions,
    grouping_options: HunkGroupingOptions,
    move_options: MoveFingerprintOptions,
    collect_move_blocks: bool,
    language_overrides: Option<&'a CompiledLanguageOverrides>,
}

impl<'a> AstDiffRunner<'a> {
    /// Creates an [`AstDiffRunner`] using default [`AstAnalysisOptions`].
    #[must_use]
    pub fn new(registry: &'a LanguageRegistry) -> Self {
        Self {
            registry,
            options: AstAnalysisOptions::default(),
            equivalence_options: DiffEquivalenceOptions::default(),
            grouping_options: HunkGroupingOptions::default(),
            move_options: MoveFingerprintOptions::default(),
            collect_move_blocks: true,
            language_overrides: None,
        }
    }

    /// Creates an [`AstDiffRunner`] with custom [`AstAnalysisOptions`] (such as configured
    /// duplicate-block `min_lines` and `min_tokens` thresholds).
    #[must_use]
    pub const fn with_options(registry: &'a LanguageRegistry, options: AstAnalysisOptions) -> Self {
        Self {
            registry,
            options,
            equivalence_options: DiffEquivalenceOptions {
                ignore_structured_data_key_order: false,
            },
            grouping_options: HunkGroupingOptions {
                group_delimiter_hunks: true,
                collapse_reindented_lines: true,
                refine_sliders: true,
            },
            move_options: MoveFingerprintOptions {
                min_lines: DEFAULT_MOVE_MIN_LINES,
                min_tokens: DEFAULT_MOVE_MIN_TOKENS,
            },
            collect_move_blocks: true,
            language_overrides: None,
        }
    }

    /// Overrides the [`MoveFingerprintOptions`] controlling moved/extracted block candidate sizes.
    #[must_use]
    pub const fn with_move_options(mut self, move_options: MoveFingerprintOptions) -> Self {
        self.move_options = move_options;
        self
    }

    /// Enables or disables move-block extraction (disable on smell-only passes that do not build
    /// an [`crate::AnalysisReport`]).
    #[must_use]
    pub const fn with_collect_move_blocks(mut self, collect_move_blocks: bool) -> Self {
        self.collect_move_blocks = collect_move_blocks;
        self
    }

    /// Overrides the [`DiffEquivalenceOptions`] controlling opt-in AST equivalence
    /// normalizations (such as structured-data key-order equivalence).
    #[must_use]
    pub const fn with_equivalence_options(
        mut self,
        equivalence_options: DiffEquivalenceOptions,
    ) -> Self {
        self.equivalence_options = equivalence_options;
        self
    }

    /// Overrides the [`HunkGroupingOptions`] controlling AST slider refinement, re-indented
    /// interior collapsing, and orphan-delimiter hunk grouping.
    #[must_use]
    pub const fn with_grouping_options(mut self, grouping_options: HunkGroupingOptions) -> Self {
        self.grouping_options = grouping_options;
        self
    }

    /// Attaches compiled `[languages.overrides]` glob mappings so matched paths resolve to
    /// their configured language pack before filename, extension, or shebang detection.
    #[must_use]
    pub const fn with_language_overrides(
        mut self,
        overrides: &'a CompiledLanguageOverrides,
    ) -> Self {
        self.language_overrides = Some(overrides);
        self
    }

    /// Parses all supported modified/added files in `diff` once per version (`before`/`after`)
    /// and returns a shared [`AstDiffSet`].
    ///
    /// Unsupported extensions, binary files, deleted files, missing contents, parse failures,
    /// and files with syntax errors are gracefully recorded in [`AstDiffSet::skipped`] without
    /// failing the run.
    #[must_use]
    pub fn run(&self, diff: &DiffSet) -> AstDiffSet {
        let mut parsed_files = Vec::new();
        let mut skipped = Vec::new();
        let mut deleted_move_blocks = Vec::new();

        for (file_index, file) in diff.files.iter().enumerate() {
            match self.analyze_file(file_index, file) {
                Ok(ast_file) => parsed_files.push(ast_file),
                Err(reason) => {
                    if self.collect_move_blocks && reason == AstSkipReason::DeletedFile {
                        if let Some(deleted) = self.extract_deleted_move_blocks(file_index, file) {
                            deleted_move_blocks.push(deleted);
                        }
                    }
                    skipped.push((file.path.clone(), reason));
                }
            }
        }

        AstDiffSet {
            files: parsed_files,
            skipped,
            deleted_move_blocks,
        }
    }

    fn extract_deleted_move_blocks(
        &self,
        file_index: usize,
        file: &FileDiff,
    ) -> Option<DeletedFileMoveBlocks> {
        let before_source = file.before_content_utf8()?;
        let path = file.old_path.as_deref().unwrap_or(file.path.as_path());
        let lang_override = self
            .language_overrides
            .and_then(|overrides| overrides.resolve(path));
        let parsed = self.parse_side(path, lang_override, before_source).ok()?;
        if parsed.has_syntax_errors() {
            return None;
        }
        let blocks = parsed.move_blocks(self.move_options);
        (!blocks.is_empty()).then(|| DeletedFileMoveBlocks {
            file_index,
            path: file.path.clone(),
            language_id: parsed.language_id(),
            blocks,
        })
    }

    fn analyze_file(
        &self,
        file_index: usize,
        file: &FileDiff,
    ) -> Result<AstFileDiff, AstSkipReason> {
        match file.status {
            FileStatus::Binary => return Err(AstSkipReason::BinaryFile),
            FileStatus::Deleted => return Err(AstSkipReason::DeletedFile),
            FileStatus::Modified | FileStatus::Renamed if file.hunks.is_empty() => {
                return Err(AstSkipReason::NoContentChanges);
            }
            FileStatus::Added | FileStatus::Modified | FileStatus::Renamed => {}
        }

        let after_override = self
            .language_overrides
            .and_then(|overrides| overrides.resolve(&file.path));

        let Some(after_source) = file.after_content_utf8() else {
            return if after_override.is_some() || self.registry.for_path(&file.path).is_some() {
                Err(AstSkipReason::MissingContent)
            } else {
                Err(AstSkipReason::UnsupportedLanguage)
            };
        };

        let after_parsed = self.parse_side(&file.path, after_override, after_source)?;

        if after_parsed.has_syntax_errors() {
            return Err(AstSkipReason::SyntaxErrors);
        }

        let before_side = if file.status == FileStatus::Added {
            BeforeSideAnalysis::default()
        } else if let Some(before_source) = file.before_content_utf8() {
            self.analyze_before_side(file, before_source, &after_parsed)?
        } else {
            BeforeSideAnalysis::default()
        };

        let language_id = after_parsed.language_id();
        let after = after_parsed.analyze(self.options);
        let after_move_blocks = if !self.collect_move_blocks {
            Vec::new()
        } else if file.status == FileStatus::Added {
            after_parsed.move_blocks(self.move_options)
        } else {
            let added_ranges = collect_changed_line_ranges(file, DiffLineKind::Added);
            after_parsed.move_blocks_in_ranges(self.move_options, &added_ranges)
        };
        let hunks = HunkLineMap::from_file(file);

        Ok(AstFileDiff {
            file_index,
            path: file.path.clone(),
            status: file.status,
            language_id,
            before: before_side.analysis,
            after,
            hunks,
            hunk_ast_kinds: before_side.hunk_ast_kinds,
            hunk_grouping: before_side.hunk_grouping,
            before_move_blocks: before_side.move_blocks,
            after_move_blocks,
        })
    }

    fn analyze_before_side(
        &self,
        file: &FileDiff,
        before_source: &str,
        after_parsed: &ParsedFile<'_>,
    ) -> Result<BeforeSideAnalysis, AstSkipReason> {
        let Some(before_parsed) =
            self.parse_before_side(file, before_source, after_parsed.language_id())?
        else {
            return Ok(BeforeSideAnalysis::default());
        };

        let hunk_spans: Vec<HunkLineSpan> = file
            .hunks
            .iter()
            .map(|hunk| {
                HunkLineSpan::from_counts(
                    hunk.old_start,
                    hunk.old_count,
                    hunk.new_start,
                    hunk.new_count,
                )
            })
            .collect();
        let kinds = before_parsed.classify_hunks_against_with_options(
            after_parsed,
            &hunk_spans,
            self.equivalence_options,
        );
        let hunk_ast_kinds = file
            .hunks
            .iter()
            .zip(kinds)
            .map(|(hunk, kind)| (hunk.id.clone(), kind))
            .collect();

        let hunk_grouping = compute_file_hunk_grouping(
            &before_parsed,
            after_parsed,
            file,
            &hunk_spans,
            self.grouping_options,
        );

        // Before-trees do not need duplicate-block fingerprints (duplicates are compared against
        // after-tree blocks across the diff and modified files), but do extract move blocks.
        let before_analysis = before_parsed.analyze(AstAnalysisOptions {
            collect_fingerprints: false,
            ..self.options
        });
        let move_blocks = if self.collect_move_blocks {
            let removed_ranges = collect_changed_line_ranges(file, DiffLineKind::Removed);
            before_parsed.move_blocks_in_ranges(self.move_options, &removed_ranges)
        } else {
            Vec::new()
        };

        Ok(BeforeSideAnalysis {
            analysis: Some(before_analysis),
            hunk_ast_kinds,
            hunk_grouping,
            move_blocks,
        })
    }

    fn parse_before_side<'src>(
        &self,
        file: &FileDiff,
        before_source: &'src str,
        after_language_id: &str,
    ) -> Result<Option<ParsedFile<'src>>, AstSkipReason>
    where
        'a: 'src,
    {
        let before_path = file.old_path.as_deref().unwrap_or(file.path.as_path());
        let before_override = self
            .language_overrides
            .and_then(|overrides| overrides.resolve(before_path));
        match self.parse_side(before_path, before_override, before_source) {
            Ok(parsed) => {
                if parsed.has_syntax_errors() {
                    return Err(AstSkipReason::SyntaxErrors);
                }
                Ok(Some(parsed))
            }
            Err(AstSkipReason::UnsupportedLanguage) => {
                // Handles both renames from an unsupported extension and existing
                // extensionless scripts that newly gained a `#!` shebang on the after-side.
                match self.registry.parse_with_id_for_path(
                    after_language_id,
                    before_path,
                    before_source,
                ) {
                    Ok(parsed) if !parsed.has_syntax_errors() => Ok(Some(parsed)),
                    _ => Ok(None),
                }
            }
            Err(reason) => Err(reason),
        }
    }

    fn parse_side<'src>(
        &self,
        path: &Path,
        language_override: Option<&str>,
        source: &'src str,
    ) -> Result<diffvet_langs::ParsedFile<'src>, AstSkipReason>
    where
        'a: 'src,
    {
        if let Some(language_id) = language_override {
            return self
                .registry
                .parse_with_id_for_path(language_id, path, source)
                .map_err(|err| match err {
                    LangError::UnsupportedLanguage { .. } => AstSkipReason::UnsupportedLanguage,
                    LangError::DuplicateLanguageId { .. }
                    | LangError::GrammarLoad { .. }
                    | LangError::ParseFailed { .. }
                    | LangError::QueryCompile { .. }
                    | LangError::MissingQuery { .. }
                    | _ => AstSkipReason::ParseFailed,
                });
        }

        self.registry
            .parse_for_path(path, source)
            .map_err(|_| AstSkipReason::ParseFailed)?
            .ok_or(AstSkipReason::UnsupportedLanguage)
    }
}

fn collect_changed_line_ranges(file: &FileDiff, target_kind: DiffLineKind) -> Vec<(u32, u32)> {
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for hunk in &file.hunks {
        let mut cur: Option<(u32, u32)> = None;
        for line in &hunk.lines {
            if line.kind != target_kind || line.content.trim().is_empty() {
                continue;
            }
            let line_no = match target_kind {
                DiffLineKind::Added => line.new_line_no,
                DiffLineKind::Removed => line.old_line_no,
                DiffLineKind::Context => None,
            };
            if let Some(ln) = line_no {
                match cur {
                    Some((start, end)) if ln <= end.saturating_add(1) => {
                        cur = Some((start.min(ln), end.max(ln)));
                    }
                    Some(prev) => {
                        ranges.push(prev);
                        cur = Some((ln, ln));
                    }
                    None => cur = Some((ln, ln)),
                }
            }
        }
        if let Some(range) = cur {
            ranges.push(range);
        }
    }
    ranges
}

fn compute_file_hunk_grouping(
    before_parsed: &diffvet_langs::ParsedFile<'_>,
    after_parsed: &diffvet_langs::ParsedFile<'_>,
    file: &FileDiff,
    hunk_spans: &[HunkLineSpan],
    options: HunkGroupingOptions,
) -> FileHunkGrouping {
    let grouping_lines: Vec<Vec<GroupingDiffLine<'_>>> = file
        .hunks
        .iter()
        .map(|hunk| {
            hunk.lines
                .iter()
                .map(|line| GroupingDiffLine {
                    kind: match line.kind {
                        DiffLineKind::Context => GroupingLineKind::Context,
                        DiffLineKind::Added => GroupingLineKind::Added,
                        DiffLineKind::Removed => GroupingLineKind::Removed,
                    },
                    old_line_no: line.old_line_no,
                    new_line_no: line.new_line_no,
                    content: line.content.as_str(),
                })
                .collect()
        })
        .collect();
    let grouping_inputs: Vec<GroupingHunkInput<'_>> = hunk_spans
        .iter()
        .zip(&grouping_lines)
        .map(|(span, lines)| GroupingHunkInput {
            old_lines: span.old_lines,
            new_lines: span.new_lines,
            lines: lines.as_slice(),
        })
        .collect();
    before_parsed.analyze_hunk_grouping_against(after_parsed, &grouping_inputs, options)
}

fn has_line_in_range(lines: &[(u32, HunkId)], start: u32, end: u32) -> bool {
    let idx = lines.partition_point(|&(line_no, _)| line_no < start);
    lines
        .get(idx)
        .is_some_and(|&(line_no, _)| line_no >= start && line_no <= end)
}

fn first_hunk_in_range(lines: &[(u32, HunkId)], start: u32, end: u32) -> Option<HunkId> {
    let idx = lines.partition_point(|&(line_no, _)| line_no < start);
    lines
        .get(idx)
        .filter(|&&(line_no, _)| line_no >= start && line_no <= end)
        .map(|(_, id)| id.clone())
}

fn collect_hunks_in_range(
    lines: &[(u32, HunkId)],
    start: u32,
    end: u32,
    out: &mut std::collections::HashSet<HunkId>,
) {
    let idx = lines.partition_point(|&(line_no, _)| line_no < start);
    for (line_no, id) in &lines[idx..] {
        if *line_no > end {
            break;
        }
        out.insert(id.clone());
    }
}

fn extend_range(slot: &mut Option<(u32, u32)>, line: u32) {
    match slot {
        Some((start, end)) => {
            *start = (*start).min(line);
            *end = (*end).max(line);
        }
        None => *slot = Some((line, line)),
    }
}

fn unchanged_gap_overlaps(
    gap_start: u32,
    gap_end: u32,
    a_start: u32,
    a_end: u32,
    b_start: u32,
    b_end: u32,
    delta: i64,
) -> bool {
    if gap_start > gap_end {
        return false;
    }
    let ov_start = a_start.max(gap_start);
    let ov_end = a_end.min(gap_end);
    if ov_start > ov_end {
        return false;
    }
    let old_start = apply_signed_delta(ov_start, delta);
    let old_end = apply_signed_delta(ov_end, delta).max(old_start);
    old_start <= b_end && old_end >= b_start
}

fn apply_signed_delta(line: u32, delta: i64) -> u32 {
    u32::try_from((i64::from(line) + delta).max(1)).unwrap_or(u32::MAX)
}
