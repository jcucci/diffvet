//! Unit, fixture, fallback, slider, and performance tests for the opt-in structural tree-diff engine.

use std::fmt::Write as _;
use std::path::Path;
use std::time::Instant;

use diffvet_langs::{
    LanguageRegistry, NodeChange, StructuralDiffOptions, StructuralFallbackReason,
    diff_renamed_sources_with_registry, diff_sources_with_registry,
};

#[expect(
    clippy::expect_used,
    reason = "Integration test helper initializes shared built-in Tree-sitter registry"
)]
fn default_registry() -> &'static LanguageRegistry {
    LanguageRegistry::shared_defaults().expect("shared defaults should initialize")
}

#[test]
fn pure_multiline_reformat_is_structurally_identical_across_languages() {
    let registry = default_registry();
    let opts = StructuralDiffOptions::default();

    let cases = [
        (
            "src/calc.rs",
            "fn compute(a: i32, b: i32) -> i32 { a + b }\n",
            "fn compute(\n    a: i32,\n    b: i32,\n) -> i32 {\n    a + b\n}\n",
            false, // Rust trailing comma is an extra token, let's test pure whitespace rewrap below
        ),
        (
            "src/pure.rs",
            "fn compute(a: i32, b: i32) -> i32 { a + b }\n",
            "fn compute(\n    a: i32,\n    b: i32\n) -> i32 {\n    a + b\n}\n",
            true,
        ),
        (
            "src/app.ts",
            "export function sum(a: number, b: number): number { return a + b; }\n",
            "export function sum(\n  a: number,\n  b: number\n): number {\n  return a + b;\n}\n",
            true,
        ),
        (
            "src/Service.cs",
            "public class Svc { public int Add(int a, int b) { return a + b; } }\n",
            "public class Svc\n{\n    public int Add(\n        int a,\n        int b)\n    {\n        return a + b;\n    }\n}\n",
            true,
        ),
        (
            "src/main.go",
            "package main\nfunc add(a int, b int) int { return a + b }\n",
            "package main\n\nfunc add(\n\ta int,\n\tb int) int {\n\treturn a + b\n}\n",
            true,
        ),
        (
            "config.json",
            "{\"a\": 1, \"b\": [2, 3, 4]}\n",
            "{\n  \"a\": 1,\n  \"b\": [\n    2,\n    3,\n    4\n  ]\n}\n",
            true,
        ),
    ];

    for (path, before, after, expect_identical) in cases {
        let diff = diff_sources_with_registry(registry, Path::new(path), None, before, after, opts)
            .unwrap_or_else(|e| panic!("structural diff failed for {path}: {e}"));
        if expect_identical {
            assert!(
                diff.is_structurally_identical(),
                "expected {path} pure reformat to be structurally identical, lhs={:?}, rhs={:?}",
                diff.lhs_changes,
                diff.rhs_changes
            );
            assert!(diff.lhs_line_spans.is_empty());
            assert!(diff.rhs_line_spans.is_empty());
            assert!(
                !diff.matched_line_pairs.is_empty(),
                "expected matched line pairs for {path}"
            );
        } else {
            // Only the added trailing comma `,` should be novel in Rust.
            assert_eq!(diff.lhs_changes.len(), 0);
            assert_eq!(diff.rhs_changes.len(), 1);
            assert_eq!(diff.rhs_changes[0].text, ",");
        }
    }
}

