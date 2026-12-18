//! TOML (`lang-toml`) structured-data Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, LanguageTier};

const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/toml/highlights.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/toml/symbols.scm");

/// Built-in Tree-sitter structured-data pack for TOML (`.toml`).
#[derive(Debug, Default, Clone, Copy)]
pub struct TomlLanguage;

impl LanguageSupport for TomlLanguage {
    fn id(&self) -> &'static str {
        "toml"
    }

    fn display_name(&self) -> &'static str {
        "TOML"
    }

    fn tier(&self) -> LanguageTier {
        LanguageTier::StructuredData
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["toml"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_toml_ng::LANGUAGE)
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
