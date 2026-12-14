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

struct SymbolNode<'tree> {
    symbol: EnclosingSymbol,
    node: Node<'tree>,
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

fn collect_symbol_nodes<'tree>(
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

fn enclosing_scope_names(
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

fn match_symbol_name_for_span(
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
            let name = match_symbol_name_for_span(item.span, item.node, symbol_nodes)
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

fn extract_call_test_name(node: Node<'_>, source: &str) -> Option<String> {
    let args = node
        .child_by_field_name("arguments")
        .or_else(|| find_direct_child_by_kind(node, &["arguments", "argument_list"]))?;

    let mut cursor = args.walk();
    for child in args.named_children(&mut cursor) {
        if let Some(label) = extract_string_literal_value(child, source) {
            return Some(label);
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
        Some(body_node) => analyze_catch_body(body_node, source, semantics, has_logging),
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

    // C# / Java / Kotlin style `catch_clause` with optional `catch_declaration`.
    if let Some(decl) = find_direct_child_by_kind(node, &["catch_declaration"]) {
        if let Some(type_node) = decl
            .child_by_field_name("type")
            .or_else(|| first_named_child(decl))
        {
            return node_matches_broad_type(type_node, source, semantics.broad_catch_types);
        }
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
    broad_types.contains(&trimmed)
}

fn analyze_catch_body(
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

    let has_rethrow = subtree_has_rethrow(body, source);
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

fn subtree_has_rethrow(root: Node<'_>, source: &str) -> bool {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let kind = node.kind();
        if matches!(
            kind,
            "throw_statement" | "throw_expression" | "raise_statement" | "try_expression"
        ) {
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
        for child in node.named_children(&mut cursor) {
            stack.push(child);
        }
    }
    false
}

fn statement_returns_silent_default(stmt: Node<'_>, source: &str) -> bool {
    let kind = stmt.kind();
    if matches!(kind, "return_statement" | "return_expression") {
        let mut cursor = stmt.walk();
        let mut exprs = Vec::new();
        for child in stmt.named_children(&mut cursor) {
            if child.is_extra() || is_comment_node(child) {
                continue;
            }
            if child.kind() == "expression_list" {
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

    // Expression-oriented catch bodies (e.g., Rust `Err(_) => None` or `Err(_) => Default::default()`).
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
            | "nil"
            | "None"
            | "undefined"
            | "default"
            | "Default::default()"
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
            | "{}"
            | "()"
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
    )
}

fn collapse_whitespace(input: &str) -> String {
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
                | "struct_declaration"
                | "record_declaration"
                | "trait_item"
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
                "statement_block",
                "compound_statement",
                "suite",
                "declaration_list",
                "class_body",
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

fn classify_modifier_based_visibility(
    node: Node<'_>,
    source: &str,
    default_top_level: VisibilityLevel,
    default_member: VisibilityLevel,
) -> VisibilityLevel {
    let mut has_public = false;
    let mut has_internal = false;
    let mut has_protected = false;
    let mut has_private = false;

    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if !matches!(
            child.kind(),
            "modifier" | "visibility_modifier" | "accessibility_modifier"
        ) {
            continue;
        }
        let Some(text) = node_text(child, source) else {
            continue;
        };
        let compact: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        if compact == "public" || compact == "pub" {
            has_public = true;
        } else if compact == "internal"
            || compact == "file"
            || (compact.starts_with("pub(") && compact != "pub(self)")
        {
            has_internal = true;
        } else if compact == "protected" {
            has_protected = true;
        } else if compact == "private" || compact == "pub(self)" {
            has_private = true;
        }
    }

    if has_public {
        return VisibilityLevel::Public;
    }
    if has_internal {
        return VisibilityLevel::Internal;
    }
    if has_protected {
        return VisibilityLevel::Protected;
    }
    if has_private {
        return VisibilityLevel::Private;
    }

    // No explicit access modifier: distinguish interface/trait members vs type members vs top-level.
    let mut ancestor = node.parent();
    while let Some(parent) = ancestor {
        match parent.kind() {
            "interface_declaration" | "trait_item" => return VisibilityLevel::Public,
            "class_declaration" | "struct_declaration" | "record_declaration"
            | "enum_declaration" | "impl_item" | "struct_item" | "enum_item"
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
            | "mod_item" => return default_top_level,
            _ => {}
        }
        ancestor = parent.parent();
    }

    default_top_level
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
            let body = item.node.child_by_field_name("body").unwrap_or(item.node);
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
        if node.id() != body.id() {
            if is_nesting_construct(node) {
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
            | "method_declaration"
            | "method_definition"
            | "local_function_statement"
            | "arrow_function"
            | "closure_expression"
            | "lambda_expression"
            | "anonymous_method_expression"
            | "func_literal"
            | "lambda"
    )
}

fn is_nesting_construct(node: Node<'_>) -> bool {
    let kind = node.kind();
    if matches!(kind, "if_statement" | "if_expression") {
        // `else if` chains stay at the same nesting level as the parent `if`.
        return !is_else_if_branch(node);
    }
    matches!(
        kind,
        "for_statement"
            | "for_in_statement"
            | "for_each_statement"
            | "foreach_statement"
            | "for_expression"
            | "while_statement"
            | "while_expression"
            | "do_statement"
            | "loop_expression"
            | "switch_statement"
            | "switch_expression"
            | "expression_switch_statement"
            | "type_switch_statement"
            | "select_statement"
            | "match_expression"
            | "match_statement"
            | "try_statement"
            | "with_statement"
            | "using_statement"
            | "lock_statement"
            | "fixed_statement"
            | "checked_statement"
    )
}

fn is_else_if_branch(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    if parent.kind() == "else_clause" {
        return true;
    }
    matches!(parent.kind(), "if_statement" | "if_expression")
        && parent
            .child_by_field_name("alternative")
            .is_some_and(|alt| alt.id() == node.id())
}

fn is_cyclomatic_decision(node: Node<'_>, source: &str) -> bool {
    match node.kind() {
        "if_statement"
        | "if_expression"
        | "elif_clause"
        | "for_statement"
        | "for_in_statement"
        | "for_each_statement"
        | "foreach_statement"
        | "for_expression"
        | "while_statement"
        | "while_expression"
        | "do_statement"
        | "loop_expression"
        | "catch_clause"
        | "except_clause"
        | "conditional_expression"
        | "ternary_expression"
        | "switch_case"
        | "case_clause"
        | "expression_case"
        | "type_case"
        | "communication_case" => true,
        "match_arm" => {
            // Skip unguarded wildcard `_ =>` catch-all arms (analogous to `default:` in switches).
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
            // Skip `default:` sections in C# switches.
            let mut cursor = node.walk();
            !node
                .named_children(&mut cursor)
                .any(|child| child.kind() == "default_switch_label")
        }
        "binary_expression" | "boolean_operator" => {
            if let Some(op) = node.child_by_field_name("operator") {
                return node_text(op, source)
                    .is_some_and(|t| matches!(t.trim(), "&&" | "||" | "??" | "and" | "or"));
            }
            // Fallback for grammars without an `operator` field name on binary expressions.
            let mut cursor = node.walk();
            node.children(&mut cursor).any(|child| {
                !child.is_named()
                    && node_text(child, source)
                        .is_some_and(|t| matches!(t.trim(), "&&" | "||" | "??" | "and" | "or"))
            })
        }
        _ => false,
    }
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
        let body = func.node.child_by_field_name("body").unwrap_or(func.node);
        fn_body_ids.insert(body.id());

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
    } else if is_alpha_renamable_ident(kind) {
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
            | "template_string"
            | "char_literal"
            | "character_literal"
    )
}

fn is_number_literal_kind(kind: &str) -> bool {
    matches!(
        kind,
        "integer"
            | "integer_literal"
            | "float"
            | "float_literal"
            | "number"
            | "real_literal"
            | "int_literal"
            | "imaginary_literal"
    )
}

fn is_preserved_literal_kind(kind: &str) -> bool {
    matches!(
        kind,
        "true"
            | "false"
            | "boolean_literal"
            | "null"
            | "null_literal"
            | "nil"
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
        let pkind = parent.kind();
        if matches!(
            pkind,
            "member_access_expression"
                | "member_expression"
                | "field_expression"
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
                "property",
                "attribute",
                "function",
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

fn is_alpha_renamable_ident(kind: &str) -> bool {
    matches!(kind, "identifier" | "shorthand_field_identifier")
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

fn is_comment_node(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "comment" | "line_comment" | "block_comment" | "doc_comment"
    )
}

fn is_block_node_kind(kind: &str) -> bool {
    matches!(
        kind,
        "block" | "statement_block" | "compound_statement" | "suite"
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
