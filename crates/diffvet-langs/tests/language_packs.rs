//! Integration tests for `diffvet-langs` registry, standardized `.scm` captures,
//! and enclosing-symbol lookup across all enabled language packs.

use std::path::Path;

use diffvet_langs::{
    CaptureKind, LangError, LanguageRegistry, enabled_language_packs, registered_pack_count,
};

#[test]
fn default_registry_compiles_all_enabled_language_packs() {
    let registry = LanguageRegistry::with_defaults().expect("default registry should compile");
    let expected = enabled_language_packs();
    assert_eq!(registry.len(), expected.len());
    assert_eq!(registry.language_ids(), expected);
    assert_eq!(
        registered_pack_count().expect("pack count should succeed"),
        expected.len()
    );
}

#[test]
fn unsupported_path_returns_none_and_empty_enclosing_symbols() {
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    let path = Path::new("README.unknownext");

    assert!(registry.for_path(path).is_none());
    assert!(
        registry
            .parse_for_path(path, "plain text")
            .expect("unsupported path should not error")
            .is_none()
    );
    assert_eq!(
        registry
            .enclosing_symbols_for_path(path, "plain text", 1)
            .expect("unsupported path should not error"),
        Vec::new()
    );
    assert!(
        registry
            .enclosing_function_for_path(path, "plain text", 1)
            .expect("unsupported path should not error")
            .is_none()
    );
    assert!(
        registry
            .enclosing_type_for_path(path, "plain text", 1)
            .expect("unsupported path should not error")
            .is_none()
    );
}

#[test]
fn parse_with_unknown_id_returns_unsupported_language_error() {
    let registry = LanguageRegistry::new();
    let err = registry
        .parse_with_id("cobol", "IDENTIFICATION DIVISION.")
        .unwrap_err();
    assert!(matches!(err, LangError::UnsupportedLanguage { identifier } if identifier == "cobol"));
}

#[test]
fn capture_kind_round_trips_names() {
    for kind in CaptureKind::ALL {
        let name = kind.capture_name();
        assert_eq!(CaptureKind::from_capture_name(name), Some(kind));
        assert_eq!(
            CaptureKind::from_capture_name(&format!("@{name}")),
            Some(kind)
        );
        assert_eq!(kind.to_string(), format!("@{name}"));
    }
    assert_eq!(CaptureKind::from_capture_name("_helper"), None);
    assert_eq!(CaptureKind::from_capture_name("unknown"), None);
}

#[cfg(feature = "lang-rust")]
#[test]
fn registry_rejects_duplicate_ids_and_invalid_queries_and_matches_filenames() {
    use diffvet_langs::packs::rust::RustLanguage;
    use diffvet_langs::{LanguageSupport, QueryPack};

    #[derive(Debug)]
    struct BrokenQueryLanguage;

    impl LanguageSupport for BrokenQueryLanguage {
        fn id(&self) -> &'static str {
            "broken"
        }

        fn display_name(&self) -> &'static str {
            "Broken"
        }

        fn extensions(&self) -> &'static [&'static str] {
            &["brk"]
        }

        fn language(&self) -> tree_sitter::Language {
            RustLanguage.language()
        }

        fn queries(&self) -> QueryPack {
            QueryPack::new("(nonexistent_node_kind) @catch_block", "")
        }
    }

    #[derive(Debug)]
    struct FilenameLanguage;

    impl LanguageSupport for FilenameLanguage {
        fn id(&self) -> &'static str {
            "rustfile"
        }

        fn display_name(&self) -> &'static str {
            "Rustfile"
        }

        fn extensions(&self) -> &'static [&'static str] {
            &[]
        }

        fn filenames(&self) -> &'static [&'static str] {
            &["Rustfile"]
        }

        fn language(&self) -> tree_sitter::Language {
            RustLanguage.language()
        }

        fn queries(&self) -> QueryPack {
            RustLanguage.queries()
        }
    }

    #[derive(Debug)]
    struct OverrideRsLanguage;

    impl LanguageSupport for OverrideRsLanguage {
        fn id(&self) -> &'static str {
            "rust-override"
        }

        fn display_name(&self) -> &'static str {
            "Rust Override"
        }

        fn extensions(&self) -> &'static [&'static str] {
            &["rs"]
        }

        fn language(&self) -> tree_sitter::Language {
            RustLanguage.language()
        }

        fn queries(&self) -> QueryPack {
            RustLanguage.queries()
        }
    }

    let mut registry = LanguageRegistry::new();
    registry.register(Box::new(RustLanguage)).unwrap();

    let dup_err = registry.register(Box::new(RustLanguage)).unwrap_err();
    assert!(matches!(
        dup_err,
        LangError::DuplicateLanguageId { id: "rust" }
    ));

    let query_err = registry
        .register(Box::new(BrokenQueryLanguage))
        .unwrap_err();
    assert!(matches!(
        query_err,
        LangError::QueryCompile {
            language_id: "broken",
            query_name: "semantic",
            ..
        }
    ));

    registry.register(Box::new(FilenameLanguage)).unwrap();
    let matched = registry
        .for_path(Path::new("nested/dir/Rustfile"))
        .expect("filename match should succeed");
    assert_eq!(matched.id(), "rustfile");

    // Verify last-registered-wins precedence for extension overrides
    registry.register(Box::new(OverrideRsLanguage)).unwrap();
    assert_eq!(
        registry.for_extension("rs").expect("overridden").id(),
        "rust-override"
    );
}

#[cfg(all(feature = "lang-typescript", feature = "lang-rust"))]
#[test]
fn registry_rejects_unregistered_dialect_instead_of_silently_falling_back() {
    use diffvet_langs::packs::rust::RustLanguage;
    use diffvet_langs::packs::typescript::TypeScriptLanguage;
    use diffvet_langs::{LanguageSupport, QueryPack};

    #[derive(Debug)]
    struct MissingDialectLanguage;

    impl LanguageSupport for MissingDialectLanguage {
        fn id(&self) -> &'static str {
            "missing-dialect"
        }

        fn display_name(&self) -> &'static str {
            "Missing Dialect"
        }

        fn extensions(&self) -> &'static [&'static str] {
            &["mdia"]
        }

        fn language(&self) -> tree_sitter::Language {
            RustLanguage.language()
        }

        fn language_for_path(&self, _path: &Path) -> tree_sitter::Language {
            // Returns a grammar not declared in `all_languages()`
            TypeScriptLanguage.language()
        }

        fn queries(&self) -> QueryPack {
            RustLanguage.queries()
        }
    }

    let mut registry = LanguageRegistry::new();
    registry.register(Box::new(MissingDialectLanguage)).unwrap();

    let err = registry
        .parse_for_path(Path::new("test.mdia"), "fn main() {}")
        .unwrap_err();
    assert!(matches!(
        err,
        LangError::GrammarLoad {
            language_id: "missing-dialect",
            ..
        }
    ));
}

#[cfg(feature = "lang-csharp")]
mod csharp_tests {
    use diffvet_langs::SymbolKind;

    use super::*;

    const SAMPLE_CS: &str = r#"using System;
using System.Diagnostics.CodeAnalysis;
using Microsoft.Extensions.Logging;
using Xunit;

namespace Orders;

#pragma warning disable CS0168
public class OrderService
{
    private readonly ILogger<OrderService> _logger;

    public OrderService(ILogger<OrderService> logger)
    {
        _logger = logger;
    }

    [SuppressMessage("Design", "CA1031:Do not catch general exception types")]
    public decimal CalculateTotal(decimal subtotal)
    {
        decimal ApplyDiscount(decimal amount)
        {
            return amount * 0.9m;
        }

        try
        {
            _logger.LogInformation("Calculating total");
            Console.WriteLine("debug");
            return ApplyDiscount(subtotal);
        }
        catch (Exception)
        {
            return 0m;
        }
    }

    private static string FormatLabel(string value)
    {
        return value.Trim();
    }
}

public class OrderServiceTests
{
    [Fact]
    public void Calculates_discounted_total()
    {
        var total = 90m;
        Assert.Equal(90m, total);
        total.Should().Be(90m);
    }

    public void HelperNotATest()
    {
        var x = 1 + 1;
    }
}
"#;

    #[test]
    fn captures_all_semantic_kinds_in_csharp() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        assert_eq!(
            registry
                .for_extension(".CS")
                .expect("case-insensitive .cs lookup")
                .id(),
            "csharp"
        );

        let parsed = registry
            .parse_for_path(Path::new("src/OrderService.cs"), SAMPLE_CS)
            .expect("parse should succeed")
            .expect("cs path should be supported");

        let catch_blocks = parsed.captures_of(CaptureKind::CatchBlock);
        assert_eq!(catch_blocks.len(), 1);
        assert!(
            catch_blocks[0]
                .text(SAMPLE_CS)
                .unwrap()
                .starts_with("catch (Exception)")
        );

        let tests = parsed.captures_of(CaptureKind::TestFn);
        assert_eq!(tests.len(), 1);
        assert!(
            tests[0]
                .text(SAMPLE_CS)
                .unwrap()
                .contains("Calculates_discounted_total")
        );

        let assertions = parsed.captures_of(CaptureKind::Assertion);
        assert_eq!(assertions.len(), 2);
        let assertion_texts: Vec<&str> = assertions
            .iter()
            .filter_map(|c| c.text(SAMPLE_CS))
            .collect();
        assert!(
            assertion_texts
                .iter()
                .any(|t| t.contains("Assert.Equal(90m, total)"))
        );
        assert!(assertion_texts.iter().any(|t| t.contains("total.Should()")));

        let logs = parsed.captures_of(CaptureKind::LogCall);
        assert_eq!(logs.len(), 2);
        let log_texts: Vec<&str> = logs.iter().filter_map(|c| c.text(SAMPLE_CS)).collect();
        assert!(
            log_texts
                .iter()
                .any(|t| t.contains("_logger.LogInformation"))
        );
        assert!(log_texts.iter().any(|t| t.contains("Console.WriteLine")));

        let visibilities = parsed.captures_of(CaptureKind::Visibility);
        assert!(visibilities.len() >= 6);
        let vis_texts: Vec<&str> = visibilities
            .iter()
            .filter_map(|c| c.text(SAMPLE_CS))
            .collect();
        assert!(vis_texts.contains(&"public"));
        assert!(vis_texts.contains(&"private"));
        assert!(!vis_texts.contains(&"static"));
        assert!(!vis_texts.contains(&"readonly"));

        let functions = parsed.captures_of(CaptureKind::FunctionDef);
        // Constructor, CalculateTotal, ApplyDiscount, FormatLabel, Calculates_discounted_total, HelperNotATest
        assert_eq!(functions.len(), 6);

        let suppressions = parsed.captures_of(CaptureKind::Suppression);
        assert_eq!(suppressions.len(), 2);
        let suppress_texts: Vec<&str> = suppressions
            .iter()
            .filter_map(|c| c.text(SAMPLE_CS))
            .collect();
        // In `tree-sitter-c-sharp` >= 0.25, `preproc_pragma` starts at `pragma` (after `#`).
        assert!(
            suppressions
                .iter()
                .any(|c| c.node_kind == "preproc_pragma" && c.span.start_line == 8)
        );
        assert!(
            suppress_texts
                .iter()
                .any(|t| t.contains("pragma warning disable"))
        );
        assert!(suppress_texts.iter().any(|t| t.contains("SuppressMessage")));
    }

    #[test]
    fn finds_enclosing_symbols_in_csharp() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("src/OrderService.cs"), SAMPLE_CS)
            .unwrap()
            .unwrap();

        // Line 23: `return amount * 0.9m;` inside local function ApplyDiscount -> CalculateTotal -> OrderService
        let symbols = parsed.enclosing_symbols(23);
        assert_eq!(symbols.len(), 3);
        assert_eq!(symbols[0].kind, SymbolKind::Function);
        assert_eq!(symbols[0].name.as_deref(), Some("ApplyDiscount"));
        assert_eq!(symbols[1].kind, SymbolKind::Function);
        assert_eq!(symbols[1].name.as_deref(), Some("CalculateTotal"));
        assert_eq!(symbols[2].kind, SymbolKind::Type);
        assert_eq!(symbols[2].name.as_deref(), Some("OrderService"));

        // Exact boundary lines for ApplyDiscount (lines 21..=24)
        let local_span = symbols[0].span;
        assert_eq!(
            parsed
                .enclosing_function(local_span.start_line)
                .and_then(|s| s.name)
                .as_deref(),
            Some("ApplyDiscount")
        );
        assert_eq!(
            parsed
                .enclosing_function(local_span.end_line)
                .and_then(|s| s.name)
                .as_deref(),
            Some("ApplyDiscount")
        );
        assert_eq!(
            parsed
                .enclosing_function(local_span.end_line + 1)
                .and_then(|s| s.name)
                .as_deref(),
            Some("CalculateTotal")
        );

        // Line 25 is a blank line between ApplyDiscount and `try` inside CalculateTotal
        assert_eq!(
            parsed
                .enclosing_function(25)
                .and_then(|s| s.name)
                .as_deref(),
            Some("CalculateTotal")
        );

        let func = parsed
            .enclosing_function(29)
            .expect("inside CalculateTotal");
        assert_eq!(func.name.as_deref(), Some("CalculateTotal"));
        let ty = parsed.enclosing_type(29).expect("inside OrderService");
        assert_eq!(ty.name.as_deref(), Some("OrderService"));

        // Line 1 is `using System;` -> outside any type or function
        assert_eq!(parsed.enclosing_symbols(1), Vec::new());
        assert_eq!(parsed.enclosing_symbols(0), Vec::new());
    }

    #[test]
    fn captures_csharp_generic_assertions_and_clamped_pragma_end_col() {
        let src = r#"using System;
using Xunit;

#pragma warning disable CS0168
public class GenericAssertionTests
{
    [Fact]
    public void Verifies_generic_assertions()
    {
        Assert.Throws<ArgumentException>(() => throw new ArgumentException());
        Assert.IsType<string>("ok");
        Action act = () => throw new InvalidOperationException();
        act.ShouldThrow<InvalidOperationException>();
    }
}
"#;
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("tests/GenericAssertionTests.cs"), src)
            .unwrap()
            .unwrap();

        let assertions = parsed.captures_of(CaptureKind::Assertion);
        assert_eq!(assertions.len(), 3);
        let texts: Vec<&str> = assertions.iter().filter_map(|c| c.text(src)).collect();
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Assert.Throws<ArgumentException>"))
        );
        assert!(texts.iter().any(|t| t.contains("Assert.IsType<string>")));
        assert!(
            texts
                .iter()
                .any(|t| t.contains("act.ShouldThrow<InvalidOperationException>"))
        );

        // `#pragma warning disable CS0168` ends with a newline in tree-sitter-c-sharp;
        // verify clamped end_line stays on line 4 and end_col matches line length (30).
        let suppressions = parsed.captures_of(CaptureKind::Suppression);
        assert_eq!(suppressions.len(), 1);
        assert_eq!(suppressions[0].span.start_line, 4);
        assert_eq!(suppressions[0].span.end_line, 4);
        assert_eq!(
            suppressions[0].span.end_col,
            u32::try_from("#pragma warning disable CS0168".len()).unwrap()
        );
    }

    #[test]
    fn csharp_negative_and_extra_constructs() {
        let src = r"using System;

// Regular comment mentioning warning but not a suppression
#pragma warning restore CS0168
public record Invoice(decimal Total);

public class BareCatchDemo
{
    public int Run()
    {
        try
        {
            return Math.Max(1, 2);
        }
        catch
        {
            // ReSharper disable once EmptyGeneralCatchClause
            return 0;
        }
    }
}
";
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry.parse_with_id("csharp", src).expect("parse csharp");

        assert_eq!(parsed.captures_of(CaptureKind::TestFn), Vec::new());
        assert_eq!(parsed.captures_of(CaptureKind::Assertion), Vec::new());
        assert_eq!(parsed.captures_of(CaptureKind::LogCall), Vec::new());
        assert_eq!(parsed.captures_of(CaptureKind::CatchBlock).len(), 1);
        // Only ReSharper disable comment should match, NOT `#pragma warning restore` or regular comment
        let suppressions = parsed.captures_of(CaptureKind::Suppression);
        assert_eq!(suppressions.len(), 1);
        assert!(
            suppressions[0]
                .text(src)
                .unwrap()
                .contains("ReSharper disable")
        );
        assert_eq!(
            parsed.enclosing_type(5).and_then(|s| s.name).as_deref(),
            Some("Invoice")
        );
    }
}

#[cfg(feature = "lang-typescript")]
mod typescript_tests {
    use diffvet_langs::SymbolKind;

    use super::*;

    const SAMPLE_TS: &str = r#"export class CheckoutService {
  public async processOrder(amount: number): Promise<number> {
    const computeTax = (value: number) => {
      return value * 0.1;
    };

    try {
      console.log("processing", amount);
      logger.info("order started");
      // @ts-expect-error legacy bridge
      return amount + computeTax(amount);
    } catch (err) {
      return 0;
    }
  }

  private helper(): void {
    // eslint-disable-next-line no-unused-vars
    const unused = 42;
  }
}

export function formatCurrency(value: number): string {
  return `$${value.toFixed(2)}`;
}

test("processes order", () => {
  const result = formatCurrency(10);
  expect(result).toBe("$10.00");
  assert.strictEqual(result, "$10.00");
});

