//! Core [`LanguageSupport`] trait implemented by every Tree-sitter language pack.

use std::fmt;
use std::path::Path;

use crate::queries::QueryPack;

/// Modular Tree-sitter language pack definition.
///
/// Each built-in language implements this trait behind a Cargo feature gate
/// (`lang-csharp`, `lang-typescript`, `lang-rust`, `lang-go`, `lang-python`) and exposes
/// its file mappings, Tree-sitter grammar(s), and declarative `.scm` query pack.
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
}
