//! Parsed Tree-sitter syntax tree wrappers, semantic capture execution, and enclosing-symbol lookup.

use std::collections::HashMap;
use std::ops::Range as ByteRange;

use tree_sitter::{Node, Point, Query, QueryCursor, StreamingIterator, Tree};

use crate::ast::{
    AstAnalysisOptions, BlockFingerprint, CatchBlockInfo, FileAstAnalysis, FunctionMetrics,
    SymbolVisibility, TestFunctionInfo, analyze_parsed_file, extract_block_fingerprints_only,
    extract_catch_blocks_only, extract_function_metrics_only, extract_symbol_visibilities_only,
    extract_test_functions_only,
};
use crate::diff::{
    DiffEquivalenceOptions, DiffTreeInput, HunkAstKind, HunkLineSpan, classify_hunks,
};
use crate::embedded::{EmbeddedSection, EmbeddedTree, SYNTHETIC_RAZOR_CLASS_NAME};
use crate::grouping::{
    FileHunkGrouping, GroupingHunkInput, HunkGroupingOptions, HunkSliderTrace,
    analyze_file_hunk_grouping, trace_file_hunk_sliders,
};
use crate::highlight::{
    HighlightSpan, LineHighlightSpan, extract_highlight_line_ranges, extract_highlight_spans,
};
use crate::moved::{MoveBlock, MoveFingerprintOptions, extract_move_blocks};
use crate::queries::{CaptureKind, SymbolKind};
use crate::structural::{
    StructuralDiff, StructuralDiffOptions, StructuralFallbackReason, diff_parsed_files,
};
use crate::support::{LanguageSemantics, LanguageTier};

/// 1-based line and byte span of an AST node within a source file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TextSpan {
    /// 1-based inclusive start line number.
    pub start_line: u32,
    /// 1-based inclusive end line number.
    pub end_line: u32,
    /// 0-based UTF-8 byte column offset on [`Self::start_line`].
    pub start_col: u32,
    /// 0-based UTF-8 byte column offset on [`Self::end_line`].
    pub end_col: u32,
    /// Inclusive UTF-8 start byte offset in the source buffer.
    pub start_byte: usize,
    /// Exclusive UTF-8 end byte offset in the source buffer.
    pub end_byte: usize,
}

impl TextSpan {
    /// Builds a [`TextSpan`] from a Tree-sitter AST node without source text context.
    ///
    /// Line numbers are converted from Tree-sitter's 0-based rows to 1-based line numbers
    /// matching unified diff line coordinates. When a node ends at column `0` of a subsequent
    /// line (for example, trailing-newline block or comment nodes), `end_line` is clamped
    /// to the preceding line and `end_col` remains `0` because the preceding line's length
    /// is unavailable; prefer [`Self::from_node_in_source`] when the source buffer is handy.
    #[must_use]
    pub fn from_node(node: Node<'_>) -> Self {
        Self::from_node_inner(node, None)
    }

    /// Builds a [`TextSpan`] from a Tree-sitter AST node using `source` to compute an exact
    /// `end_col` when a trailing-newline node's `end_line` is clamped to the preceding line.
    #[must_use]
    pub fn from_node_in_source(node: Node<'_>, source: &str) -> Self {
        Self::from_node_inner(node, Some(source))
    }

    fn from_node_inner(node: Node<'_>, source: Option<&str>) -> Self {
        let start = node.start_position();
        let end = node.end_position();

        let start_line = usize_to_u32_saturating(start.row.saturating_add(1));
        let clamped = end.row > start.row && end.column == 0;
        let end_row = if clamped { end.row - 1 } else { end.row };
        let end_line = usize_to_u32_saturating(end_row.saturating_add(1));
        let end_col = if clamped {
            source.map_or(0, |src| line_end_col_before_newline(src, node.end_byte()))
        } else {
            usize_to_u32_saturating(end.column)
        };

        Self {
            start_line,
            end_line,
            start_col: usize_to_u32_saturating(start.column),
            end_col,
            start_byte: node.start_byte(),
            end_byte: node.end_byte(),
        }
    }

    /// Returns `true` if the given 1-based line number falls within this span (inclusive).
    #[must_use]
    pub const fn contains_line(&self, line: u32) -> bool {
        line >= self.start_line && line <= self.end_line
    }

    /// Returns the number of lines spanned (at least 1 for valid spans).
    #[must_use]
    pub const fn line_count(&self) -> u32 {
        self.end_line
            .saturating_sub(self.start_line)
            .saturating_add(1)
    }

    /// Returns the byte length of this span.
    #[must_use]
    pub const fn byte_len(&self) -> usize {
        self.end_byte.saturating_sub(self.start_byte)
    }

    /// Slices the corresponding substring from the parsed source buffer.
    #[must_use]
    pub fn slice<'a>(&self, source: &'a str) -> Option<&'a str> {
        source.get(self.start_byte..self.end_byte)
    }
}

/// A standardized semantic capture matched by a language pack's `semantic.scm` query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticCapture {
    /// Semantic capture category (e.g., [`CaptureKind::CatchBlock`]).
    pub kind: CaptureKind,
    /// Line and byte span of the captured AST node.
    pub span: TextSpan,
    /// Grammar-specific Tree-sitter node kind (e.g., `"catch_clause"`).
    pub node_kind: &'static str,
}

