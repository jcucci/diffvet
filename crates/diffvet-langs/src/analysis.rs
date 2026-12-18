//! Parsed Tree-sitter syntax tree wrappers, semantic capture execution, and enclosing-symbol lookup.

use std::collections::HashMap;

use tree_sitter::{Node, Point, Query, QueryCursor, StreamingIterator, Tree};

use crate::ast::{
    AstAnalysisOptions, BlockFingerprint, CatchBlockInfo, FileAstAnalysis, FunctionMetrics,
    SymbolVisibility, TestFunctionInfo, analyze_parsed_file, extract_block_fingerprints_only,
    extract_catch_blocks_only, extract_function_metrics_only, extract_symbol_visibilities_only,
    extract_test_functions_only,
};
use crate::diff::{DiffEquivalenceOptions, HunkAstKind, HunkLineSpan, classify_hunks};
use crate::grouping::{
    FileHunkGrouping, GroupingHunkInput, HunkGroupingOptions, analyze_file_hunk_grouping,
};
use crate::highlight::{
    HighlightSpan, LineHighlightSpan, extract_highlight_line_ranges, extract_highlight_spans,
};
use crate::queries::{CaptureKind, SymbolKind};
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
}

impl<'a> ParsedFile<'a> {
    #[expect(
        clippy::too_many_arguments,
        reason = "Internal constructor receives precompiled optional queries and metadata from LanguageRegistry"
    )]
    pub(crate) const fn new(
        language_id: &'static str,
        tier: LanguageTier,
        source: &'a str,
        tree: Tree,
        semantic_query: Option<&'a Query>,
        symbols_query: Option<&'a Query>,
        highlights_query: Option<&'a Query>,
        semantics: LanguageSemantics,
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
        }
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
        if !self.tier.supports_semantic_analysis() {
            return Vec::new();
        }
        let Some(semantic_query) = self.semantic_query else {
            return Vec::new();
        };
        let capture_names = semantic_query.capture_names();
        let mut cursor = QueryCursor::new();
        let mut captures = Vec::new();
        let source_bytes = self.source.as_bytes();

        let mut matches = cursor.matches(semantic_query, self.tree.root_node(), source_bytes);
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

                captures.push(SemanticCapture {
                    kind,
                    span: TextSpan::from_node_in_source(capture.node, self.source),
                    node_kind: capture.node.kind(),
                });
            }
        }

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
        let Some(symbols_query) = self.symbols_query else {
            return Vec::new();
        };
        let capture_names = symbols_query.capture_names();
        let mut cursor = QueryCursor::new();
        if let Some(line) = line_filter {
            let row = usize::try_from(line.saturating_sub(1)).unwrap_or(usize::MAX);
            cursor.set_point_range(Point::new(row, 0)..Point::new(row.saturating_add(1), 0));
        }

        let mut symbols = Vec::new();
        let source_bytes = self.source.as_bytes();

        let mut matches = cursor.matches(symbols_query, self.tree.root_node(), source_bytes);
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
            let span = TextSpan::from_node_in_source(node, self.source);
            if line_filter.is_some_and(|line| !span.contains_line(line)) {
                continue;
            }

            let symbol_name = name_node.and_then(|n| {
                self.source
                    .get(n.start_byte()..n.end_byte())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            });

            symbols.push(EnclosingSymbol {
                kind,
                name: symbol_name,
                span,
                node_kind: node.kind(),
            });
        }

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

    /// Runs a single-pass Tier 2 AST extraction over this parsed file, producing test
    /// functions, catch blocks, symbol visibilities, function complexity metrics, and
    /// optional normalized block fingerprints.
    ///
    /// For [`LanguageTier::StructuredData`] packs (or packs without semantic queries), returns
    /// an empty [`FileAstAnalysis`] while preserving `language_id` and `has_syntax_errors`.
    #[must_use]
    pub fn analyze(&self, options: AstAnalysisOptions) -> FileAstAnalysis {
        let (true, Some(semantic_query), Some(symbols_query)) = (
            self.tier.supports_semantic_analysis(),
            self.semantic_query,
            self.symbols_query,
        ) else {
            return FileAstAnalysis {
                language_id: self.language_id,
                has_syntax_errors: self.tree.root_node().has_error(),
                test_functions: Vec::new(),
                catch_blocks: Vec::new(),
                symbol_visibilities: Vec::new(),
                function_metrics: Vec::new(),
                block_fingerprints: Vec::new(),
            };
        };
        analyze_parsed_file(
            self.language_id,
            self.source,
            self.tree.root_node(),
            semantic_query,
            symbols_query,
            self.semantics,
            options,
        )
    }

    /// Extracts all test functions and their direct assertion counts.
    ///
    /// Callers needing multiple Tier 2 views on the same file should prefer [`Self::analyze`].
    #[must_use]
    pub fn test_functions(&self) -> Vec<TestFunctionInfo> {
        if !self.tier.supports_semantic_analysis() {
            return Vec::new();
        }
        let (Some(semantic_query), Some(symbols_query)) = (self.semantic_query, self.symbols_query)
        else {
            return Vec::new();
        };
        extract_test_functions_only(
            self.source,
            self.tree.root_node(),
            semantic_query,
            symbols_query,
        )
    }

    /// Extracts and classifies all `@catch_block` error handlers in this file.
    ///
    /// Callers needing multiple Tier 2 views on the same file should prefer [`Self::analyze`].
    #[must_use]
    pub fn catch_blocks(&self) -> Vec<CatchBlockInfo> {
        if !self.tier.supports_semantic_analysis() {
            return Vec::new();
        }
        let Some(semantic_query) = self.semantic_query else {
            return Vec::new();
        };
        extract_catch_blocks_only(
            self.source,
            self.tree.root_node(),
            semantic_query,
            self.semantics,
        )
    }

    /// Extracts all declared symbols and their classified visibility tiers.
    ///
    /// Callers needing multiple Tier 2 views on the same file should prefer [`Self::analyze`].
    #[must_use]
    pub fn symbol_visibilities(&self) -> Vec<SymbolVisibility> {
        if !self.tier.supports_semantic_analysis() {
            return Vec::new();
        }
        let (Some(semantic_query), Some(symbols_query)) = (self.semantic_query, self.symbols_query)
        else {
            return Vec::new();
        };
        extract_symbol_visibilities_only(
            self.source,
            self.tree.root_node(),
            semantic_query,
            symbols_query,
            self.semantics,
        )
    }

    /// Extracts structural complexity metrics (line count, nesting depth, cyclomatic complexity)
    /// for all `@function_def` nodes in this file.
    ///
    /// Callers needing multiple Tier 2 views on the same file should prefer [`Self::analyze`].
    #[must_use]
    pub fn function_metrics(&self) -> Vec<FunctionMetrics> {
        if !self.tier.supports_semantic_analysis() {
            return Vec::new();
        }
        let (Some(semantic_query), Some(symbols_query)) = (self.semantic_query, self.symbols_query)
        else {
            return Vec::new();
        };
        extract_function_metrics_only(
            self.source,
            self.tree.root_node(),
            semantic_query,
            symbols_query,
        )
    }

    /// Computes normalized AST/token fingerprints for functions and compound blocks meeting
    /// `min_lines` and `min_tokens`.
    ///
    /// Callers needing multiple Tier 2 views on the same file should prefer [`Self::analyze`].
    #[must_use]
    pub fn block_fingerprints(&self, min_lines: usize, min_tokens: usize) -> Vec<BlockFingerprint> {
        if !self.tier.supports_semantic_analysis() {
            return Vec::new();
        }
        let (Some(semantic_query), Some(symbols_query)) = (self.semantic_query, self.symbols_query)
        else {
            return Vec::new();
        };
        extract_block_fingerprints_only(
            self.language_id,
            self.source,
            self.tree.root_node(),
            semantic_query,
            symbols_query,
            min_lines,
            min_tokens,
        )
    }

    /// Returns `true` if this language pack includes a compiled syntax-highlighting query.
    #[must_use]
    pub const fn has_highlights(&self) -> bool {
        self.highlights_query.is_some()
    }

    /// Executes the pack's `highlights.scm` query over the full file and returns sorted,
    /// non-overlapping [`HighlightSpan`]s.
    ///
    /// Returns an empty vector if the pack does not define a syntax-highlighting query.
    #[must_use]
    pub fn highlight_spans(&self) -> Vec<HighlightSpan> {
        let Some(query) = self.highlights_query else {
            return Vec::new();
        };
        extract_highlight_spans(self.source, self.tree.root_node(), query)
    }

    /// Executes the pack's `highlights.scm` query restricted to the inclusive 1-based line
    /// `ranges` and projects each capture onto 0-based line-relative [`LineHighlightSpan`]s
    /// keyed by 1-based line number.
    ///
    /// Returns an empty map if the pack does not define a syntax-highlighting query.
    #[must_use]
    pub fn highlight_line_ranges(
        &self,
        ranges: &[(u32, u32)],
    ) -> HashMap<u32, Vec<LineHighlightSpan>> {
        let Some(query) = self.highlights_query else {
            return HashMap::new();
        };
        extract_highlight_line_ranges(self.source, self.tree.root_node(), query, ranges)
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
        classify_hunks(
            self.source,
            self.tree.root_node(),
            self.semantics,
            after.source,
            after.tree.root_node(),
            after.semantics,
            hunks,
            options,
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