#[test]
fn wrapped_expression_highlights_only_wrapper_tokens_and_delimiters() {
    let registry = default_registry();
    let before = "fn run() {\n    foo(alpha, beta)\n}\n";
    let after = "fn run() {\n    bar(\n        foo(\n            alpha,\n            beta\n        )\n    )\n}\n";

    let diff = diff_sources_with_registry(
        registry,
        Path::new("src/wrap.rs"),
        None,
        before,
        after,
        StructuralDiffOptions::default(),
    )
    .expect("structural diff should succeed");

    // Nothing on LHS was deleted!
    assert!(
        diff.lhs_changes.is_empty(),
        "expected zero deleted tokens when wrapping expression, got {:?}",
        diff.lhs_changes
    );

    // Only `bar`, `(`, `)` should be novel on RHS — `foo`, `alpha`, `beta` are unchanged!
    let novel_rhs_texts: Vec<&str> = diff.rhs_changes.iter().map(|c| c.text.as_str()).collect();
    assert!(
        novel_rhs_texts.contains(&"bar"),
        "expected `bar` to be novel: {novel_rhs_texts:?}"
    );
    assert!(
        !novel_rhs_texts.contains(&"foo")
            && !novel_rhs_texts.contains(&"alpha")
            && !novel_rhs_texts.contains(&"beta"),
        "inner wrapped tokens must remain unchanged: {novel_rhs_texts:?}"
    );

    // Exact 1-based line checks: `alpha,` (line 4) and `beta` (line 5) have zero novel spans!
    assert!(diff.is_rhs_line_unchanged(4));
    assert!(diff.is_rhs_line_unchanged(5));
    assert!(!diff.is_rhs_line_unchanged(2)); // `bar(`
}

#[test]
fn chained_method_calls_isolate_inserted_stage() {
    let registry = default_registry();
    let before = concat!(
        "fn process(items: Vec<i32>) -> Vec<i32> {\n",
        "    items.into_iter().map(|x| x * 2).collect()\n",
        "}\n",
    );
    let after = concat!(
        "fn process(items: Vec<i32>) -> Vec<i32> {\n",
        "    items\n",
        "        .into_iter()\n",
        "        .filter(|x| *x > 0)\n",
        "        .map(|x| x * 2)\n",
        "        .collect()\n",
        "}\n",
    );

    let diff = diff_sources_with_registry(
        registry,
        Path::new("src/chain.rs"),
        None,
        before,
        after,
        StructuralDiffOptions::default(),
    )
    .expect("structural diff should succeed");

    assert!(
        diff.lhs_changes.is_empty(),
        "no tokens removed in chain insertion: {:?}",
        diff.lhs_changes
    );

    let rhs_texts: Vec<&str> = diff.rhs_changes.iter().map(|c| c.text.as_str()).collect();
    assert!(
        rhs_texts.contains(&"filter"),
        "expected `filter` in novel RHS tokens: {rhs_texts:?}"
    );
    assert!(
        !rhs_texts.contains(&"into_iter")
            && !rhs_texts.contains(&"map")
            && !rhs_texts.contains(&"collect"),
        "existing chain stages must remain unchanged: {rhs_texts:?}"
    );

    // Line 4 (`.filter(|x| *x > 0)`) has novel spans, while lines 3 (`.into_iter()`),
    // 5 (`.map(|x| x * 2)`), and 6 (`.collect()`) are structurally unchanged!
    assert!(!diff.is_rhs_line_unchanged(4));
    assert!(diff.is_rhs_line_unchanged(3));
    assert!(diff.is_rhs_line_unchanged(5));
    assert!(diff.is_rhs_line_unchanged(6));
}

#[test]
fn wrapped_lambda_across_typescript_and_python_preserves_inner_body() {
    let registry = default_registry();

    // TypeScript single-line arrow -> multi-line block with added validation guard.
    let ts_before = "const calc = items.map((item) => item.price * item.qty);\n";
    let ts_after = concat!(
        "const calc = items.map((item) => {\n",
        "  if (item.qty <= 0) return 0;\n",
        "  return item.price * item.qty;\n",
        "});\n",
    );
    let ts_diff = diff_sources_with_registry(
        registry,
        Path::new("src/cart.ts"),
        None,
        ts_before,
        ts_after,
        StructuralDiffOptions::default(),
    )
    .expect("TS structural diff should succeed");

    let ts_novel: Vec<&str> = ts_diff
        .rhs_changes
        .iter()
        .map(|c| c.text.as_str())
        .collect();
    assert!(ts_novel.contains(&"if"), "guard `if` should be novel");
    assert!(
        !ts_novel.contains(&"price") && !ts_novel.contains(&"calc"),
        "unchanged `price` and `calc` must not be marked novel: {ts_novel:?}"
    );

    // Python multiline list comprehension reformat + added filter clause.
    let py_before = "squares = [x * x for x in values]\n";
    let py_after = concat!(
        "squares = [\n",
        "    x * x\n",
        "    for x in values\n",
        "    if x > 0\n",
        "]\n",
    );
    let py_diff = diff_sources_with_registry(
        registry,
        Path::new("src/math.py"),
        None,
        py_before,
        py_after,
        StructuralDiffOptions::default(),
    )
    .expect("Python structural diff should succeed");

    assert_eq!(py_diff.lhs_changes.len(), 0);
    let py_novel: Vec<&str> = py_diff
        .rhs_changes
        .iter()
        .map(|c| c.text.as_str())
        .collect();
    assert!(py_novel.contains(&"if"));
    assert!(!py_novel.contains(&"squares") && !py_novel.contains(&"values"));
    assert!(py_diff.is_rhs_line_unchanged(2)); // `x * x`
    assert!(py_diff.is_rhs_line_unchanged(3)); // `for x in values`
    assert!(!py_diff.is_rhs_line_unchanged(4)); // `if x > 0`
}

