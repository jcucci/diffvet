//! JSON / JSONC (`lang-json`) structured-data Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, LanguageTier};

const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/json/highlights.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/json/symbols.scm");

/// Built-in Tree-sitter structured-data pack for JSON and JSONC (`.json`, `.jsonc`).
#[derive(Debug, Default, Clone, Copy)]
pub struct JsonLanguage;

impl LanguageSupport for JsonLanguage {
    fn id(&self) -> &'static str {
        "json"
    }

    fn display_name(&self) -> &'static str {
        "JSON"
    }

    fn tier(&self) -> LanguageTier {
        LanguageTier::StructuredData
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["json", "jsonc"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_json::LANGUAGE)
    }

    fn queries(&self) -> QueryPack {
        QueryPack::structured_data(HIGHLIGHTS_QUERY).with_symbols(SYMBOLS_QUERY)
    }

    fn semantics(&self) -> LanguageSemantics {
        LanguageSemantics {
            supports_unordered_keys: true,
            ..LanguageSemantics::structured_data()
        }
    }
}
