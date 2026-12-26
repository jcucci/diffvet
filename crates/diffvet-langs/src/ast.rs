//! Language-agnostic Tier 2 AST extraction and fingerprinting helpers.
//!
//! All functions in this module operate on Tree-sitter parse trees plus standardized
//! `semantic.scm` / `symbols.scm` captures and [`LanguageSemantics`], allowing downstream
//! Tier 2 smell rules in `diffvet-core` to stay completely language-agnostic.

use std::collections::{HashMap, HashSet};

use tree_sitter::{Node, Query, QueryCursor, StreamingIterator};

use crate::analysis::{EnclosingSymbol, TextSpan};
use crate::queries::{CaptureKind, SymbolKind};
use crate::support::{LanguageSemantics, VisibilityLevel, VisibilityModel};

/// Default minimum line count for [`BlockFingerprint`] extraction.
pub const DEFAULT_FINGERPRINT_MIN_LINES: usize = 6;
/// Default minimum normalized token count for [`BlockFingerprint`] extraction.
pub const DEFAULT_FINGERPRINT_MIN_TOKENS: usize = 40;

/// Options controlling single-pass [`crate::ParsedFile::analyze`] extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AstAnalysisOptions {
    /// Whether to compute normalized AST/token fingerprints for duplicate detection.
    pub collect_fingerprints: bool,
    /// Minimum spanned lines required for a block to be fingerprinted.
    pub duplicate_min_lines: usize,
    /// Minimum normalized non-comment tokens required for a block to be fingerprinted.
    pub duplicate_min_tokens: usize,
}

impl Default for AstAnalysisOptions {
    fn default() -> Self {
        Self {
            collect_fingerprints: true,
            duplicate_min_lines: DEFAULT_FINGERPRINT_MIN_LINES,
            duplicate_min_tokens: DEFAULT_FINGERPRINT_MIN_TOKENS,
        }
    }
}

/// Extracted test function summary used by `test.assertion-drop` and test-edit detection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestFunctionInfo {
    /// Test function or test-case display name, when extractable.
    pub name: Option<String>,
    /// Enclosing type, suite, or outer test scope chain (outermost to innermost).
    pub scope: Vec<String>,
    /// 1-based line and byte span of the `@test_fn` node.
    pub span: TextSpan,
    /// Count of `@assertion` captures directly inside this test (excluding nested `@test_fn`s).
    pub assertion_count: usize,
    /// Whether this test function's AST subtree contains Tree-sitter parse errors.
    pub has_errors: bool,
}

/// Scope of errors matched by a `@catch_block` handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CatchScope {
    /// Matches all or base-class errors (e.g., bare `catch`, `catch (Exception)`, JS `catch (e)`,
    /// Rust `Err(_)`, Go `if err != nil`, Python `except:` / `except Exception:`).
    Broad,
    /// Matches a narrow/specific error type or guarded filter clause.
    Specific,
}

/// Structural disposition of a `@catch_block` handler body.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CatchBodyKind {
    /// No executable statements (empty block, comments only, or no-op such as `pass`, `...`, `()`).
    Empty,
    /// Single return/expression yielding a silent default value without logging or rethrowing.
    SilentDefault,
    /// Performs logging, rethrowing/propagation, or substantive error handling.
    Handled,
}

/// Structural classification of a `@catch_block` capture used by `err.swallowed-catch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatchBlockInfo {
    /// 1-based line and byte span of the `@catch_block` node.
    pub span: TextSpan,
    /// Grammar-specific Tree-sitter node kind.
    pub node_kind: &'static str,
    /// Whether this handler catches broad/base errors or a narrow error type.
    pub scope: CatchScope,
    /// Structural disposition of the handler body.
    pub body_kind: CatchBodyKind,
    /// Whether the handler body contains a `@log_call` capture.
    pub has_logging: bool,
    /// Whether the handler body rethrows, raises, panics, or propagates the error.
    pub has_rethrow: bool,
    /// Whether this catch node's AST subtree contains Tree-sitter parse errors.
    pub has_errors: bool,
}

impl CatchBlockInfo {
    /// Returns `true` when this handler swallows errors silently (either empty, or a broad
    /// handler returning a silent default without logging or rethrowing).
    #[must_use]
    pub const fn is_swallowed(&self) -> bool {
        match self.body_kind {
            CatchBodyKind::Empty => true,
            CatchBodyKind::SilentDefault => {
                matches!(self.scope, CatchScope::Broad) && !self.has_logging && !self.has_rethrow
            }
            CatchBodyKind::Handled => false,
        }
    }
}

/// Declared symbol with classified visibility used by `api.visibility-widened` and public API change detection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolVisibility {
    /// Function or type declaration kind.
    pub kind: SymbolKind,
    /// Declared identifier name.
    pub name: String,
    /// Enclosing type/function scope chain (outermost to innermost).
    pub scope: Vec<String>,
    /// 1-based line and byte span of the full symbol declaration.
    pub span: TextSpan,
    /// 1-based line and byte span of the symbol's signature/header (excluding function/class
    /// implementation bodies so body-only edits inside public functions stay distinct from
    /// public signature changes).
    pub header_span: TextSpan,
    /// Classified visibility tier (`Private` < `Protected` < `Internal` < `Public`).
    pub visibility: VisibilityLevel,
    /// Whether this symbol resides inside a test-only scope (e.g., `#[cfg(test)]` or `@test_fn`).
    pub in_test_scope: bool,
    /// Whether this symbol's AST subtree contains Tree-sitter parse errors.
    pub has_errors: bool,
}

/// Structural complexity metrics for a `@function_def` used by `code.complexity-spike`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionMetrics {
    /// Function/method name when available.
    pub name: Option<String>,
    /// Enclosing type/function scope chain (outermost to innermost).
    pub scope: Vec<String>,
    /// 1-based line and byte span of the function definition.
    pub span: TextSpan,
    /// Number of lines spanned (`end_line - start_line + 1`).
    pub line_count: usize,
    /// Maximum control-flow nesting depth inside the function body.
    pub max_nesting: usize,
    /// Cyclomatic complexity (`1 + decision points`) of the function body.
    pub cyclomatic: usize,
    /// Whether this function's AST subtree contains Tree-sitter parse errors.
    pub has_errors: bool,
}

/// Normalized AST/token fingerprint for a function body or compound block used by
/// `code.duplicate-block`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockFingerprint {
    /// Deterministic 128-bit normalized AST/token hash (scoped by language ID).
    pub hash: u128,
    /// Optional function name when representing or enclosed by a named function.
    pub name: Option<String>,
    /// Enclosing type/function scope chain (outermost to innermost).
    pub scope: Vec<String>,
    /// `true` when fingerprinting a `@function_def`; `false` for a standalone compound block.
    pub is_function: bool,
    /// 1-based line and byte span of the fingerprinted function or compound block.
    pub span: TextSpan,
    /// Number of lines spanned.
    pub line_count: usize,
    /// Number of normalized non-comment tokens hashed.
    pub token_count: usize,
}

/// Complete single-pass Tier 2 AST summary extracted from a [`crate::ParsedFile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileAstAnalysis {
    /// Canonical language pack identifier (e.g., `"rust"`, `"csharp"`).
    pub language_id: &'static str,
    /// Whether the parsed syntax tree contains any Tree-sitter `ERROR`/`MISSING` nodes.
    pub has_syntax_errors: bool,
    /// Extracted test functions and their direct assertion counts.
    pub test_functions: Vec<TestFunctionInfo>,
    /// Classified catch/except/error-handler blocks.
    pub catch_blocks: Vec<CatchBlockInfo>,
    /// Declared symbols and their classified visibility tiers.
    pub symbol_visibilities: Vec<SymbolVisibility>,
    /// Complexity metrics for all `@function_def` nodes.
    pub function_metrics: Vec<FunctionMetrics>,
    /// Normalized AST/token fingerprints for qualifying functions and compound blocks.
    pub block_fingerprints: Vec<BlockFingerprint>,
}

struct CapturedNode<'tree> {
    node: Node<'tree>,
    span: TextSpan,
}

struct PartitionedCaptures<'tree> {
    catch_blocks: Vec<CapturedNode<'tree>>,
    test_fns: Vec<CapturedNode<'tree>>,
    assertions: Vec<CapturedNode<'tree>>,
    log_calls: Vec<TextSpan>,
    function_defs: Vec<CapturedNode<'tree>>,
}

pub(crate) struct SymbolNode<'tree> {
    pub(crate) symbol: EnclosingSymbol,
    pub(crate) node: Node<'tree>,
}

pub(crate) fn analyze_parsed_file(
    language_id: &'static str,
    source: &str,
    root: Node<'_>,
    semantic_query: &Query,
    symbols_query: &Query,
    semantics: LanguageSemantics,
    options: AstAnalysisOptions,
) -> FileAstAnalysis {
    let captures = collect_partitioned_captures(root, source, semantic_query);
    let symbol_nodes = collect_symbol_nodes(root, source, symbols_query);

    let test_functions = extract_test_functions(&captures, &symbol_nodes, source);
    let catch_blocks = extract_catch_blocks(&captures, source, semantics);
    let symbol_visibilities =
        extract_symbol_visibilities(root, &symbol_nodes, &captures.test_fns, source, semantics);
    let function_metrics = extract_function_metrics(&captures.function_defs, &symbol_nodes, source);
    let block_fingerprints = if options.collect_fingerprints {
        extract_block_fingerprints(
            language_id,
            root,
            &captures.function_defs,
            &symbol_nodes,
            source,
            options.duplicate_min_lines,
            options.duplicate_min_tokens,
        )
    } else {
        Vec::new()
    };

    FileAstAnalysis {
        language_id,
        has_syntax_errors: root.has_error(),
        test_functions,
        catch_blocks,
        symbol_visibilities,
        function_metrics,
        block_fingerprints,
    }
}

pub(crate) fn extract_test_functions_only(
    source: &str,
    root: Node<'_>,
    semantic_query: &Query,
    symbols_query: &Query,
) -> Vec<TestFunctionInfo> {
    let captures = collect_partitioned_captures(root, source, semantic_query);
    let symbol_nodes = collect_symbol_nodes(root, source, symbols_query);
    extract_test_functions(&captures, &symbol_nodes, source)
}

pub(crate) fn extract_catch_blocks_only(
    source: &str,
    root: Node<'_>,
    semantic_query: &Query,
    semantics: LanguageSemantics,
) -> Vec<CatchBlockInfo> {
    let captures = collect_partitioned_captures(root, source, semantic_query);
    extract_catch_blocks(&captures, source, semantics)
}

pub(crate) fn extract_symbol_visibilities_only(
    source: &str,
    root: Node<'_>,
    semantic_query: &Query,
    symbols_query: &Query,
    semantics: LanguageSemantics,
) -> Vec<SymbolVisibility> {
    let captures = collect_partitioned_captures(root, source, semantic_query);
    let symbol_nodes = collect_symbol_nodes(root, source, symbols_query);
    extract_symbol_visibilities(root, &symbol_nodes, &captures.test_fns, source, semantics)
}

pub(crate) fn extract_function_metrics_only(
    source: &str,
    root: Node<'_>,
    semantic_query: &Query,
    symbols_query: &Query,
) -> Vec<FunctionMetrics> {
    let captures = collect_partitioned_captures(root, source, semantic_query);
    let symbol_nodes = collect_symbol_nodes(root, source, symbols_query);
    extract_function_metrics(&captures.function_defs, &symbol_nodes, source)
}

pub(crate) fn extract_block_fingerprints_only(
    language_id: &'static str,
    source: &str,
    root: Node<'_>,
    semantic_query: &Query,
    symbols_query: &Query,
    min_lines: usize,
    min_tokens: usize,
) -> Vec<BlockFingerprint> {
    let captures = collect_partitioned_captures(root, source, semantic_query);
    let symbol_nodes = collect_symbol_nodes(root, source, symbols_query);
    extract_block_fingerprints(
        language_id,
        root,
        &captures.function_defs,
        &symbol_nodes,
        source,
        min_lines,
        min_tokens,
    )
}

