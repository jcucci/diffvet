//! Built-in Cargo feature-gated Tree-sitter language packs.

#[cfg(feature = "lang-bash")]
pub mod bash;
#[cfg(feature = "lang-cpp")]
pub mod cpp;
#[cfg(feature = "lang-csharp")]
pub mod csharp;
#[cfg(feature = "lang-css")]
pub mod css;
#[cfg(feature = "lang-dart")]
pub mod dart;
#[cfg(feature = "lang-elixir")]
pub mod elixir;
#[cfg(feature = "lang-fsharp")]
pub mod fsharp;
#[cfg(feature = "lang-go")]
pub mod go;
#[cfg(feature = "lang-hcl")]
pub mod hcl;
#[cfg(feature = "lang-html")]
pub mod html;
#[cfg(feature = "lang-java")]
pub mod java;
#[cfg(feature = "lang-json")]
pub mod json;
#[cfg(feature = "lang-kotlin")]
pub mod kotlin;
#[cfg(feature = "lang-lua")]
pub mod lua;
#[cfg(feature = "lang-html")]
pub mod markdown;
#[cfg(feature = "lang-php")]
pub mod php;
#[cfg(feature = "lang-python")]
pub mod python;
#[cfg(feature = "lang-html")]
pub mod razor;
#[cfg(feature = "lang-ruby")]
pub mod ruby;
#[cfg(feature = "lang-rust")]
pub mod rust;
#[cfg(feature = "lang-scala")]
pub mod scala;
#[cfg(feature = "lang-sql")]
pub mod sql;
#[cfg(feature = "lang-html")]
pub mod svelte;
#[cfg(feature = "lang-swift")]
pub mod swift;
#[cfg(feature = "lang-toml")]
pub mod toml;
#[cfg(feature = "lang-typescript")]
pub mod typescript;
#[cfg(feature = "lang-html")]
pub mod vue;
#[cfg(feature = "lang-yaml")]
pub mod yaml;
#[cfg(feature = "lang-zig")]
pub mod zig;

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
        #[cfg(feature = "lang-java")]
        Box::new(java::JavaLanguage),
        #[cfg(feature = "lang-kotlin")]
        Box::new(kotlin::KotlinLanguage),
        #[cfg(feature = "lang-cpp")]
        Box::new(cpp::CppLanguage),
        #[cfg(feature = "lang-ruby")]
        Box::new(ruby::RubyLanguage),
        #[cfg(feature = "lang-php")]
        Box::new(php::PhpLanguage),
        #[cfg(feature = "lang-swift")]
        Box::new(swift::SwiftLanguage),
        #[cfg(feature = "lang-fsharp")]
        Box::new(fsharp::FSharpLanguage),
        #[cfg(feature = "lang-scala")]
        Box::new(scala::ScalaLanguage),
        #[cfg(feature = "lang-elixir")]
        Box::new(elixir::ElixirLanguage),
        #[cfg(feature = "lang-dart")]
        Box::new(dart::DartLanguage),
        #[cfg(feature = "lang-zig")]
        Box::new(zig::ZigLanguage),
        #[cfg(feature = "lang-lua")]
        Box::new(lua::LuaLanguage),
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
        #[cfg(feature = "lang-html")]
        Box::new(vue::VueLanguage),
        #[cfg(feature = "lang-html")]
        Box::new(svelte::SvelteLanguage),
        #[cfg(feature = "lang-html")]
        Box::new(razor::RazorLanguage),
        #[cfg(feature = "lang-html")]
        Box::new(markdown::MarkdownLanguage),
        #[cfg(feature = "lang-css")]
        Box::new(css::CssLanguage),
    ]
}