impl SemanticCapture {
    /// Slices the captured source text from the parsed source buffer.
    #[must_use]
    pub fn text<'a>(&self, source: &'a str) -> Option<&'a str> {
        self.span.slice(source)
    }
}

/// An enclosing function or type symbol span extracted via `symbols.scm`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnclosingSymbol {
    /// Whether this symbol is a function/method or a type declaration.
    pub kind: SymbolKind,
    /// Extracted symbol name when available (e.g., `"process_order"` or `"OrderService"`).
    pub name: Option<String>,
    /// Line and byte span of the symbol definition.
    pub span: TextSpan,
    /// Grammar-specific Tree-sitter node kind (e.g., `"function_item"`, `"class_declaration"`).
    pub node_kind: &'static str,
}

impl EnclosingSymbol {
    /// Slices the symbol's full source text from the parsed source buffer.
    #[must_use]
    pub fn text<'a>(&self, source: &'a str) -> Option<&'a str> {
        self.span.slice(source)
    }
}

/// A parsed source file paired with its precompiled Tree-sitter queries.
///
/// Created via [`crate::LanguageRegistry::parse_for_path`] or
/// [`crate::LanguageRegistry::parse_with_id`] so callers can run multiple capture or
/// enclosing-symbol queries against a single parse tree without re-parsing.
#[derive(Debug)]
pub struct ParsedFile<'a> {
    language_id: &'static str,
    tier: LanguageTier,
    source: &'a str,
    tree: Tree,
    semantic_query: Option<&'a Query>,
    symbols_query: Option<&'a Query>,
    highlights_query: Option<&'a Query>,
    semantics: LanguageSemantics,
    embedded: Vec<EmbeddedTree<'a>>,
    host_highlights: Vec<HighlightSpan>,
    host_covered_spans: Option<Vec<ByteRange<usize>>>,
    host_comment_spans: Vec<ByteRange<usize>>,
    preserve_uncovered_blank_lines: bool,
}

