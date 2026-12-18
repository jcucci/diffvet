//! Bash / Shell (`lang-bash`) Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityModel};

const SEMANTIC_QUERY: &str = include_str!("../../queries/bash/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/bash/symbols.scm");
const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/bash/highlights.scm");

/// Built-in Tree-sitter programming language pack for Bash / Shell (`.sh`, `.bash`, `.zsh`,
/// plus `sh`, `bash`, and `zsh` shebangs).
#[derive(Debug, Default, Clone, Copy)]
pub struct BashLanguage;

impl LanguageSupport for BashLanguage {
    fn id(&self) -> &'static str {
        "bash"
    }

    fn display_name(&self) -> &'static str {
        "Bash / Shell"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["sh", "bash", "zsh"]
    }

    fn shebang_interpreters(&self) -> &'static [&'static str] {
        &["sh", "bash", "zsh"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_bash::LANGUAGE)
    }

    fn queries(&self) -> QueryPack {
        QueryPack::new(SEMANTIC_QUERY, SYMBOLS_QUERY).with_highlights(HIGHLIGHTS_QUERY)
    }

    fn semantics(&self) -> LanguageSemantics {
        LanguageSemantics {
            visibility_model: VisibilityModel::LeadingUnderscorePrivate,
            broad_catch_types: &[],
            noop_statement_kinds: &[],
            import_node_kinds: &[],
            has_cfg_test_modules: false,
            ..LanguageSemantics::default()
        }
    }
}