it.skip("handles timeout", () => {
  expect(true).toBe(true);
});
"#;

    const SAMPLE_TSX: &str = r#"export function OrderBadge({ total }: { total: number }) {
  try {
    console.debug("render", total);
    return <span className="badge">{total}</span>;
  } catch (err) {
    return <span>error</span>;
  }
}
"#;

    const SAMPLE_JS: &str = r#"export function greet(name) {
  if (name.length < 1 && name.length > 0) {
    return "";
  }
  console.warn("greeting", name);
  return `hi ${name}`;
}
"#;

    #[test]
    fn captures_all_semantic_kinds_in_typescript() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        for ext in ["ts", "tsx", "js", "jsx"] {
            assert_eq!(
                registry.for_extension(ext).expect("ext supported").id(),
                "typescript"
            );
        }

        let parsed = registry
            .parse_for_path(Path::new("src/checkout.ts"), SAMPLE_TS)
            .unwrap()
            .unwrap();

        let catches = parsed.captures_of(CaptureKind::CatchBlock);
        assert_eq!(catches.len(), 1);
        assert!(
            catches[0]
                .text(SAMPLE_TS)
                .unwrap()
                .starts_with("catch (err)")
        );

        let tests = parsed.captures_of(CaptureKind::TestFn);
        assert_eq!(tests.len(), 2);

        let assertions = parsed.captures_of(CaptureKind::Assertion);
        assert_eq!(assertions.len(), 3);

        let logs = parsed.captures_of(CaptureKind::LogCall);
        assert_eq!(logs.len(), 2);

        let visibilities = parsed.captures_of(CaptureKind::Visibility);
        let vis_texts: Vec<&str> = visibilities
            .iter()
            .filter_map(|c| c.text(SAMPLE_TS))
            .collect();
        assert!(vis_texts.contains(&"export"));
        assert!(vis_texts.contains(&"public"));
        assert!(vis_texts.contains(&"private"));

        let functions = parsed.captures_of(CaptureKind::FunctionDef);
        assert!(functions.len() >= 6);

        let suppressions = parsed.captures_of(CaptureKind::Suppression);
        assert_eq!(suppressions.len(), 2);
    }

    #[test]
    fn parses_tsx_and_js_dialects_cleanly() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");

        let parsed_tsx = registry
            .parse_for_path(Path::new("src/OrderBadge.tsx"), SAMPLE_TSX)
            .unwrap()
            .unwrap();
        assert!(!parsed_tsx.root_node().has_error());
        assert_eq!(parsed_tsx.captures_of(CaptureKind::CatchBlock).len(), 1);
        assert_eq!(parsed_tsx.captures_of(CaptureKind::LogCall).len(), 1);
        assert_eq!(
            parsed_tsx
                .enclosing_function(4)
                .and_then(|s| s.name)
                .as_deref(),
            Some("OrderBadge")
        );

        let parsed_js = registry
            .parse_for_path(Path::new("src/greet.js"), SAMPLE_JS)
            .unwrap()
            .unwrap();
        assert!(!parsed_js.root_node().has_error());
        assert_eq!(parsed_js.captures_of(CaptureKind::LogCall).len(), 1);
        assert_eq!(
            parsed_js
                .enclosing_function(5)
                .and_then(|s| s.name)
                .as_deref(),
            Some("greet")
        );
    }

    #[test]
    fn finds_enclosing_symbols_in_typescript() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("src/checkout.ts"), SAMPLE_TS)
            .unwrap()
            .unwrap();

        // Line 4: `return value * 0.1;` inside computeTax -> processOrder -> CheckoutService
        let symbols = parsed.enclosing_symbols(4);
        assert_eq!(symbols.len(), 3);
        assert_eq!(symbols[0].kind, SymbolKind::Function);
        assert_eq!(symbols[0].name.as_deref(), Some("computeTax"));
        assert_eq!(symbols[1].kind, SymbolKind::Function);
        assert_eq!(symbols[1].name.as_deref(), Some("processOrder"));
        assert_eq!(symbols[2].kind, SymbolKind::Type);
        assert_eq!(symbols[2].name.as_deref(), Some("CheckoutService"));

        let top_fn = parsed
            .enclosing_function(24)
            .expect("inside formatCurrency");
        assert_eq!(top_fn.name.as_deref(), Some("formatCurrency"));
        assert!(parsed.enclosing_type(24).is_none());
    }

    #[test]
    fn typescript_negative_and_jsx_constructs() {
        let jsx_src = r#"// Normal comment about rendering
export interface Props {
  label: string;
}

describe("suite wrapper", () => {
  const value = Math.max(1, 2);
  return <div>{value}</div>;
});
"#;
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("src/Widget.jsx"), jsx_src)
            .unwrap()
            .unwrap();
        assert!(!parsed.root_node().has_error());

        // `describe(...)` is a suite container, not an individual @test_fn
        assert_eq!(parsed.captures_of(CaptureKind::TestFn), Vec::new());
        assert_eq!(parsed.captures_of(CaptureKind::CatchBlock), Vec::new());
        assert_eq!(parsed.captures_of(CaptureKind::Assertion), Vec::new());
        assert_eq!(parsed.captures_of(CaptureKind::LogCall), Vec::new());
        assert_eq!(parsed.captures_of(CaptureKind::Suppression), Vec::new());
        assert_eq!(
            parsed.enclosing_type(3).and_then(|s| s.name).as_deref(),
            Some("Props")
        );
    }

    #[test]
    fn captures_typescript_parameterized_test_each_full_body() {
        let src = r#"test.each([1, 2, 3])("validates %i", (value) => {
  expect(value).toBeGreaterThan(0);
});
"#;
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("tests/param.test.ts"), src)
            .unwrap()
            .unwrap();

        let tests = parsed.captures_of(CaptureKind::TestFn);
        assert_eq!(tests.len(), 1);
        let text = tests[0].text(src).unwrap();
        assert!(text.contains("expect(value).toBeGreaterThan(0)"));
        assert_eq!(tests[0].span.start_line, 1);
        assert_eq!(tests[0].span.end_line, 3);
    }
}

#[cfg(feature = "lang-rust")]
mod rust_tests {
    use diffvet_langs::SymbolKind;

    use super::*;

    const SAMPLE_RS: &str = r#"#![allow(dead_code)]

pub struct OrderProcessor {
    tax_rate: f64,
}

impl OrderProcessor {
    #[allow(clippy::cast_possible_truncation)]
    pub fn process(&self, input: Result<i32, &str>) -> i32 {
        fn inner_scale(v: i32) -> i32 {
            v * 2
        }

        if let Err(_err) = input {
            println!("failed input");
            return 0;
        }

        match input {
            Ok(val) => {
                tracing::info!("ok");
                inner_scale(val)
            }
            Err(_) => 0,
        }
    }

    pub(crate) fn helper(&self) -> f64 {
        self.tax_rate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore]
    fn processes_valid_input() {
        let processor = OrderProcessor { tax_rate: 0.1 };
        let res = processor.process(Ok(21));
        assert_eq!(res, 42);
        assert!(res > 0);
    }

    fn helper_not_a_test() -> i32 {
        1
    }
}
"#;

    #[test]
    fn captures_all_semantic_kinds_in_rust() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("src/order.rs"), SAMPLE_RS)
            .unwrap()
            .unwrap();
        assert!(!parsed.root_node().has_error());

        let catches = parsed.captures_of(CaptureKind::CatchBlock);
        assert_eq!(catches.len(), 2);

        let tests = parsed.captures_of(CaptureKind::TestFn);
        assert_eq!(tests.len(), 1);
        assert!(
            tests[0]
                .text(SAMPLE_RS)
                .unwrap()
                .contains("fn processes_valid_input")
        );

        let assertions = parsed.captures_of(CaptureKind::Assertion);
        assert_eq!(assertions.len(), 2);

        let logs = parsed.captures_of(CaptureKind::LogCall);
        assert_eq!(logs.len(), 2);
        let log_texts: Vec<&str> = logs.iter().filter_map(|c| c.text(SAMPLE_RS)).collect();
        assert!(log_texts.iter().any(|t| t.contains("println!")));
        assert!(log_texts.iter().any(|t| t.contains("tracing::info!")));

        let visibilities = parsed.captures_of(CaptureKind::Visibility);
        assert_eq!(visibilities.len(), 3);
        let vis_texts: Vec<&str> = visibilities
            .iter()
            .filter_map(|c| c.text(SAMPLE_RS))
            .collect();
        assert!(vis_texts.contains(&"pub"));
        assert!(vis_texts.contains(&"pub(crate)"));

        let functions = parsed.captures_of(CaptureKind::FunctionDef);
        assert_eq!(functions.len(), 5);

        let suppressions = parsed.captures_of(CaptureKind::Suppression);
        assert_eq!(suppressions.len(), 2);
    }

    #[test]
    fn finds_enclosing_symbols_in_rust() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("src/order.rs"), SAMPLE_RS)
            .unwrap()
            .unwrap();

        // Line 11: `v * 2` inside inner_scale -> process -> impl OrderProcessor
        let symbols = parsed.enclosing_symbols(11);
        assert_eq!(symbols.len(), 3);
        assert_eq!(symbols[0].kind, SymbolKind::Function);
        assert_eq!(symbols[0].name.as_deref(), Some("inner_scale"));
        assert_eq!(symbols[1].kind, SymbolKind::Function);
        assert_eq!(symbols[1].name.as_deref(), Some("process"));
        assert_eq!(symbols[2].kind, SymbolKind::Type);
        assert_eq!(symbols[2].name.as_deref(), Some("OrderProcessor"));

        // Line 4: `tax_rate: f64,` inside struct OrderProcessor
        let struct_sym = parsed.enclosing_type(4).expect("inside struct");
        assert_eq!(struct_sym.name.as_deref(), Some("OrderProcessor"));
        assert!(parsed.enclosing_function(4).is_none());
    }

    #[test]
    fn rust_negative_and_async_test_constructs() {
        let src = r#"#[derive(Debug, Clone)]
enum Status {
    Ok,
    Failed,
}

fn plain_helper(opt: Option<i32>) -> i32 {
    if let Some(v) = opt {
        return v;
    }
    match opt {
        Some(v) => v,
        None => 0,
    }
}

#[tokio::test]
/// Ensures doc comments and line comments between test attributes and fn still match.
// Extra comment line
#[expect(clippy::assertions_on_constants, reason = "fixture")]
async fn runs_async_check() {
    debug_assert!(true);
}
"#;
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("src/async_check.rs"), src)
            .unwrap()
            .unwrap();
        assert!(!parsed.root_node().has_error());

        assert_eq!(parsed.captures_of(CaptureKind::CatchBlock), Vec::new());
        assert_eq!(parsed.captures_of(CaptureKind::LogCall), Vec::new());
        assert_eq!(parsed.captures_of(CaptureKind::Visibility), Vec::new());
        assert_eq!(parsed.captures_of(CaptureKind::TestFn).len(), 1);
        assert_eq!(parsed.captures_of(CaptureKind::Assertion).len(), 1);
        // Only #[expect(...)] should match, NOT #[derive(...)] or #[tokio::test]
        assert_eq!(parsed.captures_of(CaptureKind::Suppression).len(), 1);
        assert_eq!(
            parsed.enclosing_type(3).and_then(|s| s.name).as_deref(),
            Some("Status")
        );
    }
}

#[cfg(feature = "lang-go")]
mod go_tests {
    use super::*;

    const SAMPLE_GO: &str = r#"package orders

import (
	"errors"
	"fmt"
	"log/slog"
	"testing"
)

type OrderService struct {
	TaxRate float64
}

//nolint:errcheck
func (s *OrderService) Process(amount int) (int, error) {
	if amount < 0 {
		err := errors.New("negative")
		if err != nil {
			fmt.Println("invalid amount")
			slog.Warn("bad input")
			return 0, err
		}
	}
	return amount, nil
}

func internalHelper(v int) int {
	return v + 1
}

func TestProcessOrder(t *testing.T) {
	t.Run("positive", func(t *testing.T) {
		svc := &OrderService{}
		got, err := svc.Process(10)
		if err != nil {
			t.Fatalf("unexpected error: %v", err)
		}
		assert.Equal(t, 10, got)
	})
}
"#;

    #[test]
    fn captures_all_semantic_kinds_in_go() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("orders/service.go"), SAMPLE_GO)
            .unwrap()
            .unwrap();
        assert!(!parsed.root_node().has_error());

        let catches = parsed.captures_of(CaptureKind::CatchBlock);
        assert_eq!(catches.len(), 2);

        let tests = parsed.captures_of(CaptureKind::TestFn);
        assert_eq!(tests.len(), 2);

        let assertions = parsed.captures_of(CaptureKind::Assertion);
        assert_eq!(assertions.len(), 2);

        let logs = parsed.captures_of(CaptureKind::LogCall);
        assert_eq!(logs.len(), 2);

        let visibilities = parsed.captures_of(CaptureKind::Visibility);
        let vis_texts: Vec<&str> = visibilities
            .iter()
            .filter_map(|c| c.text(SAMPLE_GO))
            .collect();
        assert!(vis_texts.contains(&"OrderService"));
        assert!(vis_texts.contains(&"Process"));
        assert!(vis_texts.contains(&"TestProcessOrder"));
        assert!(!vis_texts.contains(&"internalHelper"));

        let functions = parsed.captures_of(CaptureKind::FunctionDef);
        assert_eq!(functions.len(), 4);

        let suppressions = parsed.captures_of(CaptureKind::Suppression);
        assert_eq!(suppressions.len(), 1);
    }

    #[test]
    fn finds_enclosing_symbols_in_go() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("orders/service.go"), SAMPLE_GO)
            .unwrap()
            .unwrap();

        let method = parsed.enclosing_function(20).expect("inside Process");
        assert_eq!(method.name.as_deref(), Some("Process"));

        let struct_type = parsed.enclosing_type(11).expect("inside OrderService");
        assert_eq!(struct_type.name.as_deref(), Some("OrderService"));
        assert!(parsed.enclosing_function(11).is_none());

        assert_eq!(parsed.enclosing_symbols(1), Vec::new());
    }

    #[test]
    fn go_negative_and_short_var_if_err_constructs() {
        let src = r#"package orders

import "fmt"

// Normal comment without lint directive
func helper(ptr *int) string {
	if ptr != nil {
		return fmt.Sprintf("%d", *ptr)
	}
	if err := run(); err != nil {
		return ""
	}
	return "ok"
}
"#;
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("orders/helper.go"), src)
            .unwrap()
            .unwrap();
        assert!(!parsed.root_node().has_error());

        // `if ptr != nil` is NOT a catch block; `if err := run(); err != nil` IS a catch block
        let catches = parsed.captures_of(CaptureKind::CatchBlock);
        assert_eq!(catches.len(), 1);
        assert!(catches[0].text(src).unwrap().contains("if err := run()"));

        assert_eq!(parsed.captures_of(CaptureKind::TestFn), Vec::new());
        assert_eq!(parsed.captures_of(CaptureKind::Assertion), Vec::new());
        assert_eq!(parsed.captures_of(CaptureKind::LogCall), Vec::new());
        assert_eq!(parsed.captures_of(CaptureKind::Visibility), Vec::new());
        assert_eq!(parsed.captures_of(CaptureKind::Suppression), Vec::new());
    }

    #[test]
    fn finds_each_type_in_go_grouped_type_declaration() {
        let src = r"package orders

type (
	Order struct {
		ID int
	}

	LineItem struct {
		SKU string
	}
)
";
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("orders/types.go"), src)
            .unwrap()
            .unwrap();

        let all_symbols = parsed.symbols();
        assert_eq!(all_symbols.len(), 2);
        assert_eq!(all_symbols[0].name.as_deref(), Some("Order"));
        assert_eq!(all_symbols[1].name.as_deref(), Some("LineItem"));

        assert_eq!(
            parsed.enclosing_type(5).and_then(|s| s.name).as_deref(),
            Some("Order")
        );
        assert_eq!(
            parsed.enclosing_type(9).and_then(|s| s.name).as_deref(),
            Some("LineItem")
        );
    }
}

#[cfg(feature = "lang-python")]
mod python_tests {
    use diffvet_langs::SymbolKind;

    use super::*;

    const SAMPLE_PY: &str = r#"import logging
import pytest

__all__ = ["OrderService"]

logger = logging.getLogger(__name__)


class OrderService:
    def process(self, amount: int) -> int:
        def _scale(value: int) -> int:
            return value * 2

        try:
            logger.info("processing")
            print("debug", amount)  # noqa: T201
            return _scale(amount)  # type: ignore[no-any-return]
        except ValueError:
            return 0


def test_process_order() -> None:
    svc = OrderService()
    result = svc.process(21)
    assert result == 42
    with pytest.raises(ZeroDivisionError):
        _ = 1 / 0


def _private_helper(value: int) -> int:
    return value + 1
"#;

    #[test]
    fn captures_all_semantic_kinds_in_python() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("orders/service.py"), SAMPLE_PY)
            .unwrap()
            .unwrap();
        assert!(!parsed.root_node().has_error());

        let catches = parsed.captures_of(CaptureKind::CatchBlock);
        assert_eq!(catches.len(), 1);
        assert!(
            catches[0]
                .text(SAMPLE_PY)
                .unwrap()
                .starts_with("except ValueError:")
        );

        let tests = parsed.captures_of(CaptureKind::TestFn);
        assert_eq!(tests.len(), 1);
        assert!(
            tests[0]
                .text(SAMPLE_PY)
                .unwrap()
                .contains("def test_process_order")
        );

        let assertions = parsed.captures_of(CaptureKind::Assertion);
        assert_eq!(assertions.len(), 2);

        let logs = parsed.captures_of(CaptureKind::LogCall);
        assert_eq!(logs.len(), 2);

        let visibilities = parsed.captures_of(CaptureKind::Visibility);
        let vis_texts: Vec<&str> = visibilities
            .iter()
            .filter_map(|c| c.text(SAMPLE_PY))
            .collect();
        assert!(vis_texts.contains(&"OrderService"));
        assert!(vis_texts.contains(&"process"));
        assert!(vis_texts.iter().any(|t| t.starts_with("__all__")));
        assert!(!vis_texts.contains(&"_private_helper"));
        assert!(!vis_texts.contains(&"_scale"));

        let functions = parsed.captures_of(CaptureKind::FunctionDef);
        assert_eq!(functions.len(), 4);

        let suppressions = parsed.captures_of(CaptureKind::Suppression);
        assert_eq!(suppressions.len(), 2);
    }

    #[test]
    fn finds_enclosing_symbols_in_python() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("orders/service.py"), SAMPLE_PY)
            .unwrap()
            .unwrap();

        // Line 12: `return value * 2` inside _scale -> process -> OrderService
        let symbols = parsed.enclosing_symbols(12);
        assert_eq!(symbols.len(), 3);
        assert_eq!(symbols[0].kind, SymbolKind::Function);
        assert_eq!(symbols[0].name.as_deref(), Some("_scale"));
        assert_eq!(symbols[1].kind, SymbolKind::Function);
        assert_eq!(symbols[1].name.as_deref(), Some("process"));
        assert_eq!(symbols[2].kind, SymbolKind::Type);
        assert_eq!(symbols[2].name.as_deref(), Some("OrderService"));

        let fn_sym = parsed
            .enclosing_function(24)
            .expect("inside test_process_order");
        assert_eq!(fn_sym.name.as_deref(), Some("test_process_order"));
        assert!(parsed.enclosing_type(24).is_none());

        // Line 1 is `import logging` -> outside any function or class
        assert_eq!(parsed.enclosing_symbols(1), Vec::new());
    }

    #[test]
    fn python_negative_and_unittest_async_constructs() {
        let src = r"# Regular comment (not a suppression)
import unittest


class ServiceCase(unittest.TestCase):
    async def _helper(self) -> int:
        try:
            return len([1, 2, 3])
        except:
            return 0

    def test_count(self) -> None:
        self.assertEqual(3, 3)
";
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("tests/test_service.py"), src)
            .unwrap()
            .unwrap();
        assert!(!parsed.root_node().has_error());

        assert_eq!(parsed.captures_of(CaptureKind::LogCall), Vec::new());
        assert_eq!(parsed.captures_of(CaptureKind::Suppression), Vec::new());
        assert_eq!(parsed.captures_of(CaptureKind::CatchBlock).len(), 1);
        assert_eq!(parsed.captures_of(CaptureKind::TestFn).len(), 1);
        assert_eq!(parsed.captures_of(CaptureKind::Assertion).len(), 1);
        assert_eq!(
            registry
                .enclosing_function_for_path(Path::new("tests/test_service.py"), src, 8)
                .unwrap()
                .and_then(|s| s.name)
                .as_deref(),
            Some("_helper")
        );
        assert_eq!(
            registry
                .enclosing_type_for_path(Path::new("tests/test_service.py"), src, 8)
                .unwrap()
                .and_then(|s| s.name)
                .as_deref(),
            Some("ServiceCase")
        );
    }

    #[test]
    fn captures_python_member_logger_calls() {
        let src = r#"class Worker:
    def run(self) -> None:
        self.logger.warning("retrying")
        self._logger.error("failed")
"#;
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("worker.py"), src)
            .unwrap()
            .unwrap();

        let logs = parsed.captures_of(CaptureKind::LogCall);
        assert_eq!(logs.len(), 2);
        let texts: Vec<&str> = logs.iter().filter_map(|c| c.text(src)).collect();
        assert!(texts.iter().any(|t| t.contains("self.logger.warning")));
        assert!(texts.iter().any(|t| t.contains("self._logger.error")));
    }
}

