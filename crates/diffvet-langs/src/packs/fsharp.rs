//! F# (`lang-fsharp`) multi-dialect Tree-sitter language pack (`.fs`, `.fsx`, `.fsi`).

use std::path::Path;

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityLevel, VisibilityModel};

const FSHARP_SEMANTIC_QUERY: &str = include_str!("../../queries/fsharp/semantic.scm");
const FSHARP_SYMBOLS_QUERY: &str = include_str!("../../queries/fsharp/symbols.scm");
const FSHARP_HIGHLIGHTS_QUERY: &str = include_str!("../../queries/fsharp/highlights.scm");

const SIGNATURE_SEMANTIC_QUERY: &str = include_str!("../../queries/fsharp_signature/semantic.scm");
const SIGNATURE_SYMBOLS_QUERY: &str = include_str!("../../queries/fsharp_signature/symbols.scm");
const SIGNATURE_HIGHLIGHTS_QUERY: &str =
    include_str!("../../queries/fsharp_signature/highlights.scm");

const SIGNATURE_DIALECT_OVERRIDES: &[(usize, QueryPack)] = &[(
    1,
    QueryPack::new(SIGNATURE_SEMANTIC_QUERY, SIGNATURE_SYMBOLS_QUERY)
        .with_highlights(SIGNATURE_HIGHLIGHTS_QUERY),
)];

/// Built-in multi-dialect Tree-sitter language pack for F# (`.fs`, `.fsi`, `.fsx`).
///
/// Uses `tree_sitter_fsharp::LANGUAGE_FSHARP` for implementation and script files (`.fs`, `.fsx`)
/// and `tree_sitter_fsharp::LANGUAGE_SIGNATURE` for signature files (`.fsi`).
#[derive(Debug, Default, Clone, Copy)]
pub struct FSharpLanguage;

impl LanguageSupport for FSharpLanguage {
    fn id(&self) -> &'static str {
        "fsharp"
    }

    fn display_name(&self) -> &'static str {
        "F#"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["fs", "fsi", "fsx"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_fsharp::LANGUAGE_FSHARP)
    }

    fn language_for_path(&self, path: &Path) -> Language {
        let is_signature = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("fsi"));

        if is_signature {
            Language::new(tree_sitter_fsharp::LANGUAGE_SIGNATURE)
        } else {
            self.language()
        }
    }

    fn all_languages(&self) -> Vec<Language> {
        vec![
            Language::new(tree_sitter_fsharp::LANGUAGE_FSHARP),
            Language::new(tree_sitter_fsharp::LANGUAGE_SIGNATURE),
        ]
    }

    fn queries(&self) -> QueryPack {
        QueryPack::new(FSHARP_SEMANTIC_QUERY, FSHARP_SYMBOLS_QUERY)
            .with_highlights(FSHARP_HIGHLIGHTS_QUERY)
            .with_dialect_overrides(SIGNATURE_DIALECT_OVERRIDES)
    }

    fn semantics(&self) -> LanguageSemantics {
        LanguageSemantics {
            visibility_model: VisibilityModel::ModifierBased {
                default_top_level: VisibilityLevel::Public,
                default_member: VisibilityLevel::Public,
            },
            broad_catch_types: &[
                "Exception",
                "System.Exception",
                "exn",
                "obj",
                "System.Object",
            ],
            noop_statement_kinds: &["unit"],
            import_node_kinds: &["import_decl"],
            ..LanguageSemantics::default()
        }
    }
}
