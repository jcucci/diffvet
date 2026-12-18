//! YAML (`lang-yaml`) structured-data Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, LanguageTier};

const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/yaml/highlights.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/yaml/symbols.scm");

/// Built-in Tree-sitter structured-data pack for YAML (`.yml`, `.yaml`).
#[derive(Debug, Default, Clone, Copy)]
pub struct YamlLanguage;

impl LanguageSupport for YamlLanguage {
    fn id(&self) -> &'static str {
        "yaml"
    }

    fn display_name(&self) -> &'static str {
        "YAML"
    }

    fn tier(&self) -> LanguageTier {
        LanguageTier::StructuredData
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["yml", "yaml"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_yaml::LANGUAGE)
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
