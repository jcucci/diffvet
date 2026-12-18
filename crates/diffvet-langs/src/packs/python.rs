//! Python (`lang-python`) Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityModel};

const SEMANTIC_QUERY: &str = include_str!("../../queries/python/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/python/symbols.scm");
const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/python/highlights.scm");

/// Built-in Tree-sitter language pack for Python (`.py`, `.pyi`).
#[derive(Debug, Default, Clone, Copy)]
pub struct PythonLanguage;

impl LanguageSupport for PythonLanguage {
    fn id(&self) -> &'static str {
        "python"
    }

    fn display_name(&self) -> &'static str {
        "Python"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["py", "pyi"]
    }

    fn shebang_interpreters(&self) -> &'static [&'static str] {
        &["python", "python3", "python2"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_python::LANGUAGE)
    }

    fn queries(&self) -> QueryPack {
        QueryPack::new(SEMANTIC_QUERY, SYMBOLS_QUERY).with_highlights(HIGHLIGHTS_QUERY)
    }

    fn semantics(&self) -> LanguageSemantics {
        LanguageSemantics {
            visibility_model: VisibilityModel::LeadingUnderscorePrivate,
            broad_catch_types: &["Exception", "BaseException"],
            noop_statement_kinds: &["pass_statement", "ellipsis"],
            import_node_kinds: &[
                "import_statement",
                "import_from_statement",
                "future_import_statement",
            ],
            has_cfg_test_modules: false,
            normalize_string_quotes: true,
            normalize_redundant_parens: true,
            ..LanguageSemantics::default()
        }
    }
}
