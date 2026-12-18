//! User-defined Tree-sitter `.scm` query compilation and `@match` capture execution.
//!
//! Custom smell rules configured in `.diffvet.toml` or `~/.config/diffvet/config.toml`
//! compile their `.scm` queries against every grammar dialect of each targeted language pack
//! (for example, both TypeScript and TSX dialects for `"typescript"`) and emit deduplicated
//! [`CustomQueryMatch`] spans for every `@match` capture.

use std::collections::HashSet;
use std::fmt;

use tree_sitter::{Language, Query, QueryCursor, StreamingIterator};

use crate::analysis::{ParsedFile, TextSpan};
use crate::error::{LangError, Result};
use crate::registry::LanguageRegistry;

/// Required Tree-sitter capture name for custom smell rule queries (`@match`).
pub const CUSTOM_RULE_CAPTURE_NAME: &str = "match";

/// Upper bound on concurrent in-progress Tree-sitter query matches to prevent pathological
/// queries in repository `.diffvet.toml` files from stalling analysis.
pub const DEFAULT_CUSTOM_QUERY_MATCH_LIMIT: u32 = 4_096;

/// Maximum number of deduplicated `@match` captures returned per custom query per file.
pub const MAX_CUSTOM_QUERY_MATCHES_PER_FILE: usize = 512;

/// A single `@match` capture produced by executing a [`CompiledCustomQuery`] against a
/// [`ParsedFile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomQueryMatch {
    /// 1-based line/column and byte span of the captured `@match` AST node.
    pub span: TextSpan,
    /// Grammar-specific Tree-sitter node kind (e.g., `"invocation_expression"`, `"call_expression"`).
    pub node_kind: &'static str,
}

impl CustomQueryMatch {
    /// Slices the matched source substring from the parsed source buffer.
    #[must_use]
    pub fn text<'a>(&self, source: &'a str) -> Option<&'a str> {
        self.span.slice(source)
    }
}

struct CompiledDialectQuery {
    language: Language,
    query: Query,
    match_capture_index: u32,
}

impl fmt::Debug for CompiledDialectQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompiledDialectQuery")
            .field("abi_version", &self.language.abi_version())
            .field("match_capture_index", &self.match_capture_index)
            .finish_non_exhaustive()
    }
}

/// Precompiled custom Tree-sitter `.scm` query validated against every grammar dialect of a
/// single registered language pack.
#[derive(Debug)]
pub struct CompiledCustomQuery {
    language_id: &'static str,
    dialects: Vec<CompiledDialectQuery>,
}

impl CompiledCustomQuery {
    /// Compiles and validates `query_source` against every grammar dialect registered for
    /// `language_id` in `registry`.
    ///
    /// Queries must be syntactically valid for every dialect of the language pack and must
    /// define at least one `@match` capture.
    ///
    /// # Errors
    ///
    /// Returns [`LangError::UnsupportedLanguage`] if `language_id` is not registered in
    /// `registry`, or [`LangError::QueryCompile`] if `query_source` fails Tree-sitter query
    /// compilation or omits the required `@match` capture.
    pub fn compile(
        registry: &LanguageRegistry,
        language_id: &str,
        query_source: &str,
    ) -> Result<Self> {
        let Some(support) = registry.get(language_id) else {
            return Err(LangError::UnsupportedLanguage {
                identifier: language_id.to_owned(),
            });
        };

        let canonical_id = support.id();
        let trimmed = query_source.trim();
        if trimmed.is_empty() {
            return Err(LangError::QueryCompile {
                language_id: canonical_id,
                query_name: "custom",
                message: "custom Tree-sitter query cannot be empty".to_owned(),
            });
        }

        let primary_language = support.language();
        let mut languages = Vec::new();
        for language in support.all_languages() {
            if !languages.contains(&language) {
                languages.push(language);
            }
        }
        if !languages.contains(&primary_language) {
            languages.push(primary_language);
        }

        let mut dialects = Vec::with_capacity(languages.len());
        for language in languages {
            let query = Query::new(&language, trimmed).map_err(|err| LangError::QueryCompile {
                language_id: canonical_id,
                query_name: "custom",
                message: err.to_string(),
            })?;

            let Some(match_capture_index) = query.capture_index_for_name(CUSTOM_RULE_CAPTURE_NAME)
            else {
                return Err(LangError::QueryCompile {
                    language_id: canonical_id,
                    query_name: "custom",
                    message: format!(
                        "custom Tree-sitter query must define at least one `@{CUSTOM_RULE_CAPTURE_NAME}` capture"
                    ),
                });
            };

            dialects.push(CompiledDialectQuery {
                language,
                query,
                match_capture_index,
            });
        }

        Ok(Self {
            language_id: canonical_id,
            dialects,
        })
    }