#[cfg(feature = "lang-rust")]
mod tier2_ast_api_tests {
    use std::path::Path;

    use diffvet_langs::{
        AstAnalysisOptions, CatchBodyKind, CatchScope, LanguageRegistry, VisibilityLevel,
    };

    #[test]
    fn parsed_file_extracts_tier2_ast_analysis_cleanly() {
        let src = r"pub fn public_fn(a: bool, b: bool) -> Option<i32> {
    if a {
        if b {
            return Some(1);
        }
    }
    None
}

pub(crate) fn internal_fn(res: Result<i32, &str>) -> Option<i32> {
    match res {
        Ok(v) => Some(v),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn checks_behavior() {
        assert_eq!(1 + 1, 2);
        assert!(true);
    }
}
";
        let registry = LanguageRegistry::shared_defaults().expect("shared defaults");
        let parsed = registry
            .parse_for_path(Path::new("src/demo.rs"), src)
            .expect("parse ok")
            .expect("rust pack matched");

        assert!(!parsed.has_syntax_errors());

        let analysis = parsed.analyze(AstAnalysisOptions::default());
        assert_eq!(analysis.language_id, "rust");
        assert!(!analysis.has_syntax_errors);

        assert_eq!(analysis.test_functions.len(), 1);
        assert_eq!(
            analysis.test_functions[0].name.as_deref(),
            Some("checks_behavior")
        );
        assert_eq!(analysis.test_functions[0].assertion_count, 2);

        assert_eq!(analysis.catch_blocks.len(), 1);
        assert_eq!(analysis.catch_blocks[0].scope, CatchScope::Broad);
        assert_eq!(
            analysis.catch_blocks[0].body_kind,
            CatchBodyKind::SilentDefault
        );
        assert!(analysis.catch_blocks[0].is_swallowed());

        let pub_sym = analysis
            .symbol_visibilities
            .iter()
            .find(|s| s.name == "public_fn")
            .expect("public_fn");
        assert_eq!(pub_sym.visibility, VisibilityLevel::Public);
        assert!(!pub_sym.in_test_scope);

        let int_sym = analysis
            .symbol_visibilities
            .iter()
            .find(|s| s.name == "internal_fn")
            .expect("internal_fn");
        assert_eq!(int_sym.visibility, VisibilityLevel::Internal);

        let test_sym = analysis
            .symbol_visibilities
            .iter()
            .find(|s| s.name == "checks_behavior")
            .expect("checks_behavior");
        assert!(test_sym.in_test_scope);

        let pub_metrics = analysis
            .function_metrics
            .iter()
            .find(|f| f.name.as_deref() == Some("public_fn"))
            .expect("public_fn metrics");
        assert_eq!(pub_metrics.max_nesting, 2);
        assert_eq!(pub_metrics.cyclomatic, 3);
    }

    #[test]
    fn rust_ast_handles_spaced_pub_standalone_cfg_test_and_wildcard_match_cyclomatic() {
        let src = r"pub (crate) fn spaced_crate_fn(x: i32) -> i32 {
    match x {
        1 => 10,
        _ => 0,
    }
}

pub( self ) fn spaced_self_fn() {}

#[cfg(test)]
pub fn standalone_test_helper() {}
";
        let registry = LanguageRegistry::shared_defaults().expect("shared defaults");
        let parsed = registry
            .parse_for_path(Path::new("src/edge.rs"), src)
            .expect("parse ok")
            .expect("rust pack matched");

        let vis = parsed.symbol_visibilities();
        assert_eq!(
            vis.iter()
                .find(|s| s.name == "spaced_crate_fn")
                .expect("crate fn")
                .visibility,
            VisibilityLevel::Internal
        );
        assert_eq!(
            vis.iter()
                .find(|s| s.name == "spaced_self_fn")
                .expect("self fn")
                .visibility,
            VisibilityLevel::Private
        );
        assert!(
            vis.iter()
                .find(|s| s.name == "standalone_test_helper")
                .expect("standalone cfg(test) fn")
                .in_test_scope
        );

        let metrics = parsed.function_metrics();
        let match_fn = metrics
            .iter()
            .find(|f| f.name.as_deref() == Some("spaced_crate_fn"))
            .expect("spaced_crate_fn metrics");
        // Base 1 + 1 non-wildcard arm (`1 => 10`); wildcard `_ => 0` is excluded.
        assert_eq!(match_fn.cyclomatic, 2);
    }
}

#[cfg(all(
    feature = "lang-csharp",
    feature = "lang-typescript",
    feature = "lang-rust",
    feature = "lang-go",
    feature = "lang-python"
))]
mod ast_equivalence_tests {
    use std::path::Path;

    use diffvet_langs::{DiffEquivalenceOptions, HunkAstKind, HunkLineSpan, LanguageRegistry};

