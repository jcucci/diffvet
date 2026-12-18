//! Rust (`lang-rust`) Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityLevel, VisibilityModel};

const SEMANTIC_QUERY: &str = include_str!("../../queries/rust/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/rust/symbols.scm");
const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/rust/highlights.scm");

/// Built-in Tree-sitter language pack for Rust (`.rs`).
#[derive(Debug, Default, Clone, Copy)]
pub struct RustLanguage;

impl LanguageSupport for RustLanguage {
    fn id(&self) -> &'static str {
        "rust"
    }

    fn display_name(&self) -> &'static str {
        "Rust"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["rs"]
    }

    fn shebang_interpreters(&self) -> &'static [&'static str] {
        &["rust-script"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_rust::LANGUAGE)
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
            broad_catch_types: &[],
            noop_statement_kinds: &["empty_statement"],
            import_node_kinds: &["use_declaration"],
            has_cfg_test_modules: true,
            normalize_redundant_parens: true,
            ..LanguageSemantics::default()
        }
    }
}
