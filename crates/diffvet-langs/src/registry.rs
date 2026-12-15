//! Central [`LanguageRegistry`] mapping file paths to Tree-sitter grammars and compiled queries.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::OnceLock;

use tree_sitter::{Language, Parser, Query};

use crate::analysis::{EnclosingSymbol, ParsedFile};
use crate::error::{LangError, Result};
use crate::highlight::HighlightSpan;
use crate::packs;
use crate::support::LanguageSupport;

struct CompiledDialect {
    language: Language,
    semantic_query: Query,
    symbols_query: Query,
    highlights_query: Option<Query>,
}

impl fmt::Debug for CompiledDialect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompiledDialect")
            .field("abi_version", &self.language.abi_version())
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct RegisteredPack {
    support: Box<dyn LanguageSupport>,
    dialects: Vec<CompiledDialect>,
}

impl RegisteredPack {
    fn dialect_for(&self, target: &Language) -> Option<&CompiledDialect> {
        self.dialects
            .iter()
            .find(|dialect| &dialect.language == target)
    }
}

/// Registry of Tree-sitter [`LanguageSupport`] packs with precompiled `.scm` queries.
///
/// Lookup resolves exact filenames first, then case-insensitive file extensions. Queries are
/// compiled once at registration time so per-file parsing and analysis stay fast.
#[derive(Debug, Default)]
pub struct LanguageRegistry {
    packs: Vec<RegisteredPack>,
    by_id: HashMap<&'static str, usize>,
    by_extension: HashMap<String, usize>,
    by_filename: HashMap<String, usize>,
}

impl LanguageRegistry {
    /// Creates an empty registry with no language packs registered.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a registry populated with all built-in language packs enabled at compile time.
    ///
    /// # Errors
    ///
    /// Returns [`LangError`] if any built-in `.scm` query fails to compile against its grammar.
    pub fn with_defaults() -> Result<Self> {
        let mut registry = Self::new();
        for pack in packs::builtin_packs() {
            registry.register(pack)?;
        }
        Ok(registry)
    }

