//! Ruby (`lang-ruby`) Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityLevel, VisibilityModel};

const SEMANTIC_QUERY: &str = include_str!("../../queries/ruby/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/ruby/symbols.scm");
const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/ruby/highlights.scm");

/// Built-in Tree-sitter language pack for Ruby (`.rb`, `.rake`, `Gemfile`, `Rakefile`,
/// plus `ruby` shebangs).
#[derive(Debug, Default, Clone, Copy)]
pub struct RubyLanguage;

impl LanguageSupport for RubyLanguage {
    fn id(&self) -> &'static str {
        "ruby"
    }

    fn display_name(&self) -> &'static str {
        "Ruby"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["rb", "rake"]
    }

    fn filenames(&self) -> &'static [&'static str] {
        &["Gemfile", "Rakefile"]
    }

    fn shebang_interpreters(&self) -> &'static [&'static str] {
        &["ruby"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_ruby::LANGUAGE)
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
                "StandardError",
                "Exception",
                "::StandardError",
                "::Exception",
            ],
            noop_statement_kinds: &["empty_statement"],
            import_node_kinds: &[],
            ..LanguageSemantics::default()
        }
    }
}
