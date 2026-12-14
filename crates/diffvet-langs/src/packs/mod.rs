//! Built-in Cargo feature-gated Tree-sitter language packs.

#[cfg(feature = "lang-csharp")]
pub mod csharp;
#[cfg(feature = "lang-go")]
pub mod go;
#[cfg(feature = "lang-python")]
pub mod python;
#[cfg(feature = "lang-rust")]
pub mod rust;
#[cfg(feature = "lang-typescript")]
pub mod typescript;

use crate::support::LanguageSupport;

/// Instantiates all built-in language packs enabled at compile time via Cargo features.
#[must_use]
pub(crate) fn builtin_packs() -> Vec<Box<dyn LanguageSupport>> {
    vec![
        #[cfg(feature = "lang-csharp")]
        Box::new(csharp::CSharpLanguage),
        #[cfg(feature = "lang-typescript")]
        Box::new(typescript::TypeScriptLanguage),
        #[cfg(feature = "lang-rust")]
        Box::new(rust::RustLanguage),
        #[cfg(feature = "lang-go")]
        Box::new(go::GoLanguage),
        #[cfg(feature = "lang-python")]
        Box::new(python::PythonLanguage),
    ]
}
