//! Rust (`lang-rust`) Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::LanguageSupport;

const SEMANTIC_QUERY: &str = include_str!("../../queries/rust/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/rust/symbols.scm");

/// Built-in Tree-sitter language pack for Rust (`.rs`).
#[derive(Debug, Default, Clone, Copy)]
pub struct RustLanguage;

impl LanguageSupport for RustLanguage {
    fn id(&self) -> &'static str {
        "rust"
    }

    fn display_name(&self) -> &'static str {
        "Rust"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["rs"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_rust::LANGUAGE)
    }

    fn queries(&self) -> QueryPack {
        QueryPack::new(SEMANTIC_QUERY, SYMBOLS_QUERY)
    }
}
