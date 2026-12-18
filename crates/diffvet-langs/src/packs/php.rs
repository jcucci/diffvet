//! PHP (`lang-php`) Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityLevel, VisibilityModel};

const SEMANTIC_QUERY: &str = include_str!("../../queries/php/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/php/symbols.scm");
const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/php/highlights.scm");

/// Built-in Tree-sitter language pack for PHP (`.php`, plus `php` shebangs).
#[derive(Debug, Default, Clone, Copy)]
pub struct PhpLanguage;

impl LanguageSupport for PhpLanguage {
    fn id(&self) -> &'static str {
        "php"
    }

    fn display_name(&self) -> &'static str {
        "PHP"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["php"]
    }

    fn shebang_interpreters(&self) -> &'static [&'static str] {
        &["php"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_php::LANGUAGE_PHP)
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
            broad_catch_types: &["Throwable", "Exception", "\\Throwable", "\\Exception"],
            noop_statement_kinds: &["empty_statement"],
            import_node_kinds: &["namespace_use_declaration"],
            ..LanguageSemantics::default()
        }
    }
}
