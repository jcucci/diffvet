//! Swift (`lang-swift`) Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityLevel, VisibilityModel};

const SEMANTIC_QUERY: &str = include_str!("../../queries/swift/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/swift/symbols.scm");
const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/swift/highlights.scm");

/// Built-in Tree-sitter language pack for Swift (`.swift`).
#[derive(Debug, Default, Clone, Copy)]
pub struct SwiftLanguage;

impl LanguageSupport for SwiftLanguage {
    fn id(&self) -> &'static str {
        "swift"
    }

    fn display_name(&self) -> &'static str {
        "Swift"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["swift"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_swift::LANGUAGE)
    }

    fn queries(&self) -> QueryPack {
        QueryPack::new(SEMANTIC_QUERY, SYMBOLS_QUERY).with_highlights(HIGHLIGHTS_QUERY)
    }

    fn semantics(&self) -> LanguageSemantics {
        LanguageSemantics {
            visibility_model: VisibilityModel::ModifierBased {
                default_top_level: VisibilityLevel::Internal,
                default_member: VisibilityLevel::Internal,
            },
            broad_catch_types: &["Error", "Swift.Error", "NSError"],
            noop_statement_kinds: &[],
            import_node_kinds: &["import_declaration"],
            ..LanguageSemantics::default()
        }
    }
}
