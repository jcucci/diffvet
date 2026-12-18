//! Central [`LanguageRegistry`] mapping file paths to Tree-sitter grammars and compiled queries.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::OnceLock;

use tree_sitter::{Language, Parser, Query};

use crate::analysis::{EnclosingSymbol, ParsedFile};
use crate::embedded::{
    EmbeddedRegion, EmbeddedSource, EmbeddedTree, EmbeddedWrapKind, HostPreScan,
    MAX_EMBEDDED_DEPTH, MAX_EMBEDDED_REGIONS, extract_ast_regions, pre_scan_host,
    sanitize_included_ranges,
};
use crate::error::{LangError, Result};
use crate::highlight::HighlightSpan;
use crate::packs;
use crate::support::{LanguageSupport, LanguageTier};

struct CompiledDialect {
    language: Language,
    semantic_query: Option<Query>,
    symbols_query: Option<Query>,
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
/// Lookup resolves exact filenames first, then case-insensitive file extensions, then
/// `#!` shebang interpreters, and finally pack-defined [`LanguageSupport::matches_content`]
/// sniffers. Queries are compiled once at registration time so per-file parsing and analysis
/// stay fast.
#[derive(Debug, Default)]
pub struct LanguageRegistry {
    packs: Vec<RegisteredPack>,
    by_id: HashMap<&'static str, usize>,
    by_extension: HashMap<String, usize>,
    by_filename: HashMap<String, usize>,
    by_shebang: HashMap<String, usize>,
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
    /// [`LanguageTier::Programming`] packs must provide both `semantic` and `symbols` queries;
    /// [`LanguageTier::StructuredData`] packs may omit `semantic` (and optionally `symbols`)
    /// without boilerplate empty queries.
    ///
    /// If a newly registered pack claims an extension, exact filename, or shebang interpreter
    /// already mapped to an earlier pack, the later registration takes precedence
    /// (last-registered-wins).
    ///
    /// # Errors
    ///
    /// Returns [`LangError::DuplicateLanguageId`] if a pack with the same [`LanguageSupport::id`]
    /// is already registered, [`LangError::MissingQuery`] if a [`LanguageTier::Programming`] pack
    /// omits a required query, or [`LangError::QueryCompile`] if any `.scm` query is invalid.
    pub fn register(&mut self, support: Box<dyn LanguageSupport>) -> Result<()> {
        let id = support.id();
        if self.by_id.contains_key(id) {
            return Err(LangError::DuplicateLanguageId { id });
        }

        let tier = support.tier();
        let query_pack = support.queries();
        validate_tier_queries(id, tier, query_pack)?;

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
        for (dialect_idx, language) in languages.into_iter().enumerate() {
            let effective = query_pack.for_dialect(dialect_idx);
            validate_tier_queries(id, tier, effective)?;
            let semantic_query =
                compile_optional_query(&language, id, "semantic", effective.semantic)?;
            let symbols_query =
                compile_optional_query(&language, id, "symbols", effective.symbols)?;
            let highlights_query =
                compile_optional_query(&language, id, "highlights", effective.highlights)?;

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

        for interpreter in support.shebang_interpreters() {
            let normalized = normalize_interpreter(interpreter);
            if !normalized.is_empty() {
                self.by_shebang.insert(normalized, index);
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

    /// Iterates over all registered [`LanguageSupport`] packs in registration order.
    pub fn packs(&self) -> impl Iterator<Item = &dyn LanguageSupport> {
        self.packs.iter().map(|pack| pack.support.as_ref())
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

    /// Looks up a registered language pack for a file path without inspecting file contents.
    ///
    /// Exact filename matches take precedence over file extension matches.
    #[must_use]
    pub fn for_path(&self, path: &Path) -> Option<&dyn LanguageSupport> {
        self.resolve_pack_for_path(path)
            .map(|pack| pack.support.as_ref())
    }

    /// Looks up a registered language pack from a `#!` shebang line or content-sniffing hook.
    #[must_use]
    pub fn for_shebang(&self, source: &str) -> Option<&dyn LanguageSupport> {
        self.resolve_pack_for_content(source)
            .map(|pack| pack.support.as_ref())
    }

    /// Looks up a registered language pack using `path` first (exact filename, then extension),
    /// falling back to `#!` shebang interpreter detection and [`LanguageSupport::matches_content`]
    /// hooks on `source`.
    #[must_use]
    pub fn for_path_and_content(&self, path: &Path, source: &str) -> Option<&dyn LanguageSupport> {
        self.resolve_pack_for_path_and_content(path, source)
            .map(|pack| pack.support.as_ref())
    }

    /// Parses `source` using the language pack matching `path` (or `source` shebang/content
    /// sniffing when `path` has no matching filename or extension).
    ///
    /// Returns `Ok(None)` when no registered language pack matches `path` or `source`.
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
        let Some(pack) = self.resolve_pack_for_path_and_content(path, source) else {
            return Ok(None);
        };

        let target_language = pack.support.language_for_path(path);
        let parsed = self.parse_with_pack(pack, &target_language, source)?;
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
        self.parse_with_pack(pack, &target_language, source)
    }

    /// Parses `source` using the language pack with canonical identifier `language_id`,
    /// allowing multi-dialect packs to select the appropriate grammar via `path`.
    ///
    /// # Errors
    ///
    /// Returns [`LangError::UnsupportedLanguage`] if `language_id` is not registered, or
    /// [`LangError::GrammarLoad`] / [`LangError::ParseFailed`] on parser failure.
    pub fn parse_with_id_for_path<'a>(
        &'a self,
        language_id: &str,
        path: &Path,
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

        let target_language = pack.support.language_for_path(path);
        self.parse_with_pack(pack, &target_language, source)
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

    fn resolve_pack_for_path_and_content(
        &self,
        path: &Path,
        source: &str,
    ) -> Option<&RegisteredPack> {
        self.resolve_pack_for_path(path)
            .or_else(|| self.resolve_pack_for_content(source))
    }

    fn resolve_pack_for_content(&self, source: &str) -> Option<&RegisteredPack> {
        if let Some(interpreter) = extract_shebang_interpreter(source) {
            if let Some(pack) = self.lookup_shebang_interpreter(interpreter) {
                return Some(pack);
            }
        }

        let first_line = first_line_without_bom(source);
        if first_line.is_empty() && source.is_empty() {
            return None;
        }

        // Last-registered-wins precedence, matching extensions, filenames, and shebangs.
        self.packs
            .iter()
            .rev()
            .find(|pack| pack.support.matches_content(first_line, source))
    }

    fn lookup_shebang_interpreter(&self, raw_interpreter: &str) -> Option<&RegisteredPack> {
        let lower = normalize_interpreter(raw_interpreter);
        if lower.is_empty() {
            return None;
        }

        if let Some(&idx) = self.by_shebang.get(&lower) {
            return self.packs.get(idx);
        }

        let without_exe = lower.strip_suffix(".exe").unwrap_or(&lower);
        if without_exe != lower {
            if let Some(&idx) = self.by_shebang.get(without_exe) {
                return self.packs.get(idx);
            }
        }

        // Handle versioned interpreters such as `python3.12` -> `python3` -> `python`.
        let mut candidate = without_exe;
        while let Some((prefix, suffix)) = candidate.rsplit_once('.') {
            if !prefix.is_empty()
                && !suffix.is_empty()
                && suffix.bytes().all(|b| b.is_ascii_digit())
            {
                if let Some(&idx) = self.by_shebang.get(prefix) {
                    return self.packs.get(idx);
                }
                candidate = prefix;
            } else {
                break;
            }
        }

        let trimmed_digits = candidate.trim_end_matches(|c: char| c.is_ascii_digit());
        if !trimmed_digits.is_empty() && trimmed_digits != candidate {
            if let Some(&idx) = self.by_shebang.get(trimmed_digits) {
                return self.packs.get(idx);
            }
        }

        None
    }

    fn resolve_embedded_pack(&self, region: &EmbeddedRegion) -> Option<&RegisteredPack> {
        if let Some(&idx) = self.by_id.get(region.language_hint.as_str()) {
            return self.packs.get(idx);
        }
        let normalized_hint = normalize_extension(&region.language_hint);
        if let Some(&idx) = self.by_extension.get(&normalized_hint) {
            return self.packs.get(idx);
        }
        if let Some(ext) = region.dialect_ext.as_deref() {
            let normalized_ext = normalize_extension(ext);
            if let Some(&idx) = self.by_extension.get(&normalized_ext) {
                return self.packs.get(idx);
            }
        }
        None
    }

    fn parse_with_pack<'a>(
        &'a self,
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

        let specs = pack.support.sub_languages();
        let pre_scan = if specs.is_empty() {
            HostPreScan::default()
        } else {
            pre_scan_host(source, specs)
        };

        let mut parser = Parser::new();
        parser
            .set_language(&dialect.language)
            .map_err(|err| LangError::GrammarLoad {
                language_id,
                message: err.to_string(),
            })?;

        if let Some(host_ranges) = &pre_scan.host_included_ranges {
            let _ = parser.set_included_ranges(host_ranges);
        }

        let tree = parser
            .parse(source, None)
            .ok_or(LangError::ParseFailed { language_id })?;

        let embedded = if specs.is_empty() {
            Vec::new()
        } else {
            let mut regions = pre_scan.regions;
            regions.extend(extract_ast_regions(source, tree.root_node(), specs));
            let mut total_parsed = 0usize;
            self.parse_embedded_regions(source, language_id, &regions, 0, &mut total_parsed)
        };

        Ok(ParsedFile::new(
            language_id,
            pack.support.tier(),
            source,
            tree,
            dialect.semantic_query.as_ref(),
            dialect.symbols_query.as_ref(),
            dialect.highlights_query.as_ref(),
            pack.support.semantics(),
            embedded,
            pre_scan.host_highlights,
            pre_scan.host_covered_spans,
            pre_scan.host_comment_spans,
            pre_scan.preserve_uncovered_blank_lines,
        ))
    }

    fn parse_embedded_regions<'a>(
        &'a self,
        source: &'a str,
        host_language_id: &'static str,
        regions: &[EmbeddedRegion],
        depth: usize,
        total_parsed: &mut usize,
    ) -> Vec<EmbeddedTree<'a>> {
        if depth >= MAX_EMBEDDED_DEPTH || regions.is_empty() {
            return Vec::new();
        }

        let mut out = Vec::new();
        for region in regions {
            if *total_parsed >= MAX_EMBEDDED_REGIONS {
                break;
            }
            if let Some(tree) = self.parse_single_embedded_region(
                source,
                host_language_id,
                region,
                depth,
                total_parsed,
            ) {
                out.push(tree);
            }
        }
        out
    }

    fn parse_single_embedded_region<'a>(
        &'a self,
        source: &'a str,
        host_language_id: &'static str,
        region: &EmbeddedRegion,
        depth: usize,
        total_parsed: &mut usize,
    ) -> Option<EmbeddedTree<'a>> {
        let sub_pack = self.resolve_embedded_pack(region)?;
        // Prevent direct self-recursion (e.g., ```markdown nested inside Markdown).
        if sub_pack.support.id() == host_language_id {
            return None;
        }
        let sanitized = sanitize_included_ranges(source, &region.ranges);
        if sanitized.is_empty() {
            return None;
        }

