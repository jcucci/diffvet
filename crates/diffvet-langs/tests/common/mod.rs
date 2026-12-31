//! Shared conformance test harness for built-in and custom `diffvet-langs` language packs.
//!
//! Covers both [`diffvet_langs::LanguageTier::Programming`] packs (semantic captures, enclosing
//! symbols, highlights, path/filename/shebang routing, and AST formatting equivalence) and
//! [`diffvet_langs::LanguageTier::StructuredData`] packs (registration without `semantic.scm`,
//! empty Tier 2 semantic analysis, optional symbols, highlights, and AST formatting equivalence).

#[cfg(any(
    feature = "lang-csharp",
    feature = "lang-typescript",
    feature = "lang-rust",
    feature = "lang-go",
    feature = "lang-python",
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
    feature = "lang-lua",
    feature = "lang-bash",
    feature = "lang-json",
    feature = "lang-yaml",
    feature = "lang-toml",
    feature = "lang-hcl",
    feature = "lang-sql",
    feature = "lang-html",
    feature = "lang-css",
))]
use std::path::Path;

#[cfg(any(
    feature = "lang-rust",
    feature = "lang-json",
    feature = "lang-yaml",
    feature = "lang-toml",
    feature = "lang-hcl",
    feature = "lang-sql",
    feature = "lang-html",
    feature = "lang-css",
))]
use diffvet_langs::AstAnalysisOptions;
#[cfg(any(
    feature = "lang-csharp",
    feature = "lang-typescript",
    feature = "lang-rust",
    feature = "lang-go",
    feature = "lang-python",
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
    feature = "lang-lua",
    feature = "lang-bash",
))]
use diffvet_langs::CaptureKind;
#[cfg(any(
    feature = "lang-csharp",
    feature = "lang-typescript",
    feature = "lang-rust",
    feature = "lang-go",
    feature = "lang-python",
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
    feature = "lang-lua",
    feature = "lang-bash",
    feature = "lang-json",
    feature = "lang-yaml",
    feature = "lang-toml",
    feature = "lang-hcl",
    feature = "lang-sql",
    feature = "lang-html",
    feature = "lang-css",
))]
use diffvet_langs::{
    HighlightKind, HunkAstKind, HunkLineSpan, LanguageRegistry, LanguageSupport, LanguageTier,
};

/// Declarative conformance specification for a [`LanguageTier::Programming`] language pack.
#[cfg(any(
    feature = "lang-csharp",
    feature = "lang-typescript",
    feature = "lang-rust",
    feature = "lang-go",
    feature = "lang-python",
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
    feature = "lang-lua",
    feature = "lang-bash",
))]
#[derive(Debug, Clone, Copy)]
pub struct ProgrammingPackConformance<'a> {
    /// Expected canonical lowercase pack identifier (e.g., `"rust"`).
    pub id: &'a str,
    /// Representative path exercising this pack (e.g., `"src/sample.rs"`).
    pub sample_path: &'a str,
    /// Valid source sample parsed cleanly without syntax errors.
    pub sample_source: &'a str,
    /// Standardized semantic [`CaptureKind`]s expected in `sample_source`.
    pub expected_captures: &'a [CaptureKind],
    /// 1-based line inside a function/type scope expected to yield at least one enclosing symbol.
    pub symbol_line: u32,
    /// Expected [`HighlightKind`] categories present in `sample_source`.
    pub expected_highlights: &'a [HighlightKind],
    /// Before-version source for AST formatting-only equivalence check.
    pub format_before: &'a str,
    /// Semantically identical reformatted after-version source.
    pub format_after: &'a str,
    /// Semantically modified after-version source (must classify as `SemanticChange`).
    pub semantic_after: &'a str,
}

/// Declarative conformance specification for a [`LanguageTier::StructuredData`] language pack.
#[cfg(any(
    feature = "lang-rust",
    feature = "lang-json",
    feature = "lang-yaml",
    feature = "lang-toml",
    feature = "lang-hcl",
    feature = "lang-sql",
    feature = "lang-html",
    feature = "lang-css",
))]
#[derive(Debug, Clone, Copy)]
pub struct StructuredDataPackConformance<'a> {
    /// Expected canonical lowercase pack identifier (e.g., `"json"`, `"yaml"`).
    pub id: &'a str,
    /// Representative path exercising this pack (e.g., `"config/app.json"`).
    pub sample_path: &'a str,
    /// Valid structured-data sample parsed cleanly without syntax errors.
    pub sample_source: &'a str,
    /// Optional expected [`HighlightKind`] categories (empty slice if pack omits highlights).
    pub expected_highlights: &'a [HighlightKind],
    /// Optional `(line, expected_name)` asserting enclosing symbol lookup when `symbols.scm` is provided.
    pub expected_symbol: Option<(u32, &'a str)>,
    /// Before-version source for AST formatting-only equivalence check.
    pub format_before: &'a str,
    /// Semantically identical reformatted after-version source.
    pub format_after: &'a str,
    /// Semantically modified after-version source (must classify as `SemanticChange`).
    pub semantic_after: &'a str,
}