    /// Returns a process-wide cached [`LanguageRegistry`] populated with all built-in language
    /// packs so repeated analysis runs avoid recompiling `.scm` queries.
    ///
    /// # Errors
    ///
    /// Returns [`LangError`] if any built-in `.scm` query fails to compile against its grammar.
    pub fn shared_defaults() -> Result<&'static Self> {
        static SHARED: OnceLock<LanguageRegistry> = OnceLock::new();
        if let Some(existing) = SHARED.get() {
            return Ok(existing);
        }
        let built = Self::with_defaults()?;
        Ok(SHARED.get_or_init(|| built))
    }

    /// Registers a [`LanguageSupport`] pack, precompiling and validating its queries against
    /// every grammar dialect returned by [`LanguageSupport::all_languages`] (plus
    /// [`LanguageSupport::language`] if not already included).
    ///
    /// If a newly registered pack claims an extension or exact filename already mapped to an
    /// earlier pack, the later registration takes precedence (last-registered-wins).
    ///
    /// # Errors
    ///
    /// Returns [`LangError::DuplicateLanguageId`] if a pack with the same [`LanguageSupport::id`]
    /// is already registered, or [`LangError::QueryCompile`] if any `.scm` query is invalid.
    pub fn register(&mut self, support: Box<dyn LanguageSupport>) -> Result<()> {
        let id = support.id();
        if self.by_id.contains_key(id) {
            return Err(LangError::DuplicateLanguageId { id });
        }

        let query_pack = support.queries();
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
            let semantic_query = Query::new(&language, query_pack.semantic).map_err(|err| {
                LangError::QueryCompile {
                    language_id: id,
                    query_name: "semantic",
                    message: err.to_string(),
                }
            })?;
            let symbols_query = Query::new(&language, query_pack.symbols).map_err(|err| {
                LangError::QueryCompile {
                    language_id: id,
                    query_name: "symbols",
                    message: err.to_string(),
                }
            })?;
            let highlights_query = match query_pack.highlights {
                Some(src) => {
                    Some(
                        Query::new(&language, src).map_err(|err| LangError::QueryCompile {
                            language_id: id,
                            query_name: "highlights",
                            message: err.to_string(),
                        })?,
                    )
                }
                None => None,
            };

            dialects.push(CompiledDialect {
                language,
                semantic_query,
                symbols_query,
                highlights_query,
            });
        }

        let index = self.packs.len();
        self.by_id.insert(id, index);

        for ext in support.extensions() {
            let normalized = normalize_extension(ext);
            if !normalized.is_empty() {
                self.by_extension.insert(normalized, index);
            }
        }

        for filename in support.filenames() {
            if !filename.is_empty() {
                self.by_filename.insert((*filename).to_owned(), index);
            }
        }

        self.packs.push(RegisteredPack { support, dialects });
        Ok(())
    }

    /// Returns the number of registered language packs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.packs.len()
    }

    /// Returns `true` if no language packs are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.packs.is_empty()
    }

    /// Returns the canonical identifiers of all registered language packs in registration order.
    #[must_use]
    pub fn language_ids(&self) -> Vec<&'static str> {
        self.packs.iter().map(|pack| pack.support.id()).collect()
    }

    /// Looks up a registered language pack by its canonical identifier (e.g., `"rust"`).
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&dyn LanguageSupport> {
        self.by_id
            .get(id)
            .and_then(|&idx| self.packs.get(idx))
            .map(|pack| pack.support.as_ref())
    }

    /// Looks up a registered language pack by file extension (case-insensitive, with or without `.`).
    #[must_use]
    pub fn for_extension(&self, extension: &str) -> Option<&dyn LanguageSupport> {
        let normalized = normalize_extension(extension);
        self.by_extension
            .get(&normalized)
            .and_then(|&idx| self.packs.get(idx))
            .map(|pack| pack.support.as_ref())
    }

    /// Looks up a registered language pack for a file path.
    ///
    /// Exact filename matches take precedence over file extension matches.
    #[must_use]
    pub fn for_path(&self, path: &Path) -> Option<&dyn LanguageSupport> {
        self.resolve_pack_for_path(path)
            .map(|pack| pack.support.as_ref())
    }

    /// Parses `source` using the language pack matching `path`.
    ///
    /// Returns `Ok(None)` when no registered language pack matches `path`.
    ///
    /// # Errors
    ///
    /// Returns [`LangError::GrammarLoad`] or [`LangError::ParseFailed`] if Tree-sitter
    /// fails to initialize the grammar or parse the source text.
    pub fn parse_for_path<'a>(
        &'a self,
        path: &Path,
        source: &'a str,
    ) -> Result<Option<ParsedFile<'a>>> {
        let Some(pack) = self.resolve_pack_for_path(path) else {
            return Ok(None);
        };

        let target_language = pack.support.language_for_path(path);
        let parsed = parse_with_pack(pack, &target_language, source)?;
        Ok(Some(parsed))
    }

    /// Parses `source` using the language pack with canonical identifier `language_id`.
    ///
    /// # Errors
    ///
    /// Returns [`LangError::UnsupportedLanguage`] if `language_id` is not registered, or
    /// [`LangError::GrammarLoad`] / [`LangError::ParseFailed`] on parser failure.
    pub fn parse_with_id<'a>(
        &'a self,
        language_id: &str,
        source: &'a str,
    ) -> Result<ParsedFile<'a>> {
        let Some(pack) = self
            .by_id
            .get(language_id)
            .and_then(|&idx| self.packs.get(idx))
        else {
            return Err(LangError::UnsupportedLanguage {
                identifier: language_id.to_owned(),
            });
        };

        let target_language = pack.support.language();
        parse_with_pack(pack, &target_language, source)
    }

    /// Convenience helper returning all enclosing symbols (innermost to outermost) covering
    /// the 1-based `line` for `path`.
    ///
    /// Returns an empty vector if `path` is not handled by any registered language pack or
    /// if `line` is not inside any function or type scope.
    ///
    /// # Errors
    ///
    /// Returns [`LangError`] if Tree-sitter fails to parse `source`.
    pub fn enclosing_symbols_for_path(
        &self,
        path: &Path,
        source: &str,
        line: u32,
    ) -> Result<Vec<EnclosingSymbol>> {
        let Some(parsed) = self.parse_for_path(path, source)? else {
            return Ok(Vec::new());
        };
        Ok(parsed.enclosing_symbols(line))
    }

    /// Convenience helper returning the innermost enclosing function covering `line` for `path`.
    ///
    /// # Errors
    ///
    /// Returns [`LangError`] if Tree-sitter fails to parse `source`.
    pub fn enclosing_function_for_path(
        &self,
        path: &Path,
        source: &str,
        line: u32,
    ) -> Result<Option<EnclosingSymbol>> {
        let Some(parsed) = self.parse_for_path(path, source)? else {
            return Ok(None);
        };
        Ok(parsed.enclosing_function(line))
    }

    /// Convenience helper returning the innermost enclosing type covering `line` for `path`.
    ///
    /// # Errors
    ///
    /// Returns [`LangError`] if Tree-sitter fails to parse `source`.
    pub fn enclosing_type_for_path(
        &self,
        path: &Path,
        source: &str,
        line: u32,
    ) -> Result<Option<EnclosingSymbol>> {
        let Some(parsed) = self.parse_for_path(path, source)? else {
            return Ok(None);
        };
        Ok(parsed.enclosing_type(line))
    }

    /// Convenience helper returning flat syntax highlight spans for `source` using the language
    /// pack matching `path`.
    ///
    /// Returns an empty vector if no pack matches `path` or if the matching pack does not define
    /// a `highlights.scm` query.
    ///
    /// # Errors
    ///
    /// Returns [`LangError`] if Tree-sitter fails to parse `source`.
    pub fn highlight_for_path(&self, path: &Path, source: &str) -> Result<Vec<HighlightSpan>> {
        let Some(parsed) = self.parse_for_path(path, source)? else {
            return Ok(Vec::new());
        };
        Ok(parsed.highlight_spans())
    }

    fn resolve_pack_for_path(&self, path: &Path) -> Option<&RegisteredPack> {
        if let Some(filename) = path.file_name().and_then(|name| name.to_str()) {
            if let Some(&idx) = self.by_filename.get(filename) {
                return self.packs.get(idx);
            }
        }

        let ext = path.extension().and_then(|ext| ext.to_str())?;
        let normalized = normalize_extension(ext);
        self.by_extension
            .get(&normalized)
            .and_then(|&idx| self.packs.get(idx))
    }
}

fn parse_with_pack<'a>(
    pack: &'a RegisteredPack,
    target_language: &Language,
    source: &'a str,
) -> Result<ParsedFile<'a>> {
    let language_id = pack.support.id();
    let Some(dialect) = pack.dialect_for(target_language) else {
        return Err(LangError::GrammarLoad {
            language_id,
            message: "grammar returned by language_for_path was not declared in all_languages"
                .to_owned(),
        });
    };

    let mut parser = Parser::new();
    parser
        .set_language(&dialect.language)
        .map_err(|err| LangError::GrammarLoad {
            language_id,
            message: err.to_string(),
        })?;

    let tree = parser
        .parse(source, None)
        .ok_or(LangError::ParseFailed { language_id })?;

    Ok(ParsedFile::new(
        language_id,
        source,
        tree,
        &dialect.semantic_query,
        &dialect.symbols_query,
        dialect.highlights_query.as_ref(),
        pack.support.semantics(),
    ))
}

fn normalize_extension(ext: &str) -> String {
    ext.trim().trim_start_matches('.').to_ascii_lowercase()
}
