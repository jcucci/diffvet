//! Core [`LanguageSupport`] trait and declarative [`LanguageSemantics`] metadata
//! implemented by every Tree-sitter language pack.

use std::fmt;
use std::path::Path;

use crate::embedded::SubLanguageSpec;
use crate::queries::QueryPack;

/// Capability tier for a registered Tree-sitter language pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LanguageTier {
    /// Full programming-language pack supplying `semantic.scm`, `symbols.scm`,
    /// `highlights.scm`, and [`LanguageSemantics`] for Tier 2 AST smell rules,
    /// enclosing-symbol context expansion, AST diff classification, and syntax highlighting.
    Programming,
    /// Lightweight structured-data or configuration format pack (such as JSON, YAML, TOML,
    /// SQL, or Dockerfile) supplying `highlights.scm`, optional `symbols.scm`, and AST
    /// formatting-only equivalence without requiring semantic smell queries.
    StructuredData,
}

impl LanguageTier {
    /// Human-readable lowercase identifier for this language tier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Programming => "programming",
            Self::StructuredData => "structured-data",
        }
    }

    /// Returns `true` when packs in this tier participate in Tier 2 semantic smell extraction.
    #[must_use]
    pub const fn supports_semantic_analysis(self) -> bool {
        matches!(self, Self::Programming)
    }
}

impl fmt::Display for LanguageTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Language-agnostic symbol visibility tier, ordered from narrowest to widest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VisibilityLevel {
    /// Private to the enclosing type, module, or file (e.g., `private`, Rust default,
    /// unexported JS/TS declarations, Go lowercase identifiers, Python `_private`).
    Private,
    /// Subclass-accessible visibility (e.g., `protected`, `private protected`).
    Protected,
    /// Package, crate, assembly, or file-scoped internal visibility (e.g., C# `internal`,
    /// `protected internal`, `file`, Rust `pub(crate)` / `pub(super)` / `pub(in ...)`).
    Internal,
    /// Publicly exported or externally accessible visibility (e.g., `public`, `pub`,
    /// `export`, Go uppercase identifiers, Python public top-level definitions).
    Public,
}

impl VisibilityLevel {
    /// Human-readable lowercase label for this visibility tier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Protected => "protected",
            Self::Internal => "internal",
            Self::Public => "public",
        }
    }
}

impl fmt::Display for VisibilityLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Strategy used by a language pack to classify symbol visibility from AST nodes.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisibilityModel {
    /// Explicit access modifiers (`public`/`pub`/`protected`/`internal`/`private`) on
    /// declarations, with configurable defaults when no modifier is written.
    ModifierBased {
        /// Visibility of an unannotated top-level/namespace declaration.
        default_top_level: VisibilityLevel,
        /// Visibility of an unannotated member inside a type declaration.
        default_member: VisibilityLevel,
    },
    /// Module-level `export` keyword for top-level declarations combined with explicit
    /// class-member access modifiers (`private`/`protected`/`public`, defaulting to `Public`).
    ExportAndMemberModifiers,
    /// Exported iff the symbol identifier starts with an ASCII uppercase letter (e.g., Go).
    UppercaseIdentifier,
    /// Private when the symbol identifier starts with a single leading underscore `_`
    /// (excluding dunder names like `__init__`), public otherwise (e.g., Python).
    LeadingUnderscorePrivate,
}