    fn try_classify_whole_with_options(
        path: &str,
        before: &str,
        after: &str,
        options: DiffEquivalenceOptions,
    ) -> Result<HunkAstKind, &'static str> {
        let registry = LanguageRegistry::shared_defaults().map_err(|_| "shared defaults")?;
        let before_parsed = registry
            .parse_for_path(Path::new(path), before)
            .map_err(|_| "before parse failed")?
            .ok_or("before pack missing")?;
        let after_parsed = registry
            .parse_for_path(Path::new(path), after)
            .map_err(|_| "after parse failed")?
            .ok_or("after pack missing")?;
        let before_lines = u32::try_from(before.lines().count()).unwrap_or(0);
        let after_lines = u32::try_from(after.lines().count()).unwrap_or(0);
        let span = HunkLineSpan::from_counts(1, before_lines, 1, after_lines);
        Ok(before_parsed.classify_hunks_against_with_options(&after_parsed, &[span], options)[0])
    }

    fn try_classify_whole(
        path: &str,
        before: &str,
        after: &str,
    ) -> Result<HunkAstKind, &'static str> {
        try_classify_whole_with_options(path, before, after, DiffEquivalenceOptions::default())
    }

    fn assert_cases(cases: &[(&str, &str, &str, HunkAstKind)]) {
        for &(path, before, after, expected) in cases {
            assert_eq!(
                try_classify_whole(path, before, after),
                Ok(expected),
                "unexpected AST classification for {path}"
            );
        }
    }

    #[test]
    fn detects_formatting_only_across_five_languages() {
        // Rust: multi-line call wrapping with trailing comma is FormattingOnly
        assert_eq!(
            try_classify_whole(
                "src/calc.rs",
                "fn run(a: i32, b: i32) -> i32 { helper(a, b) }\n",
                "fn run(\n    a: i32,\n    b: i32,\n) -> i32 {\n    helper(\n        a,\n        b,\n    )\n}\n",
            )
            .expect("rust formatting"),
            HunkAstKind::FormattingOnly
        );

        // C#: formatting-only
        assert_eq!(
            try_classify_whole(
                "src/App.cs",
                "using System;\npublic class App { public int Add(int a, int b) { return a + b; } }\n",
                "using System;\n\npublic class App\n{\n    public int Add(int a, int b)\n    {\n        return a + b;\n    }\n}\n",
            )
            .expect("csharp formatting"),
            HunkAstKind::FormattingOnly
        );

        // TypeScript: formatting-only
        assert_eq!(
            try_classify_whole(
                "src/app.ts",
                "import { a, b } from './mod';\nexport function run(x: number, y: number) { return a(x, y); }\n",
                "import {\n  a,\n  b,\n} from './mod';\n\nexport function run(\n  x: number,\n  y: number,\n) {\n  return a(\n    x,\n    y,\n  );\n}\n",
            )
            .expect("ts formatting"),
            HunkAstKind::FormattingOnly
        );

        // Go: formatting-only
        assert_eq!(
            try_classify_whole(
                "pkg/app.go",
                "package app\n\nfunc Run(a int, b int) int { return a + b }\n",
                "package app\n\nfunc Run(\n\ta int,\n\tb int,\n) int {\n\treturn a + b\n}\n",
            )
            .expect("go formatting"),
            HunkAstKind::FormattingOnly
        );

        // Python: formatting-only vs semantic dedent bug & 1-tuple trailing comma
        assert_eq!(
            try_classify_whole(
                "app/calc.py",
                "def run(a, b):\n  return helper(a, b)\n",
                "def run(\n    a,\n    b,\n):\n    return helper(\n        a,\n        b,\n    )\n",
            )
            .expect("py formatting"),
            HunkAstKind::FormattingOnly
        );
        assert_eq!(
            try_classify_whole(
                "app/calc.py",
                "def check(flag):\n    if flag:\n        x = 1\n        return x\n    return 0\n",
                "def check(flag):\n    if flag:\n        x = 1\n    return x\n    return 0\n",
            )
            .expect("py dedent"),
            HunkAstKind::SemanticChange
        );
        assert_eq!(
            try_classify_whole("app/calc.py", "val = (x,)\n", "val = (x)\n").expect("py tuple"),
            HunkAstKind::SemanticChange
        );
    }

    #[test]
    fn detects_import_only_and_excludes_reexports_across_five_languages() {
        // Rust: private `use` reorder/addition is ImportOnly, while `pub use` is SemanticChange
        assert_eq!(
            try_classify_whole(
                "src/calc.rs",
                "use std::io;\nuse std::fs;\n\nfn run() {}\n",
                "use std::fs;\nuse std::io;\nuse std::path::Path;\n\nfn run() {}\n",
            )
            .expect("rust imports"),
            HunkAstKind::ImportOnly
        );
        assert_eq!(
            try_classify_whole(
                "src/calc.rs",
                "use std::io;\n\nfn run() {}\n",
                "pub use std::io;\n\nfn run() {}\n",
            )
            .expect("rust pub use"),
            HunkAstKind::SemanticChange
        );

        // C#: `using` import-only
        assert_eq!(
            try_classify_whole(
                "src/App.cs",
                "using System;\n\npublic class App {}\n",
                "using System;\nusing System.Linq;\n\npublic class App {}\n",
            )
            .expect("csharp imports"),
            HunkAstKind::ImportOnly
        );

        // TypeScript: import-only vs export re-export
        assert_eq!(
            try_classify_whole(
                "src/app.ts",
                "import { b } from './b';\nimport { a } from './a';\n\nexport const x = 1;\n",
                "import { a } from './a';\nimport { b } from './b';\nimport { c } from './c';\n\nexport const x = 1;\n",
            )
            .expect("ts imports"),
            HunkAstKind::ImportOnly
        );
        assert_eq!(
            try_classify_whole(
                "src/app.ts",
                "import { a } from './a';\n",
                "export { a } from './a';\n",
            )
            .expect("ts reexport"),
            HunkAstKind::SemanticChange
        );

        // Go: grouped import-only
        assert_eq!(
            try_classify_whole(
                "pkg/app.go",
                "package app\n\nimport (\n\t\"fmt\"\n)\n\nfunc Run() {}\n",
                "package app\n\nimport (\n\t\"fmt\"\n\t\"strings\"\n)\n\nfunc Run() {}\n",
            )
            .expect("go imports"),
            HunkAstKind::ImportOnly
        );

        // Python: import-only
        assert_eq!(
            try_classify_whole(
                "app/calc.py",
                "import os\n\ndef run():\n    return 1\n",
                "import os\nfrom pathlib import Path\n\ndef run():\n    return 1\n",
            )
            .expect("py imports"),
            HunkAstKind::ImportOnly
        );
    }

    #[test]
    fn distinguishes_per_hunk_import_formatting_and_logic_in_same_file() {
        let before = "\
use std::io;

fn keep_me() -> i32 {
    helper(1, 2)
}

fn core_logic(x: i32) -> i32 {
    x + 1
}
";
        let after = "\
use std::fs;
use std::io;

fn keep_me() -> i32 {
    helper(
        1,
        2,
    )
}

fn core_logic(x: i32) -> i32 {
    x + 2
}
";
        let registry = LanguageRegistry::shared_defaults().expect("shared defaults");
        let before_parsed = registry
            .parse_for_path(Path::new("src/mixed.rs"), before)
            .unwrap()
            .unwrap();
        let after_parsed = registry
            .parse_for_path(Path::new("src/mixed.rs"), after)
            .unwrap()
            .unwrap();

        let hunks = [
            // Hunk 0: import addition
            HunkLineSpan::from_counts(1, 2, 1, 3),
            // Hunk 1: call reformatting inside `keep_me`
            HunkLineSpan::from_counts(3, 3, 4, 6),
            // Hunk 2: logic change `x + 1` -> `x + 2`
            HunkLineSpan::from_counts(7, 3, 11, 3),
        ];

        let kinds = before_parsed.classify_hunks_against(&after_parsed, &hunks);
        assert_eq!(
            kinds,
            vec![
                HunkAstKind::ImportOnly,
                HunkAstKind::FormattingOnly,
                HunkAstKind::SemanticChange,
            ]
        );
    }

    #[test]
    fn symbol_visibility_header_span_excludes_function_body() {
        let src = "\
pub fn process(
    amount: i32,
) -> i32 {
    let doubled = amount * 2;
    doubled + 1
}
";
        let registry = LanguageRegistry::shared_defaults().expect("shared defaults");
        let parsed = registry
            .parse_for_path(Path::new("src/api.rs"), src)
            .unwrap()
            .unwrap();
        let vis = parsed.symbol_visibilities();
        let sym = vis.iter().find(|s| s.name == "process").expect("process");
        assert_eq!(sym.span.start_line, 1);
        assert_eq!(sym.span.end_line, 6);
        assert_eq!(sym.header_span.start_line, 1);
        assert_eq!(sym.header_span.end_line, 3);
    }

    #[test]
    fn nested_function_local_imports_and_csharp_struct_bodies_handled_accurately() {
        // Python conditional/function-local import MUST remain SemanticChange (not ImportOnly)
        assert_eq!(
            try_classify_whole(
                "app/debug.py",
                "def run(flag):\n    if flag:\n        return 1\n    return 0\n",
                "def run(flag):\n    if flag:\n        import pdb\n        return 1\n    return 0\n",
            )
            .expect("py nested import"),
            HunkAstKind::SemanticChange
        );

        // Rust function-local `use` MUST remain SemanticChange
        assert_eq!(
            try_classify_whole(
                "src/local.rs",
                "fn run() {\n    let x = 1;\n}\n",
                "fn run() {\n    use std::io;\n    let x = 1;\n}\n",
            )
            .expect("rust local use"),
            HunkAstKind::SemanticChange
        );

        // C# `public struct` and `public record` header spans exclude method bodies while
        // preserving positional record parameters in `header_span`.
        let cs_src = "\
public record User(int Id, string Name)
{
    public int Score(int x)
    {
        return x + 1;
    }
}
public struct Point
{
    public int Move(int dx)
    {
        return dx + 1;
    }
}
";
        let registry = LanguageRegistry::shared_defaults().expect("shared defaults");
        let parsed = registry
            .parse_for_path(Path::new("src/Types.cs"), cs_src)
            .expect("parse ok")
            .expect("csharp pack");
        let vis = parsed.symbol_visibilities();
        let user = vis.iter().find(|s| s.name == "User").expect("User record");
        assert_eq!(user.header_span.start_line, 1);
        assert_eq!(user.header_span.end_line, 1);
        let point = vis
            .iter()
            .find(|s| s.name == "Point")
            .expect("Point struct");
        assert_eq!(point.header_span.start_line, 8);
        assert_eq!(point.header_span.end_line, 8);
    }

    #[test]
    fn normalizes_optional_braces_and_allman_kr_while_guarding_semantics() {
        // C# single-statement optional braces (if / else / for / while) and Allman <-> K&R
        assert_eq!(
            try_classify_whole(
                "src/Calc.cs",
                "public class C {\n    public int Run(bool x) {\n        if (x) return 1;\n        else return 2;\n    }\n}\n",
                "public class C\n{\n    public int Run(bool x)\n    {\n        if (x)\n        {\n            return 1;\n        }\n        else\n        {\n            return 2;\n        }\n    }\n}\n",
            )
            .expect("cs optional braces"),
            HunkAstKind::FormattingOnly
        );
        assert_eq!(
            try_classify_whole(
                "src/Loop.cs",
                "public class C { void Go(int n) { for (int i = 0; i < n; i++) Step(i); while (n > 0) n--; } }\n",
                "public class C {\n    void Go(int n) {\n        for (int i = 0; i < n; i++) {\n            Step(i);\n        }\n        while (n > 0)\n        {\n            n--;\n        }\n    }\n}\n",
            )
            .expect("cs loop braces"),
            HunkAstKind::FormattingOnly
        );

        // TypeScript single-statement optional braces (if / else if / else / for / while)
        assert_eq!(
            try_classify_whole(
                "src/flow.ts",
                "export function run(a: boolean, b: boolean) {\n  if (a) return 1;\n  else if (b) return 2;\n  else return 3;\n}\n",
                "export function run(a: boolean, b: boolean) {\n  if (a) {\n    return 1;\n  } else if (b) {\n    return 2;\n  } else {\n    return 3;\n  }\n}\n",
            )
            .expect("ts optional braces"),
            HunkAstKind::FormattingOnly
        );
        assert_eq!(
            try_classify_whole(
                "src/loop.ts",
                "export function walk(xs: number[]) { for (const x of xs) work(x); while (ok()) step(); }\n",
                "export function walk(xs: number[]) {\n  for (const x of xs) {\n    work(x);\n  }\n  while (ok()) {\n    step();\n  }\n}\n",
            )
            .expect("ts loop braces"),
            HunkAstKind::FormattingOnly
        );
    }

    #[test]
    fn guards_dangling_else_multi_stmt_arrow_and_rust_blocks() {
        // Negative: dangling else changes which `if` owns the `else` branch (C# and TS)
        assert_eq!(
            try_classify_whole(
                "src/Dangling.cs",
                "public class C { void F(bool a, bool b) { if (a) { if (b) X(); } else Y(); } }\n",
                "public class C { void F(bool a, bool b) { if (a) if (b) X(); else Y(); } }\n",
            )
            .expect("cs dangling else"),
            HunkAstKind::SemanticChange
        );
        assert_eq!(
            try_classify_whole(
                "src/dangling.ts",
                "export function f(a: boolean, b: boolean) { if (a) { if (b) x(); } else y(); }\n",
                "export function f(a: boolean, b: boolean) { if (a) if (b) x(); else y(); }\n",
            )
            .expect("ts dangling else"),
            HunkAstKind::SemanticChange
        );

        // Negative: second statement escaping braces changes control flow
        assert_eq!(
            try_classify_whole(
                "src/escape.ts",
                "export function f(a: boolean) { if (a) { x(); y(); } }\n",
                "export function f(a: boolean) { if (a) x(); y(); }\n",
            )
            .expect("ts multi-stmt"),
            HunkAstKind::SemanticChange
        );

        // Negative: TS arrow expression vs block body changes return value
        assert_eq!(
            try_classify_whole(
                "src/arrow.ts",
                "export const f = (x: number) => x;\n",
                "export const f = (x: number) => { x; };\n",
            )
            .expect("ts arrow"),
            HunkAstKind::SemanticChange
        );

        // Negative: empty block vs empty statement
        assert_eq!(
            try_classify_whole(
                "src/empty.ts",
                "export function f(x: boolean) { if (x) {} }\n",
                "export function f(x: boolean) { if (x); }\n",
            )
            .expect("ts empty block"),
            HunkAstKind::SemanticChange
        );

        // Negative: Rust block expressions are NOT unwrapped (drop scope semantics)
        assert_eq!(
            try_classify_whole(
                "src/drop.rs",
                "fn f(x: i32) -> i32 { x }\n",
                "fn f(x: i32) -> i32 { { x } }\n",
            )
            .expect("rust block"),
            HunkAstKind::SemanticChange
        );
    }

    #[test]
    fn normalizes_optional_semicolons_in_js_ts_without_breaking_asi_or_rust() {
        // Positive: Prettier `semi: true` <-> `semi: false` in TS and JS
        assert_eq!(
            try_classify_whole(
                "src/app.ts",
                "import { helper } from './helper';\n\ninterface User {\n  id: number;\n  name: string;\n}\n\nexport function greet(u: User): string {\n  const msg = helper(u.name);\n  return msg;\n}\n",
                "import { helper } from './helper'\n\ninterface User {\n  id: number\n  name: string\n}\n\nexport function greet(u: User): string {\n  const msg = helper(u.name)\n  return msg\n}\n",
            )
            .expect("ts semicolons"),
            HunkAstKind::FormattingOnly
        );
        assert_eq!(
            try_classify_whole(
                "src/util.js",
                "const a = 1;\nconst b = 2;\nexport default a + b;\n",
                "const a = 1\nconst b = 2\nexport default a + b\n",
            )
            .expect("js semicolons"),
            HunkAstKind::FormattingOnly
        );

        // Negative: JS ASI hazard merging statement with `[1]` subscript
        assert_eq!(
            try_classify_whole(
                "src/asi.js",
                "const a = f;\n[1].forEach(g);\n",
                "const a = f\n[1].forEach(g)\n",
            )
            .expect("js asi hazard"),
            HunkAstKind::SemanticChange
        );

        // Negative: empty loop body `;` changes loop semantics
        assert_eq!(
            try_classify_whole(
                "src/loop.ts",
                "export function f() { while (cond()); next(); }\n",
                "export function f() { while (cond()) next(); }\n",
            )
            .expect("ts empty stmt"),
            HunkAstKind::SemanticChange
        );

        // Negative: Rust semicolon turns expression return into unit `()`
        assert_eq!(
            try_classify_whole(
                "src/ret.rs",
                "fn f() -> i32 { 1 }\n",
                "fn f() -> i32 { 1; }\n",
            )
            .expect("rust semicolon"),
            HunkAstKind::SemanticChange
        );
    }

    #[test]
    fn normalizes_equivalent_string_quotes_and_preserves_interpolated_raw_and_char_semantics() {
        assert_cases(&[
            (
                "src/str.ts",
                "export const a = 'hello';\nexport const b = 'it\\'s \"ok\"';\nexport const c = 'a\\\\\"';\nexport const d = '';\n",
                "export const a = \"hello\";\nexport const b = \"it's \\\"ok\\\"\";\nexport const c = \"a\\\\\\\"\";\nexport const d = \"\";\n",
                HunkAstKind::FormattingOnly,
            ),
            (
                "app/str.py",
                "a = 'hello'\nb = 'it\\'s \"ok\"'\nc = ''\n",
                "a = \"hello\"\nb = \"it's \\\"ok\\\"\"\nc = \"\"\n",
                HunkAstKind::FormattingOnly,
            ),
            (
                "web/site.css",
                ".a { content: 'hello'; }\n",
                ".a { content: \"hello\"; }\n",
                HunkAstKind::FormattingOnly,
            ),
            (
                "web/index.html",
                "<div class='box' data-id=\"42\"></div>\n",
                "<div class=\"box\" data-id='42'></div>\n",
                HunkAstKind::FormattingOnly,
            ),
        ]);
    }

    #[test]
    fn preserves_interpolated_raw_char_and_semantic_quote_differences() {
        // Negative: TS template string vs plain string
        assert_eq!(
            try_classify_whole(
                "src/tmpl.ts",
                "export const s = `hello`;\n",
                "export const s = \"hello\";\n",
            )
            .expect("ts template"),
            HunkAstKind::SemanticChange
        );
        assert_eq!(
            try_classify_whole(
                "src/interp.ts",
                "export const s = `${name}`;\n",
                "export const s = \"${name}\";\n",
            )
            .expect("ts interp"),
            HunkAstKind::SemanticChange
        );

        // Negative: Python f-string, raw string, byte string, triple-quoted string
        assert_eq!(
            try_classify_whole("app/f.py", "s = f\"{x}\"\n", "s = \"{x}\"\n").expect("py fstring"),
            HunkAstKind::SemanticChange
        );
        assert_eq!(
            try_classify_whole("app/r.py", "s = r\"\\n\"\n", "s = \"\\n\"\n").expect("py raw"),
            HunkAstKind::SemanticChange
        );
        assert_eq!(
            try_classify_whole("app/b.py", "s = b\"abc\"\n", "s = \"abc\"\n").expect("py bytes"),
            HunkAstKind::SemanticChange
        );
        assert_eq!(
            try_classify_whole("app/t.py", "s = \"\"\"abc\"\"\"\n", "s = \"abc\"\n")
                .expect("py triple"),
            HunkAstKind::SemanticChange
        );

        // Negative: Bash single vs double quotes (interpolation & escape semantics differ)
        assert_eq!(
            try_classify_whole("scripts/run.sh", "echo '$HOME'\n", "echo \"$HOME\"\n")
                .expect("bash quotes"),
            HunkAstKind::SemanticChange
        );
    }

    #[test]
    fn preserves_char_rune_sql_yaml_and_toml_quote_semantics() {
        // Negative: C# / Rust / Go char/rune vs string
        assert_eq!(
            try_classify_whole(
                "src/C.cs",
                "class C { object x = 'a'; }\n",
                "class C { object x = \"a\"; }\n",
            )
            .expect("cs char vs str"),
            HunkAstKind::SemanticChange
        );
        assert_eq!(
            try_classify_whole(
                "src/c.rs",
                "fn f() { let _ = 'a'; }\n",
                "fn f() { let _ = \"a\"; }\n",
            )
            .expect("rust char vs str"),
            HunkAstKind::SemanticChange
        );
        assert_eq!(
            try_classify_whole(
                "pkg/c.go",
                "package p\nvar x any = 'a'\n",
                "package p\nvar x any = \"a\"\n",
            )
            .expect("go rune vs str"),
            HunkAstKind::SemanticChange
        );

        // Negative: SQL string literal vs quoted identifier
        assert_eq!(
            try_classify_whole(
                "db/q.sql",
                "SELECT 'name' FROM users;\n",
                "SELECT \"name\" FROM users;\n",
            )
            .expect("sql quotes"),
            HunkAstKind::SemanticChange
        );

        // Negative: YAML & TOML single-quoted literal vs double-quoted escape string
        assert_eq!(
            try_classify_whole("cfg.yaml", "msg: '\\n'\n", "msg: \"\\n\"\n").expect("yaml quotes"),
            HunkAstKind::SemanticChange
        );
        assert_eq!(
            try_classify_whole("cfg.toml", "msg = '\\n'\n", "msg = \"\\n\"\n")
                .expect("toml quotes"),
            HunkAstKind::SemanticChange
        );
    }

    #[test]
    fn normalizes_redundant_parens_while_preserving_precedence_and_call_semantics() {
        // Positive across Rust, TS, C#, Go, Python
        assert_eq!(
            try_classify_whole(
                "src/math.rs",
                "fn f(a: i32, b: i32, c: i32) -> i32 { return ((a * b) + c); }\n",
                "fn f(a: i32, b: i32, c: i32) -> i32 { return a * b + c; }\n",
            )
            .expect("rust parens"),
            HunkAstKind::FormattingOnly
        );
        assert_eq!(
            try_classify_whole(
                "src/math.ts",
                "export const v = ((a * b) + c);\n",
                "export const v = a * b + c;\n",
            )
            .expect("ts parens"),
            HunkAstKind::FormattingOnly
        );
        assert_eq!(
            try_classify_whole(
                "src/Math.cs",
                "public class M { int F(int a, int b, int c) { return ((a * b) + c); } }\n",
                "public class M { int F(int a, int b, int c) { return a * b + c; } }\n",
            )
            .expect("cs parens"),
            HunkAstKind::FormattingOnly
        );
        assert_eq!(
            try_classify_whole(
                "pkg/math.go",
                "package p\nfunc F(a, b, c int) int { return ((a * b) + c) }\n",
                "package p\nfunc F(a, b, c int) int { return a * b + c }\n",
            )
            .expect("go parens"),
            HunkAstKind::FormattingOnly
        );
        assert_eq!(
            try_classify_whole(
                "app/math.py",
                "def f(a, b, c):\n    return ((a * b) + c)\n",
                "def f(a, b, c):\n    return a * b + c\n",
            )
            .expect("py parens"),
            HunkAstKind::FormattingOnly
        );
    }

    #[test]
    fn preserves_precedence_associativity_callee_and_subshell_parens() {
        // Negative: operator precedence changes MUST remain SemanticChange
        assert_eq!(
            try_classify_whole(
                "src/prec.rs",
                "fn f(a: i32, b: i32, c: i32) -> i32 { (a + b) * c }\n",
                "fn f(a: i32, b: i32, c: i32) -> i32 { a + b * c }\n",
            )
            .expect("rust prec"),
            HunkAstKind::SemanticChange
        );
        assert_eq!(
            try_classify_whole(
                "src/prec.ts",
                "export const v = (a + b) * c;\n",
                "export const v = a + b * c;\n",
            )
            .expect("ts prec"),
            HunkAstKind::SemanticChange
        );
        assert_eq!(
            try_classify_whole(
                "app/prec.py",
                "def f(a, b, c):\n    return (a + b) * c\n",
                "def f(a, b, c):\n    return a + b * c\n",
            )
            .expect("py prec"),
            HunkAstKind::SemanticChange
        );

        // Negative: associativity & unary precedence changes
        assert_eq!(
            try_classify_whole(
                "src/assoc.ts",
                "export const v = (a - b) - c;\n",
                "export const v = a - (b - c);\n",
            )
            .expect("ts assoc"),
            HunkAstKind::SemanticChange
        );
        assert_eq!(
            try_classify_whole(
                "src/unary.ts",
                "export const v = -(a + b);\n",
                "export const v = -a + b;\n",
            )
            .expect("ts unary"),
            HunkAstKind::SemanticChange
        );

        // Negative: Rust field closure invocation `(s.cb)(1)` vs method call `s.cb(1)`
        assert_eq!(
            try_classify_whole(
                "src/call.rs",
                "fn run(s: S) { (s.cb)(1); }\n",
                "fn run(s: S) { s.cb(1); }\n",
            )
            .expect("rust callee parens"),
            HunkAstKind::SemanticChange
        );

        // Negative: JS/TS comma sequence expression `foo((a, b))` vs `foo(a, b)`
        assert_eq!(
            try_classify_whole("src/seq.ts", "foo((a, b));\n", "foo(a, b);\n")
                .expect("ts sequence"),
            HunkAstKind::SemanticChange
        );

        // Negative: Bash subshell `(echo hi)` vs `echo hi`
        assert_eq!(
            try_classify_whole("scripts/sub.sh", "(echo hi)\n", "echo hi\n")
                .expect("bash subshell"),
            HunkAstKind::SemanticChange
        );
    }

    #[test]
    fn opt_in_structured_data_key_reordering_handles_json_yaml_toml_and_preserves_arrays() {
        let opt_in = DiffEquivalenceOptions {
            ignore_structured_data_key_order: true,
        };
        let default_opts = DiffEquivalenceOptions::default();

        // JSON: SemanticChange by default, FormattingOnly when opted in
        let json_before =
            "{\n  \"z\": 1,\n  \"a\": {\n    \"y\": true,\n    \"x\": false\n  }\n}\n";
        let json_after = "{\n  \"a\": {\n    \"x\": false,\n    \"y\": true\n  },\n  \"z\": 1\n}\n";
        assert_eq!(
            try_classify_whole_with_options("cfg.json", json_before, json_after, default_opts)
                .expect("json default"),
            HunkAstKind::SemanticChange
        );
        assert_eq!(
            try_classify_whole_with_options("cfg.json", json_before, json_after, opt_in)
                .expect("json opt-in"),
            HunkAstKind::FormattingOnly
        );
        // JSON arrays remain strictly ordered even when opted in
        assert_eq!(
            try_classify_whole_with_options(
                "arr.json",
                "{\"items\": [1, 2]}\n",
                "{\"items\": [2, 1]}\n",
                opt_in,
            )
            .expect("json array"),
            HunkAstKind::SemanticChange
        );
        // JSON value edit while reordering keys stays SemanticChange
        assert_eq!(
            try_classify_whole_with_options(
                "val.json",
                "{\"b\": 2, \"a\": 1}\n",
                "{\"a\": 1, \"b\": 99}\n",
                opt_in,
            )
            .expect("json value edit"),
            HunkAstKind::SemanticChange
        );

        // JSON per-hunk mixed file: hunk 0 reorders keys, hunk 1 edits a value
        let registry = LanguageRegistry::shared_defaults().expect("shared defaults");
        let mixed_before = "{\n  \"first\": {\n    \"b\": 2,\n    \"a\": 1\n  },\n  \"keep\": 0,\n  \"second\": {\n    \"v\": 1\n  }\n}\n";
        let mixed_after = "{\n  \"first\": {\n    \"a\": 1,\n    \"b\": 2\n  },\n  \"keep\": 0,\n  \"second\": {\n    \"v\": 2\n  }\n}\n";
        let before_p = registry
            .parse_for_path(Path::new("mixed.json"), mixed_before)
            .unwrap()
            .unwrap();
        let after_p = registry
            .parse_for_path(Path::new("mixed.json"), mixed_after)
            .unwrap()
            .unwrap();
        let hunks = [
            HunkLineSpan::from_counts(2, 4, 2, 4),
            HunkLineSpan::from_counts(7, 3, 7, 3),
        ];
        assert_eq!(
            before_p.classify_hunks_against_with_options(&after_p, &hunks, opt_in),
            vec![HunkAstKind::FormattingOnly, HunkAstKind::SemanticChange]
        );
    }

    #[test]
    fn opt_in_structured_data_key_reordering_handles_yaml_and_toml_safely() {
        let opt_in = DiffEquivalenceOptions {
            ignore_structured_data_key_order: true,
        };
        let default_opts = DiffEquivalenceOptions::default();

        // YAML: SemanticChange by default, FormattingOnly when opted in
        let yaml_before = "z: 1\na:\n  y: true\n  x: false\n";
        let yaml_after = "a:\n  x: false\n  y: true\nz: 1\n";
        assert_eq!(
            try_classify_whole_with_options("cfg.yaml", yaml_before, yaml_after, default_opts)
                .expect("yaml default"),
            HunkAstKind::SemanticChange
        );
        assert_eq!(
            try_classify_whole_with_options("cfg.yaml", yaml_before, yaml_after, opt_in)
                .expect("yaml opt-in"),
            HunkAstKind::FormattingOnly
        );
        // YAML sequences remain strictly ordered
        assert_eq!(
            try_classify_whole_with_options(
                "seq.yaml",
                "items:\n  - a\n  - b\n",
                "items:\n  - b\n  - a\n",
                opt_in,
            )
            .expect("yaml seq"),
            HunkAstKind::SemanticChange
        );
        // YAML mappings with merge keys (`<<`) stay order-sensitive
        assert_eq!(
            try_classify_whole_with_options(
                "merge.yaml",
                "base: &base\n  a: 1\nchild:\n  <<: *base\n  a: 2\n",
                "base: &base\n  a: 1\nchild:\n  a: 2\n  <<: *base\n",
                opt_in,
            )
            .expect("yaml merge key"),
            HunkAstKind::SemanticChange
        );

        // TOML: SemanticChange by default, FormattingOnly when opted in
        let toml_before = "b = 2\na = 1\n\n[beta]\ny = 2\nx = 1\n\n[alpha]\nk = { d = 4, c = 3 }\n";
        let toml_after = "a = 1\nb = 2\n\n[alpha]\nk = { c = 3, d = 4 }\n\n[beta]\nx = 1\ny = 2\n";
        assert_eq!(
            try_classify_whole_with_options("cfg.toml", toml_before, toml_after, default_opts)
                .expect("toml default"),
            HunkAstKind::SemanticChange
        );
        assert_eq!(
            try_classify_whole_with_options("cfg.toml", toml_before, toml_after, opt_in)
                .expect("toml opt-in"),
            HunkAstKind::FormattingOnly
        );
        // TOML arrays and `[[table_array]]` remain strictly ordered
        assert_eq!(
            try_classify_whole_with_options(
                "arr.toml",
                "items = [1, 2]\n",
                "items = [2, 1]\n",
                opt_in,
            )
            .expect("toml array"),
            HunkAstKind::SemanticChange
        );
        assert_eq!(
            try_classify_whole_with_options(
                "aot.toml",
                "[[items]]\nname = \"a\"\n\n[[items]]\nname = \"b\"\n",
                "[[items]]\nname = \"b\"\n\n[[items]]\nname = \"a\"\n",
                opt_in,
            )
            .expect("toml table array"),
            HunkAstKind::SemanticChange
        );
    }

    #[test]
    fn unordered_map_guards_handle_equivalent_duplicate_keys_deep_nesting_and_entry_comments() {
        let opt_in = DiffEquivalenceOptions {
            ignore_structured_data_key_order: true,
        };

        // YAML duplicate key with mixed bare/quoted encodings MUST stay order-sensitive
        assert_eq!(
            try_classify_whole_with_options(
                "dup.yaml",
                "a: 1\n\"a\": 2\n",
                "\"a\": 2\na: 1\n",
                opt_in,
            )
            .expect("yaml quoted dup"),
            HunkAstKind::SemanticChange
        );

        // TOML duplicate dotted key with different whitespace MUST stay order-sensitive
        assert_eq!(
            try_classify_whole_with_options(
                "dup.toml",
                "a.b = 1\na . b = 2\n",
                "a . b = 2\na.b = 1\n",
                opt_in,
            )
            .expect("toml dotted dup"),
            HunkAstKind::SemanticChange
        );

        // Deeply nested JSON (> MAX_UNORDERED_MAP_DEPTH) completes safely without stack overflow
        let depth = 90usize;
        let mut deep_before = String::new();
        let mut deep_after = String::new();
        for _ in 0..depth {
            deep_before.push_str("{\"z\":1,\"a\":");
            deep_after.push_str("{\"a\":");
        }
        deep_before.push('0');
        deep_after.push('0');
        for _ in 0..depth {
            deep_before.push('}');
            deep_after.push_str(",\"z\":1}");
        }
        deep_before.push('\n');
        deep_after.push('\n');
        let deep_kind =
            try_classify_whole_with_options("deep.json", &deep_before, &deep_after, opt_in)
                .expect("deep json must not overflow stack");
        // Beyond MAX_UNORDERED_MAP_DEPTH falls back safely to ordered comparison (SemanticChange)
        assert_eq!(deep_kind, HunkAstKind::SemanticChange);

        // Editing a comment inside a reordered YAML mapping entry stays CommentOnly (sort order stable)
        assert_eq!(
            try_classify_whole_with_options(
                "commented.yaml",
                "b:\n  # old note\n  v: 2\na: 1\n",
                "a: 1\nb:\n  # new note\n  v: 2\n",
                opt_in,
            )
            .expect("yaml comment inside reordered entry"),
            HunkAstKind::CommentOnly
        );
    }

    #[test]
    fn classifies_comment_only_hunks_accurately_across_languages() {
        assert_cases(&[
            (
                "src/doc.rs",
                "fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n",
                "/// Adds two integers.\nfn add(a: i32, b: i32) -> i32 {\n    // compute sum\n    a + b\n}\n",
                HunkAstKind::CommentOnly,
            ),
            (
                "src/doc.ts",
                "// old note\nexport const x = 1;\n",
                "// updated note\nexport const x = 1;\n",
                HunkAstKind::CommentOnly,
            ),
            (
                "app/doc.py",
                "# remove me\ndef f():\n    return 1\n",
                "def f():\n    return 1\n",
                HunkAstKind::CommentOnly,
            ),
            (
                "src/Doc.cs",
                "public class A { public int X => 1; }\n",
                "/// <summary>Doc</summary>\npublic class A { public int X => 1; }\n",
                HunkAstKind::CommentOnly,
            ),
            (
                "pkg/doc.go",
                "package p\nfunc F() int { return 1 }\n",
                "package p\n// F returns one.\nfunc F() int { return 1 }\n",
                HunkAstKind::CommentOnly,
            ),
            (
                "cfg.yaml",
                "port: 8080\n",
                "# HTTP listen port\nport: 8080\n",
                HunkAstKind::CommentOnly,
            ),
        ]);
    }

    #[test]
    fn distinguishes_comment_reindent_mixed_edits_and_python_docstrings() {
        // Re-indenting an unchanged comment is FormattingOnly (not CommentOnly)
        assert_eq!(
            try_classify_whole(
                "src/indent.rs",
                "fn f() {\n  // keep\n  let x = 1;\n}\n",
                "fn f() {\n    // keep\n    let x = 1;\n}\n",
            )
            .expect("comment reindent"),
            HunkAstKind::FormattingOnly
        );

        // Editing both a comment and code in the same hunk -> SemanticChange
        assert_eq!(
            try_classify_whole(
                "src/both.rs",
                "// old\nfn f() -> i32 { 1 }\n",
                "// new\nfn f() -> i32 { 2 }\n",
            )
            .expect("comment plus code"),
            HunkAstKind::SemanticChange
        );

        // Python runtime docstring change is a string expression, NOT a comment
        assert_eq!(
            try_classify_whole(
                "app/docstring.py",
                "def f():\n    \"\"\"Old.\"\"\"\n    return 1\n",
                "def f():\n    \"\"\"New.\"\"\"\n    return 1\n",
            )
            .expect("python docstring"),
            HunkAstKind::SemanticChange
        );
    }

    #[test]
    fn distinguishes_per_hunk_import_formatting_comment_and_logic_in_same_file() {
        // Mixed 4-hunk file: ImportOnly + FormattingOnly + CommentOnly + SemanticChange
        let before = "\
use std::io;

fn fmt_me(a: i32, b: i32) -> i32 {
    helper((a * b) + 1)
}

fn doc_me() -> i32 {
    42
}

fn logic(x: i32) -> i32 {
    x + 1
}
";
        let after = "\
use std::fs;
use std::io;

fn fmt_me(a: i32, b: i32) -> i32 {
    helper(a * b + 1)
}

/// Returns the answer.
fn doc_me() -> i32 {
    42
}

fn logic(x: i32) -> i32 {
    x + 2
}
";
        let registry = LanguageRegistry::shared_defaults().expect("shared defaults");
        let before_p = registry
            .parse_for_path(Path::new("src/four.rs"), before)
            .unwrap()
            .unwrap();
        let after_p = registry
            .parse_for_path(Path::new("src/four.rs"), after)
            .unwrap()
            .unwrap();
        let hunks = [
            HunkLineSpan::from_counts(1, 2, 1, 3),
            HunkLineSpan::from_counts(3, 3, 4, 3),
            HunkLineSpan::from_counts(7, 3, 8, 4),
            HunkLineSpan::from_counts(11, 3, 13, 3),
        ];
        assert_eq!(
            before_p.classify_hunks_against(&after_p, &hunks),
            vec![
                HunkAstKind::ImportOnly,
                HunkAstKind::FormattingOnly,
                HunkAstKind::CommentOnly,
                HunkAstKind::SemanticChange,
            ]
        );
    }
}