#[test]
fn slider_refinement_aligns_inserted_function_cleanly_on_blank_line_boundary() {
    let registry = default_registry();
    let before = concat!(
        "fn first() {\n",
        "    work();\n",
        "}\n",
        "\n",
        "fn second() {\n",
        "    work();\n",
        "}\n",
    );
    let after = concat!(
        "fn first() {\n",
        "    work();\n",
        "}\n",
        "\n",
        "fn first() {\n",
        "    work();\n",
        "}\n",
        "\n",
        "fn second() {\n",
        "    work();\n",
        "}\n",
    );

    let diff = diff_sources_with_registry(
        registry,
        Path::new("src/dup.rs"),
        None,
        before,
        after,
        StructuralDiffOptions::default(),
    )
    .expect("structural diff should succeed");

    assert_eq!(diff.lhs_changes.len(), 0);
    // Slider tie-break prefers placing the duplicate inserted function as the second block
    // (lines 5..=7) rather than shifting lines 1..=3.
    assert!(diff.is_rhs_line_unchanged(1));
    assert!(diff.is_rhs_line_unchanged(2));
    assert!(diff.is_rhs_line_unchanged(3));
    assert!(!diff.is_rhs_line_unchanged(5));
    assert!(!diff.is_rhs_line_unchanged(6));
    assert!(!diff.is_rhs_line_unchanged(7));
    assert!(diff.is_rhs_line_unchanged(9));
}

#[test]
fn edited_comments_are_paired_as_replaced() {
    let registry = default_registry();
    let before = "// Computes the total order price\nfn price() -> i32 { 42 }\n";
    let after = "// Computes the discounted total order price\nfn price() -> i32 { 42 }\n";

    let diff = diff_sources_with_registry(
        registry,
        Path::new("src/comment.rs"),
        None,
        before,
        after,
        StructuralDiffOptions::default(),
    )
    .expect("structural diff should succeed");

    assert_eq!(diff.lhs_changes.len(), 1);
    assert_eq!(diff.rhs_changes.len(), 1);
    assert_eq!(diff.lhs_changes[0].change, NodeChange::Replaced);
    assert_eq!(diff.rhs_changes[0].change, NodeChange::Replaced);
    assert!(diff.is_rhs_line_unchanged(2));
}

#[test]
fn exact_one_based_line_and_utf8_byte_spans_project_cleanly() {
    let registry = default_registry();
    let before = "fn greet() -> &'static str {\n    \"héllo\"\n}\n";
    let after = "fn greet() -> &'static str {\n    \"héllo 🌍\"\n}\n";

    let diff = diff_sources_with_registry(
        registry,
        Path::new("src/utf8.rs"),
        None,
        before,
        after,
        StructuralDiffOptions::default(),
    )
    .expect("structural diff should succeed");

    let line2 = "    \"héllo 🌍\"";
    let spans = diff.rhs_spans_for_line(2);
    assert_eq!(spans.len(), 1);
    let span = spans[0];
    assert!(line2.is_char_boundary(span.start_byte));
    assert!(line2.is_char_boundary(span.end_byte));
    assert_eq!(&line2[span.start_byte..span.end_byte], "\"héllo 🌍\"");
}