        let target_lang = match region.dialect_ext.as_deref() {
            Some(ext) if !ext.is_empty() => {
                let synthetic = format!("embedded.{ext}");
                sub_pack.support.language_for_path(Path::new(&synthetic))
            }
            _ => sub_pack.support.language(),
        };
        let dialect = sub_pack.dialect_for(&target_lang)?;
        let (sub_tree, source_mode) =
            parse_embedded_tree(source, &dialect.language, &sanitized, region.wrap_kind)?;
        *total_parsed = total_parsed.saturating_add(1);

        let nested = if depth + 1 < MAX_EMBEDDED_DEPTH
            && matches!(source_mode, EmbeddedSource::HostBuffer)
            && !sub_pack.support.sub_languages().is_empty()
        {
            let nested_regions = extract_ast_regions(
                source,
                sub_tree.root_node(),
                sub_pack.support.sub_languages(),
            );
            self.parse_embedded_regions(
                source,
                sub_pack.support.id(),
                &nested_regions,
                depth + 1,
                total_parsed,
            )
        } else {
            Vec::new()
        };

        let (start_byte, end_byte, start_line, end_line) = embedded_range_bounds(&sanitized);
        Some(EmbeddedTree {
            language_id: sub_pack.support.id(),
            tier: sub_pack.support.tier(),
            ranges: sanitized,
            start_byte,
            end_byte,
            start_line,
            end_line,
            tree: sub_tree,
            source_mode,
            semantic_query: dialect.semantic_query.as_ref(),
            symbols_query: dialect.symbols_query.as_ref(),
            highlights_query: dialect.highlights_query.as_ref(),
            semantics: sub_pack.support.semantics(),
            run_semantic_analysis: region.run_semantic_analysis,
            nested,
        })
    }
}