#[test]
fn highlight_kind_maps_standard_and_dotted_capture_names() {
    use diffvet_langs::HighlightKind;

    for kind in HighlightKind::ALL {
        assert_eq!(
            HighlightKind::from_capture_name(kind.capture_name()),
            Some(kind)
        );
        assert_eq!(
            HighlightKind::from_capture_name(&kind.to_string()),
            Some(kind)
        );
    }
    assert_eq!(
        HighlightKind::from_capture_name("keyword.control"),
        Some(HighlightKind::Keyword)
    );
    assert_eq!(
        HighlightKind::from_capture_name("string.escape"),
        Some(HighlightKind::String)
    );
    assert_eq!(
        HighlightKind::from_capture_name("comment.documentation"),
        Some(HighlightKind::Comment)
    );
    assert_eq!(
        HighlightKind::from_capture_name("function.method"),
        Some(HighlightKind::Function)
    );
    assert_eq!(
        HighlightKind::from_capture_name("type.builtin"),
        Some(HighlightKind::Type)
    );
    assert_eq!(
        HighlightKind::from_capture_name("constant.builtin"),
        Some(HighlightKind::Number)
    );
    assert_eq!(
        HighlightKind::from_capture_name("operator.binary"),
        Some(HighlightKind::Operator)
    );
    assert_eq!(HighlightKind::from_capture_name("variable"), None);
    assert_eq!(HighlightKind::from_capture_name("_helper"), None);
    assert_eq!(HighlightKind::from_capture_name(""), None);
}

#[cfg(feature = "lang-rust")]
#[test]
fn highlights_rust_tokens_and_multiline_ranges() {
    use diffvet_langs::HighlightKind;

    let src = "\
/* multi-line
   block comment */
pub fn compute(count: usize) -> usize {
    let label = \"ready\";
    let total = count + 42;
    println!(\"{label}: {total}\");
    total
}
";
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    let parsed = registry
        .parse_for_path(Path::new("src/calc.rs"), src)
        .unwrap()
        .unwrap();
    assert!(parsed.has_highlights());

    let spans = parsed.highlight_spans();
    let has_token = |needle: &str, kind: HighlightKind| {
        spans
            .iter()
            .any(|s| s.kind == kind && s.slice(src) == Some(needle))
    };

    assert!(has_token("pub", HighlightKind::Keyword));
    assert!(has_token("fn", HighlightKind::Keyword));
    assert!(has_token("compute", HighlightKind::Function));
    assert!(has_token("usize", HighlightKind::Type));
    assert!(has_token("\"ready\"", HighlightKind::String));
    assert!(has_token("42", HighlightKind::Number));
    assert!(has_token("+", HighlightKind::Operator));
    assert!(has_token("->", HighlightKind::Operator));
    assert!(has_token("println!", HighlightKind::Function));

    // Bounded line-range highlighting slices multi-line block comment accurately on line 2.
    let per_line = parsed.highlight_line_ranges(&[(2, 5)]);
    assert!(!per_line.contains_key(&1));
    let line2 = per_line.get(&2).expect("line 2 comment");
    assert_eq!(line2.len(), 1);
    assert_eq!(line2[0].kind, HighlightKind::Comment);
}

#[cfg(feature = "lang-rust")]
#[test]
fn handles_missing_and_invalid_highlights_queries() {
    use diffvet_langs::{HighlightSpan, Language, LanguageSupport, QueryPack};

    #[derive(Debug)]
    struct CustomHighlightPack {
        id: &'static str,
        ext: &'static [&'static str],
        highlights: Option<&'static str>,
    }

    impl LanguageSupport for CustomHighlightPack {
        fn id(&self) -> &'static str {
            self.id
        }
        fn display_name(&self) -> &'static str {
            self.id
        }
        fn extensions(&self) -> &'static [&'static str] {
            self.ext
        }
        fn language(&self) -> Language {
            LanguageRegistry::shared_defaults()
                .unwrap()
                .get("rust")
                .unwrap()
                .language()
        }
        fn queries(&self) -> QueryPack {
            let base = QueryPack::new("", "");
            match self.highlights {
                Some(q) => base.with_highlights(q),
                None => base,
            }
        }
    }

    // Custom pack without highlights returns empty spans cleanly.
    let mut custom = LanguageRegistry::new();
    custom
        .register(Box::new(CustomHighlightPack {
            id: "no-hl",
            ext: &["nohl"],
            highlights: None,
        }))
        .unwrap();
    let p = custom
        .parse_for_path(Path::new("x.nohl"), "fn a() {}")
        .unwrap()
        .unwrap();
    assert!(!p.has_highlights());
    assert_eq!(p.highlight_spans(), Vec::<HighlightSpan>::new());
    assert!(p.highlight_line_ranges(&[(1, 1)]).is_empty());

    // Invalid highlights query fails registration with `query_name = "highlights"`.
    let err = custom
        .register(Box::new(CustomHighlightPack {
            id: "bad-hl",
            ext: &["badhl"],
            highlights: Some("(nonexistent_node_kind) @keyword"),
        }))
        .unwrap_err();
    assert!(matches!(
        err,
        LangError::QueryCompile {
            language_id: "bad-hl",
            query_name: "highlights",
            ..
        }
    ));
}

#[cfg(feature = "lang-csharp")]
#[test]
fn highlights_csharp_tokens_including_interpolated_strings() {
    use diffvet_langs::HighlightKind;

    let src = "\
// Process order
public class OrderService {
    public int Total(int count) {
        var label = $\"count={Format(count)}\";
        return count + 7;
    }
}
";
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    let spans = registry
        .highlight_for_path(Path::new("OrderService.cs"), src)
        .unwrap();
    let has_token = |needle: &str, kind: HighlightKind| {
        spans
            .iter()
            .any(|s| s.kind == kind && s.slice(src) == Some(needle))
    };

    assert!(has_token("// Process order", HighlightKind::Comment));
    assert!(has_token("public", HighlightKind::Keyword));
    assert!(has_token("class", HighlightKind::Keyword));
    assert!(has_token("OrderService", HighlightKind::Type));
    assert!(has_token("int", HighlightKind::Type));
    assert!(has_token("Total", HighlightKind::Function));
    assert!(has_token("Format", HighlightKind::Function));
    assert!(has_token("count=", HighlightKind::String));
    assert!(has_token("7", HighlightKind::Number));
    assert!(has_token("+", HighlightKind::Operator));
}

#[cfg(feature = "lang-typescript")]
#[test]
fn highlights_typescript_tsx_and_javascript_tokens() {
    use diffvet_langs::HighlightKind;

    let ts_src = "\
// Calculate total
export interface Order { amount: number; }
export const compute = (order: Order): string => {
    const label = `total=${format(order.amount + 10)}`;
    return label;
};
";
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    for (path, is_ts) in [
        ("src/calc.ts", true),
        ("src/calc.tsx", true),
        ("src/calc.js", false),
    ] {
        let src = if is_ts {
            ts_src
        } else {
            "// Calculate total\nexport const compute = (order) => {\n    const label = `total=${format(order.amount + 10)}`;\n    return label;\n};\n"
        };
        let spans = registry.highlight_for_path(Path::new(path), src).unwrap();
        let has_token = |needle: &str, kind: HighlightKind| {
            spans
                .iter()
                .any(|s| s.kind == kind && s.slice(src) == Some(needle))
        };

        assert!(
            has_token("// Calculate total", HighlightKind::Comment),
            "{path}"
        );
        assert!(has_token("export", HighlightKind::Keyword), "{path}");
        assert!(has_token("const", HighlightKind::Keyword), "{path}");
        assert!(has_token("compute", HighlightKind::Function), "{path}");
        assert!(has_token("format", HighlightKind::Function), "{path}");
        assert!(has_token("`total=", HighlightKind::String), "{path}");
        assert!(has_token("10", HighlightKind::Number), "{path}");
        assert!(has_token("+", HighlightKind::Operator), "{path}");
        if is_ts {
            assert!(has_token("interface", HighlightKind::Keyword), "{path}");
            assert!(has_token("Order", HighlightKind::Type), "{path}");
            assert!(has_token("number", HighlightKind::Type), "{path}");
        }
    }
}

