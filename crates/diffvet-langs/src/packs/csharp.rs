//! C# (`lang-csharp`) Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityLevel, VisibilityModel};

const SEMANTIC_QUERY: &str = include_str!("../../queries/csharp/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/csharp/symbols.scm");
const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/csharp/highlights.scm");

/// Built-in Tree-sitter language pack for C# (`.cs`).
#[derive(Debug, Default, Clone, Copy)]
pub struct CSharpLanguage;

impl LanguageSupport for CSharpLanguage {
    fn id(&self) -> &'static str {
        "csharp"
    }

    fn display_name(&self) -> &'static str {
        "C#"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["cs"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_c_sharp::LANGUAGE)
    }

    fn queries(&self) -> QueryPack {
        QueryPack::new(SEMANTIC_QUERY, SYMBOLS_QUERY).with_highlights(HIGHLIGHTS_QUERY)
    }

    fn semantics(&self) -> LanguageSemantics {
        LanguageSemantics {
            visibility_model: VisibilityModel::ModifierBased {
                default_top_level: VisibilityLevel::Internal,
                default_member: VisibilityLevel::Private,
            },
            broad_catch_types: &["Exception", "System.Exception", "global::System.Exception"],
            noop_statement_kinds: &["empty_statement"],
            import_node_kinds: &["using_directive"],
            has_cfg_test_modules: false,
            normalize_optional_braces: true,
            normalize_redundant_parens: true,
            ..LanguageSemantics::default()
        }
    }
}
