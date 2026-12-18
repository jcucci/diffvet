//! Vue single-file component (`.vue`) language pack powered by `lang-html` and embedded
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

/// Built-in Tree-sitter pack for Vue Single-File Components (`.vue`).
///
/// Parses `<template>` markup with HTML while injecting `<script>` (including `<script setup>`
/// and `lang="ts"` / `lang="tsx"`) and `<style>` (including `scoped`) into their registered
/// sub-language packs.
#[derive(Debug, Default, Clone, Copy)]
pub struct VueLanguage;

impl LanguageSupport for VueLanguage {
    fn id(&self) -> &'static str {
        "vue"
    }

    fn display_name(&self) -> &'static str {
        "Vue SFC"
    }

    fn tier(&self) -> LanguageTier {
        LanguageTier::StructuredData
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["vue"]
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