#[cfg(feature = "lang-go")]
#[test]
fn highlights_go_tokens() {
    use diffvet_langs::HighlightKind;

    let src = "\
package calc

// Add adds two values.
func Add(a int, b int) int {
    msg := \"sum\"
    _ = fmt.Sprintf(\"%s\", msg)
    return a + b + 1
}
";
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    let spans = registry
        .highlight_for_path(Path::new("calc/add.go"), src)
        .unwrap();
    let has_token = |needle: &str, kind: HighlightKind| {
        spans
            .iter()
            .any(|s| s.kind == kind && s.slice(src) == Some(needle))
    };

    assert!(has_token("// Add adds two values.", HighlightKind::Comment));
    assert!(has_token("package", HighlightKind::Keyword));
    assert!(has_token("func", HighlightKind::Keyword));
    assert!(has_token("Add", HighlightKind::Function));
    assert!(has_token("Sprintf", HighlightKind::Function));
    assert!(has_token("int", HighlightKind::Type));
    assert!(has_token("\"sum\"", HighlightKind::String));
    assert!(has_token("1", HighlightKind::Number));
    assert!(has_token(":=", HighlightKind::Operator));
    assert!(has_token("+", HighlightKind::Operator));
}

#[cfg(feature = "lang-python")]
#[test]
fn highlights_python_tokens_including_fstrings() {
    use diffvet_langs::HighlightKind;

    let src = "\
# Compute score
class Scorer:
    def score(self, value: int) -> str:
        msg = f\"val={helper(value + 3)}\"
        return msg
";
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    let spans = registry
        .highlight_for_path(Path::new("app/scorer.py"), src)
        .unwrap();
    let has_token = |needle: &str, kind: HighlightKind| {
        spans
            .iter()
            .any(|s| s.kind == kind && s.slice(src) == Some(needle))
    };

    assert!(has_token("# Compute score", HighlightKind::Comment));
    assert!(has_token("class", HighlightKind::Keyword));
    assert!(has_token("def", HighlightKind::Keyword));
    assert!(has_token("return", HighlightKind::Keyword));
    assert!(has_token("Scorer", HighlightKind::Type));
    assert!(has_token("int", HighlightKind::Type));
    assert!(has_token("score", HighlightKind::Function));
    assert!(has_token("helper", HighlightKind::Function));
    assert!(has_token("f\"val=", HighlightKind::String));
    assert!(has_token("3", HighlightKind::Number));
    assert!(has_token("+", HighlightKind::Operator));
}

#[cfg(feature = "lang-bash")]
mod bash_tests {
    use std::path::Path;

    use diffvet_langs::{CaptureKind, HighlightKind, LanguageRegistry, SymbolKind};

    #[test]
    fn captures_all_semantic_kinds_and_enclosing_symbols_in_bash() {
        let src = r#"#!/usr/bin/env bash
# Regular comment
# shellcheck source=./lib.sh
export DEPLOY_ENV="staging"

_internal_helper() {
  local step="init"
  # shellcheck disable=SC2086
  echo "running $step"
  set +e
  set +o errexit
  risky_command || true
  other_command || :
  trap '' ERR
}

test_deploy_flow() {
  assert_equal "staging" "$DEPLOY_ENV"
}
"#;
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("scripts/deploy.bash"), src)
            .expect("parse succeeds")
            .expect("bash supported");

        assert_eq!(parsed.language_id(), "bash");
        assert!(!parsed.has_syntax_errors());

        let captures = parsed.semantic_captures();
        let of_kind = |kind: CaptureKind| -> Vec<&str> {
            captures
                .iter()
                .filter(|c| c.kind == kind)
                .filter_map(|c| c.text(src))
                .collect()
        };

        assert_eq!(of_kind(CaptureKind::FunctionDef).len(), 2);
        assert_eq!(of_kind(CaptureKind::TestFn).len(), 1);
        assert_eq!(
            of_kind(CaptureKind::Assertion),
            vec![r#"assert_equal "staging" "$DEPLOY_ENV""#]
        );
        assert_eq!(
            of_kind(CaptureKind::LogCall),
            vec![r#"echo "running $step""#]
        );
        assert_eq!(of_kind(CaptureKind::CatchBlock).len(), 3);

        let suppressions = of_kind(CaptureKind::Suppression);
        assert!(suppressions.contains(&"# shellcheck disable=SC2086"));
        assert!(suppressions.contains(&"set +e"));
        assert!(suppressions.contains(&"set +o errexit"));
        assert!(
            !suppressions
                .iter()
                .any(|s| s.contains("Regular comment") || s.contains("source=./lib.sh")),
            "plain comments and shellcheck source directives must not be @suppression: {suppressions:?}"
        );

        let vis = of_kind(CaptureKind::Visibility);
        assert!(vis.iter().any(|v| v.contains("DEPLOY_ENV")));
        assert!(vis.contains(&"test_deploy_flow"));
        assert!(
            !vis.contains(&"_internal_helper"),
            "leading-underscore helper should not be captured as public @visibility"
        );

        let fn_sym = parsed
            .enclosing_function(9)
            .expect("line 9 inside _internal_helper");
        assert_eq!(fn_sym.kind, SymbolKind::Function);
        assert_eq!(fn_sym.name.as_deref(), Some("_internal_helper"));
        assert_eq!(parsed.enclosing_symbols(0), Vec::new());
    }

    #[test]
    fn highlights_bash_tokens() {
        let src = r#"#!/usr/bin/env bash
# Regular comment
export DEPLOY_ENV="staging"

_internal_helper() {
  local step="init"
  echo "running $step" || return 1
}
"#;
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let spans = registry
            .highlight_for_path(Path::new("scripts/deploy.bash"), src)
            .unwrap();
        let has_token = |needle: &str, kind: HighlightKind| {
            spans
                .iter()
                .any(|s| s.kind == kind && s.slice(src) == Some(needle))
        };
        assert!(has_token("# Regular comment", HighlightKind::Comment));
        assert!(has_token("export", HighlightKind::Keyword));
        assert!(has_token("local", HighlightKind::Keyword));
        assert!(has_token("_internal_helper", HighlightKind::Function));
        assert!(has_token("echo", HighlightKind::Function));
        assert!(has_token("DEPLOY_ENV", HighlightKind::Type));
        assert!(has_token("||", HighlightKind::Operator));
    }

    #[test]
    fn bash_negative_cases_avoid_false_positive_semantic_captures() {
        let src = r#"#!/bin/zsh
set -euo pipefail
set +o pipefail -o errexit
# Normal explanation about shellcheck disable=SC2086 in docs
# shellcheck source=/dev/null
_private_step() {
  local count=1
  if [[ "$count" -eq 1 ]]; then
    run_worker --retries "$count"
  fi
}
"#;
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("scripts/clean.zsh"), src)
            .expect("parse succeeds")
            .expect("zsh supported");

        let captures = parsed.semantic_captures();
        assert!(captures.iter().all(|c| c.kind != CaptureKind::Suppression));
        assert!(captures.iter().all(|c| c.kind != CaptureKind::CatchBlock));
        assert!(captures.iter().all(|c| c.kind != CaptureKind::TestFn));
        assert!(captures.iter().all(|c| c.kind != CaptureKind::Assertion));
        assert!(captures.iter().all(|c| c.kind != CaptureKind::LogCall));
        assert!(captures.iter().all(|c| c.kind != CaptureKind::Visibility));
    }
}

#[cfg(feature = "lang-json")]
#[test]
fn highlights_json_and_jsonc_tokens() {
    use diffvet_langs::HighlightKind;

    let src = r#"{
  // Comment in jsonc
  "name": "diffvet",
  "port": 8080,
  "enabled": true,
  "extra": null
}
"#;
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    for path in ["config/app.jsonc", "config/app.json"] {
        let spans = registry.highlight_for_path(Path::new(path), src).unwrap();
        let has_token = |needle: &str, kind: HighlightKind| {
            spans
                .iter()
                .any(|s| s.kind == kind && s.slice(src) == Some(needle))
        };
        assert!(
            has_token("// Comment in jsonc", HighlightKind::Comment),
            "{path}"
        );
        assert!(has_token("\"name\"", HighlightKind::Keyword), "{path}");
        assert!(has_token("\"diffvet\"", HighlightKind::String), "{path}");
        assert!(has_token("8080", HighlightKind::Number), "{path}");
        assert!(has_token("true", HighlightKind::Number), "{path}");
        assert!(has_token("null", HighlightKind::Number), "{path}");
    }
}

#[cfg(feature = "lang-yaml")]
#[test]
fn highlights_yaml_tokens() {
    use diffvet_langs::HighlightKind;

    let src = "\
---
# Service definition
service:
  image: \"nginx:1.27\"
  replicas: 3
  healthy: true
  tag: !custom value
";
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    let spans = registry
        .highlight_for_path(Path::new("deploy/app.yaml"), src)
        .unwrap();
    let has_token = |needle: &str, kind: HighlightKind| {
        spans
            .iter()
            .any(|s| s.kind == kind && s.slice(src) == Some(needle))
    };

    assert!(has_token("---", HighlightKind::Operator));
    assert!(has_token("# Service definition", HighlightKind::Comment));
    assert!(has_token("service", HighlightKind::Keyword));
    assert!(has_token("image", HighlightKind::Keyword));
    assert!(has_token("\"nginx:1.27\"", HighlightKind::String));
    assert!(has_token("3", HighlightKind::Number));
    assert!(has_token("true", HighlightKind::Number));
    assert!(has_token("!custom", HighlightKind::Type));
}

#[cfg(feature = "lang-toml")]
#[test]
fn highlights_toml_tokens() {
    use diffvet_langs::HighlightKind;

    let src = "\
# Build config
[workspace.package]
edition = \"2024\"
workers = 8
publish = false
";
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    let spans = registry
        .highlight_for_path(Path::new("Cargo.toml"), src)
        .unwrap();
    let has_token = |needle: &str, kind: HighlightKind| {
        spans
            .iter()
            .any(|s| s.kind == kind && s.slice(src) == Some(needle))
    };

    assert!(has_token("# Build config", HighlightKind::Comment));
    assert!(has_token("workspace.package", HighlightKind::Type));
    assert!(has_token("edition", HighlightKind::Keyword));
    assert!(has_token("=", HighlightKind::Operator));
    assert!(has_token("\"2024\"", HighlightKind::String));
    assert!(has_token("8", HighlightKind::Number));
    assert!(has_token("false", HighlightKind::Number));
}

#[cfg(feature = "lang-hcl")]
#[test]
fn highlights_hcl_and_terraform_tokens() {
    use diffvet_langs::HighlightKind;

    let src = r#"# Primary bucket
resource "aws_s3_bucket" "logs" {
  bucket = lower("LOGS")
  count  = 2
  acl    = null
}
"#;
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    for path in ["infra/main.tf", "infra/prod.tfvars", "infra/config.hcl"] {
        let spans = registry.highlight_for_path(Path::new(path), src).unwrap();
        let has_token = |needle: &str, kind: HighlightKind| {
            spans
                .iter()
                .any(|s| s.kind == kind && s.slice(src) == Some(needle))
        };
        assert!(
            has_token("# Primary bucket", HighlightKind::Comment),
            "{path}"
        );
        assert!(has_token("resource", HighlightKind::Keyword), "{path}");
        assert!(
            has_token("\"aws_s3_bucket\"", HighlightKind::Type),
            "{path}"
        );
        assert!(has_token("lower", HighlightKind::Function), "{path}");
        assert!(has_token("\"LOGS\"", HighlightKind::String), "{path}");
        assert!(has_token("2", HighlightKind::Number), "{path}");
        assert!(has_token("null", HighlightKind::Number), "{path}");
        assert!(has_token("=", HighlightKind::Operator), "{path}");
    }
}

#[cfg(feature = "lang-sql")]
#[test]
fn highlights_sql_tokens() {
    use diffvet_langs::HighlightKind;

    let src = "\
-- Active accounts
SELECT COUNT(id)
FROM accounts
WHERE balance >= 100.5 AND status = 'active' AND deleted_at IS NULL;
";
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    let spans = registry
        .highlight_for_path(Path::new("queries/accounts.sql"), src)
        .unwrap();
    let has_token = |needle: &str, kind: HighlightKind| {
        spans
            .iter()
            .any(|s| s.kind == kind && s.slice(src) == Some(needle))
    };

    assert!(has_token("-- Active accounts", HighlightKind::Comment));
    assert!(has_token("SELECT", HighlightKind::Keyword));
    assert!(has_token("COUNT", HighlightKind::Function));
    assert!(has_token("accounts", HighlightKind::Type));
    assert!(has_token("100.5", HighlightKind::Number));
    assert!(has_token("NULL", HighlightKind::Number));
    assert!(has_token("'active'", HighlightKind::String));
    assert!(has_token(">=", HighlightKind::Operator));
}

#[cfg(feature = "lang-html")]
#[test]
fn highlights_html_tokens() {
    use diffvet_langs::HighlightKind;

    let src = "<!DOCTYPE html>\n<!-- Banner -->\n<a href=\"/docs\">Docs &amp; API</a>\n";
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    for path in ["web/index.html", "web/index.htm"] {
        let spans = registry.highlight_for_path(Path::new(path), src).unwrap();
        let has_token = |needle: &str, kind: HighlightKind| {
            spans
                .iter()
                .any(|s| s.kind == kind && s.slice(src) == Some(needle))
        };
        assert!(
            has_token("<!DOCTYPE html>", HighlightKind::Keyword),
            "{path}"
        );
        assert!(
            has_token("<!-- Banner -->", HighlightKind::Comment),
            "{path}"
        );
        assert!(has_token("a", HighlightKind::Type), "{path}");
        assert!(has_token("href", HighlightKind::Keyword), "{path}");
        assert!(has_token("=", HighlightKind::Operator), "{path}");
        assert!(has_token("\"/docs\"", HighlightKind::String), "{path}");
        assert!(has_token("&amp;", HighlightKind::Number), "{path}");
    }
}

#[cfg(feature = "lang-css")]
#[test]
fn highlights_css_tokens() {
    use diffvet_langs::HighlightKind;

    let src = "/* Button */\n@media (min-width: 600px) {\n  .btn:hover { color: #3366ff; width: calc(100% - 2rem); }\n}\n";
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    let spans = registry
        .highlight_for_path(Path::new("web/app.css"), src)
        .unwrap();
    let has_token = |needle: &str, kind: HighlightKind| {
        spans
            .iter()
            .any(|s| s.kind == kind && s.slice(src) == Some(needle))
    };

    assert!(has_token("/* Button */", HighlightKind::Comment));
    assert!(has_token("@media", HighlightKind::Keyword));
    assert!(has_token("btn", HighlightKind::Type));
    assert!(has_token("hover", HighlightKind::Keyword));
    assert!(has_token("#3366ff", HighlightKind::String));
    assert!(has_token("calc", HighlightKind::Function));
    assert!(has_token("600", HighlightKind::Number));
    assert!(has_token("px", HighlightKind::Type));
    assert!(has_token("-", HighlightKind::Operator));
}

#[cfg(all(
    feature = "lang-json",
    feature = "lang-yaml",
    feature = "lang-toml",
    feature = "lang-hcl",
    feature = "lang-bash",
    feature = "lang-sql",
    feature = "lang-html",
    feature = "lang-css",
))]
const EIGHT_FORMAT_EQUIVALENCE_CASES: &[(&str, &str, &str, &str)] = &[
    (
        "config.json",
        "{\"a\":1,\"b\":\"hello world\"}",
        "{\n  \"a\": 1,\n  \"b\": \"hello world\"\n}\n",
        "{\"a\":1,\"b\":\"hello  world\"}",
    ),
    (
        "ci.yaml",
        "steps:\n  - name: \"build app\"\n    run: cargo test\n",
        "steps:\n    - name:   \"build app\"\n      run:   cargo test\n",
        "steps:\n  - name: \"build  app\"\n    run: cargo test\n",
    ),
    (
        "Cargo.toml",
        "[package]\nname=\"diffvet\"\nversion=\"0.1.0\"\n",
        "[package]\nname    = \"diffvet\"\nversion = \"0.1.0\"\n",
        "[package]\nname=\"diffvet \"\nversion=\"0.1.0\"\n",
    ),
    (
        "main.tf",
        "locals { region = \"us-east-1\"\n  env = \"prod\" }\n",
        "locals {\n  region = \"us-east-1\"\n  env    = \"prod\"\n}\n",
        "locals { region = \"us-west-2\"\n  env = \"prod\" }\n",
    ),
    (
        "deploy.sh",
        "run() {\n  curl -fsSL https://example.com && echo \"done\"\n}\n",
        "run() {\n    curl   -fsSL   https://example.com &&\n        echo   \"done\"\n}\n",
        "run() {\n  curl -fsSL https://example.com && echo \"failed\"\n}\n",
    ),
    (
        "query.sql",
        "/*\n * Active user query\n */\nSELECT id, name FROM users WHERE active = TRUE ORDER BY id;\n",
        "  /*\n   * Active user query\n   */\nSELECT\n    id,\n    name\nFROM\n    users\nWHERE\n    active = TRUE\nORDER BY id;\n",
        "/*\n * Active user query\n */\nSELECT id, name FROM users WHERE active = FALSE ORDER BY id;\n",
    ),
    (
        "index.html",
        "<section class=\"hero\" data-id=\"1\"><h1>Title</h1></section>\n",
        "<section\n  class=\"hero\"\n  data-id=\"1\"\n>\n  <h1>\n    Title\n  </h1>\n</section>\n",
        "<section class=\"hero\" data-id=\"2\"><h1>Title</h1></section>\n",
    ),
    (
        "theme.css",
        ".panel { color: #abcdef; margin: 4px 8px; }\n",
        ".panel {\n    color: #abcdef;\n    margin: 4px 8px;\n}\n",
        ".panel { color: #abcde0; margin: 4px 8px; }\n",
    ),
];

#[cfg(all(
    feature = "lang-json",
    feature = "lang-yaml",
    feature = "lang-toml",
    feature = "lang-hcl",
    feature = "lang-bash",
    feature = "lang-sql",
    feature = "lang-html",
    feature = "lang-css",
))]
#[test]
fn formatting_only_and_semantic_diffs_verified_across_all_eight_new_formats() {
    use diffvet_langs::{HunkAstKind, HunkLineSpan};

    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    for &(path, before, formatted, semantic) in EIGHT_FORMAT_EQUIVALENCE_CASES {
        let before_parsed = registry
            .parse_for_path(Path::new(path), before)
            .expect("before parse")
            .expect("supported");
        let fmt_parsed = registry
            .parse_for_path(Path::new(path), formatted)
            .expect("formatted parse")
            .expect("supported");
        let sem_parsed = registry
            .parse_for_path(Path::new(path), semantic)
            .expect("semantic parse")
            .expect("supported");

        let before_lines = u32::try_from(before.lines().count().max(1)).unwrap_or(u32::MAX);
        let fmt_lines = u32::try_from(formatted.lines().count().max(1)).unwrap_or(u32::MAX);
        let sem_lines = u32::try_from(semantic.lines().count().max(1)).unwrap_or(u32::MAX);

        assert_eq!(
            before_parsed.classify_hunks_against(
                &fmt_parsed,
                &[HunkLineSpan::from_counts(1, before_lines, 1, fmt_lines)]
            ),
            vec![HunkAstKind::FormattingOnly],
            "expected FormattingOnly for `{path}`"
        );
        assert_eq!(
            before_parsed.classify_hunks_against(
                &sem_parsed,
                &[HunkLineSpan::from_counts(1, before_lines, 1, sem_lines)]
            ),
            vec![HunkAstKind::SemanticChange],
            "expected SemanticChange for `{path}`"
        );
    }
}

#[cfg(any(
    feature = "lang-java",
    feature = "lang-kotlin",
    feature = "lang-cpp",
    feature = "lang-ruby",
    feature = "lang-php",
    feature = "lang-swift",
    feature = "lang-fsharp",
    feature = "lang-scala",
    feature = "lang-elixir",
    feature = "lang-dart",
    feature = "lang-zig",
))]
mod wave1_helpers {
    use std::path::Path;

    use diffvet_langs::{
        CaptureKind, HighlightKind, HunkAstKind, HunkLineSpan, LanguageRegistry, SymbolKind,
    };

    pub struct Wave1PackDetails<'a> {
        pub path: &'a str,
        pub src: &'a str,
        pub exact_captures: &'a [(CaptureKind, usize)],
        pub min_visibility: usize,
        pub symbol_line: u32,
        pub expected_fn: &'a str,
        pub expected_type: &'a str,
        pub clean_path: &'a str,
        pub clean_src: &'a str,
        pub import_case: Option<(&'a str, &'a str, &'a str, HunkLineSpan)>,
        pub highlight_tokens: &'a [(HighlightKind, &'a str)],
    }

    #[expect(
        clippy::expect_used,
        reason = "Integration test helper asserts parse and pack lookup success"
    )]
    pub fn assert_wave1_pack_details(spec: &Wave1PackDetails<'_>) {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new(spec.path), spec.src)
            .expect("parse")
            .expect("supported pack");
        assert!(!parsed.has_syntax_errors());

        for &(kind, expected_count) in spec.exact_captures {
            assert_eq!(parsed.captures_of(kind).len(), expected_count, "{kind}");
        }
        assert!(parsed.captures_of(CaptureKind::Visibility).len() >= spec.min_visibility);

        let syms = parsed.enclosing_symbols(spec.symbol_line);
        assert_eq!(syms.len(), 2);
        assert_eq!(syms[0].kind, SymbolKind::Function);
        assert_eq!(syms[0].name.as_deref(), Some(spec.expected_fn));
        assert_eq!(syms[1].kind, SymbolKind::Type);
        assert_eq!(syms[1].name.as_deref(), Some(spec.expected_type));

        let clean_parsed = registry
            .parse_for_path(Path::new(spec.clean_path), spec.clean_src)
            .expect("parse clean")
            .expect("supported clean");
        for kind in [
            CaptureKind::Suppression,
            CaptureKind::TestFn,
            CaptureKind::Assertion,
            CaptureKind::LogCall,
            CaptureKind::CatchBlock,
        ] {
            assert_eq!(clean_parsed.captures_of(kind).len(), 0, "clean {kind}");
        }

        if let Some((imp_path, before, after, hunk)) = spec.import_case {
            let b = registry
                .parse_for_path(Path::new(imp_path), before)
                .expect("parse before")
                .expect("supported before");
            let a = registry
                .parse_for_path(Path::new(imp_path), after)
                .expect("parse after")
                .expect("supported after");
            assert_eq!(
                b.classify_hunks_against(&a, &[hunk]),
                vec![HunkAstKind::ImportOnly]
            );
        }

        let spans = parsed.highlight_spans();
        for &(kind, token) in spec.highlight_tokens {
            assert!(
                spans
                    .iter()
                    .any(|s| s.kind == kind && s.slice(spec.src) == Some(token)),
                "missing highlight {kind} for `{token}`"
            );
        }
    }
}

