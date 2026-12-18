//! Built-in Cargo feature-gated Tree-sitter language packs.

#[cfg(feature = "lang-bash")]
pub mod bash;
#[cfg(feature = "lang-csharp")]
pub mod csharp;
#[cfg(feature = "lang-css")]
pub mod css;
#[cfg(feature = "lang-go")]
pub mod go;
#[cfg(feature = "lang-hcl")]
pub mod hcl;
#[cfg(feature = "lang-html")]
pub mod html;
#[cfg(feature = "lang-json")]
pub mod json;
#[cfg(feature = "lang-python")]
pub mod python;
#[cfg(feature = "lang-rust")]
pub mod rust;
#[cfg(feature = "lang-sql")]
pub mod sql;
#[cfg(feature = "lang-toml")]
pub mod toml;
#[cfg(feature = "lang-typescript")]
pub mod typescript;
#[cfg(feature = "lang-yaml")]
pub mod yaml;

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
        #[cfg(feature = "lang-json")]
        Box::new(json::JsonLanguage),
        #[cfg(feature = "lang-yaml")]
        Box::new(yaml::YamlLanguage),
        #[cfg(feature = "lang-toml")]
        Box::new(toml::TomlLanguage),
        #[cfg(feature = "lang-hcl")]
        Box::new(hcl::HclLanguage),
        #[cfg(feature = "lang-bash")]
        Box::new(bash::BashLanguage),
        #[cfg(feature = "lang-sql")]
        Box::new(sql::SqlLanguage),
        #[cfg(feature = "lang-html")]
        Box::new(html::HtmlLanguage),
        #[cfg(feature = "lang-css")]
        Box::new(css::CssLanguage),
    ]
}