fn collect_partitioned_captures<'tree>(
    root: Node<'tree>,
    source: &str,
    semantic_query: &Query,
) -> PartitionedCaptures<'tree> {
    let capture_names = semantic_query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(semantic_query, root, source.as_bytes());

    let mut catch_blocks = Vec::new();
    let mut test_fns = Vec::new();
    let mut assertions = Vec::new();
    let mut log_calls = Vec::new();
    let mut function_defs = Vec::new();

    while let Some(query_match) = matches.next() {
        for capture in query_match.captures {
            let Some(name) = capture_names.get(capture.index as usize) else {
                continue;
            };
            let Some(kind) = CaptureKind::from_capture_name(name) else {
                continue;
            };
            let span = TextSpan::from_node_in_source(capture.node, source);
            let item = CapturedNode {
                node: capture.node,
                span,
            };
            match kind {
                CaptureKind::CatchBlock => catch_blocks.push(item),
                CaptureKind::TestFn => test_fns.push(item),
                CaptureKind::Assertion => assertions.push(item),
                CaptureKind::LogCall => log_calls.push(span),
                CaptureKind::FunctionDef => function_defs.push(item),
                CaptureKind::Visibility | CaptureKind::Suppression => {}
            }
        }
    }

    dedup_captured_nodes(&mut catch_blocks);
    dedup_captured_nodes(&mut test_fns);
    dedup_captured_nodes(&mut assertions);
    dedup_captured_nodes(&mut function_defs);
    log_calls.sort_by_key(|span| (span.start_byte, span.end_byte));
    log_calls.dedup_by(|a, b| a.start_byte == b.start_byte && a.end_byte == b.end_byte);

    PartitionedCaptures {
        catch_blocks,
        test_fns,
        assertions,
        log_calls,
        function_defs,
    }
}

fn dedup_captured_nodes(items: &mut Vec<CapturedNode<'_>>) {
    items.sort_by_key(|item| (item.span.start_byte, item.span.end_byte));
    items.dedup_by(|a, b| {
        a.span.start_byte == b.span.start_byte && a.span.end_byte == b.span.end_byte
    });
}

pub(crate) fn collect_symbol_nodes<'tree>(
    root: Node<'tree>,
    source: &str,
    symbols_query: &Query,
) -> Vec<SymbolNode<'tree>> {
    let capture_names = symbols_query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(symbols_query, root, source.as_bytes());
    let mut out = Vec::new();

    while let Some(query_match) = matches.next() {
        let mut primary: Option<(SymbolKind, Node<'tree>)> = None;
        let mut name_node: Option<Node<'tree>> = None;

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
        let span = TextSpan::from_node_in_source(node, source);
        let name = name_node.and_then(|n| {
            source
                .get(n.start_byte()..n.end_byte())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });

        out.push(SymbolNode {
            symbol: EnclosingSymbol {
                kind,
                name,
                span,
                node_kind: node.kind(),
            },
            node,
        });
    }

    out.sort_by(|a, b| {
        a.symbol
            .kind
            .cmp(&b.symbol.kind)
            .then_with(|| a.symbol.span.start_byte.cmp(&b.symbol.span.start_byte))
            .then_with(|| a.symbol.span.end_byte.cmp(&b.symbol.span.end_byte))
            .then_with(|| b.symbol.name.is_some().cmp(&a.symbol.name.is_some()))
    });
    out.dedup_by(|a, b| {
        a.symbol.kind == b.symbol.kind
            && a.symbol.span.start_byte == b.symbol.span.start_byte
            && a.symbol.span.end_byte == b.symbol.span.end_byte
    });

    out
}

fn span_strictly_contains(outer: TextSpan, inner: TextSpan) -> bool {
    outer.start_byte <= inner.start_byte
        && inner.end_byte <= outer.end_byte
        && (outer.start_byte < inner.start_byte || inner.end_byte < outer.end_byte)
}

fn span_contains(outer: TextSpan, inner: TextSpan) -> bool {
    outer.start_byte <= inner.start_byte && inner.end_byte <= outer.end_byte
}