impl<'a> ParsedFile<'a> {
    #[expect(
        clippy::too_many_arguments,
        reason = "Internal constructor receives precompiled optional queries, embedded trees, and metadata from LanguageRegistry"
    )]
    pub(crate) fn new(
        language_id: &'static str,
        tier: LanguageTier,
        source: &'a str,
        tree: Tree,
        semantic_query: Option<&'a Query>,
        symbols_query: Option<&'a Query>,
        highlights_query: Option<&'a Query>,
        semantics: LanguageSemantics,
        embedded: Vec<EmbeddedTree<'a>>,
        host_highlights: Vec<HighlightSpan>,
        host_covered_spans: Option<Vec<ByteRange<usize>>>,
        host_comment_spans: Vec<ByteRange<usize>>,
        preserve_uncovered_blank_lines: bool,
    ) -> Self {
        Self {
            language_id,
            tier,
            source,
            tree,
            semantic_query,
            symbols_query,
            highlights_query,
            semantics,
            embedded,
            host_highlights,
            host_covered_spans,
            host_comment_spans,
            preserve_uncovered_blank_lines,
        }
    }

    /// Returns metadata for all successfully parsed embedded sub-language sections inside this
    /// file (including bounded nested sections), ordered by source start offset.
    #[must_use]
    pub fn embedded_sections(&self) -> Vec<EmbeddedSection> {
        let mut sections = Vec::new();
        collect_embedded_sections(&self.embedded, &mut sections);
        sections.sort_by_key(|s| (s.span.start_byte, s.span.end_byte));
        sections
    }

    /// Returns the identifier of the language pack that parsed this file.
    #[must_use]
    pub const fn language_id(&self) -> &'static str {
        self.language_id
    }

    /// Returns the capability [`LanguageTier`] of the language pack that parsed this file.
    #[must_use]
    pub const fn tier(&self) -> LanguageTier {
        self.tier
    }

    /// Returns `true` if this language pack includes a compiled `semantic.scm` query.
    #[must_use]
    pub const fn has_semantic_query(&self) -> bool {
        self.semantic_query.is_some()
    }

    /// Returns `true` if this language pack includes a compiled `symbols.scm` query.
    #[must_use]
    pub const fn has_symbols_query(&self) -> bool {
        self.symbols_query.is_some()
    }

    /// Returns the declarative [`LanguageSemantics`] metadata of the language pack.
    #[must_use]
    pub const fn semantics(&self) -> LanguageSemantics {
        self.semantics
    }

    /// Returns `true` if the parsed syntax tree contains any Tree-sitter error or missing nodes.
    #[must_use]
    pub fn has_syntax_errors(&self) -> bool {
        self.tree.root_node().has_error()
    }

    /// Returns the original source text.
    #[must_use]
    pub const fn source(&self) -> &'a str {
        self.source
    }

    /// Returns the underlying Tree-sitter syntax tree.
    #[must_use]
    pub const fn tree(&self) -> &Tree {
        &self.tree
    }

    /// Returns the root AST node of the parsed tree.
    #[must_use]
    pub fn root_node(&self) -> Node<'_> {
        self.tree.root_node()
    }

    /// Executes the pack's `semantic.scm` query and returns all deduplicated captures
    /// sorted deterministically by source offset and capture kind.
    #[must_use]
    pub fn semantic_captures(&self) -> Vec<SemanticCapture> {
        self.collect_semantic_captures(None)
    }

    /// Executes `semantic.scm` and returns only captures matching `kind`.
    ///
    /// Callers inspecting multiple [`CaptureKind`] variants on the same file should prefer
    /// calling [`Self::semantic_captures`] once and partitioning the results in memory.
    #[must_use]
    pub fn captures_of(&self, kind: CaptureKind) -> Vec<SemanticCapture> {
        self.collect_semantic_captures(Some(kind))
    }

    fn collect_semantic_captures(&self, filter_kind: Option<CaptureKind>) -> Vec<SemanticCapture> {
        let mut captures = Vec::new();
        if self.tier.supports_semantic_analysis() {
            if let Some(semantic_query) = self.semantic_query {
                collect_tree_semantic_captures(
                    self.source,
                    self.tree.root_node(),
                    semantic_query,
                    filter_kind,
                    None,
                    &mut captures,
                );
            }
        }

        collect_embedded_semantic_captures(&self.embedded, self.source, filter_kind, &mut captures);

        captures.sort_by_key(|item| (item.span.start_byte, item.span.end_byte, item.kind));
        captures.dedup_by(|a, b| {
            a.kind == b.kind
                && a.span.start_byte == b.span.start_byte
                && a.span.end_byte == b.span.end_byte
        });

        captures
    }

    /// Extracts all function and type symbols in the file, ordered by source start offset.
    #[must_use]
    pub fn symbols(&self) -> Vec<EnclosingSymbol> {
        let mut symbols = self.collect_symbols(None);
        symbols.sort_by_key(|sym| (sym.span.start_byte, sym.span.end_byte, sym.kind));
        symbols
    }

    /// Returns all enclosing function and type symbols covering the 1-based `line`,
    /// ordered from **innermost to outermost**.
    ///
    /// Uses a line-bounded Tree-sitter query cursor so unrelated scopes are skipped before
    /// allocating symbol names. Returns an empty vector when `line` is `0` or lies outside
    /// every function/type scope.
    #[must_use]
    pub fn enclosing_symbols(&self, line: u32) -> Vec<EnclosingSymbol> {
        if line == 0 {
            return Vec::new();
        }

        let mut enclosing = self.collect_symbols(Some(line));
        enclosing.sort_by(|a, b| {
            a.span
                .byte_len()
                .cmp(&b.span.byte_len())
                .then_with(|| b.span.start_byte.cmp(&a.span.start_byte))
                .then_with(|| a.kind.cmp(&b.kind))
        });

        enclosing
    }

    fn collect_symbols(&self, line_filter: Option<u32>) -> Vec<EnclosingSymbol> {
        let mut symbols = Vec::new();
        if let Some(symbols_query) = self.symbols_query {
            collect_tree_symbols(
                self.source,
                self.tree.root_node(),
                symbols_query,
                line_filter,
                None,
                &mut symbols,
            );
        }

        collect_embedded_symbols(&self.embedded, self.source, line_filter, &mut symbols);

        dedup_symbols(&mut symbols);
        symbols
    }

    /// Returns the innermost enclosing function/method covering the 1-based `line`.
    #[must_use]
    pub fn enclosing_function(&self, line: u32) -> Option<EnclosingSymbol> {
        self.enclosing_symbols(line)
            .into_iter()
            .find(|symbol| symbol.kind == SymbolKind::Function)
    }

    /// Returns the innermost enclosing type (class, struct, interface, trait, impl, etc.)
    /// covering the 1-based `line`.
    #[must_use]
    pub fn enclosing_type(&self, line: u32) -> Option<EnclosingSymbol> {
        self.enclosing_symbols(line)
            .into_iter()
            .find(|symbol| symbol.kind == SymbolKind::Type)
    }

    /// Runs a single-pass Tier 2 AST extraction over this parsed file (including cleanly parsed
    /// executable embedded sub-language sections such as HTML/Vue/Svelte `<script>` and Razor
    /// `@code` blocks), producing test functions, catch blocks, symbol visibilities, function
    /// complexity metrics, and optional normalized block fingerprints.
    ///
    /// For [`LanguageTier::StructuredData`] packs without executable embedded programming regions,
    /// returns an empty [`FileAstAnalysis`] while preserving `language_id` and `has_syntax_errors`.
    #[must_use]
    pub fn analyze(&self, options: AstAnalysisOptions) -> FileAstAnalysis {
        let mut merged = if let (true, Some(semantic_query), Some(symbols_query)) = (
            self.tier.supports_semantic_analysis(),
            self.semantic_query,
            self.symbols_query,
        ) {
            analyze_parsed_file(
                self.language_id,
                self.source,
                self.tree.root_node(),
                semantic_query,
                symbols_query,
                self.semantics,
                options,
            )
        } else {
            FileAstAnalysis {
                language_id: self.language_id,
                has_syntax_errors: self.tree.root_node().has_error(),
                test_functions: Vec::new(),
                catch_blocks: Vec::new(),
                symbol_visibilities: Vec::new(),
                function_metrics: Vec::new(),
                block_fingerprints: Vec::new(),
            }
        };

        merge_embedded_analysis(&self.embedded, self.source, options, &mut merged);
        merged
    }

    /// Extracts all test functions and their direct assertion counts (including executable
    /// embedded sub-language sections).
    ///
    /// Callers needing multiple Tier 2 views on the same file should prefer [`Self::analyze`].
    #[must_use]
    pub fn test_functions(&self) -> Vec<TestFunctionInfo> {
        let mut out = if let (true, Some(semantic_query), Some(symbols_query)) = (
            self.tier.supports_semantic_analysis(),
            self.semantic_query,
            self.symbols_query,
        ) {
            extract_test_functions_only(
                self.source,
                self.tree.root_node(),
                semantic_query,
                symbols_query,
            )
        } else {
            Vec::new()
        };
        collect_embedded_test_functions(&self.embedded, self.source, &mut out);
        out
    }

    /// Extracts and classifies all `@catch_block` error handlers in this file (including
    /// executable embedded sub-language sections).
    ///
    /// Callers needing multiple Tier 2 views on the same file should prefer [`Self::analyze`].
    #[must_use]
    pub fn catch_blocks(&self) -> Vec<CatchBlockInfo> {
        let mut out = if let (true, Some(semantic_query)) =
            (self.tier.supports_semantic_analysis(), self.semantic_query)
        {
            extract_catch_blocks_only(
                self.source,
                self.tree.root_node(),
                semantic_query,
                self.semantics,
            )
        } else {
            Vec::new()
        };
        collect_embedded_catch_blocks(&self.embedded, self.source, &mut out);
        out
    }

    /// Extracts all declared symbols and their classified visibility tiers (including executable
    /// embedded sub-language sections).
    ///
    /// Callers needing multiple Tier 2 views on the same file should prefer [`Self::analyze`].
    #[must_use]
    pub fn symbol_visibilities(&self) -> Vec<SymbolVisibility> {
        let mut out = if let (true, Some(semantic_query), Some(symbols_query)) = (
            self.tier.supports_semantic_analysis(),
            self.semantic_query,
            self.symbols_query,
        ) {
            extract_symbol_visibilities_only(
                self.source,
                self.tree.root_node(),
                semantic_query,
                symbols_query,
                self.semantics,
            )
        } else {
            Vec::new()
        };
        collect_embedded_symbol_visibilities(&self.embedded, self.source, &mut out);
        out
    }

    /// Extracts structural complexity metrics (line count, nesting depth, cyclomatic complexity)
    /// for all `@function_def` nodes in this file (including executable embedded sections).
    ///
    /// Callers needing multiple Tier 2 views on the same file should prefer [`Self::analyze`].
    #[must_use]
    pub fn function_metrics(&self) -> Vec<FunctionMetrics> {
        let mut out = if let (true, Some(semantic_query), Some(symbols_query)) = (
            self.tier.supports_semantic_analysis(),
            self.semantic_query,
            self.symbols_query,
        ) {
            extract_function_metrics_only(
                self.source,
                self.tree.root_node(),
                semantic_query,
                symbols_query,
            )
        } else {
            Vec::new()
        };
        collect_embedded_function_metrics(&self.embedded, self.source, &mut out);
        out
    }

    /// Computes normalized AST/token fingerprints for functions and compound blocks meeting
    /// `min_lines` and `min_tokens` (including executable embedded sections).
    ///
    /// Callers needing multiple Tier 2 views on the same file should prefer [`Self::analyze`].
    #[must_use]
    pub fn block_fingerprints(&self, min_lines: usize, min_tokens: usize) -> Vec<BlockFingerprint> {
        let mut out = if let (true, Some(semantic_query), Some(symbols_query)) = (
            self.tier.supports_semantic_analysis(),
            self.semantic_query,
            self.symbols_query,
        ) {
            extract_block_fingerprints_only(
                self.language_id,
                self.source,
                self.tree.root_node(),
                semantic_query,
                symbols_query,
                min_lines,
                min_tokens,
            )
        } else {
            Vec::new()
        };
        collect_embedded_block_fingerprints(
            &self.embedded,
            self.source,
            min_lines,
            min_tokens,
            &mut out,
        );
        out
    }

    /// Returns `true` if this parsed file can produce syntax-highlighting spans (via host
    /// `highlights.scm`, lightweight host highlights, or any parsed embedded sub-language).
    #[must_use]
    pub fn has_highlights(&self) -> bool {
        self.highlights_query.is_some()
            || !self.host_highlights.is_empty()
            || has_embedded_highlights(&self.embedded)
    }

    /// Executes the pack's `highlights.scm` query over the full file, merges any embedded
    /// sub-language highlights, and returns sorted, non-overlapping [`HighlightSpan`]s.
    ///
    /// Returns an empty vector if neither the host pack nor any embedded pack defines highlights.
    #[must_use]
    pub fn highlight_spans(&self) -> Vec<HighlightSpan> {
        if !self.has_highlights() {
            return Vec::new();
        }
        extract_highlight_spans(
            self.source,
            self.tree.root_node(),
            self.highlights_query,
            &self.host_highlights,
            &self.embedded,
        )
    }

    /// Executes the pack's `highlights.scm` query (and any embedded sub-language highlights)
    /// restricted to the inclusive 1-based line `ranges` and projects each capture onto 0-based
    /// line-relative [`LineHighlightSpan`]s keyed by 1-based line number.
    ///
    /// Returns an empty map if neither the host pack nor any embedded pack defines highlights.
    #[must_use]
    pub fn highlight_line_ranges(
        &self,
        ranges: &[(u32, u32)],
    ) -> HashMap<u32, Vec<LineHighlightSpan>> {
        if !self.has_highlights() {
            return HashMap::new();
        }
        extract_highlight_line_ranges(
            self.source,
            self.tree.root_node(),
            self.highlights_query,
            &self.host_highlights,
            &self.embedded,
            ranges,
        )
    }

    /// Classifies each diff hunk in `hunks` by comparing this parsed file (`before`) against
    /// `after`, detecting formatting/whitespace-only, comment-only, and import-only edits
    /// without language-specific branches in downstream crates.
    #[must_use]
    pub fn classify_hunks_against(
        &self,
        after: &ParsedFile<'_>,
        hunks: &[HunkLineSpan],
    ) -> Vec<HunkAstKind> {
        self.classify_hunks_against_with_options(after, hunks, DiffEquivalenceOptions::default())
    }

    /// Classifies each diff hunk in `hunks` using explicit [`DiffEquivalenceOptions`] (such as
    /// opt-in structured-data key-order normalization).
    #[must_use]
    pub fn classify_hunks_against_with_options(
        &self,
        after: &ParsedFile<'_>,
        hunks: &[HunkLineSpan],
        options: DiffEquivalenceOptions,
    ) -> Vec<HunkAstKind> {
        let before_input = DiffTreeInput {
            source: self.source,
            root: self.tree.root_node(),
            semantics: self.semantics,
            embedded: &self.embedded,
            host_covered_spans: self.host_covered_spans.as_deref(),
            host_comment_spans: &self.host_comment_spans,
            preserve_uncovered_blank_lines: self.preserve_uncovered_blank_lines,
        };
        let after_input = DiffTreeInput {
            source: after.source,
            root: after.tree.root_node(),
            semantics: after.semantics,
            embedded: &after.embedded,
            host_covered_spans: after.host_covered_spans.as_deref(),
            host_comment_spans: &after.host_comment_spans,
            preserve_uncovered_blank_lines: after.preserve_uncovered_blank_lines,
        };
        classify_hunks(before_input, after_input, hunks, options)
    }

    /// Extracts normalized AST move fingerprints for qualifying functions, types, and
    /// substantial compound statement blocks in this parsed file.
    ///
    /// Returns an empty vector for [`LanguageTier::StructuredData`] packs or trees without
    /// semantic/symbol support.
    #[must_use]
    pub fn move_blocks(&self, options: MoveFingerprintOptions) -> Vec<MoveBlock> {
        if !self.tier.supports_semantic_analysis() {
            return Vec::new();
        }
        extract_move_blocks(
            self.language_id,
            self.source,
            self.tree.root_node(),
            self.semantic_query,
            self.symbols_query,
            self.semantics,
            options,
            None,
        )
    }

    /// Extracts normalized AST move fingerprints restricted to AST nodes overlapping at least
    /// one inclusive 1-based `(start_line, end_line)` range in `line_ranges`, avoiding
    /// tokenization work on untouched regions of large files.
    #[must_use]
    pub fn move_blocks_in_ranges(
        &self,
        options: MoveFingerprintOptions,
        line_ranges: &[(u32, u32)],
    ) -> Vec<MoveBlock> {
        if !self.tier.supports_semantic_analysis() || line_ranges.is_empty() {
            return Vec::new();
        }
        extract_move_blocks(
            self.language_id,
            self.source,
            self.tree.root_node(),
            self.semantic_query,
            self.symbols_query,
            self.semantics,
            options,
            Some(line_ranges),
        )
    }

    /// Runs AST-aware slider boundary refinement, re-indented unchanged-interior collapsing,
    /// and orphan-delimiter hunk grouping comparing this parsed file (`before`) against `after`.
    #[must_use]
    pub fn analyze_hunk_grouping_against(
        &self,
        after: &ParsedFile<'_>,
        hunks: &[GroupingHunkInput<'_>],
        options: HunkGroupingOptions,
    ) -> FileHunkGrouping {
        analyze_file_hunk_grouping(
            after.language_id,
            self.source,
            self.tree.root_node(),
            after.source,
            after.tree.root_node(),
            hunks,
            options,
        )
    }

    /// Runs read-only AST slider diagnostic tracing comparing this parsed file (`before`)
    /// against `after`, reporting why each changed-line run shifted, stayed at baseline, or was skipped.
    #[must_use]
    pub fn trace_hunk_sliders_against(
        &self,
        after: &ParsedFile<'_>,
        hunks: &[GroupingHunkInput<'_>],
    ) -> Vec<HunkSliderTrace> {
        trace_file_hunk_sliders(
            self.source,
            self.tree.root_node(),
            after.source,
            after.tree.root_node(),
            hunks,
        )
    }

    /// Computes an opt-in Difftastic-style structural Tree-diff comparing this parsed file
    /// (`before`) against `after`, enforcing strict `graph_limit`, `parse_error_limit`, and
    /// `max_file_bytes` safety valves.
    ///
    /// # Errors
    /// Returns [`StructuralFallbackReason`] when any configured safety limit is exceeded.
    pub fn structural_diff_against(
        &self,
        after: &ParsedFile<'_>,
        options: StructuralDiffOptions,
    ) -> Result<StructuralDiff, StructuralFallbackReason> {
        diff_parsed_files(self, after, options)
    }
}

fn collect_embedded_sections(embedded: &[EmbeddedTree<'_>], out: &mut Vec<EmbeddedSection>) {
    for sub in embedded {
        out.push(sub.to_section());
        if !sub.nested.is_empty() {
            collect_embedded_sections(&sub.nested, out);
        }
    }
}

fn has_embedded_highlights(embedded: &[EmbeddedTree<'_>]) -> bool {
    embedded
        .iter()
        .any(|sub| sub.highlights_query.is_some() || has_embedded_highlights(&sub.nested))
}

fn collect_tree_semantic_captures(
    source: &str,
    root: Node<'_>,
    semantic_query: &Query,
    filter_kind: Option<CaptureKind>,
    sub_mapping: Option<(&EmbeddedTree<'_>, &str)>,
    out: &mut Vec<SemanticCapture>,
) {
    let capture_names = semantic_query.capture_names();
    let mut cursor = QueryCursor::new();
    let source_bytes = source.as_bytes();

    let mut matches = cursor.matches(semantic_query, root, source_bytes);
    while let Some(query_match) = matches.next() {
        for capture in query_match.captures {
            let Some(name) = capture_names.get(capture.index as usize) else {
                continue;
            };
            let Some(kind) = CaptureKind::from_capture_name(name) else {
                continue;
            };
            if filter_kind.is_some_and(|wanted| wanted != kind) {
                continue;
            }

            let raw_span = TextSpan::from_node_in_source(capture.node, source);
            let span = match sub_mapping {
                Some((sub, host_source)) => {
                    let Some(mapped) = sub.source_mode.map_text_span(raw_span, host_source) else {
                        continue;
                    };
                    mapped
                }
                None => raw_span,
            };

            out.push(SemanticCapture {
                kind,
                span,
                node_kind: capture.node.kind(),
            });
        }
    }
}

fn collect_embedded_semantic_captures(
    embedded: &[EmbeddedTree<'_>],
    host_source: &str,
    filter_kind: Option<CaptureKind>,
    out: &mut Vec<SemanticCapture>,
) {
    for sub in embedded {
        if sub.run_semantic_analysis
            && sub.tier.supports_semantic_analysis()
            && !sub.tree.root_node().has_error()
        {
            if let Some(query) = sub.semantic_query {
                let sub_source = sub.source_mode.parse_source(host_source);
                collect_tree_semantic_captures(
                    sub_source,
                    sub.tree.root_node(),
                    query,
                    filter_kind,
                    Some((sub, host_source)),
                    out,
                );
            }
        }
        if !sub.nested.is_empty() {
            collect_embedded_semantic_captures(&sub.nested, host_source, filter_kind, out);
        }
    }
}

fn symbol_point_range(
    line: u32,
    sub_mapping: Option<(&EmbeddedTree<'_>, &str)>,
) -> Option<std::ops::Range<Point>> {
    if let Some((sub, _)) = sub_mapping {
        sub.source_mode
            .host_line_range_to_point_range(line, line, sub.start_line, sub.end_line)
    } else {
        let row = usize::try_from(line.saturating_sub(1)).unwrap_or(usize::MAX);
        Some(Point::new(row, 0)..Point::new(row.saturating_add(1), 0))
    }
}

fn collect_tree_symbols(
    source: &str,
    root: Node<'_>,
    symbols_query: &Query,
    line_filter: Option<u32>,
    sub_mapping: Option<(&EmbeddedTree<'_>, &str)>,
    out: &mut Vec<EnclosingSymbol>,
) {
    let capture_names = symbols_query.capture_names();
    let mut cursor = QueryCursor::new();
    if let Some(line) = line_filter {
        let Some(point_range) = symbol_point_range(line, sub_mapping) else {
            return;
        };
        cursor.set_point_range(point_range);
    }

    let mut matches = cursor.matches(symbols_query, root, source.as_bytes());
    while let Some(query_match) = matches.next() {
        let mut primary: Option<(SymbolKind, Node<'_>)> = None;
        let mut name_node: Option<Node<'_>> = None;

        for capture in query_match.captures {
            let Some(name) = capture_names.get(capture.index as usize) else {
                continue;
            };
            match *name {
                "symbol.function" => primary = Some((SymbolKind::Function, capture.node)),
                "symbol.type" => primary = Some((SymbolKind::Type, capture.node)),
                "symbol.name" => name_node = Some(capture.node),
                _ => {}
            }
        }

        let Some((kind, node)) = primary else {
            continue;
        };
        let raw_span = TextSpan::from_node_in_source(node, source);
        let span = match sub_mapping {
            Some((sub, host_source)) => {
                let Some(mapped) = sub.source_mode.map_text_span(raw_span, host_source) else {
                    continue;
                };
                mapped
            }
            None => raw_span,
        };
        if line_filter.is_some_and(|line| !span.contains_line(line)) {
            continue;
        }

        let symbol_name = name_node.and_then(|n| {
            source
                .get(n.start_byte()..n.end_byte())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });
        if symbol_name.as_deref() == Some(SYNTHETIC_RAZOR_CLASS_NAME) {
            continue;
        }

        out.push(EnclosingSymbol {
            kind,
            name: symbol_name,
            span,
            node_kind: node.kind(),
        });
    }
}

fn collect_embedded_symbols(
    embedded: &[EmbeddedTree<'_>],
    host_source: &str,
    line_filter: Option<u32>,
    out: &mut Vec<EnclosingSymbol>,
) {
    for sub in embedded {
        if !sub.tree.root_node().has_error() {
            if let Some(query) = sub.symbols_query {
                let sub_source = sub.source_mode.parse_source(host_source);
                collect_tree_symbols(
                    sub_source,
                    sub.tree.root_node(),
                    query,
                    line_filter,
                    Some((sub, host_source)),
                    out,
                );
            }
        }
        if !sub.nested.is_empty() {
            collect_embedded_symbols(&sub.nested, host_source, line_filter, out);
        }
    }
}

fn strip_synthetic_scope(scope: &mut Vec<String>) {
    scope.retain(|item| item != SYNTHETIC_RAZOR_CLASS_NAME);
}

fn merge_embedded_analysis(
    embedded: &[EmbeddedTree<'_>],
    host_source: &str,
    options: AstAnalysisOptions,
    merged: &mut FileAstAnalysis,
) {
    for sub in embedded {
        if sub.run_semantic_analysis
            && sub.tier.supports_semantic_analysis()
            && !sub.tree.root_node().has_error()
        {
            if let (Some(sem), Some(sym)) = (sub.semantic_query, sub.symbols_query) {
                let sub_source = sub.source_mode.parse_source(host_source);
                let sub_analysis = analyze_parsed_file(
                    sub.language_id,
                    sub_source,
                    sub.tree.root_node(),
                    sem,
                    sym,
                    sub.semantics,
                    options,
                );
                append_remapped_test_functions(
                    sub_analysis.test_functions,
                    sub,
                    host_source,
                    &mut merged.test_functions,
                );
                append_remapped_catch_blocks(
                    sub_analysis.catch_blocks,
                    sub,
                    host_source,
                    &mut merged.catch_blocks,
                );
                append_remapped_symbol_visibilities(
                    sub_analysis.symbol_visibilities,
                    sub,
                    host_source,
                    &mut merged.symbol_visibilities,
                );
                append_remapped_function_metrics(
                    sub_analysis.function_metrics,
                    sub,
                    host_source,
                    &mut merged.function_metrics,
                );
                append_remapped_block_fingerprints(
                    sub_analysis.block_fingerprints,
                    sub,
                    host_source,
                    &mut merged.block_fingerprints,
                );
            }
        }
        if !sub.nested.is_empty() {
            merge_embedded_analysis(&sub.nested, host_source, options, merged);
        }
    }
}

fn collect_embedded_test_functions(
    embedded: &[EmbeddedTree<'_>],
    host_source: &str,
    out: &mut Vec<TestFunctionInfo>,
) {
    for sub in embedded {
        if sub.run_semantic_analysis
            && sub.tier.supports_semantic_analysis()
            && !sub.tree.root_node().has_error()
        {
            if let (Some(sem), Some(sym)) = (sub.semantic_query, sub.symbols_query) {
                let items = extract_test_functions_only(
                    sub.source_mode.parse_source(host_source),
                    sub.tree.root_node(),
                    sem,
                    sym,
                );
                append_remapped_test_functions(items, sub, host_source, out);
            }
        }
        if !sub.nested.is_empty() {
            collect_embedded_test_functions(&sub.nested, host_source, out);
        }
    }
}

fn collect_embedded_catch_blocks(
    embedded: &[EmbeddedTree<'_>],
    host_source: &str,
    out: &mut Vec<CatchBlockInfo>,
) {
    for sub in embedded {
        if sub.run_semantic_analysis
            && sub.tier.supports_semantic_analysis()
            && !sub.tree.root_node().has_error()
        {
            if let Some(sem) = sub.semantic_query {
                let items = extract_catch_blocks_only(
                    sub.source_mode.parse_source(host_source),
                    sub.tree.root_node(),
                    sem,
                    sub.semantics,
                );
                append_remapped_catch_blocks(items, sub, host_source, out);
            }
        }
        if !sub.nested.is_empty() {
            collect_embedded_catch_blocks(&sub.nested, host_source, out);
        }
    }
}

fn collect_embedded_symbol_visibilities(
    embedded: &[EmbeddedTree<'_>],
    host_source: &str,
    out: &mut Vec<SymbolVisibility>,
) {
    for sub in embedded {
        if sub.run_semantic_analysis
            && sub.tier.supports_semantic_analysis()
            && !sub.tree.root_node().has_error()
        {
            if let (Some(sem), Some(sym)) = (sub.semantic_query, sub.symbols_query) {
                let items = extract_symbol_visibilities_only(
                    sub.source_mode.parse_source(host_source),
                    sub.tree.root_node(),
                    sem,
                    sym,
                    sub.semantics,
                );
                append_remapped_symbol_visibilities(items, sub, host_source, out);
            }
        }
        if !sub.nested.is_empty() {
            collect_embedded_symbol_visibilities(&sub.nested, host_source, out);
        }
    }
}

fn collect_embedded_function_metrics(
    embedded: &[EmbeddedTree<'_>],
    host_source: &str,
    out: &mut Vec<FunctionMetrics>,
) {
    for sub in embedded {
        if sub.run_semantic_analysis
            && sub.tier.supports_semantic_analysis()
            && !sub.tree.root_node().has_error()
        {
            if let (Some(sem), Some(sym)) = (sub.semantic_query, sub.symbols_query) {
                let items = extract_function_metrics_only(
                    sub.source_mode.parse_source(host_source),
                    sub.tree.root_node(),
                    sem,
                    sym,
                );
                append_remapped_function_metrics(items, sub, host_source, out);
            }
        }
        if !sub.nested.is_empty() {
            collect_embedded_function_metrics(&sub.nested, host_source, out);
        }
    }
}

fn collect_embedded_block_fingerprints(
    embedded: &[EmbeddedTree<'_>],
    host_source: &str,
    min_lines: usize,
    min_tokens: usize,
    out: &mut Vec<BlockFingerprint>,
) {
    for sub in embedded {
        if sub.run_semantic_analysis
            && sub.tier.supports_semantic_analysis()
            && !sub.tree.root_node().has_error()
        {
            if let (Some(sem), Some(sym)) = (sub.semantic_query, sub.symbols_query) {
                let items = extract_block_fingerprints_only(
                    sub.language_id,
                    sub.source_mode.parse_source(host_source),
                    sub.tree.root_node(),
                    sem,
                    sym,
                    min_lines,
                    min_tokens,
                );
                append_remapped_block_fingerprints(items, sub, host_source, out);
            }
        }
        if !sub.nested.is_empty() {
            collect_embedded_block_fingerprints(
                &sub.nested,
                host_source,
                min_lines,
                min_tokens,
                out,
            );
        }
    }
}

fn append_remapped_scoped<T>(
    items: Vec<T>,
    sub: &EmbeddedTree<'_>,
    host_source: &str,
    out: &mut Vec<T>,
    parts: impl Fn(&mut T) -> (&mut TextSpan, &mut Vec<String>),
) {
    for mut item in items {
        let (span_slot, scope_slot) = parts(&mut item);
        if let Some(mapped) = sub.source_mode.map_text_span(*span_slot, host_source) {
            *span_slot = mapped;
            strip_synthetic_scope(scope_slot);
            out.push(item);
        }
    }
}

fn append_remapped_test_functions(
    items: Vec<TestFunctionInfo>,
    sub: &EmbeddedTree<'_>,
    host_source: &str,
    out: &mut Vec<TestFunctionInfo>,
) {
    append_remapped_scoped(items, sub, host_source, out, |item| {
        (&mut item.span, &mut item.scope)
    });
}

fn append_remapped_catch_blocks(
    items: Vec<CatchBlockInfo>,
    sub: &EmbeddedTree<'_>,
    host_source: &str,
    out: &mut Vec<CatchBlockInfo>,
) {
    for mut item in items {
        if let Some(span) = sub.source_mode.map_text_span(item.span, host_source) {
            item.span = span;
            out.push(item);
        }
    }
}

fn append_remapped_symbol_visibilities(
    items: Vec<SymbolVisibility>,
    sub: &EmbeddedTree<'_>,
    host_source: &str,
    out: &mut Vec<SymbolVisibility>,
) {
    for mut item in items {
        if item.name == SYNTHETIC_RAZOR_CLASS_NAME {
            continue;
        }
        let Some(span) = sub.source_mode.map_text_span(item.span, host_source) else {
            continue;
        };
        let Some(header_span) = sub.source_mode.map_text_span(item.header_span, host_source) else {
            continue;
        };
        item.span = span;
        item.header_span = header_span;
        strip_synthetic_scope(&mut item.scope);
        out.push(item);
    }
}

fn append_remapped_function_metrics(
    items: Vec<FunctionMetrics>,
    sub: &EmbeddedTree<'_>,
    host_source: &str,
    out: &mut Vec<FunctionMetrics>,
) {
    append_remapped_scoped(items, sub, host_source, out, |item| {
        (&mut item.span, &mut item.scope)
    });
}

fn append_remapped_block_fingerprints(
    items: Vec<BlockFingerprint>,
    sub: &EmbeddedTree<'_>,
    host_source: &str,
    out: &mut Vec<BlockFingerprint>,
) {
    append_remapped_scoped(items, sub, host_source, out, |item| {
        (&mut item.span, &mut item.scope)
    });
}

fn dedup_symbols(symbols: &mut Vec<EnclosingSymbol>) {
    symbols.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| a.span.start_byte.cmp(&b.span.start_byte))
            .then_with(|| a.span.end_byte.cmp(&b.span.end_byte))
            // Prefer entries that captured a name before unnamed duplicates.
            .then_with(|| b.name.is_some().cmp(&a.name.is_some()))
    });
    symbols.dedup_by(|a, b| {
        a.kind == b.kind
            && a.span.start_byte == b.span.start_byte
            && a.span.end_byte == b.span.end_byte
    });
}

fn line_end_col_before_newline(source: &str, end_byte: usize) -> u32 {
    let prefix = source.get(..end_byte).unwrap_or(source);
    let without_lf = prefix.strip_suffix('\n').unwrap_or(prefix);
    let without_crlf = without_lf.strip_suffix('\r').unwrap_or(without_lf);
    let line_start = without_crlf.rfind('\n').map_or(0, |idx| idx + 1);
    usize_to_u32_saturating(without_crlf.len().saturating_sub(line_start))
}

fn usize_to_u32_saturating(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}
