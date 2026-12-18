//! Lua (`lang-lua`) Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityLevel, VisibilityModel};

const SEMANTIC_QUERY: &str = include_str!("../../queries/lua/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/lua/symbols.scm");
const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/lua/highlights.scm");

/// Built-in Tree-sitter language pack for Lua (`.lua`, `lua`/`luajit` shebangs).
#[derive(Debug, Default, Clone, Copy)]
pub struct LuaLanguage;

impl LanguageSupport for LuaLanguage {
    fn id(&self) -> &'static str {
        "lua"
    }

    fn display_name(&self) -> &'static str {
        "Lua"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["lua"]
    }

    fn shebang_interpreters(&self) -> &'static [&'static str] {
        &["lua", "luajit"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_lua::LANGUAGE)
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
            broad_catch_types: &[],
            noop_statement_kinds: &["empty_statement"],
            import_node_kinds: &[],
            normalize_optional_semicolons: true,
            normalize_string_quotes: true,
            normalize_redundant_parens: true,
            ..LanguageSemantics::default()
        }
    }
}
