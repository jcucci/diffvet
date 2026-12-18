//! Zig (`lang-zig`) Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityLevel, VisibilityModel};

const SEMANTIC_QUERY: &str = include_str!("../../queries/zig/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/zig/symbols.scm");
const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/zig/highlights.scm");

/// Built-in Tree-sitter language pack for Zig (`.zig`).
#[derive(Debug, Default, Clone, Copy)]
pub struct ZigLanguage;

impl LanguageSupport for ZigLanguage {
    fn id(&self) -> &'static str {
        "zig"
    }

    fn display_name(&self) -> &'static str {
        "Zig"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["zig"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_zig::LANGUAGE)
    }

    fn queries(&self) -> QueryPack {
        QueryPack::new(SEMANTIC_QUERY, SYMBOLS_QUERY).with_highlights(HIGHLIGHTS_QUERY)
    }

    fn semantics(&self) -> LanguageSemantics {
        LanguageSemantics {
            visibility_model: VisibilityModel::ModifierBased {
                default_top_level: VisibilityLevel::Private,
                default_member: VisibilityLevel::Private,
            },
            broad_catch_types: &["anyerror"],
            noop_statement_kinds: &[],
            import_node_kinds: &["using_namespace_declaration"],
            normalize_redundant_parens: true,
            ..LanguageSemantics::default()
        }
    }
}
