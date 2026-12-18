//! SQL (`lang-sql`) structured-data Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSupport, LanguageTier};

const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/sql/highlights.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/sql/symbols.scm");

/// Built-in Tree-sitter structured-data pack for SQL (`.sql`).
#[derive(Debug, Default, Clone, Copy)]
pub struct SqlLanguage;

impl LanguageSupport for SqlLanguage {
    fn id(&self) -> &'static str {
        "sql"
    }

    fn display_name(&self) -> &'static str {
        "SQL"
    }

    fn tier(&self) -> LanguageTier {
        LanguageTier::StructuredData
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["sql"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_sequel::LANGUAGE)
    }

    fn queries(&self) -> QueryPack {
        QueryPack::structured_data(HIGHLIGHTS_QUERY).with_symbols(SYMBOLS_QUERY)
    }
}