    /// Returns the canonical language pack identifier this query was compiled for.
    #[must_use]
    pub const fn language_id(&self) -> &'static str {
        self.language_id
    }

    /// Executes this custom query against `parsed` and returns all deduplicated `@match`
    /// captures sorted deterministically by source offset.
    ///
    /// Returns an empty vector if `parsed` belongs to a different language pack or dialect.
    #[must_use]
    pub fn execute(&self, parsed: &ParsedFile<'_>) -> Vec<CustomQueryMatch> {
        if parsed.language_id() != self.language_id {
            return Vec::new();
        }

        let parsed_language = parsed.tree().language();
        let Some(dialect) = self
            .dialects
            .iter()
            .find(|dialect| dialect.language == *parsed_language)
        else {
            return Vec::new();
        };

        let mut cursor = QueryCursor::new();
        cursor.set_match_limit(DEFAULT_CUSTOM_QUERY_MATCH_LIMIT);
        let source = parsed.source();
        let source_bytes = source.as_bytes();
        let mut results = Vec::new();
        let mut seen_spans: HashSet<(usize, usize)> = HashSet::new();

        let mut matches = cursor.matches(&dialect.query, parsed.root_node(), source_bytes);
        'outer: while let Some(query_match) = matches.next() {
            for capture in query_match.captures {
                if capture.index != dialect.match_capture_index {
                    continue;
                }
                let span = TextSpan::from_node_in_source(capture.node, source);
                if !seen_spans.insert((span.start_byte, span.end_byte)) {
                    continue;
                }
                results.push(CustomQueryMatch {
                    span,
                    node_kind: capture.node.kind(),
                });
                if results.len() >= MAX_CUSTOM_QUERY_MATCHES_PER_FILE {
                    break 'outer;
                }
            }
        }

        results.sort_by_key(|item| (item.span.start_byte, item.span.end_byte));
        results
    }
}

/// Convenience helper compiling `query_source` for `language_id` using `registry`.
///
/// # Errors
///
/// Returns [`LangError::UnsupportedLanguage`] or [`LangError::QueryCompile`] if compilation fails.
pub fn compile_custom_query(
    registry: &LanguageRegistry,
    language_id: &str,
    query_source: &str,
) -> Result<CompiledCustomQuery> {
    CompiledCustomQuery::compile(registry, language_id, query_source)
}

