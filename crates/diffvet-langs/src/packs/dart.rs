//! Dart (`lang-dart`) Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityModel};

const SEMANTIC_QUERY: &str = include_str!("../../queries/dart/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/dart/symbols.scm");
const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/dart/highlights.scm");

/// Built-in Tree-sitter language pack for Dart (`.dart`).
#[derive(Debug, Default, Clone, Copy)]
pub struct DartLanguage;

impl LanguageSupport for DartLanguage {
    fn id(&self) -> &'static str {
        "dart"
    }

    fn display_name(&self) -> &'static str {
        "Dart"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["dart"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_dart::LANGUAGE)
    }

    fn queries(&self) -> QueryPack {
        QueryPack::new(SEMANTIC_QUERY, SYMBOLS_QUERY).with_highlights(HIGHLIGHTS_QUERY)
    }

    fn semantics(&self) -> LanguageSemantics {
        LanguageSemantics {
            visibility_model: VisibilityModel::LeadingUnderscorePrivate,
            broad_catch_types: &["Object", "Exception", "Error"],
            noop_statement_kinds: &["empty_statement"],
            import_node_kinds: &["library_import"],
            normalize_optional_braces: true,
            normalize_string_quotes: true,
            normalize_redundant_parens: true,
            ..LanguageSemantics::default()
        }
    }
}