fn embedded_range_bounds(sanitized: &[tree_sitter::Range]) -> (usize, usize, u32, u32) {
    let first = sanitized[0];
    let last = sanitized[sanitized.len() - 1];
    let start_line = u32::try_from(first.start_point.row.saturating_add(1)).unwrap_or(u32::MAX);
    let end_row = if last.end_point.row > first.start_point.row && last.end_point.column == 0 {
        last.end_point.row
    } else {
        last.end_point.row.saturating_add(1)
    };
    let end_line = u32::try_from(end_row).unwrap_or(u32::MAX);
    (first.start_byte, last.end_byte, start_line, end_line)
}

/// Extracts the interpreter basename from a leading `#!` shebang line, if present.
///
/// Handles direct paths (`#!/usr/bin/python3`), `env` trampolines with flags or environment
/// assignments (`#!/usr/bin/env python3`, `#!/usr/bin/env -S NODE_ENV=prod node`), and quoted or
/// attached `-S` / `--split-string` arguments (`#!/usr/bin/env -S "python3 -u"`,
/// `#!/usr/bin/env -Spython3`).
#[must_use]
pub fn extract_shebang_interpreter(source: &str) -> Option<&str> {
    let first_line = first_line_without_bom(source);
    let rest = first_line.strip_prefix("#!")?.trim_start();
    if rest.is_empty() {
        return None;
    }

    let mut tokens = rest.split_ascii_whitespace();
    let first_token = tokens.next()?;
    let basename = path_basename(first_token);
    if basename.is_empty() {
        return None;
    }

    if basename.eq_ignore_ascii_case("env") {
        return extract_env_target(tokens);
    }

    Some(basename)
}