#[cfg(feature = "lang-java")]
mod java_tests {
    use diffvet_langs::{CaptureKind, HighlightKind, HunkLineSpan};

    use super::wave1_helpers::{Wave1PackDetails, assert_wave1_pack_details};

    const SPEC: Wave1PackDetails<'static> = Wave1PackDetails {
        path: "src/OrderService.java",
        src: r#"import java.util.List;

// Normal comment
public class OrderService {
    private static final Logger logger = LoggerFactory.getLogger(OrderService.class);

    @SuppressWarnings("unchecked")
    public int process(int x) {
        try {
            logger.info("processing");
            System.out.println("debug");
            return x + 1;
        } catch (Exception | Error e) {
            return 0;
        }
    }

    int helper(int x) {
        return x * 2;
    }

    @Test
    void testProcess() {
        Assertions.assertEquals(2, process(1));
        assertThat(process(2)).isEqualTo(3);
    }
}
"#,
        exact_captures: &[
            (CaptureKind::CatchBlock, 1),
            (CaptureKind::TestFn, 1),
            (CaptureKind::Assertion, 2),
            (CaptureKind::LogCall, 2),
            (CaptureKind::FunctionDef, 3),
            (CaptureKind::Suppression, 1),
        ],
        min_visibility: 3,
        symbol_line: 11,
        expected_fn: "process",
        expected_type: "OrderService",
        clean_path: "src/Plain.java",
        clean_src: "// Just a note\nclass Plain {\n    int calc(int n) { return n + 1; }\n}\n",
        import_case: Some((
            "A.java",
            "import java.util.List;\nimport java.util.Map;\n\nclass A { int x() { return 1; } }\n",
            "import java.util.Map;\nimport java.util.List;\nimport java.util.Set;\n\nclass A { int x() { return 1; } }\n",
            HunkLineSpan::from_counts(1, 2, 1, 3),
        )),
        highlight_tokens: &[
            (HighlightKind::Keyword, "class"),
            (HighlightKind::Type, "OrderService"),
            (HighlightKind::Function, "process"),
            (HighlightKind::String, "\"processing\""),
        ],
    };

    #[test]
    fn java_positive_negative_captures_symbols_imports_and_highlights() {
        assert_wave1_pack_details(&SPEC);
    }
}

#[cfg(feature = "lang-kotlin")]
mod kotlin_tests {
    use diffvet_langs::{CaptureKind, HighlightKind, HunkLineSpan};

    use super::wave1_helpers::{Wave1PackDetails, assert_wave1_pack_details};

    const SPEC: Wave1PackDetails<'static> = Wave1PackDetails {
        path: "src/OrderService.kt",
        src: r#"import kotlin.test.Test
import kotlin.test.assertEquals

// Service comment
class OrderService {
    @Suppress("UNUSED_PARAMETER")
    internal fun process(x: Int): Int {
        try {
            println("start")
            return x + 1
        } catch (e: Exception) {
            return 0
        }
    }

    @Test
    fun checksProcess() {
        assertEquals(2, process(1))
    }
}
"#,
        exact_captures: &[
            (CaptureKind::CatchBlock, 1),
            (CaptureKind::TestFn, 1),
            (CaptureKind::Assertion, 1),
            (CaptureKind::LogCall, 1),
            (CaptureKind::Visibility, 1),
            (CaptureKind::FunctionDef, 2),
            (CaptureKind::Suppression, 1),
        ],
        min_visibility: 1,
        symbol_line: 10,
        expected_fn: "process",
        expected_type: "OrderService",
        clean_path: "build.gradle.kts",
        clean_src: "// Just a note\nfun add(a: Int, b: Int): Int = a + b\n",
        import_case: Some((
            "Run.kt",
            "import kotlin.math.abs\n\nfun run(x: Int) = abs(x)\n",
            "import kotlin.math.abs\nimport kotlin.math.max\n\nfun run(x: Int) = abs(x)\n",
            HunkLineSpan::from_counts(1, 1, 1, 2),
        )),
        highlight_tokens: &[
            (HighlightKind::Keyword, "fun"),
            (HighlightKind::Type, "Int"),
        ],
    };

    #[test]
    fn kotlin_positive_negative_captures_symbols_imports_and_highlights() {
        assert_wave1_pack_details(&SPEC);
    }
}

#[cfg(feature = "lang-cpp")]
mod cpp_tests {
    use diffvet_langs::{CaptureKind, HighlightKind, HunkLineSpan};

    use super::wave1_helpers::{Wave1PackDetails, assert_wave1_pack_details};

    const SPEC: Wave1PackDetails<'static> = Wave1PackDetails {
        path: "src/engine.cpp",
        src: r#"#include <iostream>
#include <stdexcept>

#pragma GCC diagnostic ignored "-Wunused-parameter"

class Engine {
public:
    int run(int x) {
        try {
            // NOLINT
            std::cout << "run" << "\n";
            return x + 1;
        } catch (...) {
            return 0;
        }
    }
};

TEST(EngineTest, Runs) {
    EXPECT_EQ(2, Engine().run(1));
}
"#,
        exact_captures: &[
            (CaptureKind::CatchBlock, 1),
            (CaptureKind::TestFn, 1),
            (CaptureKind::Assertion, 1),
            (CaptureKind::LogCall, 1),
            (CaptureKind::Visibility, 1),
            (CaptureKind::FunctionDef, 2),
            (CaptureKind::Suppression, 2),
        ],
        min_visibility: 1,
        symbol_line: 11,
        expected_fn: "run",
        expected_type: "Engine",
        clean_path: "src/math.c",
        clean_src: "// Plain comment\nint add(int a, int b) { return a + b; }\n",
        import_case: Some((
            "main.cpp",
            "#include <vector>\n\nint main() { return 0; }\n",
            "#include <vector>\n#include <string>\n\nint main() { return 0; }\n",
            HunkLineSpan::from_counts(1, 1, 1, 2),
        )),
        highlight_tokens: &[
            (HighlightKind::Keyword, "class"),
            (HighlightKind::Type, "Engine"),
        ],
    };

    #[test]
    fn cpp_and_c_positive_negative_captures_symbols_imports_and_highlights() {
        assert_wave1_pack_details(&SPEC);
    }
}

#[cfg(feature = "lang-ruby")]
mod ruby_tests {
    use diffvet_langs::{CaptureKind, HighlightKind};

    use super::wave1_helpers::{Wave1PackDetails, assert_wave1_pack_details};

    const SPEC: Wave1PackDetails<'static> = Wave1PackDetails {
        path: "app/billing.rb",
        src: r"# Plain comment
class Billing
  def charge(amount)
    # rubocop:disable Metrics/MethodLength
    puts amount
    amount * 2
  rescue StandardError
    0
  end

  private

  def audit
    true
  end
end

def test_charge
  assert_equal 20, Billing.new.charge(10)
end
",
        exact_captures: &[
            (CaptureKind::CatchBlock, 1),
            (CaptureKind::TestFn, 1),
            (CaptureKind::Assertion, 1),
            (CaptureKind::LogCall, 1),
            (CaptureKind::Visibility, 1),
            (CaptureKind::FunctionDef, 3),
            (CaptureKind::Suppression, 1),
        ],
        min_visibility: 1,
        symbol_line: 5,
        expected_fn: "charge",
        expected_type: "Billing",
        clean_path: "lib/math.rb",
        clean_src: "# Normal comment\ndef add(a, b)\n  a + b\nend\n",
        import_case: None,
        highlight_tokens: &[
            (HighlightKind::Keyword, "def"),
            (HighlightKind::Type, "Billing"),
        ],
    };

    #[test]
    fn ruby_positive_negative_captures_symbols_and_highlights() {
        assert_wave1_pack_details(&SPEC);
    }
}

#[cfg(feature = "lang-php")]
mod php_tests {
    use diffvet_langs::{CaptureKind, HighlightKind, HunkLineSpan};

    use super::wave1_helpers::{Wave1PackDetails, assert_wave1_pack_details};

    const SPEC: Wave1PackDetails<'static> = Wave1PackDetails {
        path: "src/Billing.php",
        src: r"<?php
namespace App;

use App\Models\Order;

// Plain comment
class Billing {
    public function charge(int $amount): int {
        try {
            // @phpstan-ignore-next-line
            var_dump($amount);
            return $amount * 2;
        } catch (\Throwable $e) {
            return 0;
        }
    }

    public function testCharge(): void {
        $this->assertEquals(20, $this->charge(10));
    }
}
",
        exact_captures: &[
            (CaptureKind::CatchBlock, 1),
            (CaptureKind::TestFn, 1),
            (CaptureKind::Assertion, 1),
            (CaptureKind::LogCall, 1),
            (CaptureKind::Visibility, 2),
            (CaptureKind::FunctionDef, 2),
            (CaptureKind::Suppression, 1),
        ],
        min_visibility: 2,
        symbol_line: 11,
        expected_fn: "charge",
        expected_type: "Billing",
        clean_path: "src/math.php",
        clean_src: "<?php\n// Normal note\nfunction add(int $a, int $b): int { return $a + $b; }\n",
        import_case: Some((
            "run.php",
            "<?php\nuse App\\A;\nfunction run(): int { return 1; }\n",
            "<?php\nuse App\\A;\nuse App\\B;\nfunction run(): int { return 1; }\n",
            HunkLineSpan::from_counts(2, 1, 2, 2),
        )),
        highlight_tokens: &[
            (HighlightKind::Keyword, "function"),
            (HighlightKind::Type, "Billing"),
        ],
    };

    #[test]
    fn php_positive_negative_captures_symbols_imports_and_highlights() {
        assert_wave1_pack_details(&SPEC);
    }
}

#[cfg(feature = "lang-swift")]
mod swift_tests {
    use diffvet_langs::{CaptureKind, HighlightKind, HunkLineSpan};

    use super::wave1_helpers::{Wave1PackDetails, assert_wave1_pack_details};

    const SPEC: Wave1PackDetails<'static> = Wave1PackDetails {
        path: "Sources/Billing.swift",
        src: r#"import Foundation

// Plain comment
public class Billing {
    public func charge(_ amount: Int) -> Int {
        // swiftlint:disable force_try
        do {
            print("charging")
            return amount * 2
        } catch {
            return 0
        }
    }

    @Test
    func verifiesCharge() {
        #expect(charge(10) == 20)
    }

    func testLegacyCharge() {
        XCTAssertEqual(charge(5), 10)
    }
}
"#,
        exact_captures: &[
            (CaptureKind::CatchBlock, 1),
            (CaptureKind::TestFn, 2),
            (CaptureKind::Assertion, 2),
            (CaptureKind::LogCall, 1),
            (CaptureKind::Visibility, 2),
            (CaptureKind::FunctionDef, 3),
            (CaptureKind::Suppression, 1),
        ],
        min_visibility: 2,
        symbol_line: 8,
        expected_fn: "charge",
        expected_type: "Billing",
        clean_path: "Sources/Math.swift",
        clean_src: "// Plain note\nfunc add(_ a: Int, _ b: Int) -> Int { return a + b }\n",
        import_case: Some((
            "Run.swift",
            "import Foundation\n\nfunc run() -> Int { return 1 }\n",
            "import Foundation\nimport Dispatch\n\nfunc run() -> Int { return 1 }\n",
            HunkLineSpan::from_counts(1, 1, 1, 2),
        )),
        highlight_tokens: &[
            (HighlightKind::Keyword, "func"),
            (HighlightKind::Type, "Billing"),
        ],
    };

    #[test]
    fn swift_positive_negative_captures_symbols_imports_and_highlights() {
        assert_wave1_pack_details(&SPEC);
    }

    #[test]
    fn swift_fingerprints_preserve_method_names() {
        use diffvet_langs::LanguageRegistry;
        use std::path::Path;

        let src = "\
func first(_ svc: Service, _ value: Int) -> Int {
    let a = svc.save(value)
    let b = svc.commit(a)
    let c = svc.audit(b)
    let d = svc.publish(c)
    let e = svc.finish(d)
    return e + 1
}

func second(_ svc: Service, _ value: Int) -> Int {
    let a = svc.delete(value)
    let b = svc.rollback(a)
    let c = svc.purge(b)
    let d = svc.revoke(c)
    let e = svc.abort(d)
    return e + 1
}
";
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("Sources/Distinct.swift"), src)
            .unwrap()
            .unwrap();
        let fps = parsed.block_fingerprints(5, 10);
        let first = fps
            .iter()
            .find(|f| f.name.as_deref() == Some("first"))
            .expect("first");
        let second = fps
            .iter()
            .find(|f| f.name.as_deref() == Some("second"))
            .expect("second");
        assert_ne!(first.hash, second.hash);
    }
}

#[cfg(feature = "lang-csharp")]
#[test]
fn csharp_static_class_keeps_internal_default_visibility() {
    use diffvet_langs::VisibilityLevel;

    let src = "static class Helper { static void Run() {} }\n";
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    let parsed = registry
        .parse_for_path(Path::new("Helper.cs"), src)
        .unwrap()
        .unwrap();
    let vis = parsed.symbol_visibilities();
    let helper = vis.iter().find(|s| s.name == "Helper").expect("Helper");
    assert_eq!(helper.visibility, VisibilityLevel::Internal);
}

#[cfg(feature = "lang-cpp")]
#[test]
fn cpp_catch_comment_ellipsis_and_template_member_visibility() {
    use diffvet_langs::{CatchScope, VisibilityLevel};

    let src = "\
class Box {
public:
    template <typename T>
    T identity(T value) { return value; }
};

int run() {
    try {
        return 1;
    } catch (const CustomError& /* ... */ err) {
        return 0;
    }
}
";
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    let parsed = registry
        .parse_for_path(Path::new("box.cpp"), src)
        .unwrap()
        .unwrap();

    let catches = parsed.catch_blocks();
    assert_eq!(catches.len(), 1);
    assert_eq!(catches[0].scope, CatchScope::Specific);

    let vis = parsed.symbol_visibilities();
    let identity = vis.iter().find(|s| s.name == "identity").expect("identity");
    assert_eq!(identity.visibility, VisibilityLevel::Public);
}

#[cfg(feature = "lang-ruby")]
#[test]
fn ruby_rethrow_receiver_singleton_visibility_and_clean_identifiers() {
    use diffvet_langs::{CaptureKind, VisibilityLevel};

    let src = "\
class Worker
  def run(job, debugger, private_flag)
    private = private_flag
    begin
      job.execute(debugger, private)
    rescue StandardError => e
      job.fail(e.message)
    end
  end

  private

  def helper
    1
  end

  def self.build
    new
  end
end
";
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    let parsed = registry
        .parse_for_path(Path::new("app/worker.rb"), src)
        .unwrap()
        .unwrap();

    let catches = parsed.catch_blocks();
    assert_eq!(catches.len(), 1);
    assert!(!catches[0].has_rethrow);

    let vis = parsed.symbol_visibilities();
    let helper = vis.iter().find(|s| s.name == "helper").expect("helper");
    assert_eq!(helper.visibility, VisibilityLevel::Private);
    let build = vis.iter().find(|s| s.name == "build").expect("build");
    assert_eq!(build.visibility, VisibilityLevel::Public);

    let captures = parsed.semantic_captures();
    assert_eq!(
        captures
            .iter()
            .filter(|c| c.kind == CaptureKind::LogCall)
            .count(),
        0
    );
    assert_eq!(
        captures
            .iter()
            .filter(|c| c.kind == CaptureKind::Visibility)
            .count(),
        1
    );
}

#[cfg(feature = "lang-kotlin")]
#[test]
fn kotlin_when_else_prefix_ident_and_method_fingerprints() {
    let src = "\
fun classify(code: Int, elseValue: Int): Int {
    return when (code) {
        elseValue -> 1
        else -> 0
    }
}

fun first(svc: Service, value: Int): Int {
    val a = svc.save(value)
    val b = svc.commit(a)
    val c = svc.audit(b)
    val d = svc.publish(c)
    val e = svc.finish(d)
    return e + 1
}

fun second(svc: Service, value: Int): Int {
    val a = svc.delete(value)
    val b = svc.rollback(a)
    val c = svc.purge(b)
    val d = svc.revoke(c)
    val e = svc.abort(d)
    return e + 1
}
";
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    let parsed = registry
        .parse_for_path(Path::new("src/Classify.kt"), src)
        .unwrap()
        .unwrap();

    let metrics = parsed.function_metrics();
    let classify = metrics
        .iter()
        .find(|m| m.name.as_deref() == Some("classify"))
        .expect("classify");
    assert_eq!(classify.cyclomatic, 2);

    let fps = parsed.block_fingerprints(5, 10);
    let first = fps
        .iter()
        .find(|f| f.name.as_deref() == Some("first"))
        .expect("first");
    let second = fps
        .iter()
        .find(|f| f.name.as_deref() == Some("second"))
        .expect("second");
    assert_ne!(first.hash, second.hash);
}

#[cfg(feature = "lang-php")]
#[test]
fn php_log_capture_ignores_suffix_collisions_like_catalog_and_dialog() {
    use diffvet_langs::CaptureKind;

    let src = "\
<?php
function inspect($catalog, $dialog, $logger) {
    $catalog->info('item');
    $dialog->error('closed');
    $logger->info('real log');
}
";
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    let parsed = registry
        .parse_for_path(Path::new("src/Inspect.php"), src)
        .unwrap()
        .unwrap();
    let logs: Vec<_> = parsed
        .semantic_captures()
        .into_iter()
        .filter(|c| c.kind == CaptureKind::LogCall)
        .filter_map(|c| c.text(src))
        .collect();
    assert_eq!(logs, vec!["$logger->info('real log')"]);
}

#[cfg(feature = "lang-fsharp")]
mod fsharp_tests {
    use diffvet_langs::{CaptureKind, HighlightKind, HunkLineSpan};