/// Declarative AST semantics metadata used by [`crate::ParsedFile`] to compute
/// language-agnostic Tier 2 analysis metrics without language-specific branches in
/// downstream rule crates.
///
/// [`LanguageSemantics::default()`] provides sensible universal defaults so new language
/// packs automatically unlock Tier 2 AST rules with minimal configuration.
#[expect(
    clippy::struct_excessive_bools,
    reason = "Declarative per-language AST capability and formatting-normalization flags are independent booleans"
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LanguageSemantics {
    /// How symbol visibility is resolved for declarations in this language.
    pub visibility_model: VisibilityModel,
    /// Exception or base-error type names that qualify a typed catch/except handler as broad.
    pub broad_catch_types: &'static [&'static str],
    /// Grammar node kinds representing no-op statements inside catch/error handler bodies.
    pub noop_statement_kinds: &'static [&'static str],
    /// Grammar node kinds representing module/namespace import declarations
    /// (e.g., `use_declaration`, `import_statement`, `using_directive`).
    pub import_node_kinds: &'static [&'static str],
    /// Whether this language supports inline test-only module attributes (e.g., Rust `#[cfg(test)]`).
    pub has_cfg_test_modules: bool,
    /// Whether single-statement control-flow bodies may add or omit surrounding braces
    /// (`if (x) return;` <-> `if (x) { return; }`) without changing semantics.
    pub normalize_optional_braces: bool,
    /// Whether statement-terminating semicolons (`;`) are optional formatting punctuation
    /// (e.g., JS/TS Prettier `semi: true` <-> `semi: false`).
    pub normalize_optional_semicolons: bool,
    /// Whether plain single-quoted (`'...'`) and double-quoted (`"..."`) string literals
    /// share identical escape and interpolation semantics (e.g., JS/TS, Python, CSS, HTML).
    ///
    /// Must remain `false` for languages where `'` and `"` differ semantically (such as
    /// char/rune vs string in C#/Rust/Go, literal vs interpolated in Bash, or string vs
    /// quoted identifier in SQL).
    pub normalize_string_quotes: bool,
    /// Whether redundant grouping parentheses (`parenthesized_expression`) that preserve AST
    /// operator precedence and call/tuple semantics can be canonicalized away.
    ///
    /// Must remain `false` for languages where `(...)` introduces runtime behavior (such as
    /// Bash subshells).
    pub normalize_redundant_parens: bool,
    /// Whether object, mapping, or table key reordering is semantically equivalent when opted
    /// in via [`crate::DiffEquivalenceOptions::ignore_structured_data_key_order`] (e.g., JSON,
    /// YAML, TOML). Ordered arrays and sequences are never reordered.
    pub supports_unordered_keys: bool,
}

impl LanguageSemantics {
    /// Minimal semantics metadata for [`LanguageTier::StructuredData`] packs with no
    /// programming-language import, catch, or visibility conventions.
    #[must_use]
    pub const fn structured_data() -> Self {
        Self {
            visibility_model: VisibilityModel::ModifierBased {
                default_top_level: VisibilityLevel::Private,
                default_member: VisibilityLevel::Private,
            },
            broad_catch_types: &[],
            noop_statement_kinds: &[],
            import_node_kinds: &[],
            has_cfg_test_modules: false,
            normalize_optional_braces: false,
            normalize_optional_semicolons: false,
            normalize_string_quotes: false,
            normalize_redundant_parens: false,
            supports_unordered_keys: false,
        }
    }
}

impl Default for LanguageSemantics {
    fn default() -> Self {
        Self {
            visibility_model: VisibilityModel::ModifierBased {
                default_top_level: VisibilityLevel::Private,
                default_member: VisibilityLevel::Private,
            },
            broad_catch_types: &["Exception", "Error", "Throwable", "BaseException"],
            noop_statement_kinds: &["empty_statement", "pass_statement", "ellipsis"],
            import_node_kinds: &[
                "import_statement",
                "import_from_statement",
                "import_declaration",
                "import_alias",
                "using_directive",
                "use_declaration",
            ],
            has_cfg_test_modules: false,
            normalize_optional_braces: false,
            normalize_optional_semicolons: false,
            normalize_string_quotes: false,
            normalize_redundant_parens: false,
            supports_unordered_keys: false,
        }
    }
}

/// Modular Tree-sitter language pack definition.
///
/// Each built-in language implements this trait behind a Cargo feature gate
/// (`lang-csharp`, `lang-typescript`, `lang-rust`, `lang-go`, `lang-python`, `lang-json`,
/// `lang-yaml`, `lang-toml`, `lang-hcl`, `lang-bash`, `lang-sql`, `lang-html`, `lang-css`)
/// and exposes its file mappings, Tree-sitter grammar(s), declarative `.scm` query pack, and
/// optional [`LanguageSemantics`] metadata.
pub trait LanguageSupport: fmt::Debug + Send + Sync {
    /// Stable lowercase identifier for this language pack (e.g., `"csharp"`, `"rust"`).
    fn id(&self) -> &'static str;