/// Runs the full conformance checklist against a registered [`LanguageTier::Programming`] pack.
#[cfg(any(
    feature = "lang-csharp",
    feature = "lang-typescript",
    feature = "lang-rust",
    feature = "lang-go",
    feature = "lang-python",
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
    feature = "lang-lua",
    feature = "lang-bash",
))]
#[expect(
    clippy::panic,
    reason = "Shared integration test conformance helper panics on assertion failures"
)]
pub fn assert_programming_pack_conformance(
    registry: &LanguageRegistry,
    spec: &ProgrammingPackConformance<'_>,
) {
    let pack = registry
        .get(spec.id)
        .unwrap_or_else(|| panic!("programming pack `{}` must be registered", spec.id));

    assert_eq!(pack.id(), spec.id);
    assert!(
        !pack.display_name().trim().is_empty(),
        "pack `{}` must have a non-empty display_name",
        spec.id
    );
    assert_eq!(
        pack.tier(),
        LanguageTier::Programming,
        "pack `{}` must declare LanguageTier::Programming",
        spec.id
    );

    assert_routing_conformance(registry, pack.id());

    let queries = pack.queries();
    assert!(
        queries.semantic.is_some(),
        "programming pack `{}` must provide semantic.scm",
        spec.id
    );
    assert!(
        queries.symbols.is_some(),
        "programming pack `{}` must provide symbols.scm",
        spec.id
    );

    let parsed = registry
        .parse_for_path(Path::new(spec.sample_path), spec.sample_source)
        .unwrap_or_else(|err| panic!("failed to parse `{}`: {err}", spec.sample_path))
        .unwrap_or_else(|| {
            panic!(
                "path `{}` should resolve to pack `{}`",
                spec.sample_path, spec.id
            )
        });

    assert_eq!(parsed.language_id(), spec.id);
    assert_eq!(parsed.tier(), LanguageTier::Programming);
    assert!(
        !parsed.has_syntax_errors(),
        "sample source for `{}` should parse without syntax errors",
        spec.id
    );

    let captures = parsed.semantic_captures();
    for &expected_kind in spec.expected_captures {
        assert!(
            captures.iter().any(|c| c.kind == expected_kind),
            "pack `{}` sample missing expected semantic capture {expected_kind}",
            spec.id
        );
    }

    assert!(
        parsed.enclosing_symbols(0).is_empty(),
        "enclosing_symbols(0) must be empty for `{}`",
        spec.id
    );
    assert!(
        !parsed.enclosing_symbols(spec.symbol_line).is_empty(),
        "pack `{}` expected enclosing symbol at line {}",
        spec.id,
        spec.symbol_line
    );

    assert_highlight_conformance(&parsed, spec.sample_source, spec.expected_highlights);
    assert_formatting_equivalence_conformance(
        registry,
        spec.sample_path,
        spec.format_before,
        spec.format_after,
        spec.semantic_after,
    );
}

