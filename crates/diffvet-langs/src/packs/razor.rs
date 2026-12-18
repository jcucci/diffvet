//! Razor / CSHTML (`.razor`, `.cshtml`) language pack powered by `lang-html` plus embedded
//! C# (`lang-csharp`), `<script>`, and `<style>` sub-language injection.

use tree_sitter::Language;

use crate::embedded::SubLanguageSpec;
use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, LanguageTier};

const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/html/highlights.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/html/symbols.scm");
const SUB_LANGUAGES: &[SubLanguageSpec] = &[
    SubLanguageSpec::RazorBlocks,
    SubLanguageSpec::html_script(),
    SubLanguageSpec::html_style(),
];

/// Built-in Tree-sitter pack for ASP.NET / Blazor Razor templates (`.razor`, `.cshtml`).
///
/// Parses HTML markup via bounded included ranges while injecting `@code { ... }`,
/// `@functions { ... }`, `@{ ... }` blocks into `lang-csharp`, highlighting Razor directives
/// (`@page`, `@using`, `@inject`, `@model`, etc.) and `@* ... *@` comments, and delegating
/// `<script>` / `<style>` elements to their registered sub-language packs.
#[derive(Debug, Default, Clone, Copy)]
pub struct RazorLanguage;

impl LanguageSupport for RazorLanguage {
    fn id(&self) -> &'static str {
        "razor"
    }

    fn display_name(&self) -> &'static str {
        "Razor / CSHTML"
    }

    fn tier(&self) -> LanguageTier {
        LanguageTier::StructuredData
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["razor", "cshtml"]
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
