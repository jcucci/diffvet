//! C / C++ (`lang-cpp`) multi-dialect Tree-sitter language pack.

use std::path::Path;

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityLevel, VisibilityModel};

const CPP_SEMANTIC_QUERY: &str = include_str!("../../queries/cpp/semantic.scm");
const CPP_SYMBOLS_QUERY: &str = include_str!("../../queries/cpp/symbols.scm");
const CPP_HIGHLIGHTS_QUERY: &str = include_str!("../../queries/cpp/highlights.scm");

const C_SEMANTIC_QUERY: &str = include_str!("../../queries/c/semantic.scm");
const C_SYMBOLS_QUERY: &str = include_str!("../../queries/c/symbols.scm");
const C_HIGHLIGHTS_QUERY: &str = include_str!("../../queries/c/highlights.scm");

const C_DIALECT_OVERRIDES: &[(usize, QueryPack)] = &[(
    1,
    QueryPack::new(C_SEMANTIC_QUERY, C_SYMBOLS_QUERY).with_highlights(C_HIGHLIGHTS_QUERY),
)];

/// Built-in multi-dialect Tree-sitter language pack for C and C++
/// (`.c`, `.h`, `.cc`, `.cpp`, `.cxx`, `.hpp`, `.hh`, `.hxx`).
///
/// Uses `tree-sitter-c` for `.c` source files and `tree-sitter-cpp` for C++ sources and shared
/// headers (`.h`, `.hh`, `.hpp`, `.hxx`, `.cc`, `.cpp`, `.cxx`).
#[derive(Debug, Default, Clone, Copy)]
pub struct CppLanguage;

impl LanguageSupport for CppLanguage {
    fn id(&self) -> &'static str {
        "cpp"
    }

    fn display_name(&self) -> &'static str {
        "C / C++"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["c", "h", "cc", "cpp", "cxx", "hpp", "hh", "hxx"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_cpp::LANGUAGE)
    }

    fn language_for_path(&self, path: &Path) -> Language {
        let is_c_source = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("c"));

        if is_c_source {
            Language::new(tree_sitter_c::LANGUAGE)
        } else {
            self.language()
        }
    }

    fn all_languages(&self) -> Vec<Language> {
        vec![
            Language::new(tree_sitter_cpp::LANGUAGE),
            Language::new(tree_sitter_c::LANGUAGE),
        ]
    }

    fn queries(&self) -> QueryPack {
        QueryPack::new(CPP_SEMANTIC_QUERY, CPP_SYMBOLS_QUERY)
            .with_highlights(CPP_HIGHLIGHTS_QUERY)
            .with_dialect_overrides(C_DIALECT_OVERRIDES)
    }

    fn semantics(&self) -> LanguageSemantics {
        LanguageSemantics {
            visibility_model: VisibilityModel::ModifierBased {
                default_top_level: VisibilityLevel::Public,
                default_member: VisibilityLevel::Private,
            },
            broad_catch_types: &["std::exception", "exception", "::std::exception"],
            noop_statement_kinds: &[],
            import_node_kinds: &["preproc_include", "using_declaration"],
            ..LanguageSemantics::default()
        }
    }
}