/// Runs the full conformance checklist against a registered [`LanguageTier::StructuredData`] pack.
#[cfg(any(
    feature = "lang-rust",
    feature = "lang-json",
    feature = "lang-yaml",
    feature = "lang-toml",
    feature = "lang-hcl",
    feature = "lang-sql",
    feature = "lang-html",
    feature = "lang-css",
))]
#[expect(
    clippy::panic,
    reason = "Shared integration test conformance helper panics on assertion failures"
)]
pub fn assert_structured_data_pack_conformance(
    registry: &LanguageRegistry,
    spec: &StructuredDataPackConformance<'_>,
) {
    let pack = registry
        .get(spec.id)
        .unwrap_or_else(|| panic!("structured-data pack `{}` must be registered", spec.id));

    assert_eq!(pack.id(), spec.id);
    assert!(
        !pack.display_name().trim().is_empty(),
        "pack `{}` must have a non-empty display_name",
        spec.id
    );
    assert_eq!(
        pack.tier(),
        LanguageTier::StructuredData,
        "pack `{}` must declare LanguageTier::StructuredData",
        spec.id
    );

    assert_routing_conformance(registry, pack.id());

    let parsed = registry
        .parse_for_path(Path::new(spec.sample_path), spec.sample_source)
        .unwrap_or_else(|err| panic!("failed to parse `{}`: {err}", spec.sample_path))
        .unwrap_or_else(|| {
            panic!(
                "path `{}` should resolve to pack `{}`",
                spec.sample_path, spec.id
            )
        });

    assert_eq!(parsed.language_id(), spec.id);
    assert_eq!(parsed.tier(), LanguageTier::StructuredData);
    assert!(
        !parsed.has_syntax_errors(),
        "structured-data sample for `{}` should parse without syntax errors",
        spec.id
    );

    // StructuredData packs must never emit Tier 2 programming smell artifacts.
    assert!(
        parsed.semantic_captures().is_empty(),
        "structured-data pack `{}` must not emit semantic captures",
        spec.id
    );
    let analysis = parsed.analyze(AstAnalysisOptions::default());
    assert_eq!(analysis.language_id, spec.id);
    assert!(!analysis.has_syntax_errors);
    assert!(
        analysis.test_functions.is_empty(),
        "structured-data pack `{}` must not emit test_functions",
        spec.id
    );
    assert!(
        analysis.catch_blocks.is_empty(),
        "structured-data pack `{}` must not emit catch_blocks",
        spec.id
    );
    assert!(
        analysis.symbol_visibilities.is_empty(),
        "structured-data pack `{}` must not emit symbol_visibilities",
        spec.id
    );
    assert!(
        analysis.function_metrics.is_empty(),
        "structured-data pack `{}` must not emit function_metrics",
        spec.id
    );
    assert!(
        analysis.block_fingerprints.is_empty(),
        "structured-data pack `{}` must not emit block_fingerprints",
        spec.id
    );

    if let Some((line, expected_name)) = spec.expected_symbol {
        let symbols = parsed.enclosing_symbols(line);
        assert!(
            symbols
                .iter()
                .any(|sym| sym.name.as_deref() == Some(expected_name)),
            "structured-data pack `{}` expected enclosing symbol `{expected_name}` at line {line}, got {symbols:?}",
            spec.id
        );
    } else if !parsed.has_symbols_query() {
        assert!(
            parsed.symbols().is_empty(),
            "pack `{}` without symbols.scm must return empty symbols",
            spec.id
        );
        assert!(
            parsed.enclosing_symbols(1).is_empty(),
            "pack `{}` without symbols.scm must return empty enclosing_symbols",
            spec.id
        );
    }

    assert_highlight_conformance(&parsed, spec.sample_source, spec.expected_highlights);
    assert_formatting_equivalence_conformance(
        registry,
        spec.sample_path,
        spec.format_before,
        spec.format_after,
        spec.semantic_after,
    );
}

#[cfg(any(
    feature = "lang-csharp",
    feature = "lang-typescript",
    feature = "lang-rust",
    feature = "lang-go",
    feature = "lang-python",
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
    feature = "lang-lua",
    feature = "lang-bash",
    feature = "lang-json",
    feature = "lang-yaml",
    feature = "lang-toml",
    feature = "lang-hcl",
    feature = "lang-sql",
    feature = "lang-html",
    feature = "lang-css",
))]
#[expect(
    clippy::expect_used,
    reason = "Shared integration test conformance helper asserts pack presence"
)]
fn assert_routing_conformance(registry: &LanguageRegistry, id: &str) {
    let pack = registry.get(id).expect("pack registered");

    for ext in pack.extensions() {
        let upper = ext.to_ascii_uppercase();
        assert_eq!(
            registry.for_extension(ext).map(LanguageSupport::id),
            Some(id),
            "extension `{ext}` should resolve to `{id}`"
        );
        assert_eq!(
            registry
                .for_extension(&format!(".{upper}"))
                .map(LanguageSupport::id),
            Some(id),
            "uppercase `.{upper}` should resolve to `{id}`"
        );
        let sample_path = format!("nested/dir/file.{ext}");
        assert_eq!(
            registry
                .for_path(Path::new(&sample_path))
                .map(LanguageSupport::id),
            Some(id),
            "path `{sample_path}` should resolve to `{id}`"
        );
    }

    for filename in pack.filenames() {
        let sample_path = format!("nested/dir/{filename}");
        assert_eq!(
            registry
                .for_path(Path::new(&sample_path))
                .map(LanguageSupport::id),
            Some(id),
            "exact filename `{sample_path}` should resolve to `{id}`"
        );
    }

    for interpreter in pack.shebang_interpreters() {
        let script = format!("#!/usr/bin/env {interpreter}\n");
        assert_eq!(
            registry
                .for_path_and_content(Path::new("bin/extensionless-script"), &script)
                .map(LanguageSupport::id),
            Some(id),
            "shebang interpreter `{interpreter}` should resolve to `{id}`"
        );
    }
}