pub(crate) fn enclosing_scope_names(
    target: TextSpan,
    symbol_nodes: &[SymbolNode<'_>],
    include_functions: bool,
) -> Vec<String> {
    let mut enclosing: Vec<&EnclosingSymbol> = symbol_nodes
        .iter()
        .map(|sn| &sn.symbol)
        .filter(|sym| {
            (sym.kind == SymbolKind::Type || include_functions)
                && span_strictly_contains(sym.span, target)
        })
        .collect();

    // Sort outermost to innermost (largest byte span first, then earliest start).
    enclosing.sort_by(|a, b| {
        b.span
            .byte_len()
            .cmp(&a.span.byte_len())
            .then_with(|| a.span.start_byte.cmp(&b.span.start_byte))
    });

    enclosing
        .into_iter()
        .filter_map(|sym| sym.name.clone())
        .collect()
}

pub(crate) fn match_symbol_name_for_span(
    span: TextSpan,
    node: Node<'_>,
    symbol_nodes: &[SymbolNode<'_>],
) -> Option<String> {
    if let Some(exact) = symbol_nodes.iter().find(|sn| {
        sn.symbol.kind == SymbolKind::Function
            && sn.symbol.span.start_byte == span.start_byte
            && sn.symbol.span.end_byte == span.end_byte
    }) {
        if exact.symbol.name.is_some() {
            return exact.symbol.name.clone();
        }
    }

    // Handle JS/TS `const fnName = () => { ... }` where `symbols.scm` captures the
    // enclosing `variable_declarator` or `pair` around the `arrow_function` / `function_expression`.
    if let Some(parent) = node.parent() {
        let p_start = parent.start_byte();
        let p_end = parent.end_byte();
        if let Some(parent_sym) = symbol_nodes.iter().find(|sn| {
            sn.symbol.kind == SymbolKind::Function
                && sn.symbol.span.start_byte == p_start
                && sn.symbol.span.end_byte == p_end
        }) {
            if parent_sym.symbol.name.is_some() {
                return parent_sym.symbol.name.clone();
            }
        }
    }

    None
}

// ---------------------------------------------------------------------------
// 1. Test functions & assertion counting (`test.assertion-drop`)
// ---------------------------------------------------------------------------

fn extract_test_functions(
    captures: &PartitionedCaptures<'_>,
    symbol_nodes: &[SymbolNode<'_>],
    source: &str,
) -> Vec<TestFunctionInfo> {
    let mut tests: Vec<TestFunctionInfo> = captures
        .test_fns
        .iter()
        .map(|item| {
            let name = extract_gtest_macro_test_name(item.node, source)
                .or_else(|| match_symbol_name_for_span(item.span, item.node, symbol_nodes))
                .or_else(|| extract_call_test_name(item.node, source));
            let scope = enclosing_scope_names(item.span, symbol_nodes, true);
            TestFunctionInfo {
                name,
                scope,
                span: item.span,
                assertion_count: 0,
                has_errors: item.node.has_error(),
            }
        })
        .collect();

    // Attribute each @assertion to its innermost enclosing @test_fn so nested subtests
    // (e.g., Go `t.Run` inside `TestFoo`) are counted without double-reporting.
    for assertion in &captures.assertions {
        let mut best_idx: Option<usize> = None;
        let mut best_len = usize::MAX;
        for (idx, test_fn) in tests.iter().enumerate() {
            if span_contains(test_fn.span, assertion.span) {
                let len = test_fn.span.byte_len();
                if len < best_len {
                    best_len = len;
                    best_idx = Some(idx);
                }
            }
        }
        if let Some(idx) = best_idx {
            tests[idx].assertion_count += 1;
        }
    }

    tests
}

fn extract_gtest_macro_test_name(node: Node<'_>, source: &str) -> Option<String> {
    if node.kind() != "function_definition" {
        return None;
    }
    let decl = node.child_by_field_name("declarator")?;
    if decl.kind() != "function_declarator" {
        return None;
    }
    let macro_name = decl
        .child_by_field_name("declarator")
        .and_then(|n| node_text(n, source))
        .map(str::trim)?;
    if !matches!(
        macro_name,
        "TEST" | "TEST_F" | "TEST_P" | "TYPED_TEST" | "TYPED_TEST_P" | "TEST_CASE"
    ) {
        return None;
    }
    let params = decl
        .child_by_field_name("parameters")
        .and_then(|n| node_text(n, source))
        .map(collapse_whitespace)?;
    Some(format!("{macro_name}{params}"))
}

fn extract_call_test_name(node: Node<'_>, source: &str) -> Option<String> {
    if let Some(args) = node
        .child_by_field_name("arguments")
        .or_else(|| find_direct_child_by_kind(node, &["arguments", "argument_list"]))
    {
        let mut cursor = args.walk();
        for child in args.named_children(&mut cursor) {
            if let Some(label) = extract_string_literal_value(child, source) {
                return Some(label);
            }
        }
    }

    // Handle curried test calls such as Scala `test("name") { ... }` where the string label
    // lives on the inner `call_expression` in `function:`.
    if let Some(inner_fn) = node.child_by_field_name("function") {
        if inner_fn.kind() == "call_expression" {
            return extract_call_test_name(inner_fn, source);
        }
    }

    None
}

fn extract_string_literal_value(node: Node<'_>, source: &str) -> Option<String> {
    let kind = node.kind();
    if !matches!(
        kind,
        "string"
            | "string_literal"
            | "template_string"
            | "interpreted_string_literal"
            | "raw_string_literal"
    ) {
        return None;
    }
    let raw = source.get(node.start_byte()..node.end_byte())?.trim();
    let unquoted = raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .or_else(|| raw.strip_prefix('`').and_then(|s| s.strip_suffix('`')))
        .unwrap_or(raw)
        .trim();
    (!unquoted.is_empty()).then(|| unquoted.to_owned())
}

// ---------------------------------------------------------------------------
// 2. Swallowed catch / error handler classification (`err.swallowed-catch`)
// ---------------------------------------------------------------------------

fn extract_catch_blocks(
    captures: &PartitionedCaptures<'_>,
    source: &str,
    semantics: LanguageSemantics,
) -> Vec<CatchBlockInfo> {
    captures
        .catch_blocks
        .iter()
        .map(|item| {
            classify_catch_block(item.node, item.span, source, semantics, &captures.log_calls)
        })
        .collect()
}

fn classify_catch_block(
    node: Node<'_>,
    span: TextSpan,
    source: &str,
    semantics: LanguageSemantics,
    log_calls: &[TextSpan],
) -> CatchBlockInfo {
    let has_errors = node.has_error();
    let has_logging = log_calls
        .iter()
        .any(|&log_span| span_contains(span, log_span));
    let scope = if is_broad_catch_handler(node, source, semantics) {
        CatchScope::Broad
    } else {
        CatchScope::Specific
    };

    let body = locate_catch_body(node);
    let (body_kind, has_rethrow) = match body {
        Some(body_node) => analyze_catch_body(node, body_node, source, semantics, has_logging),
        // Grammars like Ruby `rescue`, Swift `catch_block`, Lua empty `if_statement`,
        // and Elixir empty `stab_clause` omit their body/statements node when empty.
        None if matches!(
            node.kind(),
            "rescue" | "catch_block" | "if_statement" | "stab_clause"
        ) =>
        {
            (CatchBodyKind::Empty, false)
        }
        None => (CatchBodyKind::Handled, false),
    };

    CatchBlockInfo {
        span,
        node_kind: node.kind(),
        scope,
        body_kind,
        has_logging,
        has_rethrow,
        has_errors,
    }
}

fn locate_catch_body(node: Node<'_>) -> Option<Node<'_>> {
    // Dart captures the handler `(block)` directly under `try_statement`.
    if node.kind() == "block"
        && node
            .parent()
            .is_some_and(|parent| parent.kind() == "try_statement")
    {
        return Some(node);
    }

    // F# `rule` (`| pattern -> block`) exposes its handler body via `block`.
    if node.kind() == "rule" {
        return node.child_by_field_name("block");
    }

    // Elixir `stab_clause` (`pattern -> body`) exposes its handler body via `right`.
    if node.kind() == "stab_clause" {
        return node.child_by_field_name("right");
    }

    // Zig `catch_expression` (`lhs "catch" payload? rhs`): locate the handler node after `"catch"`
    // (including unnamed keyword expressions such as `unreachable`, `null`, or `undefined`).
    if node.kind() == "catch_expression" {
        let mut cursor = node.walk();
        let mut saw_catch = false;
        for child in node.children(&mut cursor) {
            if child.is_extra() || is_comment_node(child) {
                continue;
            }
            if !saw_catch {
                if !child.is_named() && child.kind() == "catch" {
                    saw_catch = true;
                }
                continue;
            }
            if child.kind() == "payload" {
                continue;
            }
            return Some(child);
        }
        return None;
    }

    if let Some(body) = node
        .child_by_field_name("body")
        .or_else(|| node.child_by_field_name("consequence"))
    {
        return Some(body);
    }

    let mut cursor = node.walk();
    let mut last_block = None;
    for child in node.named_children(&mut cursor) {
        if is_block_node_kind(child.kind()) {
            last_block = Some(child);
        }
    }
    if last_block.is_some() {
        return last_block;
    }

    // Expression-bodied match arms (e.g., Rust `Err(_) => None`) expose their RHS via `value`.
    if node.kind() == "match_arm" {
        return node.child_by_field_name("value");
    }

    None
}

fn is_broad_catch_handler(node: Node<'_>, source: &str, semantics: LanguageSemantics) -> bool {
    let kind = node.kind();

    // Filtered catches (e.g., C# `catch (Exception ex) when (...)`) are narrow.
    if has_direct_child_kind(node, &["catch_filter_clause"]) {
        return false;
    }

    // Rust `match_arm`: check for `if` guard and inspect inner `Err(...)` pattern.
    if kind == "match_arm" {
        if let Some(pattern) = node.child_by_field_name("pattern") {
            if pattern.child_by_field_name("condition").is_some()
                || has_guard_keyword(pattern, source)
            {
                return false;
            }
            return is_broad_err_pattern(pattern, source);
        }
        return false;
    }

    // Rust `if let Err(...) = ...` expression.
    if kind == "if_expression" {
        if let Some(cond) = node.child_by_field_name("condition") {
            return is_broad_err_pattern(cond, source);
        }
        return false;
    }

    // Go `if err != nil { ... }` statement.
    if kind == "if_statement" {
        return true;
    }

    // C# style `catch_clause` with optional `catch_declaration`.
    if let Some(decl) = find_direct_child_by_kind(node, &["catch_declaration"]) {
        if let Some(type_node) = decl
            .child_by_field_name("type")
            .or_else(|| first_named_child(decl))
        {
            return node_matches_broad_type(type_node, source, semantics.broad_catch_types);
        }
        return true;
    }

    // Java `catch_clause` with `catch_formal_parameter` -> `catch_type` (supports union `A | B`).
    if let Some(param) = find_direct_child_by_kind(node, &["catch_formal_parameter"]) {
        if let Some(catch_type) = find_direct_child_by_kind(param, &["catch_type"]) {
            let mut cursor = catch_type.walk();
            return catch_type
                .named_children(&mut cursor)
                .any(|child| node_matches_broad_type(child, source, semantics.broad_catch_types));
        }
        return true;
    }

    // PHP `catch_clause` with `type: (type_list ...)` (e.g., `catch (\Throwable | \Exception $e)`).
    if kind == "catch_clause" {
        if let Some(type_node) = node.child_by_field_name("type") {
            return php_catch_type_is_broad(type_node, source, semantics.broad_catch_types);
        }
        // C++ `catch_clause` with `parameters: (parameter_list ...)` (`catch (...)` or `catch (const std::exception&)`).
        if let Some(params) = node.child_by_field_name("parameters") {
            return cpp_catch_params_are_broad(params, source, semantics.broad_catch_types);
        }
    }

    // Kotlin and Swift `catch_block`.
    if kind == "catch_block" {
        return catch_block_is_broad(node, source, semantics.broad_catch_types);
    }

    // Ruby `rescue` clause (`rescue`, `rescue => e`, `rescue StandardError, FooError => e`).
    if kind == "rescue" {
        return ruby_rescue_is_broad(node, source, semantics.broad_catch_types);
    }

    // F# `rule` inside `try ... with | pattern -> ...`.
    if kind == "rule" {
        return fsharp_rule_is_broad(node, source, semantics.broad_catch_types);
    }

    // Scala `case_clause` inside `catch { case ... => ... }`.
    if kind == "case_clause" {
        return scala_case_clause_is_broad(node, source, semantics.broad_catch_types);
    }

    // Elixir `stab_clause` inside `rescue` / `catch`.
    if kind == "stab_clause" {
        return elixir_stab_clause_is_broad(node, source, semantics.broad_catch_types);
    }

    // Dart handler `(block)` directly under `try_statement`.
    if kind == "block"
        && node
            .parent()
            .is_some_and(|parent| parent.kind() == "try_statement")
    {
        return dart_catch_block_is_broad(node, source, semantics.broad_catch_types);
    }

    // Zig `catch_expression` catches every error in the error union.
    if kind == "catch_expression" {
        return true;
    }

    // Python `except_clause`: optional type / `as_pattern` / `tuple` before `block`.
    if kind == "except_clause" {
        let mut cursor = node.walk();
        let type_children: Vec<Node<'_>> = node
            .named_children(&mut cursor)
            .filter(|child| !is_block_node_kind(child.kind()) && !is_comment_node(*child))
            .collect();
        if type_children.is_empty() {
            // Bare `except:` catches everything.
            return true;
        }
        return type_children
            .iter()
            .any(|child| python_except_type_is_broad(*child, source, semantics.broad_catch_types));
    }

    // JS/TS `catch_clause` (and other untyped catch clauses) catch all thrown values.
    true
}

fn has_guard_keyword(node: Node<'_>, source: &str) -> bool {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if !child.is_named() && node_text(child, source) == Some("if") {
            return true;
        }
    }
    false
}

fn is_broad_err_pattern(root: Node<'_>, source: &str) -> bool {
    // Locate the `tuple_struct_pattern` matching `Err(...)` and inspect its inner pattern.
    let Some(err_pat) = find_descendant_by_kind(root, "tuple_struct_pattern") else {
        return true;
    };
    let type_node = err_pat.child_by_field_name("type");
    let mut cursor = err_pat.walk();
    let mut saw_inner = false;
    for child in err_pat.children(&mut cursor) {
        if type_node.is_some_and(|t| t.id() == child.id()) {
            continue;
        }
        let text = node_text(child, source).unwrap_or("").trim();
        // Skip tuple punctuation tokens `(`, `)`, `,`.
        if !child.is_named() && matches!(text, "(" | ")" | ",") {
            continue;
        }
        saw_inner = true;
        let kind = child.kind();
        let is_wildcard_or_binding = text == "_"
            || matches!(
                kind,
                "identifier" | "mut_pattern" | "ref_pattern" | "remaining_field_pattern"
            );
        if !is_wildcard_or_binding {
            return false;
        }
    }
    saw_inner
}

fn python_except_type_is_broad(node: Node<'_>, source: &str, broad_types: &[&str]) -> bool {
    match node.kind() {
        "as_pattern" => first_named_child(node)
            .is_some_and(|inner| python_except_type_is_broad(inner, source, broad_types)),
        "tuple" | "parenthesized_expression" => {
            let mut cursor = node.walk();
            node.named_children(&mut cursor)
                .any(|child| python_except_type_is_broad(child, source, broad_types))
        }
        _ => node_matches_broad_type(node, source, broad_types),
    }
}

fn node_matches_broad_type(node: Node<'_>, source: &str, broad_types: &[&str]) -> bool {
    let Some(raw) = node_text(node, source) else {
        return false;
    };
    let trimmed = raw.trim();
    if broad_types.contains(&trimmed) {
        return true;
    }
    let normalized = trimmed
        .trim_start_matches('\\')
        .trim_start_matches("::")
        .trim();
    broad_types.contains(&normalized)
}

fn php_catch_type_is_broad(type_node: Node<'_>, source: &str, broad_types: &[&str]) -> bool {
    if type_node.kind() == "type_list" {
        let mut cursor = type_node.walk();
        return type_node
            .named_children(&mut cursor)
            .any(|child| node_matches_broad_type(child, source, broad_types));
    }
    node_matches_broad_type(type_node, source, broad_types)
}

fn cpp_catch_params_are_broad(params: Node<'_>, source: &str, broad_types: &[&str]) -> bool {
    let mut cursor = params.walk();
    if params
        .children(&mut cursor)
        .any(|child| matches!(child.kind(), "..." | "variadic_parameter"))
    {
        return true;
    }
    let Some(param_decl) = find_direct_child_by_kind(params, &["parameter_declaration"]) else {
        return false;
    };
    let Some(type_node) = param_decl.child_by_field_name("type") else {
        return false;
    };
    node_matches_broad_type(type_node, source, broad_types)
}

fn catch_block_is_broad(node: Node<'_>, source: &str, broad_types: &[&str]) -> bool {
    // Swift `catch_block` carries `catch_keyword` / optional `where_clause` / optional `error` pattern.
    if has_direct_child_kind(node, &["catch_keyword"]) {
        if has_direct_child_kind(node, &["where_clause"]) {
            return false;
        }
        let Some(err_pattern) = node.child_by_field_name("error") else {
            // Bare `catch { ... }` catches all Swift `Error` values.
            return true;
        };
        return swift_catch_pattern_is_broad(err_pattern, source, broad_types);
    }

    // Kotlin `catch_block`: `catch (e: Exception) { ... }` has a `user_type`/`nullable_type` child.
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if matches!(
            child.kind(),
            "user_type" | "nullable_type" | "non_nullable_type"
        ) {
            return node_matches_broad_type(child, source, broad_types);
        }
    }
    true
}

fn swift_catch_pattern_is_broad(pattern: Node<'_>, source: &str, broad_types: &[&str]) -> bool {
    let raw = node_text(pattern, source).unwrap_or("").trim();
    if raw.is_empty() || raw == "_" {
        return true;
    }
    // `catch let error` / `catch var error` / `catch error` without `as` or `.` is broad.
    let stripped = raw
        .strip_prefix("let ")
        .or_else(|| raw.strip_prefix("var "))
        .unwrap_or(raw)
        .trim();
    if stripped == "_"
        || (!stripped.is_empty()
            && stripped
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    {
        return true;
    }
    // `catch is Error` / `catch let e as Error` / `catch is any Error`
    if let Some(type_part) = stripped
        .strip_prefix("is ")
        .or_else(|| stripped.rsplit_once(" as ").map(|(_, rhs)| rhs))
    {
        let cleaned = type_part
            .trim()
            .strip_prefix("any ")
            .unwrap_or(type_part)
            .trim();
        return broad_types.contains(&cleaned);
    }
    false
}

fn ruby_rescue_is_broad(node: Node<'_>, source: &str, broad_types: &[&str]) -> bool {
    let Some(exceptions) = node.child_by_field_name("exceptions") else {
        // Bare `rescue` / `rescue => e` rescues `StandardError`.
        return true;
    };
    let mut cursor = exceptions.walk();
    let mut any_child = false;
    for child in exceptions.named_children(&mut cursor) {
        any_child = true;
        if node_matches_broad_type(child, source, broad_types) {
            return true;
        }
    }
    !any_child
}

fn is_plain_binding_ident(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed == "_" {
        return true;
    }
    let Some(first) = trimmed.bytes().next() else {
        return false;
    };
    (first.is_ascii_lowercase() || first == b'_')
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn fsharp_rule_is_broad(node: Node<'_>, source: &str, broad_types: &[&str]) -> bool {
    if node.child_by_field_name("guard").is_some() {
        return false;
    }
    let Some(pattern) = node.child_by_field_name("pattern") else {
        return false;
    };
    if pattern.kind() == "wildcard_pattern" {
        return true;
    }
    let raw = node_text(pattern, source).unwrap_or("").trim();
    if is_plain_binding_ident(raw) {
        return true;
    }
    // `:? Exception` or `:? System.Exception as ex`
    if let Some(after_colon) = raw.strip_prefix(":?") {
        let type_part = after_colon
            .split(" as ")
            .next()
            .unwrap_or(after_colon)
            .trim();
        return broad_types.contains(&type_part);
    }
    false
}

fn scala_case_clause_is_broad(node: Node<'_>, source: &str, broad_types: &[&str]) -> bool {
    if has_direct_child_kind(node, &["guard"]) {
        return false;
    }
    let Some(pattern) = node.child_by_field_name("pattern") else {
        return false;
    };
    match pattern.kind() {
        "wildcard" | "identifier" => true,
        "typed_pattern" | "case_class_pattern" => pattern
            .child_by_field_name("type")
            .is_some_and(|ty| node_matches_broad_type(ty, source, broad_types)),
        _ => {
            let raw = node_text(pattern, source).unwrap_or("").trim();
            is_plain_binding_ident(raw)
        }
    }
}

fn elixir_stab_clause_is_broad(node: Node<'_>, source: &str, broad_types: &[&str]) -> bool {
    let Some(left) = node.child_by_field_name("left") else {
        return true;
    };
    let raw = node_text(left, source).unwrap_or("").trim();
    if raw.contains(" when ") {
        return false;
    }
    if is_plain_binding_ident(raw) {
        return true;
    }
    // `catch :error, _` or `catch _, _`
    if let Some((_, rhs)) = raw.split_once(',') {
        let rhs_trimmed = rhs.trim();
        if is_plain_binding_ident(rhs_trimmed) {
            let lhs = raw.split(',').next().unwrap_or("").trim();
            if is_plain_binding_ident(lhs) || matches!(lhs, ":error" | ":exit" | ":throw") {
                return true;
            }
        }
    }
    // `e in RuntimeError` / `e in [RuntimeError, KeyError]` / `%RuntimeError{}`
    if let Some((_, rhs)) = raw.split_once(" in ") {
        let cleaned = rhs.trim().trim_matches(|c| matches!(c, '[' | ']'));
        return cleaned
            .split(',')
            .any(|part| broad_types.contains(&part.trim()));
    }
    if let Some(struct_part) = raw.strip_prefix('%') {
        let type_name = struct_part.split('{').next().unwrap_or("").trim();
        return broad_types.contains(&type_name);
    }
    false
}

fn dart_catch_block_is_broad(node: Node<'_>, source: &str, broad_types: &[&str]) -> bool {
    let mut prev = node.prev_named_sibling();
    while let Some(sib) = prev {
        if sib.is_extra() || is_comment_node(sib) || sib.kind() == "catch_clause" {
            prev = sib.prev_named_sibling();
            continue;
        }
        if sib.kind() == "type" {
            return node_matches_broad_type(sib, source, broad_types);
        }
        break;
    }
    // Bare `catch (e) { ... }` without an `on <Type>` filter catches every thrown Object.
    true
}

fn analyze_catch_body(
    catch_node: Node<'_>,
    body: Node<'_>,
    source: &str,
    semantics: LanguageSemantics,
    has_logging: bool,
) -> (CatchBodyKind, bool) {
    let statements = collect_executable_statements(body, source, semantics);
    if statements.is_empty() {
        return (CatchBodyKind::Empty, false);
    }

    if statements.len() == 1 && is_empty_unit_expression(statements[0], source) {
        return (CatchBodyKind::Empty, false);
    }

    let has_rethrow = subtree_has_rethrow(catch_node, body, source);
    if has_logging || has_rethrow || statements.len() != 1 {
        return (CatchBodyKind::Handled, has_rethrow);
    }

    let kind = if statement_returns_silent_default(statements[0], source) {
        CatchBodyKind::SilentDefault
    } else {
        CatchBodyKind::Handled
    };
    (kind, false)
}

fn collect_executable_statements<'tree>(
    body: Node<'tree>,
    source: &str,
    semantics: LanguageSemantics,
) -> Vec<Node<'tree>> {
    if !is_block_node_kind(body.kind()) {
        return if is_noop_statement(body, source, semantics) {
            Vec::new()
        } else {
            vec![body]
        };
    }

    let mut out = Vec::new();
    let mut cursor = body.walk();
    for child in body.named_children(&mut cursor) {
        if child.is_extra() || is_comment_node(child) || is_noop_statement(child, source, semantics)
        {
            continue;
        }
        // Go wraps block statements inside a `statement_list` node.
        if child.kind() == "statement_list" {
            let mut inner_cursor = child.walk();
            for stmt in child.named_children(&mut inner_cursor) {
                if !stmt.is_extra()
                    && !is_comment_node(stmt)
                    && !is_noop_statement(stmt, source, semantics)
                {
                    out.push(stmt);
                }
            }
            continue;
        }
        out.push(child);
    }
    out
}

fn is_noop_statement(node: Node<'_>, source: &str, semantics: LanguageSemantics) -> bool {
    let kind = node.kind();
    if semantics.noop_statement_kinds.contains(&kind) {
        return true;
    }
    // Python `...` or string-only docstring inside an `except:` block parses as an
    // `expression_statement` wrapping `ellipsis` or `string`.
    if kind == "expression_statement" {
        let mut cursor = node.walk();
        let named: Vec<Node<'_>> = node
            .named_children(&mut cursor)
            .filter(|c| !c.is_extra() && !is_comment_node(*c))
            .collect();
        if named.is_empty() {
            // In `tree-sitter-zig`, `unreachable;` parses as an `expression_statement`
            // whose expression is the unnamed `"unreachable"` token rather than a named node.
            let mut raw_cursor = node.walk();
            return !node
                .children(&mut raw_cursor)
                .any(|c| !c.is_named() && c.kind() == "unreachable");
        }
        if named.len() == 1 {
            let inner = named[0];
            if semantics.noop_statement_kinds.contains(&inner.kind())
                || inner.kind() == "unit_expression"
                || is_python_docstring(inner, source)
            {
                return true;
            }
        }
    }
    false
}

fn is_python_docstring(node: Node<'_>, source: &str) -> bool {
    if node.kind() != "string" {
        return false;
    }
    node_text(node, source).is_some_and(|text| {
        let trimmed = text.trim();
        trimmed.starts_with("\"\"\"") || trimmed.starts_with("'''")
    })
}

fn is_empty_unit_expression(node: Node<'_>, source: &str) -> bool {
    let unwrapped = unwrap_expression(node);
    unwrapped.kind() == "unit_expression"
        || node_text(unwrapped, source).is_some_and(|text| text.trim() == "()")
}

fn subtree_has_rethrow(catch_node: Node<'_>, root: Node<'_>, source: &str) -> bool {
    let zig_payload = (catch_node.kind() == "catch_expression")
        .then(|| extract_zig_catch_payload_ident(catch_node, source))
        .flatten();

    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let kind = node.kind();
        if matches!(
            kind,
            "throw_statement" | "throw_expression" | "rethrow_statement" | "raise_statement"
        ) {
            return true;
        }
        // Rust `expr?` and Zig `try expr` parse as `try_expression` without block-level
        // `body`/`rules`/`catch_clause`/`finally_clause` children (unlike F#/Scala/Kotlin
        // `try ... catch/with/finally` blocks).
        if kind == "try_expression" && is_error_propagation_try_expr(node) {
            return true;
        }
        // Swift `control_transfer_statement` (`throw err`)
        if kind == "control_transfer_statement"
            && (has_direct_child_kind(node, &["throw_keyword"])
                || node_text(node, source).is_some_and(|t| t.trim_start().starts_with("throw")))
        {
            return true;
        }
        // Ruby `raise` / `fail` and Elixir `raise` / `reraise` / `throw` calls
        if kind == "call"
            && (is_ruby_rethrow_call(node, source) || is_elixir_rethrow_call(node, source))
        {
            return true;
        }
        // Lua `error(...)` call
        if kind == "function_call"
            && node
                .child_by_field_name("name")
                .and_then(|n| node_text(n, source))
                .is_some_and(|t| t.trim() == "error")
        {
            return true;
        }
        // F# `raise ex` / `reraise ()` / `failwith "..."` / `failwithf "..."`
        if kind == "application_expression"
            && first_named_child(node)
                .and_then(|n| node_text(n, source))
                .is_some_and(|t| matches!(t.trim(), "raise" | "reraise" | "failwith" | "failwithf"))
        {
            return true;
        }
        // Zig `@panic(...)`, `unreachable`, or `return err` / `return error.Foo`
        if kind == "builtin_function"
            && find_direct_child_by_kind(node, &["builtin_identifier"])
                .and_then(|n| node_text(n, source))
                .is_some_and(|t| t.trim() == "@panic")
        {
            return true;
        }
        if kind == "return_expression" && zig_return_propagates_error(node, source, zig_payload) {
            return true;
        }
        if (!node.is_named() && kind == "unreachable")
            || (kind == "primary_type_expression"
                && node_text(node, source).is_some_and(|t| t.trim() == "unreachable"))
        {
            return true;
        }
        if kind == "identifier"
            && node_text(node, source).is_some_and(|t| matches!(t.trim(), "raise" | "fail"))
            && node
                .parent()
                .is_some_and(|p| matches!(p.kind(), "then" | "body_statement" | "else" | "do"))
        {
            return true;
        }
        if kind == "macro_invocation" {
            if let Some(macro_node) = node.child_by_field_name("macro") {
                if let Some(name) = node_text(macro_node, source) {
                    let leaf = name.rsplit("::").next().unwrap_or(name).trim();
                    if matches!(leaf, "panic" | "unreachable" | "unimplemented" | "todo") {
                        return true;
                    }
                }
            }
        }
        if kind == "call_expression" {
            if let Some(func) = node.child_by_field_name("function") {
                if let Some(name) = node_text(func, source) {
                    let trimmed = name.trim();
                    let leaf = trimmed.rsplit("::").next().unwrap_or(trimmed);
                    if matches!(leaf, "panic" | "Err") {
                        return true;
                    }
                }
            }
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.is_named() {
                stack.push(child);
            } else if child.kind() == "unreachable" {
                return true;
            }
        }
    }
    false
}

