//! Markdown (`.md`, `.markdown`) language pack with lightweight `CommonMark` fenced code block
//! extraction and dynamic sub-language dispatch across all registered language packs.

use tree_sitter::Language;

use crate::embedded::SubLanguageSpec;
use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, LanguageTier};

const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/html/highlights.scm");
const SUB_LANGUAGES: &[SubLanguageSpec] = &[SubLanguageSpec::MarkdownFences];

/// Built-in pack for Markdown documents (`.md`, `.markdown`).
///
/// Uses a zero-dependency `CommonMark` fenced code block extractor (staying strictly MSRV 1.85 and
/// `tree-sitter 0.26` compatible without pulling in dual-grammar external Markdown C parsers) to
/// dispatch fenced code blocks by info string to any matching registered pack while highlighting
/// Markdown headings, fences, inline code spans, blockquotes, and HTML comments.
#[derive(Debug, Default, Clone, Copy)]
pub struct MarkdownLanguage;

impl LanguageSupport for MarkdownLanguage {
    fn id(&self) -> &'static str {
        "markdown"
    }

    fn display_name(&self) -> &'static str {
        "Markdown"
    }

    fn tier(&self) -> LanguageTier {
        LanguageTier::StructuredData
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["md", "markdown"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_html::LANGUAGE)
    }

    fn queries(&self) -> QueryPack {
        QueryPack::structured_data(HIGHLIGHTS_QUERY)
    }

    fn semantics(&self) -> LanguageSemantics {
        LanguageSemantics::structured_data()
    }

    fn sub_languages(&self) -> &'static [SubLanguageSpec] {
        SUB_LANGUAGES
    }
}
