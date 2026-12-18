//! Elixir (`lang-elixir`) Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityLevel, VisibilityModel};

const SEMANTIC_QUERY: &str = include_str!("../../queries/elixir/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/elixir/symbols.scm");
const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/elixir/highlights.scm");

/// Built-in Tree-sitter language pack for Elixir (`.ex`, `.exs`).
#[derive(Debug, Default, Clone, Copy)]
pub struct ElixirLanguage;

impl LanguageSupport for ElixirLanguage {
    fn id(&self) -> &'static str {
        "elixir"
    }

    fn display_name(&self) -> &'static str {
        "Elixir"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["ex", "exs"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_elixir::LANGUAGE)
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
            broad_catch_types: &["RuntimeError", "Exception", "ErlangError"],
            noop_statement_kinds: &[],
            import_node_kinds: &[],
            ..LanguageSemantics::default()
        }
    }
}