    use super::wave1_helpers::{Wave1PackDetails, assert_wave1_pack_details};

    const SPEC: Wave1PackDetails<'static> = Wave1PackDetails {
        path: "src/Billing.fs",
        src: r#"open System

// Plain comment
#nowarn "0044"

type Billing() =
    member this.Charge(amount: int) =
        try
            printfn "charging %d" amount
            amount * 2
        with
        | :? Exception -> 0

let private helper x = x + 1

[<Fact>]
let verifiesCharge () =
    Assert.Equal(20, helper 19)
"#,
        exact_captures: &[
            (CaptureKind::CatchBlock, 1),
            (CaptureKind::TestFn, 1),
            (CaptureKind::Assertion, 1),
            (CaptureKind::LogCall, 1),
            (CaptureKind::Visibility, 1),
            (CaptureKind::FunctionDef, 3),
            (CaptureKind::Suppression, 1),
        ],
        min_visibility: 1,
        symbol_line: 9,
        expected_fn: "Charge",
        expected_type: "Billing",
        clean_path: "src/Math.fs",
        clean_src: "// Plain note\nlet add a b = a + b\n",
        import_case: Some((
            "src/Run.fs",
            "module Run\nopen System\nlet run () = 1\n",
            "module Run\nopen System\nopen System.IO\nlet run () = 1\n",
            HunkLineSpan::from_counts(2, 1, 2, 2),
        )),
        highlight_tokens: &[
            (HighlightKind::Keyword, "member"),
            (HighlightKind::Type, "Billing"),
        ],
    };

    #[test]
    fn fsharp_positive_negative_captures_symbols_imports_and_highlights() {
        assert_wave1_pack_details(&SPEC);
    }

    #[test]
    fn fsharp_catch_rethrow_does_not_false_match_fail_variable_or_nested_try() {
        use std::path::Path;

        use diffvet_langs::LanguageRegistry;

        let src = r"module Handling

let run fail work fallback =
    let a =
        try
            work ()
        with
        | _ -> fail

    let b =
        try
            work ()
        with
        | _ ->
            try
                fallback ()
            with
            | _ -> 0

    let c =
        try
            work ()
        with
        | ex -> raise ex

    (a, b, c)
";
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("src/Handling.fs"), src)
            .unwrap()
            .unwrap();
        let catches = parsed.catch_blocks();
        assert_eq!(catches.len(), 4);
        // `| _ -> fail` (variable) must not be treated as rethrow
        assert!(!catches[0].has_rethrow);
        // Outer catch containing nested `try ... with` must not be treated as rethrow
        assert!(!catches[1].has_rethrow);
        // Inner catch returning 0 is swallowed, no rethrow
        assert!(!catches[2].has_rethrow);
        // `| ex -> raise ex` is a real rethrow
        assert!(catches[3].has_rethrow);
    }
}

#[cfg(feature = "lang-scala")]
mod scala_tests {
    use diffvet_langs::{CaptureKind, HighlightKind, HunkLineSpan};

    use super::wave1_helpers::{Wave1PackDetails, assert_wave1_pack_details};

    const SPEC: Wave1PackDetails<'static> = Wave1PackDetails {
        path: "src/Billing.scala",
        src: r#"import scala.util.Try

// Plain comment
class Billing {
  @nowarn
  private def helper(x: Int): Int = x + 1

  def charge(amount: Int): Int = {
    try {
      println("charging")
      helper(amount)
    } catch {
      case _: Exception => 0
    }
  }

  test("verifies charge") {
    assertEquals(20, charge(19))
  }
}
"#,
        exact_captures: &[
            (CaptureKind::CatchBlock, 1),
            (CaptureKind::TestFn, 1),
            (CaptureKind::Assertion, 1),
            (CaptureKind::LogCall, 1),
            (CaptureKind::Visibility, 1),
            (CaptureKind::FunctionDef, 2),
            (CaptureKind::Suppression, 1),
        ],
        min_visibility: 1,
        symbol_line: 10,
        expected_fn: "charge",
        expected_type: "Billing",
        clean_path: "src/Math.scala",
        clean_src: "// Plain note\nobject Math { def add(a: Int, b: Int): Int = a + b }\n",
        import_case: Some((
            "src/Run.scala",
            "import scala.util.Try\n\nobject Run { def run(): Int = 1 }\n",
            "import scala.util.Try\nimport scala.util.Success\n\nobject Run { def run(): Int = 1 }\n",
            HunkLineSpan::from_counts(1, 1, 1, 2),
        )),
        highlight_tokens: &[
            (HighlightKind::Keyword, "def"),
            (HighlightKind::Type, "Billing"),
        ],
    };

    #[test]
    fn scala_positive_negative_captures_symbols_imports_and_highlights() {
        assert_wave1_pack_details(&SPEC);
    }

    #[test]
    fn scala_nested_try_in_catch_is_not_rethrow_and_bdd_only_captures_in_cases() {
        use std::path::Path;

        use diffvet_langs::{CaptureKind, LanguageRegistry};

        let src = r#"class StackSpec {
  "A Stack" should {
    "pop values" in {
      "foo" should be("foo")
      assert(true)
    }
  }

  def fallback(): Int = {
    try {
      1
    } catch {
      case _: Exception =>
        try { 2 } catch { case _: Exception => 0 }
    }
  }
}
"#;
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let parsed = registry
            .parse_for_path(Path::new("src/StackSpec.scala"), src)
            .unwrap()
            .unwrap();
        assert_eq!(parsed.captures_of(CaptureKind::TestFn).len(), 1);
        let catches = parsed.catch_blocks();
        assert_eq!(catches.len(), 2);
        assert!(!catches[0].has_rethrow);
        assert!(!catches[1].has_rethrow);
    }
}

#[cfg(feature = "lang-elixir")]
mod elixir_tests {
    use diffvet_langs::{CaptureKind, HighlightKind, HunkLineSpan};

    use super::wave1_helpers::{Wave1PackDetails, assert_wave1_pack_details};

    const SPEC: Wave1PackDetails<'static> = Wave1PackDetails {
        path: "lib/billing.ex",
        src: r#"defmodule Billing do
  require Logger

  # Plain comment
  # credo:disable-for-next-line
  def charge(amount) do
    try do
      Logger.info("charging")
      helper(amount)
    rescue
      _ -> 0
    end
  end

  defp helper(x), do: x + 1

  test "verifies charge" do
    assert charge(10) == 11
  end
end
"#,
        exact_captures: &[
            (CaptureKind::CatchBlock, 1),
            (CaptureKind::TestFn, 1),
            (CaptureKind::Assertion, 1),
            (CaptureKind::LogCall, 1),
            (CaptureKind::Visibility, 2),
            (CaptureKind::FunctionDef, 2),
            (CaptureKind::Suppression, 1),
        ],
        min_visibility: 2,
        symbol_line: 8,
        expected_fn: "charge",
        expected_type: "Billing",
        clean_path: "lib/math.ex",
        clean_src: "# Plain note\ndefmodule Math do\n  def add(a, b), do: a + b\nend\n",
        import_case: Some((
            "lib/run.ex",
            "defmodule Run do\n  alias App.Alpha\n  def run, do: 1\nend\n",
            "defmodule Run do\n  alias App.Alpha\n  import Enum\n  def run, do: 1\nend\n",
            HunkLineSpan::from_counts(2, 1, 2, 2),
        )),
        highlight_tokens: &[
            (HighlightKind::Keyword, "defmodule"),
            (HighlightKind::Type, "Billing"),
        ],
    };

    #[test]
    fn elixir_positive_negative_captures_symbols_imports_and_highlights() {
        assert_wave1_pack_details(&SPEC);
    }
}

#[cfg(feature = "lang-dart")]
mod dart_tests {
    use std::path::Path;

    use diffvet_langs::{CaptureKind, HighlightKind, HunkAstKind, HunkLineSpan, LanguageRegistry};

    use super::wave1_helpers::{Wave1PackDetails, assert_wave1_pack_details};

    const SPEC: Wave1PackDetails<'static> = Wave1PackDetails {
        path: "lib/billing.dart",
        src: r"import 'dart:developer' as developer;

// Plain comment
class Billing {
  int charge(int amount) {
    // ignore: avoid_print
    try {
      print('charging');
      return amount * 2;
    } catch (e) {
      return 0;
    }
  }
}

void main() {
  test('verifies charge', () {
    expect(Billing().charge(10), 20);
  });
}
",
        exact_captures: &[
            (CaptureKind::CatchBlock, 1),
            (CaptureKind::TestFn, 1),
            (CaptureKind::Assertion, 1),
            (CaptureKind::LogCall, 1),
            (CaptureKind::Visibility, 3),
            (CaptureKind::FunctionDef, 2),
            (CaptureKind::Suppression, 1),
        ],
        min_visibility: 3,
        symbol_line: 8,
        expected_fn: "charge",
        expected_type: "Billing",
        clean_path: "lib/math.dart",
        clean_src: "// Plain note\nint _add(int a, int b) => a + b;\n",
        import_case: Some((
            "lib/run.dart",
            "import 'dart:core';\n\nint run() => 1;\n",
            "import 'dart:core';\nimport 'dart:async';\n\nint run() => 1;\n",
            HunkLineSpan::from_counts(1, 1, 1, 2),
        )),
        highlight_tokens: &[
            (HighlightKind::Keyword, "class"),
            (HighlightKind::Type, "Billing"),
        ],
    };

    #[test]
    fn dart_positive_negative_captures_symbols_imports_and_highlights() {
        assert_wave1_pack_details(&SPEC);
    }

    #[test]
    fn dart_export_is_semantic_change_and_quote_swap_is_formatting_only() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let export_before = "import 'dart:core';\nint run() => 1;\n";
        let export_after = "import 'dart:core';\nexport 'src/api.dart';\nint run() => 1;\n";
        let b = registry
            .parse_for_path(Path::new("lib/api.dart"), export_before)
            .unwrap()
            .unwrap();
        let a = registry
            .parse_for_path(Path::new("lib/api.dart"), export_after)
            .unwrap()
            .unwrap();
        assert_eq!(
            b.classify_hunks_against(&a, &[HunkLineSpan::from_counts(1, 1, 1, 2)]),
            vec![HunkAstKind::SemanticChange]
        );

        let q_before = "const msg = 'hello';\n";
        let q_after = "const msg = \"hello\";\n";
        let qb = registry
            .parse_for_path(Path::new("lib/msg.dart"), q_before)
            .unwrap()
            .unwrap();
        let qa = registry
            .parse_for_path(Path::new("lib/msg.dart"), q_after)
            .unwrap()
            .unwrap();
        assert_eq!(
            qb.classify_hunks_against(&qa, &[HunkLineSpan::from_counts(1, 1, 1, 1)]),
            vec![HunkAstKind::FormattingOnly]
        );

        // Adjacent strings, raw strings, and interpolated strings must stay SemanticChange.
        for (before, after) in [
            ("const s = 'a' 'b';\n", "const s = \"a' 'b\";\n"),
            ("const s = r'\\n';\n", "const s = '\\n';\n"),
            (
                "String f(String name) => 'hi $name';\n",
                "String f(String name) => \"hi \\$name\";\n",
            ),
        ] {
            let sb = registry
                .parse_for_path(Path::new("lib/str.dart"), before)
                .unwrap()
                .unwrap();
            let sa = registry
                .parse_for_path(Path::new("lib/str.dart"), after)
                .unwrap()
                .unwrap();
            assert_eq!(
                sb.classify_hunks_against(&sa, &[HunkLineSpan::from_counts(1, 1, 1, 1)]),
                vec![HunkAstKind::SemanticChange],
                "expected SemanticChange for `{before}` -> `{after}`"
            );
        }
    }
}

#[cfg(feature = "lang-zig")]
mod zig_tests {
    use std::path::Path;

    use diffvet_langs::{CaptureKind, HighlightKind, HunkAstKind, HunkLineSpan, LanguageRegistry};

    use super::wave1_helpers::{Wave1PackDetails, assert_wave1_pack_details};

    const SPEC: Wave1PackDetails<'static> = Wave1PackDetails {
        path: "src/billing.zig",
        src: r#"const std = @import("std");

// Plain comment
pub const Billing = struct {
    pub fn charge(amount: i32) i32 {
        // zig-lint:disable
        std.debug.print("charging {d}\n", .{amount});
        const v = parse(amount) catch 0;
        return v * 2;
    }
};

fn parse(x: i32) !i32 {
    return x;
}

test "verifies charge" {
    try std.testing.expectEqual(@as(i32, 20), Billing.charge(10));
}
"#,
        exact_captures: &[
            (CaptureKind::CatchBlock, 1),
            (CaptureKind::TestFn, 1),
            (CaptureKind::Assertion, 1),
            (CaptureKind::LogCall, 1),
            (CaptureKind::Visibility, 2),
            (CaptureKind::FunctionDef, 2),
            (CaptureKind::Suppression, 1),
        ],
        min_visibility: 2,
        symbol_line: 7,
        expected_fn: "charge",
        expected_type: "Billing",
        clean_path: "src/math.zig",
        clean_src: "// Plain note\nfn add(a: i32, b: i32) i32 {\n    return a + b;\n}\n",
        import_case: Some((
            "src/run.zig",
            "const std = @import(\"std\");\nfn run() i32 { return 1; }\n",
            "const std = @import(\"std\");\nconst mem = @import(\"mem\");\nfn run() i32 { return 1; }\n",
            HunkLineSpan::from_counts(1, 1, 1, 2),
        )),
        highlight_tokens: &[
            (HighlightKind::Keyword, "pub"),
            (HighlightKind::Type, "Billing"),
        ],
    };

    #[test]
    fn zig_positive_negative_captures_symbols_imports_and_highlights() {
        assert_wave1_pack_details(&SPEC);
    }

    #[test]
    fn zig_pub_import_reexport_is_semantic_change() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let before = "const std = @import(\"std\");\nfn run() i32 { return 1; }\n";
        let after = "const std = @import(\"std\");\npub const api = @import(\"api.zig\");\nfn run() i32 { return 1; }\n";
        let b = registry
            .parse_for_path(Path::new("src/root.zig"), before)
            .unwrap()
            .unwrap();
        let a = registry
            .parse_for_path(Path::new("src/root.zig"), after)
            .unwrap()
            .unwrap();
        assert_eq!(
            b.classify_hunks_against(&a, &[HunkLineSpan::from_counts(1, 1, 1, 2)]),
            vec![HunkAstKind::SemanticChange]
        );
    }

    #[test]
    fn zig_catch_unreachable_marks_has_rethrow() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let src = r"fn run(x: i32) ?i32 {
    const a = parse(x) catch unreachable;
    const b = parse(a) catch |_| {
        unreachable;
    };
    const c: ?i32 = parse(b) catch null;
    return c;
}
";
        let parsed = registry
            .parse_for_path(Path::new("src/reach.zig"), src)
            .unwrap()
            .unwrap();
        let catches = parsed.catch_blocks();
        assert_eq!(catches.len(), 3);
        assert!(catches[0].has_rethrow);
        assert!(catches[1].has_rethrow);
        assert!(!catches[2].has_rethrow);
        assert!(catches[2].is_swallowed());
    }
}

#[cfg(feature = "lang-lua")]
mod lua_tests {
    use std::path::Path;

    use diffvet_langs::{
        CaptureKind, HighlightKind, HunkAstKind, HunkLineSpan, LanguageRegistry, SymbolKind,
    };

    #[test]
    fn lua_positive_negative_captures_symbols_imports_and_highlights() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let src = r#"local util = require("util")

-- Plain comment
---@diagnostic disable-next-line: unused-local
local function helper(x)
  return x + 1
end

local Billing = {
  charge = function(amount)
    print("charging")
    local ok, res = pcall(helper, amount)
    if not ok then
      return 0
    end
    return res
  end,
}

it("verifies charge", function()
  assert.are.equal(11, Billing.charge(10))
end)

return Billing
"#;
        let parsed = registry
            .parse_for_path(Path::new("lua/billing.lua"), src)
            .expect("parse")
            .expect("lua pack");
        assert!(!parsed.has_syntax_errors());

        assert_eq!(parsed.captures_of(CaptureKind::CatchBlock).len(), 1);
        assert_eq!(parsed.captures_of(CaptureKind::TestFn).len(), 1);
        assert_eq!(parsed.captures_of(CaptureKind::Assertion).len(), 1);
        assert_eq!(parsed.captures_of(CaptureKind::LogCall).len(), 1);
        assert_eq!(parsed.captures_of(CaptureKind::Visibility).len(), 1);
        assert_eq!(parsed.captures_of(CaptureKind::FunctionDef).len(), 2);
        assert_eq!(parsed.captures_of(CaptureKind::Suppression).len(), 1);

        let syms = parsed.enclosing_symbols(12);
        assert_eq!(syms.len(), 2);
        assert_eq!(syms[0].kind, SymbolKind::Function);
        assert_eq!(syms[0].name.as_deref(), Some("charge"));
        assert_eq!(syms[1].kind, SymbolKind::Type);
        assert_eq!(syms[1].name.as_deref(), Some("Billing"));

        // Negative: clean file emits zero smell captures
        let clean = "-- Plain note\nlocal function add(a, b)\n  return a + b\nend\n";
        let clean_parsed = registry
            .parse_for_path(Path::new("lua/math.lua"), clean)
            .unwrap()
            .unwrap();
        for kind in [
            CaptureKind::Suppression,
            CaptureKind::TestFn,
            CaptureKind::Assertion,
            CaptureKind::LogCall,
            CaptureKind::CatchBlock,
        ] {
            assert_eq!(clean_parsed.captures_of(kind).len(), 0, "clean {kind}");
        }

        // Import-only classification for `local x = require("...")`
        let imp_before = "local a = require(\"a\")\nlocal function run() return 1 end\n";
        let imp_after = "local a = require(\"a\")\nlocal b = require(\"b\")\nlocal function run() return 1 end\n";
        let b = registry
            .parse_for_path(Path::new("lua/run.lua"), imp_before)
            .unwrap()
            .unwrap();
        let a = registry
            .parse_for_path(Path::new("lua/run.lua"), imp_after)
            .unwrap()
            .unwrap();
        assert_eq!(
            b.classify_hunks_against(&a, &[HunkLineSpan::from_counts(1, 1, 1, 2)]),
            vec![HunkAstKind::ImportOnly]
        );

        let spans = parsed.highlight_spans();
        assert!(
            spans
                .iter()
                .any(|s| s.kind == HighlightKind::Keyword && s.slice(src) == Some("function"))
        );
        assert!(
            spans
                .iter()
                .any(|s| s.kind == HighlightKind::Function && s.slice(src) == Some("print"))
        );
    }
}
