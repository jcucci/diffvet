//! CSS (`lang-css`) structured-data Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, LanguageTier};

const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/css/highlights.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/css/symbols.scm");

/// Built-in Tree-sitter structured-data pack for CSS (`.css`).
#[derive(Debug, Default, Clone, Copy)]
pub struct CssLanguage;

impl LanguageSupport for CssLanguage {
    fn id(&self) -> &'static str {
        "css"
    }

    fn display_name(&self) -> &'static str {
        "CSS"
    }

    fn tier(&self) -> LanguageTier {
        LanguageTier::StructuredData
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["css"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_css::LANGUAGE)
    }

    fn queries(&self) -> QueryPack {
        QueryPack::structured_data(HIGHLIGHTS_QUERY).with_symbols(SYMBOLS_QUERY)
    }

    fn semantics(&self) -> LanguageSemantics {
        LanguageSemantics {
            normalize_string_quotes: true,
            ..LanguageSemantics::structured_data()
        }
    }
}