#[cfg(test)]
mod tests {
    #[cfg(any(
        feature = "lang-rust",
        feature = "lang-typescript",
        feature = "lang-csharp"
    ))]
    use std::path::Path;

    use crate::{LangError, LanguageRegistry};

    #[cfg(feature = "lang-rust")]
    use super::CompiledCustomQuery;
    use super::compile_custom_query;

    #[test]
    fn rejects_unknown_language_and_invalid_queries() {
        let registry = LanguageRegistry::with_defaults().expect("default registry");

        let unknown = compile_custom_query(&registry, "cobol", "(identifier) @match");
        assert!(matches!(
            unknown,
            Err(LangError::UnsupportedLanguage { .. })
        ));

        #[cfg(feature = "lang-rust")]
        {
            let empty = compile_custom_query(&registry, "rust", "   ");
            assert!(matches!(empty, Err(LangError::QueryCompile { .. })));

            let syntax_err = compile_custom_query(&registry, "rust", "(not_a_real_node @match");
            assert!(matches!(syntax_err, Err(LangError::QueryCompile { .. })));

            let missing_match = compile_custom_query(&registry, "rust", "(call_expression) @other");
            match missing_match {
                Err(LangError::QueryCompile { message, .. }) => {
                    assert!(
                        message.contains("@match"),
                        "expected @match diagnostic, got: {message}"
                    );
                }
                other => panic!("expected QueryCompile for missing @match, got: {other:?}"),
            }
        }
    }

    #[cfg(feature = "lang-rust")]
    #[test]
    fn executes_rust_custom_query_with_predicates() {
        let registry = LanguageRegistry::with_defaults().expect("default registry");
        let query = CompiledCustomQuery::compile(
            &registry,
            "rust",
            r#"
            (call_expression
              function: (field_expression
                field: (field_identifier) @_method)
              (#eq? @_method "unwrap")) @match
            "#,
        )
        .expect("compile rust query");

        let source =
            "fn main() {\n    let a = Some(1).unwrap();\n    let b = Some(2).unwrap_or(0);\n}\n";
        let parsed = registry
            .parse_for_path(Path::new("src/main.rs"), source)
            .expect("parse")
            .expect("rust pack");

        let matches = query.execute(&parsed);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].span.start_line, 2);
        assert_eq!(matches[0].span.end_line, 2);
        assert_eq!(matches[0].node_kind, "call_expression");
        assert_eq!(matches[0].text(source), Some("Some(1).unwrap()"));
    }

    #[cfg(feature = "lang-typescript")]
    #[test]
    fn executes_typescript_custom_query_across_ts_and_tsx_dialects() {
        let registry = LanguageRegistry::with_defaults().expect("default registry");
        let query = compile_custom_query(
            &registry,
            "typescript",
            r#"
            (call_expression
              function: (member_expression
                property: (property_identifier) @_fn)
              (#match? @_fn "^executeRaw$")) @match
            "#,
        )
        .expect("compile ts query");

        let module_source =
            "export function run(db: any) {\n  return db.executeRaw('SELECT 1');\n}\n";
        let module_parsed = registry
            .parse_for_path(Path::new("src/repo.ts"), module_source)
            .expect("parse ts")
            .expect("ts pack");
        let module_matches = query.execute(&module_parsed);
        assert_eq!(module_matches.len(), 1);
        assert_eq!(module_matches[0].span.start_line, 2);

        let component_source = "export function View({ db }: any) {\n  db.executeRaw('SELECT 2');\n  return <div />;\n}\n";
        let component_parsed = registry
            .parse_for_path(Path::new("src/View.tsx"), component_source)
            .expect("parse tsx")
            .expect("tsx pack");
        let component_matches = query.execute(&component_parsed);
        assert_eq!(component_matches.len(), 1);
        assert_eq!(component_matches[0].span.start_line, 2);
    }

    #[cfg(feature = "lang-csharp")]
    #[test]
    fn executes_csharp_custom_query() {
        let registry = LanguageRegistry::with_defaults().expect("default registry");
        let query = compile_custom_query(
            &registry,
            "csharp",
            r#"
            (invocation_expression
              function: (member_access_expression
                name: (identifier) @_method)
              (#eq? @_method "FromSqlRaw")) @match
            "#,
        )
        .expect("compile csharp query");

        let cs_src =
            "class Repo {\n  void Load(Db db) {\n    db.FromSqlRaw(\"SELECT *\");\n  }\n}\n";
        let cs_parsed = registry
            .parse_for_path(Path::new("src/Repo.cs"), cs_src)
            .expect("parse cs")
            .expect("cs pack");
        let matches = query.execute(&cs_parsed);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].span.start_line, 3);
        assert_eq!(matches[0].node_kind, "invocation_expression");
    }

    #[cfg(feature = "lang-rust")]
    #[test]
    fn bounds_matches_per_file_for_overly_broad_custom_queries() {
        use std::fmt::Write as _;

        let registry = LanguageRegistry::with_defaults().expect("default registry");
        let query = compile_custom_query(&registry, "rust", "(identifier) @match")
            .expect("compile broad query");

        let mut source = String::from("fn huge() {\n");
        for idx in 0..700 {
            let _ = writeln!(source, "    let var_{idx} = {idx};");
        }
        source.push_str("}\n");

        let parsed = registry
            .parse_for_path(Path::new("src/huge.rs"), &source)
            .expect("parse")
            .expect("rust pack");

        let matches = query.execute(&parsed);
        assert_eq!(matches.len(), super::MAX_CUSTOM_QUERY_MATCHES_PER_FILE);
    }
}