fn is_error_propagation_try_expr(node: Node<'_>) -> bool {
    if node.child_by_field_name("body").is_some()
        || has_direct_child_kind(
            node,
            &["rules", "catch_clause", "catch_block", "finally_clause"],
        )
    {
        return false;
    }
    let mut cursor = node.walk();
    !node
        .children(&mut cursor)
        .any(|c| !c.is_named() && matches!(c.kind(), "with" | "catch" | "finally"))
}

fn is_elixir_rethrow_call(node: Node<'_>, source: &str) -> bool {
    node.child_by_field_name("target")
        .filter(|t| t.kind() == "identifier")
        .and_then(|t| node_text(t, source))
        .is_some_and(|t| matches!(t.trim(), "raise" | "reraise" | "throw"))
}

fn extract_zig_catch_payload_ident<'a>(catch_node: Node<'_>, source: &'a str) -> Option<&'a str> {
    let payload = find_direct_child_by_kind(catch_node, &["payload"])?;
    let ident = find_direct_child_by_kind(payload, &["identifier"])?;
    let name = node_text(ident, source)?.trim();
    (name != "_" && !name.is_empty()).then_some(name)
}

fn zig_return_propagates_error(node: Node<'_>, source: &str, payload: Option<&str>) -> bool {
    let Some(val) = first_non_comment_named_child(node) else {
        return false;
    };
    let Some(text) = node_text(val, source).map(str::trim) else {
        return false;
    };
    text.starts_with("error.") || payload.is_some_and(|err_name| text == err_name)
}