#[test]
fn safety_valves_trigger_structured_fallback_reasons() {
    let registry = default_registry();

    // 1. max_file_bytes exceeded.
    let big = "fn f() { let x = 1; }\n".repeat(100);
    let max_bytes_err = diff_sources_with_registry(
        registry,
        Path::new("src/big.rs"),
        None,
        &big,
        &big,
        StructuralDiffOptions {
            max_file_bytes: 128,
            ..StructuralDiffOptions::default()
        },
    )
    .unwrap_err();
    assert!(matches!(
        max_bytes_err,
        StructuralFallbackReason::MaxFileBytesExceeded { limit: 128, .. }
    ));

    // 2. parse_error_limit exceeded on syntax-error-heavy file.
    let broken = "fn ((( { { let === ;;; )) } fn @@@ ???\nfn ((( { { let === ;;;\n";
    let parse_err = diff_sources_with_registry(
        registry,
        Path::new("src/broken.rs"),
        None,
        broken,
        "fn ok() {}\n",
        StructuralDiffOptions {
            parse_error_limit: 0,
            ..StructuralDiffOptions::default()
        },
    )
    .unwrap_err();
    assert!(matches!(
        parse_err,
        StructuralFallbackReason::ParseErrorLimitExceeded { limit: 0, .. }
    ));

    // 3. graph_limit exceeded on heavily diverged token streams with tight limit.
    let mut lhs_dense = String::new();
    let mut rhs_dense = String::new();
    for i in 0..60 {
        let _ = writeln!(lhs_dense, "let a{i} = compute_old_{i}(x{i}, y{i});");
        let _ = writeln!(rhs_dense, "let b{i} = transform_new_{i}(p{i}, q{i}, r{i});");
    }
    let graph_err = diff_sources_with_registry(
        registry,
        Path::new("src/dense.rs"),
        None,
        &lhs_dense,
        &rhs_dense,
        StructuralDiffOptions {
            graph_limit: 25,
            ..StructuralDiffOptions::default()
        },
    )
    .unwrap_err();
    assert!(matches!(
        graph_err,
        StructuralFallbackReason::GraphLimitExceeded { limit: 25, .. }
    ));

    // 4. Unsupported language fallback.
    let unsupported = diff_sources_with_registry(
        registry,
        Path::new("README.unknownext"),
        None,
        "hello\n",
        "world\n",
        StructuralDiffOptions::default(),
    )
    .unwrap_err();
    assert_eq!(unsupported, StructuralFallbackReason::UnsupportedLanguage);
}

#[test]
fn deeply_nested_adversarial_expression_does_not_overflow_stack() {
    let registry = default_registry();
    let depth = 120usize;
    let open = "(".repeat(depth);
    let close = ")".repeat(depth);
    let before = format!("fn deep() -> i32 {{ {open}1{close} }}\n");
    let after = format!("fn deep() -> i32 {{ {open}2{close} }}\n");

    let diff = diff_sources_with_registry(
        registry,
        Path::new("src/deep.rs"),
        None,
        &before,
        &after,
        StructuralDiffOptions::default(),
    )
    .expect("deeply nested expression should lower iteratively without stack overflow");

    assert_eq!(diff.lhs_changes.len(), 1);
    assert_eq!(diff.lhs_changes[0].text, "1");
    assert_eq!(diff.rhs_changes.len(), 1);
    assert_eq!(diff.rhs_changes[0].text, "2");
}

