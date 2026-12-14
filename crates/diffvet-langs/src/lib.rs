//! Modular Tree-sitter language support registry and query packs for `diffvet`.
//!
//! Language packs are gated behind Cargo features (`lang-csharp`, `lang-typescript`,
//! `lang-rust`, `lang-go`, `lang-python`) and enabled by default.

pub mod analysis;
pub mod error;
pub mod packs;
pub mod queries;
pub mod registry;
pub mod support;

pub use analysis::{EnclosingSymbol, ParsedFile, SemanticCapture, TextSpan};
pub use error::{LangError, Result};
pub use queries::{CaptureKind, QueryPack, SymbolKind};
pub use registry::LanguageRegistry;
pub use support::LanguageSupport;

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
    ]
}

/// Initializes the default language registry, validates all enabled Tree-sitter query packs,
/// and returns the count of active packs.
///
/// # Errors
///
/// Returns [`diffvet_core::Error`] if any built-in language pack fails query compilation.
pub fn registered_pack_count() -> diffvet_core::Result<usize> {
    let registry = LanguageRegistry::with_defaults()
        .map_err(|err| diffvet_core::Error::Io(std::io::Error::other(err)))?;
    Ok(registry.len())
}