fn is_ruby_rethrow_call(node: Node<'_>, source: &str) -> bool {
    let Some(method) = node.child_by_field_name("method") else {
        return false;
    };
    if !node_text(method, source).is_some_and(|t| matches!(t.trim(), "raise" | "fail")) {
        return false;
    }
    match node.child_by_field_name("receiver") {
        None => true,
        Some(recv) => {
            node_text(recv, source).is_some_and(|t| matches!(t.trim(), "Kernel" | "::Kernel"))
        }
    }
}

fn statement_returns_silent_default(stmt: Node<'_>, source: &str) -> bool {
    let kind = stmt.kind();
    if matches!(kind, "return_statement" | "return_expression" | "return") {
        let mut cursor = stmt.walk();
        let mut exprs = Vec::new();
        for child in stmt.named_children(&mut cursor) {
            if child.is_extra() || is_comment_node(child) {
                continue;
            }
            if matches!(child.kind(), "expression_list" | "argument_list") {
                let mut list_cursor = child.walk();
                for item in child.named_children(&mut list_cursor) {
                    if !item.is_extra() && !is_comment_node(item) {
                        exprs.push(item);
                    }
                }
            } else {
                exprs.push(child);
            }
        }
        if exprs.is_empty() {
            return true;
        }
        return exprs
            .iter()
            .all(|&expr| is_silent_default_expr(expr, source));
    }

    // Swift `control_transfer_statement` (`return` / `return nil` / `return 0` / `return []`)
    if kind == "control_transfer_statement"
        && node_text(stmt, source).is_some_and(|t| t.trim_start().starts_with("return"))
    {
        return match stmt.child_by_field_name("result") {
            None => true,
            Some(result) => is_silent_default_expr(result, source),
        };
    }

    // Expression-oriented catch bodies (e.g., Rust `Err(_) => None` or Ruby implicit `nil`).
    let expr = unwrap_expression(stmt);
    is_silent_default_expr(expr, source)
}

fn unwrap_expression(mut node: Node<'_>) -> Node<'_> {
    loop {
        let kind = node.kind();
        if matches!(
            kind,
            "expression_statement" | "parenthesized_expression" | "return_expression"
        ) {
            if let Some(inner) = first_non_comment_named_child(node) {
                node = inner;
                continue;
            }
        }
        return node;
    }
}

fn is_silent_default_expr(node: Node<'_>, source: &str) -> bool {
    let expr = unwrap_expression(node);
    let Some(raw) = node_text(expr, source) else {
        return false;
    };
    let compact = collapse_whitespace(raw);
    if is_silent_default_text(&compact) {
        return true;
    }

    // Handle Rust `Ok(<silent_default>)` (e.g., `Ok(())`, `Ok(None)`, `Ok(Default::default())`).
    if let Some(inner) = compact
        .strip_prefix("Ok(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        return is_silent_default_text(inner.trim());
    }

    // Handle C# `default(T)` / `Array.Empty<T>()` / `Enumerable.Empty<T>()` / `new List<T>()` / `new Dictionary<K,V>()`.
    (compact.starts_with("default(") && compact.ends_with(')'))
        || (compact.starts_with("Array.Empty<") && compact.ends_with(">()"))
        || (compact.starts_with("Enumerable.Empty<") && compact.ends_with(">()"))
        || (compact.starts_with("ImmutableArray<") && compact.ends_with(">.Empty"))
        || (compact.starts_with("new List<") && compact.ends_with(">()"))
        || (compact.starts_with("new Dictionary<") && compact.ends_with(">()"))
}

fn is_silent_default_text(text: &str) -> bool {
    matches!(
        text,
        "null"
            | "nullptr"
            | "NULL"
            | "std::nullopt"
            | "nil"
            | "None"
            | "undefined"
            | "default"
            | "Default::default()"
            | "Unit"
            | "false"
            | "False"
            | "0"
            | "0.0"
            | "0u8"
            | "0u16"
            | "0u32"
            | "0u64"
            | "0usize"
            | "0i8"
            | "0i16"
            | "0i32"
            | "0i64"
            | "0isize"
            | "0f32"
            | "0f64"
            | "0m"
            | "0M"
            | "0f"
            | "0F"
            | "0d"
            | "0D"
            | "0L"
            | "0l"
            | "\"\""
            | "''"
            | "``"
            | "string.Empty"
            | "String.Empty"
            | "String::new()"
            | "\"\".to_string()"
            | "\"\".to_owned()"
            | "[]"
            | "[||]"
            | "[:]"
            | "{}"
            | "%{}"
            | "()"
            | ":ok"
            | "Nil"
            | "Ok ()"
            | "Right(())"
            | "List.empty"
            | "Map.empty"
            | "Set.empty"
            | "Seq.empty"
            | "Array.empty"
            | "Vector.empty"
            | "Option.empty"
            | "array()"
            | "vec![]"
            | "Vec::new()"
            | "HashMap::new()"
            | "BTreeMap::new()"
            | "HashSet::new()"
            | "BTreeSet::new()"
            | "list()"
            | "dict()"
            | "set()"
            | "tuple()"
            | "Collections.emptyList()"
            | "Collections.emptyMap()"
            | "Collections.emptySet()"
            | "List.of()"
            | "Map.of()"
            | "Set.of()"
            | "Optional.empty()"
            | "emptyList()"
            | "emptyMap()"
            | "emptySet()"
            | "listOf()"
            | "mapOf()"
            | "setOf()"
    )
}

pub(crate) fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = false;
    for ch in input.trim().chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 3. Symbol visibility classification (`api.visibility-widened`)
// ---------------------------------------------------------------------------

fn extract_symbol_visibilities(
    root: Node<'_>,
    symbol_nodes: &[SymbolNode<'_>],
    test_fns: &[CapturedNode<'_>],
    source: &str,
    semantics: LanguageSemantics,
) -> Vec<SymbolVisibility> {
    let named_exports = if matches!(
        semantics.visibility_model,
        VisibilityModel::ExportAndMemberModifiers
    ) {
        collect_named_exports(root, source)
    } else {
        HashSet::new()
    };

    symbol_nodes
        .iter()
        .filter_map(|sn| {
            // Skip implementation blocks (`impl Foo`) which don't have independent visibility.
            if sn.symbol.node_kind == "impl_item" {
                return None;
            }
            let name = sn.symbol.name.clone()?;
            let scope = enclosing_scope_names(sn.symbol.span, symbol_nodes, true);
            let visibility = classify_symbol_visibility(
                sn.node,
                &name,
                scope.is_empty(),
                source,
                semantics.visibility_model,
                &named_exports,
            );
            let in_test_scope =
                is_in_test_scope(sn.node, sn.symbol.span, test_fns, source, semantics);
            let header_span =
                compute_symbol_header_span(sn.node, sn.symbol.kind, sn.symbol.span, source);
            Some(SymbolVisibility {
                kind: sn.symbol.kind,
                name,
                scope,
                span: sn.symbol.span,
                header_span,
                visibility,
                in_test_scope,
                has_errors: sn.node.has_error(),
            })
        })
        .collect()
}

/// Computes the signature/header span for a symbol declaration, excluding implementation bodies
/// on functions/methods and class/trait containers (whose member declarations have their own
/// [`SymbolVisibility`] records). Data/contract definitions without method bodies (such as
/// structs, enums, interfaces, and type aliases) keep their full declaration span.
fn compute_symbol_header_span(
    node: Node<'_>,
    kind: SymbolKind,
    full_span: TextSpan,
    source: &str,
) -> TextSpan {
    let strip_body = match kind {
        SymbolKind::Function => true,
        SymbolKind::Type => matches!(
            node.kind(),
            "class_declaration"
                | "class_definition"
                | "class_specifier"
                | "class"
                | "module"
                | "named_module"
                | "module_defn"
                | "namespace"
                | "object_declaration"
                | "object_definition"
                | "companion_object"
                | "struct_declaration"
                | "struct_specifier"
                | "record_declaration"
                | "interface_declaration"
                | "protocol_declaration"
                | "trait_declaration"
                | "trait_definition"
                | "trait_item"
                | "mixin_declaration"
                | "extension_declaration"
                | "extension_type_declaration"
                | "enum_definition"
                | "call"
                | "mod_item"
        ),
    };
    if !strip_body {
        return full_span;
    }

    let body = node.child_by_field_name("body").or_else(|| {
        find_direct_child_by_kind(
            node,
            &[
                "block",
                "indented_block",
                "statement_block",
                "compound_statement",
                "function_body",
                "body_statement",
                "do_block",
                "suite",
                "declaration_list",
                "field_declaration_list",
                "class_body",
                "template_body",
                "extension_body",
                "enum_body",
                "enum_class_body",
                "protocol_body",
                "statements",
            ],
        )
    });
    let Some(body) = body else {
        return full_span;
    };

    // Find the last non-comment sibling immediately preceding `body` to anchor the end of the
    // signature (e.g. parameter list, return type, colon, or base-type list).
    let mut prev = body.prev_sibling();
    while let Some(sib) = prev {
        if !sib.is_extra() && !is_comment_node(sib) {
            let prev_span = TextSpan::from_node_in_source(sib, source);
            return TextSpan {
                start_line: full_span.start_line,
                end_line: prev_span.end_line.max(full_span.start_line),
                start_col: full_span.start_col,
                end_col: prev_span.end_col,
                start_byte: full_span.start_byte,
                end_byte: prev_span.end_byte.max(full_span.start_byte),
            };
        }
        prev = sib.prev_sibling();
    }

    full_span
}

fn collect_named_exports(root: Node<'_>, source: &str) -> HashSet<String> {
    let mut exported = HashSet::new();
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        if child.kind() != "export_statement" {
            continue;
        }
        // Skip re-exports like `export { foo } from "./other"` which do not export local bindings.
        if child.child_by_field_name("source").is_some() {
            continue;
        }
        let Some(clause) = find_direct_child_by_kind(child, &["export_clause"]) else {
            continue;
        };
        let mut clause_cursor = clause.walk();
        for spec in clause.named_children(&mut clause_cursor) {
            if spec.kind() != "export_specifier" {
                continue;
            }
            let target = spec
                .child_by_field_name("name")
                .or_else(|| first_named_child(spec));
            if let Some(ident) = target.and_then(|n| node_text(n, source)) {
                exported.insert(ident.trim().to_owned());
            }
        }
    }
    exported
}

fn classify_symbol_visibility(
    node: Node<'_>,
    name: &str,
    is_top_level: bool,
    source: &str,
    model: VisibilityModel,
    named_exports: &HashSet<String>,
) -> VisibilityLevel {
    match model {
        VisibilityModel::ModifierBased {
            default_top_level,
            default_member,
        } => classify_modifier_based_visibility(node, source, default_top_level, default_member),
        VisibilityModel::ExportAndMemberModifiers => {
            classify_export_and_member_visibility(node, name, is_top_level, source, named_exports)
        }
        VisibilityModel::UppercaseIdentifier => {
            if name.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                VisibilityLevel::Public
            } else {
                VisibilityLevel::Private
            }
        }
        VisibilityModel::LeadingUnderscorePrivate => {
            let is_dunder = name.starts_with("__") && name.ends_with("__") && name.len() >= 4;
            if name.starts_with('_') && !is_dunder {
                VisibilityLevel::Private
            } else {
                VisibilityLevel::Public
            }
        }
    }
}

#[derive(Default)]
struct ModifierFlags {
    widest: Option<VisibilityLevel>,
}

impl ModifierFlags {
    fn set(&mut self, level: VisibilityLevel) {
        self.widest = Some(match self.widest {
            Some(existing) => existing.max(level),
            None => level,
        });
    }

    fn record(&mut self, raw: &str) {
        let compact: String = raw.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        // Swift setter-only modifiers (e.g., `private(set)`, `internal(set)`) do not narrow
        // read visibility when paired with `public`.
        if compact.ends_with("(set)") {
            return;
        }
        if compact == "public" || compact == "pub" || compact == "open" {
            self.set(VisibilityLevel::Public);
        } else if compact == "internal"
            || compact == "package"
            || compact == "file"
            || (compact.starts_with("pub(") && compact != "pub(self)")
            || (compact.starts_with("private[") && compact != "private[this]")
        {
            self.set(VisibilityLevel::Internal);
        } else if compact == "protected" || compact.starts_with("protected[") {
            self.set(VisibilityLevel::Protected);
        } else if compact == "private"
            || compact == "private[this]"
            || compact == "fileprivate"
            || compact == "pub(self)"
            || compact == "local"
        {
            self.set(VisibilityLevel::Private);
        }
    }

    const fn resolve(self) -> Option<VisibilityLevel> {
        self.widest
    }
}

fn classify_modifier_based_visibility(
    node: Node<'_>,
    source: &str,
    default_top_level: VisibilityLevel,
    default_member: VisibilityLevel,
) -> VisibilityLevel {
    // Elixir `def`/`defmacro`/`defguard`/`defn` (public) vs `defp`/`defmacrop`/`defguardp`/`defnp` (private).
    if node.kind() == "call" {
        if let Some(level) = classify_elixir_def_visibility(node, source) {
            return level;
        }
    }

    // Lua `local f = function() ... end` wraps `assignment_statement` in `variable_declaration`.
    if node.kind() == "assignment_statement"
        && node
            .parent()
            .is_some_and(|parent| parent.kind() == "variable_declaration")
    {
        return VisibilityLevel::Private;
    }

    let mut flags = ModifierFlags::default();
    collect_direct_visibility_modifiers(node, source, &mut flags);

    if let Some(level) = flags.resolve() {
        return level;
    }

    // Ruby inline visibility wrapper (`private def foo ... end`) and section-level `private`/`protected`/`public`.
    if matches!(node.kind(), "method" | "singleton_method") {
        if let Some(level) = classify_ruby_method_visibility(node, source) {
            return level;
        }
    }

    // C++ class/struct member visibility via preceding `access_specifier` (`public:`, `protected:`, `private:`).
    if let Some(level) = classify_cpp_member_visibility(node, source) {
        return level;
    }

    classify_default_visibility_by_ancestor(node, default_top_level, default_member)
}

fn collect_direct_visibility_modifiers(node: Node<'_>, source: &str, flags: &mut ModifierFlags) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if !child.is_named() {
            // Zig `"pub"` and Lua `"local"` are unnamed keyword children on declarations.
            if matches!(child.kind(), "pub" | "local") {
                flags.record(child.kind());
            }
            continue;
        }
        match child.kind() {
            "modifier" | "visibility_modifier" | "accessibility_modifier" | "access_modifier" => {
                if let Some(text) = node_text(child, source) {
                    flags.record(text);
                }
            }
            // C/C++ file-local `static` function/declaration storage class.
            "storage_class_specifier" => {
                if node_text(child, source).is_some_and(|t| t.trim() == "static") {
                    flags.set(VisibilityLevel::Private);
                }
            }
            // Java / Kotlin / Swift / Scala container `modifiers` node holding keyword tokens or access/visibility modifiers.
            "modifiers" => {
                let mut mod_cursor = child.walk();
                for mod_child in child.children(&mut mod_cursor) {
                    if matches!(mod_child.kind(), "visibility_modifier" | "access_modifier")
                        || !mod_child.is_named()
                    {
                        if let Some(text) = node_text(mod_child, source) {
                            flags.record(text);
                        }
                    }
                }
            }
            // F# `let private f x = ...`, `member private this.M()`, `type internal T = ...`
            "function_or_value_defn"
            | "type_declaration"
            | "record_type_defn"
            | "union_type_defn"
            | "interface_type_defn"
            | "enum_type_defn"
            | "type_abbrev_defn"
            | "delegate_type_defn"
            | "anon_type_defn" => {
                collect_fsharp_nested_access_modifier(child, source, flags);
            }
            _ => {}
        }
    }
}