#[test]
fn performance_multi_file_diff_and_adversarial_fallback_stay_within_budget() {
    let registry = default_registry();
    let opts = StructuralDiffOptions::default();

    // Build a realistic 10-file multi-language diff with refactored functions and unchanged context.
    let mut files: Vec<(&str, String, String)> = Vec::new();
    for idx in 0..5 {
        let mut before = String::new();
        let mut after = String::new();
        for f in 0..25 {
            let body = format!(
                "fn helper_{idx}_{f}(a: i32, b: i32) -> i32 {{\n    let sum = a + b;\n    sum * 2\n}}\n\n"
            );
            before.push_str(&body);
            if f == 12 {
                let _ = write!(
                    after,
                    "fn helper_{idx}_{f}(a: i32, b: i32) -> i32 {{\n    let sum = validate(\n        a + b\n    );\n    sum * 2\n}}\n\n"
                );
            } else {
                after.push_str(&body);
            }
        }
        files.push(("src/mod.rs", before, after));
    }
    for idx in 0..5 {
        let mut before = String::new();
        let mut after = String::new();
        for f in 0..25 {
            let body = format!(
                "export function calc_{idx}_{f}(x: number, y: number): number {{\n  return x + y;\n}}\n\n"
            );
            before.push_str(&body);
            if f == 10 {
                let _ = write!(
                    after,
                    "export function calc_{idx}_{f}(x: number, y: number): number {{\n  return clamp(\n    x + y,\n    0,\n    100\n  );\n}}\n\n"
                );
            } else {
                after.push_str(&body);
            }
        }
        files.push(("src/calc.ts", before, after));
    }

    let start = Instant::now();
    for (path, before, after) in &files {
        let diff = diff_sources_with_registry(registry, Path::new(path), None, before, after, opts)
            .expect("representative file should succeed");
        assert!(!diff.is_structurally_identical());
    }
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_millis() < 250,
        "10-file structural tree-diff took {}ms (budget: < 250ms)",
        elapsed.as_millis()
    );

    // Oversized generated file (> 1 MiB) must fall back almost instantaneously.
    let huge_generated = "const X: i32 = 1;\n".repeat(70_000); // ~1.26 MiB
    let huge_start = Instant::now();
    let res = diff_sources_with_registry(
        registry,
        Path::new("src/generated.rs"),
        None,
        &huge_generated,
        &huge_generated,
        opts,
    );
    assert!(matches!(
        res,
        Err(StructuralFallbackReason::MaxFileBytesExceeded { .. })
    ));
    assert!(
        huge_start.elapsed().as_millis() < 25,
        "oversized file fallback should be O(1), took {}ms",
        huge_start.elapsed().as_millis()
    );
}

#[test]
fn cross_extension_rename_parses_each_side_with_its_own_language() {
    let registry = default_registry();
    let opts = StructuralDiffOptions::default();

    let before_js = "export function add(a, b) {\n  return a + b;\n}\n";
    let after_ts = "export function add(a: number, b: number): number {\n  return a + b;\n}\n";
    let diff = diff_renamed_sources_with_registry(
        registry,
        Path::new("src/math.js"),
        None,
        before_js,
        Path::new("src/math.ts"),
        None,
        after_ts,
        opts,
    )
    .expect("JS -> TS cross-extension rename should succeed");
    assert_eq!(diff.lhs_changes.len(), 0);
    assert!(diff.is_rhs_line_unchanged(2));
    assert!(diff.rhs_changes.iter().any(|c| c.text == "number"));

    let unsupported = diff_renamed_sources_with_registry(
        registry,
        Path::new("notes.unknownext"),
        None,
        "hello\n",
        Path::new("src/notes.rs"),
        None,
        "fn main() {}\n",
        opts,
    )
    .unwrap_err();
    assert_eq!(unsupported, StructuralFallbackReason::UnsupportedLanguage);
}

#[test]
fn missing_delimiter_error_counts_against_parse_error_limit() {
    let registry = default_registry();
    // Unclosed block causes Tree-sitter to emit a MISSING `}` closing delimiter node.
    let unclosed = "fn broken() {\n    let x = 1;\n";
    let err = diff_sources_with_registry(
        registry,
        Path::new("src/unclosed.rs"),
        None,
        unclosed,
        "fn ok() {\n    let x = 1;\n}\n",
        StructuralDiffOptions {
            parse_error_limit: 0,
            ..StructuralDiffOptions::default()
        },
    )
    .unwrap_err();
    assert!(matches!(
        err,
        StructuralFallbackReason::ParseErrorLimitExceeded { limit: 0, .. }
    ));
}