fn extract_env_target<'a>(tokens: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut skip_next = false;
    let mut end_of_flags = false;

    for token in tokens {
        if skip_next {
            skip_next = false;
            continue;
        }

        if !end_of_flags {
            if token == "--" {
                end_of_flags = true;
                continue;
            }
            if let Some(attached) = extract_split_string_inline_token(token) {
                let candidate = strip_shebang_quotes(attached);
                if !candidate.is_empty() && !candidate.contains('=') && !candidate.starts_with('-')
                {
                    let target = path_basename(candidate);
                    return (!target.is_empty()).then_some(target);
                }
                continue;
            }
            if token.starts_with('-') {
                // Flags that consume the following argument as a value rather than the command.
                if matches!(token, "-u" | "-C" | "--unset" | "--chdir") {
                    skip_next = true;
                }
                continue;
            }
        }

        let unquoted = strip_shebang_quotes(token);
        if unquoted.is_empty() || unquoted.contains('=') {
            continue;
        }
        let target = path_basename(unquoted);
        return (!target.is_empty()).then_some(target);
    }

    None
}

fn extract_split_string_inline_token(token: &str) -> Option<&str> {
    if let Some(rest) = token.strip_prefix("--split-string=") {
        return Some(rest);
    }
    // Handle `-Spython3` or `-S"python3` (attached `-S` value without whitespace).
    if let Some(rest) = token.strip_prefix("-S") {
        if !rest.is_empty() {
            return Some(rest);
        }
    }
    None
}