fn classify_default_visibility_by_ancestor(
    node: Node<'_>,
    default_top_level: VisibilityLevel,
    default_member: VisibilityLevel,
) -> VisibilityLevel {
    // No explicit access modifier: distinguish interface/trait members vs type members vs top-level.
    let mut ancestor = node.parent();
    while let Some(parent) = ancestor {
        match parent.kind() {
            "interface_declaration" | "trait_item" | "protocol_declaration" | "protocol_body" => {
                return VisibilityLevel::Public;
            }
            "namespace_definition" if parent.child_by_field_name("name").is_none() => {
                // Anonymous C++ `namespace { ... }` gives internal linkage.
                return VisibilityLevel::Private;
            }
            "class_declaration" | "class_definition" | "struct_declaration"
            | "record_declaration" | "enum_declaration" | "enum_definition" | "impl_item"
            | "struct_item" | "enum_item" | "object_declaration" | "object_definition"
            | "companion_object" | "trait_declaration" | "trait_definition" | "class"
            | "module" | "class_body" | "template_body" | "enum_body" | "enum_class_body"
            | "declaration_list" => {
                // Keep walking past `declaration_list` to distinguish namespace vs class/interface.
                if parent.kind() != "declaration_list" {
                    return default_member;
                }
            }
            "namespace_declaration"
            | "file_scoped_namespace_declaration"
            | "compilation_unit"
            | "source_file"
            | "translation_unit"
            | "program"
            | "file"
            | "chunk"
            | "named_module"
            | "namespace"
            | "module_defn"
            | "package_clause"
            | "mod_item" => return default_top_level,
            _ => {}
        }
        ancestor = parent.parent();
    }

    default_top_level
}

fn classify_elixir_def_visibility(node: Node<'_>, source: &str) -> Option<VisibilityLevel> {
    let target = node
        .child_by_field_name("target")
        .filter(|t| t.kind() == "identifier")?;
    match node_text(target, source)?.trim() {
        "defp" | "defmacrop" | "defguardp" | "defnp" => Some(VisibilityLevel::Private),
        "def" | "defmacro" | "defguard" | "defn" | "defdelegate" | "defmodule" | "defprotocol"
        | "defimpl" => Some(VisibilityLevel::Public),
        _ => None,
    }
}

fn collect_fsharp_nested_access_modifier(
    container: Node<'_>,
    source: &str,
    flags: &mut ModifierFlags,
) {
    let mut cursor = container.walk();
    for child in container.named_children(&mut cursor) {
        if child.kind() == "access_modifier" {
            if let Some(text) = node_text(child, source) {
                flags.record(text);
            }
        } else if matches!(
            child.kind(),
            "function_declaration_left" | "value_declaration_left" | "type_name"
        ) {
            if let Some(access) = find_direct_child_by_kind(child, &["access_modifier"]) {
                if let Some(text) = node_text(access, source) {
                    flags.record(text);
                }
            }
        }
    }
}

fn parse_ruby_visibility_keyword(raw: &str) -> Option<VisibilityLevel> {
    match raw.trim() {
        "private" | "private_class_method" => Some(VisibilityLevel::Private),
        "protected" => Some(VisibilityLevel::Protected),
        "public" | "public_class_method" => Some(VisibilityLevel::Public),
        _ => None,
    }
}

fn inline_ruby_method_visibility(node: Node<'_>, source: &str) -> Option<VisibilityLevel> {
    let parent = node.parent().filter(|p| p.kind() == "argument_list")?;
    let call = parent.parent().filter(|gp| gp.kind() == "call")?;
    let method = call.child_by_field_name("method")?;
    parse_ruby_visibility_keyword(node_text(method, source)?)
}

fn ruby_in_singleton_class(node: Node<'_>) -> bool {
    let mut cur = node.parent();
    while let Some(parent) = cur {
        match parent.kind() {
            "singleton_class" => return true,
            "class" | "module" => return false,
            _ => cur = parent.parent(),
        }
    }
    false
}

fn classify_ruby_method_visibility(node: Node<'_>, source: &str) -> Option<VisibilityLevel> {
    if let Some(level) = inline_ruby_method_visibility(node, source) {
        return Some(level);
    }

    // Bare `private`/`protected` in a class body does not affect `def self.foo` class methods
    // unless defined inside a `class << self` singleton class block.
    if node.kind() == "singleton_method" && !ruby_in_singleton_class(node) {
        return None;
    }

    // Section form inside `body_statement`: scan preceding siblings in reverse for bare visibility markers.
    let mut prev = node.prev_named_sibling();
    while let Some(sib) = prev {
        let is_bare_marker = sib.kind() == "identifier"
            || (sib.kind() == "call"
                && sib.child_by_field_name("arguments").is_none()
                && sib.child_by_field_name("receiver").is_none());
        if is_bare_marker {
            if let Some(level) = node_text(sib, source).and_then(parse_ruby_visibility_keyword) {
                return Some(level);
            }
        }
        prev = sib.prev_named_sibling();
    }
    None
}

fn classify_cpp_member_visibility(node: Node<'_>, source: &str) -> Option<VisibilityLevel> {
    let (member_node, list) = match node.parent()? {
        p if p.kind() == "field_declaration_list" => (node, p),
        p if p.kind() == "template_declaration" => {
            let gp = p
                .parent()
                .filter(|g| g.kind() == "field_declaration_list")?;
            (p, gp)
        }
        _ => return None,
    };
    let mut prev = member_node.prev_named_sibling();
    while let Some(sib) = prev {
        if sib.kind() == "access_specifier" {
            match node_text(sib, source).map(str::trim) {
                Some("public") => return Some(VisibilityLevel::Public),
                Some("protected") => return Some(VisibilityLevel::Protected),
                Some("private") => return Some(VisibilityLevel::Private),
                _ => {}
            }
        }
        prev = sib.prev_named_sibling();
    }
    // No preceding access_specifier: C++ `class` defaults to `Private`, `struct` defaults to `Public`.
    match list.parent().map(|gp| gp.kind()) {
        Some("class_specifier") => Some(VisibilityLevel::Private),
        Some("struct_specifier") => Some(VisibilityLevel::Public),
        _ => None,
    }
}

fn classify_export_and_member_visibility(
    node: Node<'_>,
    name: &str,
    is_top_level: bool,
    source: &str,
    named_exports: &HashSet<String>,
) -> VisibilityLevel {
    if matches!(
        node.kind(),
        "method_definition" | "public_field_definition" | "field_definition"
    ) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "accessibility_modifier" {
                match node_text(child, source).map(str::trim) {
                    Some("private") => return VisibilityLevel::Private,
                    Some("protected") => return VisibilityLevel::Protected,
                    Some("public") => return VisibilityLevel::Public,
                    _ => {}
                }
            }
        }
        return VisibilityLevel::Public;
    }

    if let Some(parent) = node.parent() {
        if parent.kind() == "export_statement" {
            return VisibilityLevel::Public;
        }
        if matches!(
            parent.kind(),
            "lexical_declaration" | "variable_declaration"
        ) && parent
            .parent()
            .is_some_and(|gp| gp.kind() == "export_statement")
        {
            return VisibilityLevel::Public;
        }
    }

    if is_top_level && named_exports.contains(name) {
        return VisibilityLevel::Public;
    }

    VisibilityLevel::Private
}

