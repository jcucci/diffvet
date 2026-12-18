//! HTML (`lang-html`) structured-data Tree-sitter language pack.

use tree_sitter::Language;

use crate::embedded::SubLanguageSpec;
use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, LanguageTier};

const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/html/highlights.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/html/symbols.scm");
const SUB_LANGUAGES: &[SubLanguageSpec] = &[
    SubLanguageSpec::html_script(),
    SubLanguageSpec::html_style(),
];

/// Built-in Tree-sitter structured-data pack for HTML (`.html`, `.htm`).
#[derive(Debug, Default, Clone, Copy)]
pub struct HtmlLanguage;

impl LanguageSupport for HtmlLanguage {
    fn id(&self) -> &'static str {
        "html"
    }

    fn display_name(&self) -> &'static str {
        "HTML"
    }

    fn tier(&self) -> LanguageTier {
        LanguageTier::StructuredData
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["html", "htm"]
    }

    fn matches_content(&self, first_line: &str, _content: &str) -> bool {
        let trimmed = first_line.trim_start_matches('\u{feff}').trim_start();
        trimmed
            .get(..14)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("<!doctype html"))
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_html::LANGUAGE)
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

    fn sub_languages(&self) -> &'static [SubLanguageSpec] {
        SUB_LANGUAGES
    }
}