fn strip_shebang_quotes(token: &str) -> &str {
    token.trim_matches(['"', '\''])
}

fn first_line_without_bom(source: &str) -> &str {
    let trimmed_bom = source.strip_prefix('\u{feff}').unwrap_or(source);
    let line = trimmed_bom
        .split_once('\n')
        .map_or(trimmed_bom, |(first, _)| first);
    line.strip_suffix('\r').unwrap_or(line)
}

fn path_basename(token: &str) -> &str {
    token.rsplit(['/', '\\']).next().unwrap_or(token)
}

fn compile_optional_query(
    language: &Language,
    language_id: &'static str,
    query_name: &'static str,
    source: Option<&'static str>,
) -> Result<Option<Query>> {
    match source {
        Some(src) => Query::new(language, src)
            .map(Some)
            .map_err(|err| LangError::QueryCompile {
                language_id,
                query_name,
                message: err.to_string(),
            }),
        None => Ok(None),
    }
}

fn parse_embedded_tree(
    source: &str,
    language: &Language,
    sanitized_ranges: &[tree_sitter::Range],
    wrap_kind: EmbeddedWrapKind,
) -> Option<(tree_sitter::Tree, EmbeddedSource)> {
    // Razor `@code { ... }` and `@functions { ... }` blocks are always class-body members in
    // the generated component class. Wrapping unconditionally keeps before/after AST shapes
    // consistent across modifier changes (e.g., `void M()` <-> `public void M()`) and avoids
    // double-parsing.
    if wrap_kind == EmbeddedWrapKind::CSharpMemberBlock && sanitized_ranges.len() == 1 {
        if let Some(wrapper) = EmbeddedSource::csharp_member_wrapper(source, sanitized_ranges[0]) {
            let mut wrapped_parser = Parser::new();
            wrapped_parser.set_language(language).ok()?;
            let wrapped_tree = wrapped_parser.parse(wrapper.parse_source(source), None)?;
            return Some((wrapped_tree, wrapper));
        }
    }

    let mut parser = Parser::new();
    parser.set_language(language).ok()?;
    parser.set_included_ranges(sanitized_ranges).ok()?;
    let direct_tree = parser.parse(source, None)?;
    Some((direct_tree, EmbeddedSource::HostBuffer))
}

fn validate_tier_queries(
    language_id: &'static str,
    tier: LanguageTier,
    pack: crate::queries::QueryPack,
) -> Result<()> {
    if tier != LanguageTier::Programming {
        return Ok(());
    }
    if pack.semantic.is_none() {
        return Err(LangError::MissingQuery {
            language_id,
            query_name: "semantic",
        });
    }
    if pack.symbols.is_none() {
        return Err(LangError::MissingQuery {
            language_id,
            query_name: "symbols",
        });
    }
    Ok(())
}

fn normalize_extension(ext: &str) -> String {
    ext.trim().trim_start_matches('.').to_ascii_lowercase()
}

fn normalize_interpreter(interpreter: &str) -> String {
    path_basename(interpreter.trim()).to_ascii_lowercase()
}