fn is_in_test_scope(
    node: Node<'_>,
    span: TextSpan,
    test_fns: &[CapturedNode<'_>],
    source: &str,
    semantics: LanguageSemantics,
) -> bool {
    if test_fns.iter().any(|tf| span_contains(tf.span, span)) {
        return true;
    }

    if !semantics.has_cfg_test_modules {
        return false;
    }

    if has_cfg_test_attribute(node, source) {
        return true;
    }

    let mut current = node.parent();
    while let Some(curr) = current {
        if curr.kind() == "mod_item" && has_cfg_test_attribute(curr, source) {
            return true;
        }
        current = curr.parent();
    }
    false
}

fn has_cfg_test_attribute(mod_node: Node<'_>, source: &str) -> bool {
    let mut sibling = mod_node.prev_sibling();
    while let Some(sib) = sibling {
        let kind = sib.kind();
        if is_comment_node(sib) {
            sibling = sib.prev_sibling();
            continue;
        }
        if kind == "attribute_item" {
            if let Some(text) = node_text(sib, source) {
                let compact = collapse_whitespace(text);
                if compact.contains("cfg(test)") || compact.contains("cfg(all(test,") {
                    return true;
                }
            }
            sibling = sib.prev_sibling();
            continue;
        }
        break;
    }
    false
}

// ---------------------------------------------------------------------------
// 4. Function complexity metrics (`code.complexity-spike`)
// ---------------------------------------------------------------------------

pub(crate) fn find_function_body(node: Node<'_>) -> Option<Node<'_>> {
    // F# `declaration_expression` / `value_declaration` wrap `function_or_value_defn` (field `body`).
    if matches!(node.kind(), "declaration_expression" | "value_declaration") {
        if let Some(defn) = find_direct_child_by_kind(node, &["function_or_value_defn"]) {
            if let Some(body) = defn.child_by_field_name("body") {
                return Some(body);
            }
        }
    }
    // F# `member_defn` wraps `method_or_prop_defn` (field `body` or `block`).
    if node.kind() == "member_defn" {
        if let Some(method) = find_direct_child_by_kind(node, &["method_or_prop_defn"]) {
            if let Some(body) = method
                .child_by_field_name("body")
                .or_else(|| method.child_by_field_name("block"))
            {
                return Some(body);
            }
        }
    }

    let raw = node.child_by_field_name("body").or_else(|| {
        find_direct_child_by_kind(
            node,
            &[
                "function_body",
                "block",
                "indented_block",
                "do_block",
                "compound_statement",
                "body_statement",
                "statements",
                "statement_block",
                "suite",
            ],
        )
    })?;
    // Unwrap wrapper `function_body` nodes (Kotlin / Swift / Dart) to their inner block/statements when present.
    if raw.kind() == "function_body" {
        if let Some(inner) = find_direct_child_by_kind(raw, &["block", "statements"]) {
            return Some(inner);
        }
    }
    Some(raw)
}

fn extract_function_metrics(
    function_defs: &[CapturedNode<'_>],
    symbol_nodes: &[SymbolNode<'_>],
    source: &str,
) -> Vec<FunctionMetrics> {
    function_defs
        .iter()
        .map(|item| {
            let name = match_symbol_name_for_span(item.span, item.node, symbol_nodes);
            let scope = enclosing_scope_names(item.span, symbol_nodes, true);
            let body = find_function_body(item.node).unwrap_or(item.node);
            let (max_nesting, cyclomatic) = measure_body_complexity(body, item.node.id(), source);

            FunctionMetrics {
                name,
                scope,
                span: item.span,
                line_count: item.span.line_count() as usize,
                max_nesting,
                cyclomatic,
                has_errors: item.node.has_error(),
            }
        })
        .collect()
}

fn measure_body_complexity(body: Node<'_>, owner_fn_id: usize, source: &str) -> (usize, usize) {
    let mut max_nesting = 0usize;
    let mut cyclomatic = 1usize;

    // Explicit stack of `(node, current_nesting_depth)` avoids deep recursion overflow.
    let mut stack: Vec<(Node<'_>, usize)> = vec![(body, 0)];

    while let Some((node, depth)) = stack.pop() {
        let kind = node.kind();

        // Do not bleed nested function/closure complexity into the enclosing function.
        if node.id() != body.id() && node.id() != owner_fn_id && is_nested_function_boundary(kind) {
            continue;
        }

        let mut next_depth = depth;
        if node.id() != owner_fn_id {
            if is_nesting_construct(node, source) {
                next_depth = depth.saturating_add(1);
                if next_depth > max_nesting {
                    max_nesting = next_depth;
                }
            }
            if is_cyclomatic_decision(node, source) {
                cyclomatic = cyclomatic.saturating_add(1);
            }
        }

        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if !child.is_extra() && !is_comment_node(child) {
                stack.push((child, next_depth));
            }
        }
    }

    (max_nesting, cyclomatic)
}

fn is_nested_function_boundary(kind: &str) -> bool {
    matches!(
        kind,
        "function_item"
            | "function_declaration"
            | "generator_function_declaration"
            | "function_definition"
            | "function_expression"
            | "anonymous_function"
            | "method_declaration"
            | "method_definition"
            | "method"
            | "singleton_method"
            | "constructor_declaration"
            | "compact_constructor_declaration"
            | "secondary_constructor"
            | "init_declaration"
            | "deinit_declaration"
            | "local_function_statement"
            | "local_function_declaration"
            | "getter_declaration"
            | "setter_declaration"
            | "fun_expression"
            | "arrow_function"
            | "closure_expression"
            | "lambda_expression"
            | "lambda_literal"
            | "anonymous_method_expression"
            | "func_literal"
            | "lambda"
    )
}

fn is_nesting_construct(node: Node<'_>, source: &str) -> bool {
    let kind = node.kind();
    if matches!(kind, "if_statement" | "if_expression" | "if") {
        // `else if` chains stay at the same nesting level as the parent `if`.
        return !is_else_if_branch(node);
    }
    if kind == "call" {
        return is_elixir_control_flow_call(node, source);
    }
    matches!(
        kind,
        "for_statement"
            | "for_in_statement"
            | "for_each_statement"
            | "foreach_statement"
            | "enhanced_for_statement"
            | "for_range_loop"
            | "for_expression"
            | "for"
            | "while_statement"
            | "while_expression"
            | "while"
            | "until"
            | "do_statement"
            | "do_while_statement"
            | "do_while_expression"
            | "repeat_statement"
            | "repeat_while_statement"
            | "loop_expression"
            | "switch_statement"
            | "switch_expression"
            | "expression_switch_statement"
            | "type_switch_statement"
            | "select_statement"
            | "match_expression"
            | "match_statement"
            | "when_expression"
            | "case"
            | "case_match"
            | "unless"
            | "guard_statement"
            | "try_statement"
            | "try_with_resources_statement"
            | "try_expression"
            | "seh_try_statement"
            | "begin"
            | "with_statement"
            | "using_statement"
            | "synchronized_statement"
            | "lock_statement"
            | "fixed_statement"
            | "checked_statement"
    )
}

fn is_elixir_control_flow_call(node: Node<'_>, source: &str) -> bool {
    node.child_by_field_name("target")
        .filter(|t| t.kind() == "identifier")
        .and_then(|t| node_text(t, source))
        .is_some_and(|kw| {
            matches!(
                kw.trim(),
                "if" | "unless" | "case" | "cond" | "with" | "try" | "for" | "receive"
            )
        })
}

fn is_else_if_branch(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    if matches!(parent.kind(), "else_clause" | "else") {
        return true;
    }
    if matches!(parent.kind(), "if_statement" | "if_expression" | "if") {
        if parent
            .child_by_field_name("alternative")
            .is_some_and(|alt| alt.id() == node.id())
        {
            return true;
        }
        // Swift `if ... else if ...` attaches nested `if_statement` directly after an `else` child.
        if has_direct_child_kind(parent, &["else"])
            && parent
                .named_child(
                    u32::try_from(parent.named_child_count().saturating_sub(1)).unwrap_or(0),
                )
                .is_some_and(|last| last.id() == node.id())
        {
            return true;
        }
    }
    false
}

fn is_unconditional_cyclomatic_node(kind: &str) -> bool {
    matches!(
        kind,
        "if_statement"
            | "if_expression"
            | "if"
            | "elif_clause"
            | "elif_expression"
            | "elsif"
            | "else_if_clause"
            | "elseif_statement"
            | "if_modifier"
            | "unless"
            | "unless_modifier"
            | "guard_statement"
            | "for_statement"
            | "for_in_statement"
            | "for_each_statement"
            | "foreach_statement"
            | "enhanced_for_statement"
            | "for_range_loop"
            | "for_expression"
            | "for"
            | "while_statement"
            | "while_expression"
            | "while"
            | "while_modifier"
            | "until"
            | "until_modifier"
            | "do_statement"
            | "do_while_statement"
            | "do_while_expression"
            | "repeat_statement"
            | "repeat_while_statement"
            | "loop_expression"
            | "catch_clause"
            | "catch_block"
            | "catch_expression"
            | "except_clause"
            | "seh_except_clause"
            | "rescue"
            | "rescue_modifier"
            | "conditional_expression"
            | "conditional"
            | "ternary_expression"
            | "switch_statement_case"
            | "switch_expression_case"
            | "expression_case"
            | "type_case"
            | "communication_case"
            | "when"
            | "in_clause"
            | "match_conditional_expression"
            | "conjunction_expression"
            | "disjunction_expression"
            | "logical_and_expression"
            | "logical_or_expression"
            | "if_null_expression"
            | "nil_coalescing_expression"
    )
}

fn is_cyclomatic_decision(node: Node<'_>, source: &str) -> bool {
    let kind = node.kind();
    if is_unconditional_cyclomatic_node(kind) {
        return true;
    }
    match kind {
        "call" => is_elixir_control_flow_call(node, source),
        "switch_case" | "when_entry" => {
            // Skip Zig `else =>` and Kotlin `else ->` catch-all arms.
            !node_text(node, source).is_some_and(|t| starts_with_keyword(t, "else"))
        }
        "case_statement" | "switch_block_statement_group" | "switch_rule" | "switch_entry" => {
            !node_text(node, source).is_some_and(|t| starts_with_keyword(t, "default"))
        }
        "case_clause" => !is_unguarded_wildcard_arm(node, source, &["guard"]),
        "rule" => {
            !(node.child_by_field_name("guard").is_none()
                && node
                    .child_by_field_name("pattern")
                    .and_then(|p| node_text(p, source))
                    .is_some_and(|t| t.trim() == "_"))
        }
        "stab_clause" => !node
            .child_by_field_name("left")
            .and_then(|l| node_text(l, source))
            .is_some_and(|t| matches!(t.trim(), "_" | "true")),
        "match_arm" => {
            if let Some(pattern) = node.child_by_field_name("pattern") {
                if pattern.child_by_field_name("condition").is_none()
                    && !has_guard_keyword(pattern, source)
                    && node_text(pattern, source).is_some_and(|t| t.trim() == "_")
                {
                    return false;
                }
            }
            true
        }
        "switch_section" => {
            let mut cursor = node.walk();
            !node
                .named_children(&mut cursor)
                .any(|child| child.kind() == "default_switch_label")
        }
        "binary_expression" | "boolean_operator" | "binary" | "infix_expression"
        | "binary_operator" => is_short_circuit_logical_op(node, source),
        _ => false,
    }
}

fn is_unguarded_wildcard_arm(node: Node<'_>, source: &str, guard_kinds: &[&str]) -> bool {
    !has_direct_child_kind(node, guard_kinds)
        && node
            .child_by_field_name("pattern")
            .and_then(|p| node_text(p, source))
            .is_some_and(|t| t.trim() == "_")
}

fn is_short_circuit_logical_op(node: Node<'_>, source: &str) -> bool {
    if let Some(op) = node.child_by_field_name("operator") {
        return node_text(op, source)
            .is_some_and(|t| matches!(t.trim(), "&&" | "||" | "??" | "?:" | "and" | "or"));
    }
    let mut cursor = node.walk();
    node.children(&mut cursor).any(|child| {
        (!child.is_named() || child.kind() == "infix_op")
            && node_text(child, source)
                .is_some_and(|t| matches!(t.trim(), "&&" | "||" | "??" | "?:" | "and" | "or"))
    })
}

fn starts_with_keyword(text: &str, keyword: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.strip_prefix(keyword).is_some_and(|rest| {
        !rest
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

// ---------------------------------------------------------------------------
// 5. Normalized AST/token block fingerprinting (`code.duplicate-block`)
// ---------------------------------------------------------------------------

fn extract_block_fingerprints(
    language_id: &'static str,
    root: Node<'_>,
    function_defs: &[CapturedNode<'_>],
    symbol_nodes: &[SymbolNode<'_>],
    source: &str,
    min_lines: usize,
    min_tokens: usize,
) -> Vec<BlockFingerprint> {
    let mut fingerprints = Vec::new();
    let mut fn_body_ids = HashSet::new();

    for func in function_defs {
        if func.node.has_error() {
            continue;
        }
        let line_count = func.span.line_count() as usize;
        if line_count < min_lines {
            continue;
        }
        let body = find_function_body(func.node).unwrap_or(func.node);
        fn_body_ids.insert(body.id());
        if let Some(wrapper) = func
            .node
            .child_by_field_name("body")
            .or_else(|| find_direct_child_by_kind(func.node, &["function_body"]))
        {
            fn_body_ids.insert(wrapper.id());
        }

        let (hash, token_count) = fingerprint_subtree(language_id, body, source);
        if token_count >= min_tokens {
            let name = match_symbol_name_for_span(func.span, func.node, symbol_nodes);
            let scope = enclosing_scope_names(func.span, symbol_nodes, true);
            fingerprints.push(BlockFingerprint {
                hash,
                name,
                scope,
                is_function: true,
                span: func.span,
                line_count,
                token_count,
            });
        }
    }

    // Also fingerprint standalone multi-line compound blocks (e.g., duplicated branches or loops)
    // that are not already fingerprinted as a direct function body.
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.has_error() {
            continue;
        }
        if is_block_node_kind(node.kind()) && !fn_body_ids.contains(&node.id()) {
            let span = TextSpan::from_node_in_source(node, source);
            let line_count = span.line_count() as usize;
            if line_count >= min_lines {
                let (hash, token_count) = fingerprint_subtree(language_id, node, source);
                if token_count >= min_tokens {
                    let mut scope = enclosing_scope_names(span, symbol_nodes, true);
                    let enclosing_name = scope.pop();
                    fingerprints.push(BlockFingerprint {
                        hash,
                        name: enclosing_name,
                        scope,
                        is_function: false,
                        span,
                        line_count,
                        token_count,
                    });
                }
            }
        }

        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if !child.is_extra() && !is_comment_node(child) {
                stack.push(child);
            }
        }
    }

    fingerprints.sort_by_key(|fp| (fp.span.start_byte, fp.span.end_byte, !fp.is_function));
    fingerprints.dedup_by(|a, b| {
        a.span.start_byte == b.span.start_byte && a.span.end_byte == b.span.end_byte
    });
    fingerprints
}

fn fingerprint_subtree<'a>(language_id: &str, root: Node<'_>, source: &'a str) -> (u128, usize) {
    enum Step<'tree> {
        Enter(Node<'tree>),
        Exit,
    }

    let mut hasher = Fnv1a128::new();
    hasher.write_tag_str(0x00, language_id);

    let mut ident_map: HashMap<&'a str, u32> = HashMap::new();
    let mut next_ident_id: u32 = 0;
    let mut token_count = 0usize;

    let mut stack = vec![Step::Enter(root)];
    while let Some(step) = stack.pop() {
        match step {
            Step::Exit => hasher.write_byte(0x02),
            Step::Enter(node) => {
                if node.is_extra() || is_comment_node(node) {
                    continue;
                }

                let child_count = node.child_count();
                if child_count == 0 {
                    token_count = token_count.saturating_add(1);
                    hash_leaf_token(
                        node,
                        source,
                        &mut hasher,
                        &mut ident_map,
                        &mut next_ident_id,
                    );
                    continue;
                }

                // Treat string literals with internal fragment children as a single normalized
                // literal leaf so `"hello"` and `"world"` normalize identically across grammars.
                if is_string_literal_kind(node.kind()) {
                    token_count = token_count.saturating_add(1);
                    hasher.write_tag_str(0x04, "STR");
                    continue;
                }

                hasher.write_tag_str(0x01, node.kind());
                stack.push(Step::Exit);

                let count = u32::try_from(child_count).unwrap_or(u32::MAX);
                for idx in (0..count).rev() {
                    if let Some(child) = node.child(idx) {
                        stack.push(Step::Enter(child));
                    }
                }
            }
        }
    }

    (hasher.finish(), token_count)
}

fn hash_leaf_token<'a>(
    node: Node<'_>,
    source: &'a str,
    hasher: &mut Fnv1a128,
    ident_map: &mut HashMap<&'a str, u32>,
    next_ident_id: &mut u32,
) {
    let text = node_text(node, source).unwrap_or("");
    if !node.is_named() {
        hasher.write_tag_str(0x03, text);
        return;
    }

    let kind = node.kind();
    if is_string_literal_kind(kind) {
        hasher.write_tag_str(0x04, "STR");
    } else if is_number_literal_kind(kind) {
        hasher.write_tag_str(0x04, "NUM");
    } else if is_preserved_literal_kind(kind) {
        hasher.write_tag_str(0x04, text);
    } else if is_member_or_type_name(node) {
        hasher.write_tag_str(0x05, text);
    } else if is_alpha_renamable_ident(node) {
        let id = *ident_map.entry(text).or_insert_with(|| {
            let assigned = *next_ident_id;
            *next_ident_id = next_ident_id.saturating_add(1);
            assigned
        });
        hasher.write_byte(0x06);
        hasher.write_bytes(&id.to_le_bytes());
    } else {
        hasher.write_tag_str(0x07, kind);
        hasher.write_tag_str(0x07, text);
    }
}

fn is_string_literal_kind(kind: &str) -> bool {
    matches!(
        kind,
        "string"
            | "string_literal"
            | "raw_string_literal"
            | "interpreted_string_literal"
            | "verbatim_string_literal"
            | "interpolated_string_expression"
            | "multiline_string_literal"
            | "multi_line_string_literal"
            | "line_string_literal"
            | "encapsed_string"
            | "heredoc"
            | "heredoc_body"
            | "nowdoc"
            | "bare_string"
            | "concatenated_string"
            | "template_string"
            | "triple_quoted_string"
            | "verbatim_string"
            | "format_string"
            | "format_triple_quoted_string"
            | "multiline_string"
            | "char"
            | "character"
            | "charlist"
            | "char_literal"
            | "character_literal"
    )
}

fn is_number_literal_kind(kind: &str) -> bool {
    matches!(
        kind,
        "integer"
            | "integer_literal"
            | "decimal_integer_literal"
            | "hex_integer_literal"
            | "octal_integer_literal"
            | "binary_integer_literal"
            | "decimal_floating_point_literal"
            | "hex_floating_point_literal"
            | "floating_point_literal"
            | "float"
            | "float_literal"
            | "number"
            | "number_literal"
            | "real_literal"
            | "int_literal"
            | "xint"
            | "int"
            | "int16"
            | "uint16"
            | "int32"
            | "uint32"
            | "int64"
            | "uint64"
            | "nativeint"
            | "unativeint"
            | "ieee32"
            | "ieee64"
            | "decimal"
            | "hex_literal"
            | "oct_literal"
            | "bin_literal"
            | "imaginary_literal"
    )
}

fn is_preserved_literal_kind(kind: &str) -> bool {
    matches!(
        kind,
        "true"
            | "false"
            | "bool"
            | "boolean"
            | "boolean_literal"
            | "unit"
            | "null"
            | "null_literal"
            | "nil"
            | "nil_literal"
            | "none"
            | "undefined"
    )
}

fn is_member_or_type_name(node: Node<'_>) -> bool {
    let kind = node.kind();
    if matches!(
        kind,
        "property_identifier"
            | "field_identifier"
            | "type_identifier"
            | "predefined_type"
            | "primitive_type"
            | "shorthand_property_identifier"
    ) {
        return true;
    }

    if let Some(parent) = node.parent() {
        if is_positional_member_or_callee(parent, node) {
            return true;
        }
        let pkind = parent.kind();
        if matches!(
            pkind,
            "member_access_expression"
                | "member_expression"
                | "member_call_expression"
                | "nullsafe_member_call_expression"
                | "scoped_call_expression"
                | "function_call_expression"
                | "function_call"
                | "method_invocation"
                | "field_access"
                | "field_expression"
                | "dot"
                | "dot_index_expression"
                | "method_index_expression"
                | "selector_expression"
                | "attribute"
                | "scoped_identifier"
                | "call_expression"
                | "invocation_expression"
                | "call"
                | "macro_invocation"
        ) {
            for field in [
                "name",
                "field",
                "member",
                "right",
                "property",
                "attribute",
                "function",
                "method",
                "target",
                "macro",
            ] {
                if parent
                    .child_by_field_name(field)
                    .is_some_and(|c| c.id() == node.id())
                {
                    return true;
                }
            }
        }
    }

    false
}

fn is_positional_member_or_callee(parent: Node<'_>, node: Node<'_>) -> bool {
    match parent.kind() {
        // Swift `obj.member` wraps the member name in `(navigation_suffix (simple_identifier))`.
        "navigation_suffix" => true,
        // Kotlin `obj.member` has receiver at named child 0 and member name as a subsequent child.
        "navigation_expression" => parent
            .named_child(0)
            .is_some_and(|first| first.id() != node.id()),
        // Kotlin/Swift `foo(...)` free calls place the callee at named child 0 without a field name.
        "call_expression" => {
            parent.child_by_field_name("function").is_none()
                && parent
                    .named_child(0)
                    .is_some_and(|first| first.id() == node.id())
        }
        _ => false,
    }
}

fn is_alpha_renamable_ident(node: Node<'_>) -> bool {
    match node.kind() {
        "identifier" | "simple_identifier" | "variable_name" | "shorthand_field_identifier" => true,
        // PHP variables parse as `(variable_name "$" (name))` where `(name)` is the variable leaf.
        "name" => node
            .parent()
            .is_some_and(|parent| parent.kind() == "variable_name"),
        _ => false,
    }
}

/// Deterministic 128-bit FNV-1a hasher (stable across runs, platforms, and Rust versions).
struct Fnv1a128(u128);

impl Fnv1a128 {
    const OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

    const fn new() -> Self {
        Self(Self::OFFSET_BASIS)
    }

    fn write_byte(&mut self, byte: u8) {
        self.0 ^= u128::from(byte);
        self.0 = self.0.wrapping_mul(Self::PRIME);
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_byte(byte);
        }
    }

    fn write_tag_str(&mut self, tag: u8, text: &str) {
        self.write_byte(tag);
        self.write_bytes(text.as_bytes());
        self.write_byte(0xff);
    }

    const fn finish(self) -> u128 {
        self.0
    }
}

// ---------------------------------------------------------------------------
// Generic Tree-sitter node traversal helpers
// ---------------------------------------------------------------------------

fn node_text<'a>(node: Node<'_>, source: &'a str) -> Option<&'a str> {
    source.get(node.start_byte()..node.end_byte())
}

pub(crate) fn is_comment_node(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "comment"
            | "line_comment"
            | "block_comment"
            | "multiline_comment"
            | "doc_comment"
            | "xml_doc"
            | "documentation_comment"
            | "documentation_block_comment"
    )
}

pub(crate) fn is_block_node_kind(kind: &str) -> bool {
    matches!(
        kind,
        "block"
            | "indented_block"
            | "statement_block"
            | "compound_statement"
            | "constructor_body"
            | "body_statement"
            | "then"
            | "do"
            | "do_block"
            | "body"
            | "block_body"
            | "colon_block"
            | "statements"
            | "suite"
    )
}

fn first_named_child(node: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).next()
}

fn first_non_comment_named_child(node: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|child| !child.is_extra() && !is_comment_node(*child))
}

fn find_direct_child_by_kind<'tree>(node: Node<'tree>, kinds: &[&str]) -> Option<Node<'tree>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|child| kinds.contains(&child.kind()))
}

fn has_direct_child_kind(node: Node<'_>, kinds: &[&str]) -> bool {
    find_direct_child_by_kind(node, kinds).is_some()
}

fn find_descendant_by_kind<'tree>(root: Node<'tree>, target_kind: &str) -> Option<Node<'tree>> {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == target_kind {
            return Some(node);
        }
        let count = u32::try_from(node.named_child_count()).unwrap_or(u32::MAX);
        for idx in (0..count).rev() {
            if let Some(child) = node.named_child(idx) {
                stack.push(child);
            }
        }
    }
    None
}
