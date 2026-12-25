//! Modular Tree-sitter language support registry and query packs for `diffvet`.
//!
//! Language packs are gated behind Cargo features (`lang-csharp`, `lang-typescript`,
//! `lang-rust`, `lang-go`, `lang-python`, `lang-java`, `lang-kotlin`, `lang-cpp`,
//! `lang-ruby`, `lang-php`, `lang-swift`, `lang-fsharp`, `lang-scala`, `lang-elixir`,
//! `lang-dart`, `lang-zig`, `lang-lua`, `lang-json`, `lang-yaml`, `lang-toml`,
//! `lang-hcl`, `lang-bash`, `lang-sql`, `lang-html`, `lang-css`, plus `lang-data`,
//! `lang-infra`, and `lang-extra` convenience bundles) and enabled by default.

pub mod analysis;
pub mod ast;
pub mod custom_query;
pub mod diff;
pub mod embedded;
pub mod error;
pub mod grouping;
pub mod highlight;
pub mod moved;
pub mod packs;
pub mod queries;
pub mod registry;
pub mod structural;
pub mod support;

pub use analysis::{EnclosingSymbol, ParsedFile, SemanticCapture, TextSpan};
pub use ast::{
    AstAnalysisOptions, BlockFingerprint, CatchBlockInfo, CatchBodyKind, CatchScope,
    DEFAULT_FINGERPRINT_MIN_LINES, DEFAULT_FINGERPRINT_MIN_TOKENS, FileAstAnalysis,
    FunctionMetrics, SymbolVisibility, TestFunctionInfo,
};
pub use custom_query::{
    CUSTOM_RULE_CAPTURE_NAME, CompiledCustomQuery, CustomQueryMatch,
    DEFAULT_CUSTOM_QUERY_MATCH_LIMIT, MAX_CUSTOM_QUERY_MATCHES_PER_FILE, compile_custom_query,
};
pub use diff::{DiffEquivalenceOptions, HunkAstKind, HunkLineSpan};
pub use embedded::{
    EmbeddedRegion, EmbeddedSection, MAX_EMBEDDED_DEPTH, MAX_EMBEDDED_REGIONS, SubLanguageSpec,
    extract_markdown_fenced_blocks, normalize_language_token,
};
pub use error::{LangError, Result};
pub use grouping::{
    FileHunkGrouping, GroupingDiffLine, GroupingHunkInput, GroupingLineKind, HunkGroup,
    HunkGroupReason, HunkGrouping, HunkGroupingOptions, HunkSliderTrace, ReindentedBlock,
    ReindentedLinePair, SlideBlocker, SliderBoundaryMatch, SliderCandidateScore, SliderDecision,
    SliderRunTrace, SliderShift, apply_slider_shifts_to_lines,
};
pub use highlight::{HighlightSpan, LineHighlightSpan};
pub use moved::{
    DEFAULT_MIN_DISTINCTIVE_OVERLAP, DEFAULT_MOVE_MIN_LINES, DEFAULT_MOVE_MIN_TOKENS,
    DEFAULT_MOVE_SIMILARITY_THRESHOLD, MoveBlock, MoveBlockKind, MoveFingerprintOptions,
    MoveLineDelta, compute_move_line_delta, distinctive_token_overlap, token_similarity,
    token_similarity_with_floor,
};
pub use queries::{CaptureKind, HighlightKind, QueryPack, SymbolKind};
pub use registry::{LanguageRegistry, extract_shebang_interpreter};
pub use structural::{
    AtomKind, DEFAULT_STRUCTURAL_GRAPH_LIMIT, DEFAULT_STRUCTURAL_MAX_FILE_BYTES,
    DEFAULT_STRUCTURAL_PARSE_ERROR_LIMIT, NodeChange, StructuralDiff, StructuralDiffOptions,
    StructuralFallbackReason, StructuralLineSpan, StructuralStats, StructuralTokenChange, SyntaxId,
    SyntaxKind, SyntaxNode, SyntaxTree, diff_parsed_files, diff_renamed_sources_with_registry,
    diff_sources_with_registry, diff_trees,
};
pub use support::{
    LanguageSemantics, LanguageSupport, LanguageTier, VisibilityLevel, VisibilityModel,
};
pub use tree_sitter::Language;

/// Returns the names of built-in language packs enabled at compile time.
#[must_use]
pub fn enabled_language_packs() -> Vec<&'static str> {
    vec![
        #[cfg(feature = "lang-csharp")]
        "csharp",
        #[cfg(feature = "lang-typescript")]
        "typescript",
        #[cfg(feature = "lang-rust")]
        "rust",
        #[cfg(feature = "lang-go")]
        "go",
        #[cfg(feature = "lang-python")]
        "python",
        #[cfg(feature = "lang-java")]
        "java",
        #[cfg(feature = "lang-kotlin")]
        "kotlin",
        #[cfg(feature = "lang-cpp")]
        "cpp",
        #[cfg(feature = "lang-ruby")]
        "ruby",
        #[cfg(feature = "lang-php")]
        "php",
        #[cfg(feature = "lang-swift")]
        "swift",
        #[cfg(feature = "lang-fsharp")]
        "fsharp",
        #[cfg(feature = "lang-scala")]
        "scala",
        #[cfg(feature = "lang-elixir")]
        "elixir",
        #[cfg(feature = "lang-dart")]
        "dart",
        #[cfg(feature = "lang-zig")]
        "zig",
        #[cfg(feature = "lang-lua")]
        "lua",
        #[cfg(feature = "lang-json")]
        "json",
        #[cfg(feature = "lang-yaml")]
        "yaml",
        #[cfg(feature = "lang-toml")]
        "toml",
        #[cfg(feature = "lang-hcl")]
        "hcl",
        #[cfg(feature = "lang-bash")]
        "bash",
        #[cfg(feature = "lang-sql")]
        "sql",
        #[cfg(feature = "lang-html")]
        "html",
        #[cfg(feature = "lang-html")]
        "vue",
        #[cfg(feature = "lang-html")]
        "svelte",
        #[cfg(feature = "lang-html")]
        "razor",
        #[cfg(feature = "lang-html")]
        "markdown",
        #[cfg(feature = "lang-css")]
        "css",
    ]
}

/// Initializes the default language registry, validates all enabled Tree-sitter query packs,
/// and returns the count of active packs.
///
/// # Errors
///
/// Returns [`LangError`] if any built-in language pack fails query compilation.
pub fn registered_pack_count() -> Result<usize> {
    let registry = LanguageRegistry::shared_defaults()?;
    Ok(registry.len())
}
