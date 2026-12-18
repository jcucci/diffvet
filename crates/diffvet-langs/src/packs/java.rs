//! Java (`lang-java`) Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityLevel, VisibilityModel};

const SEMANTIC_QUERY: &str = include_str!("../../queries/java/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/java/symbols.scm");
const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/java/highlights.scm");

/// Built-in Tree-sitter language pack for Java (`.java`).
#[derive(Debug, Default, Clone, Copy)]
pub struct JavaLanguage;

impl LanguageSupport for JavaLanguage {
    fn id(&self) -> &'static str {
        "java"
    }

    fn display_name(&self) -> &'static str {
        "Java"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["java"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_java::LANGUAGE)
    }

    fn queries(&self) -> QueryPack {
        QueryPack::new(SEMANTIC_QUERY, SYMBOLS_QUERY).with_highlights(HIGHLIGHTS_QUERY)
    }

    fn semantics(&self) -> LanguageSemantics {
        LanguageSemantics {
            visibility_model: VisibilityModel::ModifierBased {
                default_top_level: VisibilityLevel::Internal,
                default_member: VisibilityLevel::Internal,
            },
            broad_catch_types: &[
                "Exception",
                "Throwable",
                "RuntimeException",
                "java.lang.Exception",
                "java.lang.Throwable",
                "java.lang.RuntimeException",
            ],
            noop_statement_kinds: &["empty_statement"],
            import_node_kinds: &["import_declaration"],
            ..LanguageSemantics::default()
        }
    }
}
