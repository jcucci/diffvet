//! Kotlin (`lang-kotlin`) Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityLevel, VisibilityModel};

const SEMANTIC_QUERY: &str = include_str!("../../queries/kotlin/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/kotlin/symbols.scm");
const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/kotlin/highlights.scm");

/// Built-in Tree-sitter language pack for Kotlin (`.kt`, `.kts`).
#[derive(Debug, Default, Clone, Copy)]
pub struct KotlinLanguage;

impl LanguageSupport for KotlinLanguage {
    fn id(&self) -> &'static str {
        "kotlin"
    }

    fn display_name(&self) -> &'static str {
        "Kotlin"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["kt", "kts"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_kotlin_ng::LANGUAGE)
    }

    fn queries(&self) -> QueryPack {
        QueryPack::new(SEMANTIC_QUERY, SYMBOLS_QUERY).with_highlights(HIGHLIGHTS_QUERY)
    }

    fn semantics(&self) -> LanguageSemantics {
        LanguageSemantics {
            visibility_model: VisibilityModel::ModifierBased {
                default_top_level: VisibilityLevel::Public,
                default_member: VisibilityLevel::Public,
            },
            broad_catch_types: &[
                "Exception",
                "Throwable",
                "RuntimeException",
                "kotlin.Exception",
                "kotlin.Throwable",
                "java.lang.Exception",
                "java.lang.Throwable",
            ],
            noop_statement_kinds: &[],
            import_node_kinds: &["import"],
            ..LanguageSemantics::default()
        }
    }
}
