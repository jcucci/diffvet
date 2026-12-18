//! Scala (`lang-scala`) Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityLevel, VisibilityModel};

const SEMANTIC_QUERY: &str = include_str!("../../queries/scala/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/scala/symbols.scm");
const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/scala/highlights.scm");

/// Built-in Tree-sitter language pack for Scala 2 & 3 (`.scala`, `.sc`, `.sbt`).
#[derive(Debug, Default, Clone, Copy)]
pub struct ScalaLanguage;

impl LanguageSupport for ScalaLanguage {
    fn id(&self) -> &'static str {
        "scala"
    }

    fn display_name(&self) -> &'static str {
        "Scala"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["scala", "sc", "sbt"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_scala::LANGUAGE)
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
                "Throwable",
                "Exception",
                "RuntimeException",
                "NonFatal",
                "scala.Throwable",
                "scala.Exception",
                "java.lang.Throwable",
                "java.lang.Exception",
            ],
            noop_statement_kinds: &["unit"],
            import_node_kinds: &["import_declaration"],
            normalize_optional_semicolons: true,
            ..LanguageSemantics::default()
        }
    }
}