#[cfg(any(
    feature = "lang-csharp",
    feature = "lang-typescript",
    feature = "lang-rust",
    feature = "lang-go",
    feature = "lang-python",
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
    feature = "lang-lua",
    feature = "lang-bash",
    feature = "lang-json",
    feature = "lang-yaml",
    feature = "lang-toml",
    feature = "lang-hcl",
    feature = "lang-sql",
    feature = "lang-html",
    feature = "lang-css",
))]
fn assert_highlight_conformance(
    parsed: &diffvet_langs::ParsedFile<'_>,
    source: &str,
    expected_kinds: &[HighlightKind],
) {
    let spans = parsed.highlight_spans();
    let mut prev_end = 0usize;
    for span in &spans {
        assert!(
            span.start_byte < span.end_byte && span.end_byte <= source.len(),
            "highlight span {:?} out of bounds for `{}`",
            span,
            parsed.language_id()
        );
        assert!(
            span.start_byte >= prev_end,
            "highlight spans must be sorted and non-overlapping for `{}`",
            parsed.language_id()
        );
        assert!(
            span.slice(source).is_some(),
            "highlight span {:?} must lie on UTF-8 boundaries for `{}`",
            span,
            parsed.language_id()
        );
        prev_end = span.end_byte;
    }

    for &kind in expected_kinds {
        assert!(
            spans.iter().any(|s| s.kind == kind),
            "pack `{}` missing expected highlight category {kind}",
            parsed.language_id()
        );
    }
}

#[cfg(any(
    feature = "lang-csharp",
    feature = "lang-typescript",
    feature = "lang-rust",
    feature = "lang-go",
    feature = "lang-python",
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
    feature = "lang-lua",
    feature = "lang-bash",
    feature = "lang-json",
    feature = "lang-yaml",
    feature = "lang-toml",
    feature = "lang-hcl",
    feature = "lang-sql",
    feature = "lang-html",
    feature = "lang-css",
))]
#[expect(
    clippy::expect_used,
    reason = "Shared integration test conformance helper asserts parse success"
)]
fn assert_formatting_equivalence_conformance(
    registry: &LanguageRegistry,
    sample_path: &str,
    format_before: &str,
    format_after: &str,
    semantic_after: &str,
) {
    let path = Path::new(sample_path);
    let before_parsed = registry
        .parse_for_path(path, format_before)
        .expect("before parse")
        .expect("before supported");
    let after_fmt_parsed = registry
        .parse_for_path(path, format_after)
        .expect("after format parse")
        .expect("after format supported");
    let after_sem_parsed = registry
        .parse_for_path(path, semantic_after)
        .expect("after semantic parse")
        .expect("after semantic supported");

    let before_lines = u32::try_from(format_before.lines().count().max(1)).unwrap_or(u32::MAX);
    let fmt_lines = u32::try_from(format_after.lines().count().max(1)).unwrap_or(u32::MAX);
    let sem_lines = u32::try_from(semantic_after.lines().count().max(1)).unwrap_or(u32::MAX);

    let fmt_hunk = HunkLineSpan::from_counts(1, before_lines, 1, fmt_lines);
    let sem_hunk = HunkLineSpan::from_counts(1, before_lines, 1, sem_lines);

    assert_eq!(
        before_parsed.classify_hunks_against(&after_fmt_parsed, &[fmt_hunk]),
        vec![HunkAstKind::FormattingOnly],
        "whitespace-only reformat in `{sample_path}` must classify as FormattingOnly"
    );
    assert_eq!(
        before_parsed.classify_hunks_against(&after_sem_parsed, &[sem_hunk]),
        vec![HunkAstKind::SemanticChange],
        "semantic edit in `{sample_path}` must classify as SemanticChange"
    );
}

/// Generates a standard `#[test]` verifying a built-in [`LanguageTier::Programming`] pack
/// against [`assert_programming_pack_conformance`].
#[macro_export]
macro_rules! programming_pack_conformance_test {
    ($test_name:ident, $spec:expr $(,)?) => {
        #[test]
        fn $test_name() {
            let registry =
                diffvet_langs::LanguageRegistry::shared_defaults().expect("default registry");
            $crate::common::assert_programming_pack_conformance(registry, &$spec);
        }
    };
}

/// Generates a standard `#[test]` verifying a [`LanguageTier::StructuredData`] pack against
/// [`assert_structured_data_pack_conformance`].
#[macro_export]
macro_rules! structured_data_pack_conformance_test {
    ($test_name:ident, $registry_expr:expr, $spec:expr $(,)?) => {
        #[test]
        fn $test_name() {
            let registry = $registry_expr;
            $crate::common::assert_structured_data_pack_conformance(&registry, &$spec);
        }
    };
}
