//! TypeScript / TSX / JavaScript (`lang-typescript`) Tree-sitter language pack.

use std::path::Path;

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityModel};

const SEMANTIC_QUERY: &str = include_str!("../../queries/typescript/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/typescript/symbols.scm");
const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/typescript/highlights.scm");

/// Built-in Tree-sitter language pack for TypeScript, TSX, JavaScript, and JSX.
///
/// Uses the `LANGUAGE_TYPESCRIPT` grammar for `.ts`/`.mts`/`.cts` files and `LANGUAGE_TSX`
/// for `.tsx`/`.jsx`/`.js`/`.mjs`/`.cjs` files so JSX elements and standard JavaScript both
/// parse cleanly without ambiguity.
#[derive(Debug, Default, Clone, Copy)]
pub struct TypeScriptLanguage;

impl LanguageSupport for TypeScriptLanguage {
    fn id(&self) -> &'static str {
        "typescript"
    }

    fn display_name(&self) -> &'static str {
        "TypeScript / JavaScript"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"]
    }

    fn shebang_interpreters(&self) -> &'static [&'static str] {
        &["node", "nodejs", "deno", "bun", "ts-node", "tsx"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_typescript::LANGUAGE_TYPESCRIPT)
    }

    fn language_for_path(&self, path: &Path) -> Language {
        let is_tsx_dialect = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ext.eq_ignore_ascii_case("tsx")
                    || ext.eq_ignore_ascii_case("jsx")
                    || ext.eq_ignore_ascii_case("js")
                    || ext.eq_ignore_ascii_case("mjs")
                    || ext.eq_ignore_ascii_case("cjs")
            });

        if is_tsx_dialect {
            Language::new(tree_sitter_typescript::LANGUAGE_TSX)
        } else {
            self.language()
        }
    }

    fn all_languages(&self) -> Vec<Language> {
        vec![
            Language::new(tree_sitter_typescript::LANGUAGE_TYPESCRIPT),
            Language::new(tree_sitter_typescript::LANGUAGE_TSX),
        ]
    }

    fn queries(&self) -> QueryPack {
        QueryPack::new(SEMANTIC_QUERY, SYMBOLS_QUERY).with_highlights(HIGHLIGHTS_QUERY)
    }

    fn semantics(&self) -> LanguageSemantics {
        LanguageSemantics {
            visibility_model: VisibilityModel::ExportAndMemberModifiers,
            broad_catch_types: &["Error", "unknown", "any"],
            noop_statement_kinds: &["empty_statement"],
            import_node_kinds: &["import_statement", "import_alias"],
            has_cfg_test_modules: false,
            normalize_optional_braces: true,
            normalize_optional_semicolons: true,
            normalize_string_quotes: true,
            normalize_redundant_parens: true,
            ..LanguageSemantics::default()
        }
    }
}
