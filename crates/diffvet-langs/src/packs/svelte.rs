//! Svelte single-file component (`.svelte`) language pack powered by `lang-html` and embedded
//! `<script>` (JS/TS) and `<style>` (CSS) sub-language injection.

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

/// Built-in Tree-sitter pack for Svelte components (`.svelte`).
///
/// Parses component markup with HTML while injecting `<script>` (including `context="module"`
/// and `lang="ts"`) and `<style>` blocks into their registered sub-language packs.
#[derive(Debug, Default, Clone, Copy)]
pub struct SvelteLanguage;

impl LanguageSupport for SvelteLanguage {
    fn id(&self) -> &'static str {
        "svelte"
    }

    fn display_name(&self) -> &'static str {
        "Svelte"
    }

    fn tier(&self) -> LanguageTier {
        LanguageTier::StructuredData
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["svelte"]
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
