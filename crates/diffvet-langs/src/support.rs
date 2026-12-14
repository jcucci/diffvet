//! Core [`LanguageSupport`] trait and declarative [`LanguageSemantics`] metadata
//! implemented by every Tree-sitter language pack.

use std::fmt;
use std::path::Path;

use crate::queries::QueryPack;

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
        }
    }
}

/// Modular Tree-sitter language pack definition.
///
/// Each built-in language implements this trait behind a Cargo feature gate
/// (`lang-csharp`, `lang-typescript`, `lang-rust`, `lang-go`, `lang-python`) and exposes
/// its file mappings, Tree-sitter grammar(s), declarative `.scm` query pack, and optional
/// [`LanguageSemantics`] metadata.
pub trait LanguageSupport: fmt::Debug + Send + Sync {
    /// Stable lowercase identifier for this language pack (e.g., `"csharp"`, `"rust"`).
    fn id(&self) -> &'static str;

    /// Human-readable display name (e.g., `"C#"`, `"TypeScript / JavaScript"`).
    fn display_name(&self) -> &'static str;

    /// File extensions handled by this pack, lowercase and without leading dots
    /// (e.g., `&["rs"]` or `&["ts", "tsx", "js", "jsx"]`).
    fn extensions(&self) -> &'static [&'static str];

    /// Exact filenames handled by this pack (e.g., `&["Makefile"]`).
    ///
    /// Exact filename matches take precedence over extension matches. Defaults to empty.
    fn filenames(&self) -> &'static [&'static str] {
        &[]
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
    /// Defaults to [`LanguageSemantics::default()`].
    fn semantics(&self) -> LanguageSemantics {
        LanguageSemantics::default()
    }
}
