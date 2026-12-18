//! Go (`lang-go`) Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityModel};

const SEMANTIC_QUERY: &str = include_str!("../../queries/go/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/go/symbols.scm");
const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/go/highlights.scm");

/// Built-in Tree-sitter language pack for Go (`.go`).
#[derive(Debug, Default, Clone, Copy)]
pub struct GoLanguage;

impl LanguageSupport for GoLanguage {
    fn id(&self) -> &'static str {
        "go"
    }

    fn display_name(&self) -> &'static str {
        "Go"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["go"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_go::LANGUAGE)
    }

    fn queries(&self) -> QueryPack {
        QueryPack::new(SEMANTIC_QUERY, SYMBOLS_QUERY).with_highlights(HIGHLIGHTS_QUERY)
    }

    fn semantics(&self) -> LanguageSemantics {
        LanguageSemantics {
            visibility_model: VisibilityModel::UppercaseIdentifier,
            broad_catch_types: &[],
            noop_statement_kinds: &["empty_statement"],
            import_node_kinds: &["import_declaration"],
            has_cfg_test_modules: false,
            normalize_redundant_parens: true,
            ..LanguageSemantics::default()
        }
    }
}