    /// Human-readable display name (e.g., `"C#"`, `"TypeScript / JavaScript"`).
    fn display_name(&self) -> &'static str;

    /// Capability tier for this language pack.
    ///
    /// Defaults to [`LanguageTier::Programming`]. Lightweight data/config packs override this
    /// to return [`LanguageTier::StructuredData`].
    fn tier(&self) -> LanguageTier {
        LanguageTier::Programming
    }

    /// File extensions handled by this pack, lowercase and without leading dots
    /// (e.g., `&["rs"]` or `&["ts", "tsx", "js", "jsx"]`).
    fn extensions(&self) -> &'static [&'static str];

    /// Exact filenames handled by this pack (e.g., `&["Makefile"]`).
    ///
    /// Exact filename matches take precedence over extension matches. Defaults to empty.
    fn filenames(&self) -> &'static [&'static str] {
        &[]
    }

    /// Lowercase `#!` shebang interpreter names handled by this pack (e.g.,
    /// `&["python", "python3"]` or `&["node", "deno", "bun"]`).
    ///
    /// Inspected when neither exact filename nor file extension matches a registered pack,
    /// allowing extensionless scripts (such as `#!/usr/bin/env python3`) to resolve cleanly.
    /// Defaults to empty.
    fn shebang_interpreters(&self) -> &'static [&'static str] {
        &[]
    }

    /// Optional first-line / content-sniffing hook inspected when neither exact filename,
    /// file extension, nor [`Self::shebang_interpreters`] matches.
    ///
    /// Useful for formats detected by leading prologues or modelines (such as `<?xml`,
    /// `<!DOCTYPE html>`, or custom headers). Defaults to `false`.
    fn matches_content(&self, _first_line: &str, _content: &str) -> bool {
        false
    }

    /// Primary Tree-sitter grammar for this language pack.
    fn language(&self) -> tree_sitter::Language;

    /// Selects the Tree-sitter grammar for a specific file path.
    ///
    /// Multi-dialect packs (such as TypeScript and TSX/JSX) override this method to choose
    /// the appropriate grammar based on the file extension. Defaults to [`Self::language`].
    fn language_for_path(&self, _path: &Path) -> tree_sitter::Language {
        self.language()
    }

    /// Returns all distinct Tree-sitter grammars this pack can return from
    /// [`Self::language_for_path`].
    ///
    /// [`crate::LanguageRegistry`] compiles and validates the pack's `.scm` queries against
    /// every grammar returned here when the pack is registered.
    fn all_languages(&self) -> Vec<tree_sitter::Language> {
        vec![self.language()]
    }

    /// Returns the declarative `.scm` query pack for this language.
    fn queries(&self) -> QueryPack;

    /// Returns declarative AST semantics metadata for Tier 2 analysis.
    ///
    /// Defaults to [`LanguageSemantics::default()`] for [`LanguageTier::Programming`] packs
    /// and [`LanguageSemantics::structured_data()`] for [`LanguageTier::StructuredData`] packs.
    fn semantics(&self) -> LanguageSemantics {
        match self.tier() {
            LanguageTier::Programming => LanguageSemantics::default(),
            LanguageTier::StructuredData => LanguageSemantics::structured_data(),
        }
    }

    /// Returns declarative embedded sub-language injection specifications for this pack.
    ///
    /// Packs that embed other languages inside host AST nodes or syntactic sections (such as
    /// HTML `<script>`/`<style>`, Vue/Svelte SFC sections, Razor `@code` blocks, or Markdown
    /// fenced code blocks) override this method so [`crate::LanguageRegistry`] parses bounded
    /// sub-language ranges and merges their highlights, AST diff equivalence, symbols, and
    /// Tier 2 semantic analysis into [`crate::ParsedFile`].
    ///
    /// Defaults to an empty slice so existing single-language packs need zero boilerplate.
    fn sub_languages(&self) -> &'static [SubLanguageSpec] {
        &[]
    }
}
