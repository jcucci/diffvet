//! Mechanical / low-signal churn classifiers.
//!
//! Identifies changes eligible for auto-collapse in the `Mechanical` review lane:
//! - Generated & snapshot files (`[mechanical].generated_globs`)
//! - Paired dependency lockfile updates (`[mechanical].collapse_paired_lockfiles`)
//! - Version-bump sweeps across configured manifests (`[mechanical].version_bump_files`)
//! - Formatting / whitespace / import-only hunks driven by `diffvet-langs` AST equivalence

use std::path::Path;

use diffvet_langs::HunkAstKind;

use crate::config::MechanicalConfig;
use crate::config::glob::GlobSet;
use crate::diff::{DiffLine, DiffLineKind, FileDiff, FileStatus, Hunk};
use crate::rules::{AstFileDiff, HeuristicRegistry};

use super::MechanicalReason;

/// Precompiled mechanical churn classifier built from [`MechanicalConfig`].
#[derive(Debug, Clone)]
pub(crate) struct MechanicalClassifier {
    generated_globs: GlobSet,
    version_bump_globs: GlobSet,
    collapse_paired_lockfiles: bool,
    collapse_comment_only: bool,
    collapse_moved_code: bool,
}

/// Precomputed per-file mechanical classification state built once per [`FileDiff`] so
/// multi-hunk manifests never rescan `after_content_utf8()` per hunk.
#[derive(Debug)]
pub(crate) struct FileMechanicalState {
    file_level: Option<MechanicalReason>,
    version_bump_format: Option<ManifestFormat>,
    /// 1-based after-file line numbers inside a JSON/TOML dependency section (empty when
    /// `after_content_utf8()` is unavailable or the file is not a JSON/TOML version-bump manifest).
    dep_lines_after: Vec<bool>,
    collapse_comment_only: bool,
    collapse_moved_code: bool,
}

impl FileMechanicalState {
    /// Returns the file-level mechanical reason (`GeneratedFile` or `PairedLockfile`), if any.
    #[must_use]
    pub(crate) const fn file_level(&self) -> Option<MechanicalReason> {
        self.file_level
    }

    /// Classifies an individual `hunk` within the prepared file, checking file-level mechanical
    /// status, manifest version-bump hunks, language-agnostic Tree-sitter AST equivalence, and
    /// pure unmodified moved code blocks.
    #[must_use]
    pub(crate) fn classify_hunk(
        &self,
        hunk: &Hunk,
        ast_file: Option<&AstFileDiff>,
        is_pure_moved_hunk: bool,
    ) -> Option<MechanicalReason> {
        if self.file_level.is_some() {
            return self.file_level;
        }

        if let Some(format) = self.version_bump_format {
            let section_context =
                ManifestSectionContext::for_hunk(format, &self.dep_lines_after, hunk);
            if is_version_only_hunk(hunk, format, &section_context) {
                return Some(MechanicalReason::VersionBump);
            }
        }

        match ast_file.and_then(|af| af.hunk_ast_kind(&hunk.id)) {
            Some(HunkAstKind::FormattingOnly) => return Some(MechanicalReason::FormattingOnly),
            Some(HunkAstKind::CommentOnly) if self.collapse_comment_only => {
                return Some(MechanicalReason::CommentOnly);
            }
            Some(HunkAstKind::ImportOnly) => return Some(MechanicalReason::ImportOnly),
            Some(HunkAstKind::CommentOnly | HunkAstKind::SemanticChange) | None => {}
        }

        if self.collapse_moved_code && is_pure_moved_hunk {
            return Some(MechanicalReason::MovedCode);
        }

        None
    }
}

impl MechanicalClassifier {
    /// Compiles glob matchers from `config` once per analysis pass.
    #[must_use]
    pub(crate) fn new(config: &MechanicalConfig) -> Self {
        Self {
            generated_globs: GlobSet::compile(&config.generated_globs),
            version_bump_globs: GlobSet::compile(&config.version_bump_files),
            collapse_paired_lockfiles: config.collapse_paired_lockfiles,
            collapse_comment_only: config.collapse_comment_only,
            collapse_moved_code: config.collapse_moved_code,
        }
    }

    /// Evaluates file-wide mechanical classifiers and precomputes manifest dependency-section
    /// line maps once per file.
    #[must_use]
    pub(crate) fn prepare_file(
        &self,
        file: &FileDiff,
        all_files: &[FileDiff],
        heuristics: &HeuristicRegistry,
    ) -> FileMechanicalState {
        let file_level = if self.generated_globs.is_match(&file.path) {
            Some(MechanicalReason::GeneratedFile)
        } else if self.collapse_paired_lockfiles && is_paired_lockfile(file, all_files, heuristics)
        {
            Some(MechanicalReason::PairedLockfile)
        } else {
            None
        };

        let (version_bump_format, dep_lines_after) = if file_level.is_none()
            && matches!(file.status, FileStatus::Modified | FileStatus::Renamed)
            && self.version_bump_globs.is_match(&file.path)
        {
            let format = ManifestFormat::from_path(&file.path);
            let dep_lines = match (format, file.after_content_utf8()) {
                (ManifestFormat::Json, Some(after)) => compute_json_dependency_lines(after),
                (ManifestFormat::Toml, Some(after)) => compute_toml_dependency_lines(after),
                _ => Vec::new(),
            };
            (Some(format), dep_lines)
        } else {
            (None, Vec::new())
        };

        FileMechanicalState {
            file_level,
            version_bump_format,
            dep_lines_after,
            collapse_comment_only: self.collapse_comment_only,
            collapse_moved_code: self.collapse_moved_code,
        }
    }
}

/// Returns `true` if `file` is a registered dependency lockfile accompanied by a matching
/// manifest edit in `all_files`.
#[must_use]
fn is_paired_lockfile(
    file: &FileDiff,
    all_files: &[FileDiff],
    heuristics: &HeuristicRegistry,
) -> bool {
    let Some(spec) = heuristics.lockfile_for_path(&file.path) else {
        return false;
    };
    let lock_dir = file.path.parent().unwrap_or_else(|| Path::new(""));
    all_files.iter().any(|candidate| {
        candidate.path != file.path && spec.matches_manifest(lock_dir, &candidate.path)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManifestFormat {
    Xml,
    Json,
    Toml,
    Generic,
}

impl ManifestFormat {
    fn from_path(path: &Path) -> Self {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        match ext.as_deref() {
            Some("csproj" | "fsproj" | "vbproj" | "props" | "targets" | "nuspec" | "xml") => {
                Self::Xml
            }
            Some("json") => Self::Json,
            Some("toml") => Self::Toml,
            _ => Self::Generic,
        }
    }
}

/// Per-line dependency-section membership computed for JSON and TOML manifests so arbitrary
/// non-`version` keys only qualify as dependency version bumps inside recognized dependency
/// sections (never inside `[tool.*]`, `scripts`, `engines`, or custom config blocks).
#[derive(Debug)]
struct ManifestSectionContext<'a> {
    /// Precomputed 1-based after-file line numbers inside a dependency section.
    dep_lines_after: &'a [bool],
    /// Fallback flag per hunk line index when full after-file content is unavailable (e.g., `StdinPatch`).
    dep_hunk_indices: Vec<bool>,
}

impl<'a> ManifestSectionContext<'a> {
    fn for_hunk(format: ManifestFormat, dep_lines_after: &'a [bool], hunk: &Hunk) -> Self {
        if !dep_lines_after.is_empty() {
            return Self {
                dep_lines_after,
                dep_hunk_indices: Vec::new(),
            };
        }
        let dep_hunk_indices = match format {
            ManifestFormat::Json => compute_json_hunk_dependency_mask(hunk),
            ManifestFormat::Toml => compute_toml_hunk_dependency_mask(hunk),
            ManifestFormat::Xml | ManifestFormat::Generic => Vec::new(),
        };
        Self {
            dep_lines_after,
            dep_hunk_indices,
        }
    }

    fn is_dependency_line(&self, line: &DiffLine, hunk_line_idx: usize) -> bool {
        if !self.dep_lines_after.is_empty() {
            if let Some(line_no) = line.new_line_no {
                return self
                    .dep_lines_after
                    .get(usize::try_from(line_no).unwrap_or(usize::MAX))
                    .copied()
                    .unwrap_or(false);
            }
        }
        self.dep_hunk_indices
            .get(hunk_line_idx)
            .copied()
            .unwrap_or(false)
    }
}

fn is_json_dependency_section_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "dependencies"
            | "devdependencies"
            | "peerdependencies"
            | "optionaldependencies"
            | "bundleddependencies"
            | "bundledependencies"
            | "overrides"
            | "resolutions"
    )
}

fn compute_json_dependency_lines(content: &str) -> Vec<bool> {
    let mut flags = vec![false]; // 1-based indexing
    let mut stack: Vec<Option<String>> = Vec::new();

    for line in content.lines() {
        let in_dep = stack
            .last()
            .and_then(Option::as_deref)
            .is_some_and(is_json_dependency_section_key);
        flags.push(in_dep);
        update_json_object_stack(line, &mut stack);
    }

    flags
}

fn compute_json_hunk_dependency_mask(hunk: &Hunk) -> Vec<bool> {
    let mut flags = Vec::with_capacity(hunk.lines.len());
    let mut stack: Vec<Option<String>> = Vec::new();
    for line in &hunk.lines {
        let in_dep = stack
            .last()
            .and_then(Option::as_deref)
            .is_some_and(is_json_dependency_section_key);
        flags.push(in_dep);
        if line.kind != DiffLineKind::Removed {
            update_json_object_stack(&line.content, &mut stack);
        }
    }
    flags
}

fn update_json_object_stack(line: &str, stack: &mut Vec<Option<String>>) {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut in_string = false;
    let mut last_key: Option<String> = None;

    while i < bytes.len() {
        if in_string {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }

        match bytes[i] {
            b'"' => {
                if let Some((quoted, rest)) = parse_quoted_str(&line[i..], b'"') {
                    let consumed = line[i..].len() - rest.len();
                    if rest.trim_start().starts_with(':') {
                        last_key = Some(quoted.to_owned());
                    }
                    i += consumed;
                    continue;
                }
                in_string = true;
            }
            b'{' => {
                stack.push(last_key.take());
            }
            b'}' => {
                let _ = stack.pop();
                last_key = None;
            }
            b',' => {
                last_key = None;
            }
            _ => {}
        }
        i += 1;
    }
}

fn is_toml_dependency_section(header: &str) -> bool {
    let lower = header.trim().to_ascii_lowercase();
    lower == "dependencies"
        || lower == "dev-dependencies"
        || lower == "build-dependencies"
        || lower == "optional-dependencies"
        || lower.ends_with(".dependencies")
        || lower.ends_with(".dev-dependencies")
        || lower.ends_with(".build-dependencies")
        || lower.ends_with(".optional-dependencies")
}

fn parse_toml_section_header(line: &str) -> Option<&str> {
    let trimmed = line.trim();
    if trimmed.starts_with("[[") {
        let end = trimmed.find("]]")?;
        return Some(trimmed[2..end].trim());
    }
    let after_open = trimmed.strip_prefix('[')?;
    let end = after_open.find(']')?;
    let rest = after_open[end + 1..].trim();
    if rest.is_empty() || rest.starts_with('#') {
        Some(after_open[..end].trim())
    } else {
        None
    }
}

fn compute_toml_dependency_lines(content: &str) -> Vec<bool> {
    let mut flags = vec![false]; // 1-based indexing
    let mut in_dep = false;
    for line in content.lines() {
        if let Some(header) = parse_toml_section_header(line) {
            in_dep = is_toml_dependency_section(header);
            flags.push(false);
        } else {
            flags.push(in_dep);
        }
    }
    flags
}

fn compute_toml_hunk_dependency_mask(hunk: &Hunk) -> Vec<bool> {
    let mut flags = Vec::with_capacity(hunk.lines.len());
    let mut in_dep = hunk
        .section_header
        .as_deref()
        .and_then(parse_toml_section_header)
        .is_some_and(is_toml_dependency_section);
    for line in &hunk.lines {
        if line.kind != DiffLineKind::Removed {
            if let Some(header) = parse_toml_section_header(&line.content) {
                in_dep = is_toml_dependency_section(header);
                flags.push(false);
                continue;
            }
        }
        flags.push(in_dep);
    }
    flags
}

fn is_version_only_hunk(
    hunk: &Hunk,
    format: ManifestFormat,
    section_ctx: &ManifestSectionContext<'_>,
) -> bool {
    let mut removed_block: Vec<&str> = Vec::new();
    let mut added_block: Vec<(usize, &DiffLine)> = Vec::new();
    let mut saw_version_change = false;

    for (idx, line) in hunk.lines.iter().enumerate() {
        match line.kind {
            DiffLineKind::Removed => removed_block.push(line.content.as_str()),
            DiffLineKind::Added => added_block.push((idx, line)),
            DiffLineKind::Context => {
                if !removed_block.is_empty() || !added_block.is_empty() {
                    if !evaluate_version_edit_block(
                        format,
                        section_ctx,
                        &removed_block,
                        &added_block,
                        &mut saw_version_change,
                    ) {
                        return false;
                    }
                    removed_block.clear();
                    added_block.clear();
                }
            }
        }
    }

    if (!removed_block.is_empty() || !added_block.is_empty())
        && !evaluate_version_edit_block(
            format,
            section_ctx,
            &removed_block,
            &added_block,
            &mut saw_version_change,
        )
    {
        return false;
    }

    saw_version_change
}

fn evaluate_version_edit_block(
    format: ManifestFormat,
    section_ctx: &ManifestSectionContext<'_>,
    removed: &[&str],
    added: &[(usize, &DiffLine)],
    saw_version_change: &mut bool,
) -> bool {
    let old_lines: Vec<&str> = removed
        .iter()
        .copied()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let new_lines: Vec<(usize, &DiffLine)> = added
        .iter()
        .copied()
        .filter(|(_, line)| !line.content.trim().is_empty())
        .collect();

    if old_lines.len() != new_lines.len() {
        return false;
    }

    for (old_line, (hunk_idx, new_diff_line)) in old_lines.into_iter().zip(new_lines) {
        let old_trimmed = old_line.trim();
        let new_trimmed = new_diff_line.content.trim();
        if old_trimmed == new_trimmed {
            continue;
        }
        let in_dep_section = section_ctx.is_dependency_line(new_diff_line, hunk_idx);
        if is_version_only_line_change(format, old_trimmed, new_trimmed, in_dep_section) {
            *saw_version_change = true;
        } else {
            return false;
        }
    }

    true
}

fn is_version_only_line_change(
    format: ManifestFormat,
    old_line: &str,
    new_line: &str,
    in_dep_section: bool,
) -> bool {
    match format {
        ManifestFormat::Xml => is_xml_version_change(old_line, new_line),
        ManifestFormat::Json => is_json_version_change(old_line, new_line, in_dep_section),
        ManifestFormat::Toml => is_toml_version_change(old_line, new_line, in_dep_section),
        ManifestFormat::Generic => is_generic_version_change(old_line, new_line),
    }
}

/// XML / `MSBuild` version element (`<Version>1.0.0</Version>`) or attribute
/// (`<PackageReference Include="Foo" Version="1.0.0" />`).
fn is_xml_version_change(old_line: &str, new_line: &str) -> bool {
    is_xml_version_element_change(old_line, new_line)
        || is_xml_version_attribute_change(old_line, new_line)
}

fn is_xml_version_element_change(old_line: &str, new_line: &str) -> bool {
    const XML_VERSION_TAGS: &[&str] = &[
        "version",
        "versionprefix",
        "versionsuffix",
        "packageversion",
        "assemblyversion",
        "fileversion",
        "informationalversion",
        "minclientversion",
        "applicationdisplayversion",
        "applicationversion",
    ];

    let Some((old_tag, old_prefix, old_val, old_suffix)) = split_xml_element(old_line) else {
        return false;
    };
    let Some((new_tag, new_prefix, new_val, new_suffix)) = split_xml_element(new_line) else {
        return false;
    };

    if old_prefix != new_prefix || old_suffix != new_suffix || old_val == new_val {
        return false;
    }

    let tag_lower = old_tag.to_ascii_lowercase();
    if tag_lower != new_tag.to_ascii_lowercase() || !XML_VERSION_TAGS.contains(&tag_lower.as_str())
    {
        return false;
    }

    if tag_lower == "versionsuffix" {
        is_valid_version_suffix(old_val) && is_valid_version_suffix(new_val)
    } else {
        looks_like_version_spec(old_val, true) && looks_like_version_spec(new_val, true)
    }
}

fn split_xml_element(line: &str) -> Option<(&str, &str, &str, &str)> {
    let open_start = line.find('<')?;
    let rest = &line[open_start + 1..];
    if rest.starts_with('/') || rest.starts_with('!') || rest.starts_with('?') {
        return None;
    }
    let open_end_rel = rest.find('>')?;
    let open_inner = &rest[..open_end_rel];
    if open_inner.ends_with('/') {
        return None;
    }

    let tag_name = open_inner.split_whitespace().next()?;
    let value_start = open_start + 1 + open_end_rel + 1;
    let close_needle = format!("</{tag_name}>");
    let close_rel = line[value_start..].find(&close_needle)?;
    let value_end = value_start + close_rel;

    Some((
        tag_name,
        &line[..value_start],
        line[value_start..value_end].trim(),
        &line[value_end..],
    ))
}

fn is_xml_version_attribute_change(old_line: &str, new_line: &str) -> bool {
    let Some((old_pre, old_val, old_post)) = split_xml_version_attr(old_line) else {
        return false;
    };
    let Some((new_pre, new_val, new_post)) = split_xml_version_attr(new_line) else {
        return false;
    };

    old_pre == new_pre
        && old_post == new_post
        && old_val != new_val
        && looks_like_version_spec(old_val, true)
        && looks_like_version_spec(new_val, true)
}

fn split_xml_version_attr(line: &str) -> Option<(&str, &str, &str)> {
    let bytes = line.as_bytes();
    let lower = line.to_ascii_lowercase();
    let mut start = 0;

    while let Some(rel) = lower[start..].find("version") {
        let idx = start + rel;
        let preceded_by_ws = idx > 0 && bytes[idx - 1].is_ascii_whitespace();
        if preceded_by_ws {
            let after_name = &line[idx + "version".len()..];
            let trimmed_eq = after_name.trim_start();
            if let Some(after_eq) = trimmed_eq.strip_prefix('=') {
                let after_eq_trimmed = after_eq.trim_start();
                let quote = after_eq_trimmed.as_bytes().first().copied();
                if matches!(quote, Some(b'"' | b'\'')) {
                    let q_char = char::from(quote.unwrap_or(b'"'));
                    let val_offset = line.len() - after_eq_trimmed.len() + 1;
                    if let Some(close_rel) = line[val_offset..].find(q_char) {
                        let val_end = val_offset + close_rel;
                        return Some((
                            &line[..val_offset],
                            &line[val_offset..val_end],
                            &line[val_end..],
                        ));
                    }
                }
            }
        }
        start = idx + "version".len();
    }

    None
}

/// JSON manifest version line: `"version": "1.2.3",` anywhere, or `"@acme/core": "^1.2.3",`
/// strictly inside a recognized dependency section.
fn is_json_version_change(old_line: &str, new_line: &str, in_dep_section: bool) -> bool {
    let Some((old_key, old_val, old_tail)) = parse_json_string_entry(old_line) else {
        return false;
    };
    let Some((new_key, new_val, new_tail)) = parse_json_string_entry(new_line) else {
        return false;
    };

    if old_key != new_key || old_tail != new_tail || old_val == new_val {
        return false;
    }

    if old_key.eq_ignore_ascii_case("version") {
        return looks_like_version_spec(old_val, true) && looks_like_version_spec(new_val, true);
    }

    in_dep_section
        && looks_like_version_spec(old_val, false)
        && looks_like_version_spec(new_val, false)
}

fn parse_json_string_entry(line: &str) -> Option<(&str, &str, &str)> {
    let (key, after_key) = parse_quoted_str(line, b'"')?;
    let after_colon = after_key.trim_start().strip_prefix(':')?.trim_start();
    let (val, tail) = parse_quoted_str(after_colon, b'"')?;
    let tail_trimmed = tail.trim();
    if tail_trimmed.is_empty() || tail_trimmed == "," {
        Some((key, val, tail_trimmed))
    } else {
        None
    }
}

/// TOML manifest version line (`version = "0.1.0"`, inline table `{ ..., version = "0.1.0" }`,
/// direct dependency `serde = "1.0.200"` inside a dependency table, or PEP 508 list entry).
fn is_toml_version_change(old_line: &str, new_line: &str, in_dep_section: bool) -> bool {
    is_toml_inline_table_version_change(old_line, new_line)
        || is_toml_kv_version_change(old_line, new_line, in_dep_section)
        || is_pep508_list_entry_version_change(old_line, new_line)
}

fn is_toml_inline_table_version_change(old_line: &str, new_line: &str) -> bool {
    if !old_line.contains('{') || !new_line.contains('{') {
        return false;
    }
    let Some((old_pre, old_val, old_post)) = split_toml_inline_version_value(old_line) else {
        return false;
    };
    let Some((new_pre, new_val, new_post)) = split_toml_inline_version_value(new_line) else {
        return false;
    };

    old_pre == new_pre
        && old_post == new_post
        && old_val != new_val
        && looks_like_version_spec(old_val, true)
        && looks_like_version_spec(new_val, true)
}

fn split_toml_inline_version_value(line: &str) -> Option<(&str, &str, &str)> {
    let brace_start = line.find('{')?;
    let bytes = line.as_bytes();
    let mut start = brace_start + 1;

    while let Some(rel) = line[start..].find("version") {
        let idx = start + rel;
        let prev_ok = idx == 0 || matches!(bytes[idx - 1], b'{' | b',' | b' ' | b'\t');
        if prev_ok {
            let after_key = &line[idx + "version".len()..];
            let trimmed_eq = after_key.trim_start();
            if let Some(after_eq) = trimmed_eq.strip_prefix('=') {
                let after_eq_trimmed = after_eq.trim_start();
                let quote = after_eq_trimmed.as_bytes().first().copied();
                if matches!(quote, Some(b'"' | b'\'')) {
                    let quote_byte = quote.unwrap_or(b'"');
                    let (val, rest) = parse_quoted_str(after_eq_trimmed, quote_byte)?;
                    let val_start = line.len() - after_eq_trimmed.len() + 1;
                    let val_end = val_start + val.len();
                    let _ = rest;
                    return Some((&line[..val_start], val, &line[val_end..]));
                }
            }
        }
        start = idx + "version".len();
    }

    None
}

fn is_toml_kv_version_change(old_line: &str, new_line: &str, in_dep_section: bool) -> bool {
    let Some((old_key, old_val, old_tail)) = parse_toml_kv_string(old_line) else {
        return false;
    };
    let Some((new_key, new_val, new_tail)) = parse_toml_kv_string(new_line) else {
        return false;
    };

    if old_key != new_key || old_tail != new_tail || old_val == new_val {
        return false;
    }

    let key_unquoted = old_key.trim_matches(['"', '\'']);
    if key_unquoted.eq_ignore_ascii_case("version") {
        return looks_like_version_spec(old_val, true) && looks_like_version_spec(new_val, true);
    }

    in_dep_section
        && looks_like_version_spec(old_val, false)
        && looks_like_version_spec(new_val, false)
}

fn parse_toml_kv_string(line: &str) -> Option<(&str, &str, &str)> {
    let (lhs, rhs) = line.split_once('=')?;
    let key = lhs.trim();
    if key.is_empty() || key.contains('{') || key.contains('[') {
        return None;
    }
    let rhs_trimmed = rhs.trim_start();
    let quote = rhs_trimmed.as_bytes().first().copied()?;
    if !matches!(quote, b'"' | b'\'') {
        return None;
    }
    let (val, tail) = parse_quoted_str(rhs_trimmed, quote)?;
    let tail_trimmed = tail.trim();
    if tail_trimmed.is_empty() || tail_trimmed.starts_with('#') {
        Some((key, val, tail_trimmed))
    } else {
        None
    }
}

fn is_pep508_list_entry_version_change(old_line: &str, new_line: &str) -> bool {
    let Some((old_entry, old_tail)) = parse_quoted_list_entry(old_line) else {
        return false;
    };
    let Some((new_entry, new_tail)) = parse_quoted_list_entry(new_line) else {
        return false;
    };
    if old_tail != new_tail || old_entry == new_entry {
        return false;
    }

    let Some((old_pkg, old_spec)) = split_pep508_spec(old_entry) else {
        return false;
    };
    let Some((new_pkg, new_spec)) = split_pep508_spec(new_entry) else {
        return false;
    };

    old_pkg == new_pkg
        && old_spec != new_spec
        && looks_like_version_spec(old_spec, false)
        && looks_like_version_spec(new_spec, false)
}

fn parse_quoted_list_entry(line: &str) -> Option<(&str, &str)> {
    let quote = line.as_bytes().first().copied()?;
    if !matches!(quote, b'"' | b'\'') {
        return None;
    }
    let (val, tail) = parse_quoted_str(line, quote)?;
    let tail_trimmed = tail.trim();
    if tail_trimmed.is_empty()
        || tail_trimmed == ","
        || tail_trimmed.starts_with('#')
        || tail_trimmed.starts_with(", #")
        || tail_trimmed.starts_with(",#")
    {
        Some((val, tail_trimmed))
    } else {
        None
    }
}

fn split_pep508_spec(entry: &str) -> Option<(&str, &str)> {
    // Reject environment markers (`; python_version < ...`) or direct URL refs (`@ https://...`).
    if entry.contains(';') || entry.contains('@') {
        return None;
    }
    let op_pos = entry
        .bytes()
        .position(|b| matches!(b, b'=' | b'>' | b'<' | b'~' | b'!'))?;
    let pkg = entry[..op_pos].trim();
    let spec = entry[op_pos..].trim();
    if pkg.is_empty() || spec.is_empty() {
        return None;
    }
    Some((pkg, spec))
}

/// Generic fallback for user-configured manifests (e.g. `Chart.yaml`, `VERSION`, `gradle.properties`).
fn is_generic_version_change(old_line: &str, new_line: &str) -> bool {
    const GENERIC_VERSION_KEYS: &[&str] = &[
        "version",
        "appversion",
        "app_version",
        "package_version",
        "pkgver",
        "release",
    ];

    if looks_like_version_spec(old_line, false) && looks_like_version_spec(new_line, false) {
        return true;
    }

    for sep in [':', '='] {
        if let (Some((old_k, old_v)), Some((new_k, new_v))) =
            (old_line.split_once(sep), new_line.split_once(sep))
        {
            let k1 = old_k.trim().trim_matches(['"', '\'']);
            let k2 = new_k.trim().trim_matches(['"', '\'']);
            if k1 == k2 && GENERIC_VERSION_KEYS.contains(&k1.to_ascii_lowercase().as_str()) {
                let v1 = old_v.trim().trim_end_matches(',').trim_matches(['"', '\'']);
                let v2 = new_v.trim().trim_end_matches(',').trim_matches(['"', '\'']);
                if v1 != v2
                    && looks_like_version_spec(v1, true)
                    && looks_like_version_spec(v2, true)
                {
                    return true;
                }
            }
        }
    }

    false
}

fn parse_quoted_str(input: &str, quote: u8) -> Option<(&str, &str)> {
    let bytes = input.as_bytes();
    if bytes.first() != Some(&quote) {
        return None;
    }
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' && quote == b'"' {
            i += 2;
            continue;
        }
        if bytes[i] == quote {
            return Some((&input[1..i], &input[i + 1..]));
        }
        i += 1;
    }
    None
}

fn is_valid_version_suffix(raw: &str) -> bool {
    let s = raw.trim();
    !s.is_empty()
        && s.len() <= 32
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
}

/// Returns `true` when `raw` looks like a semantic/PEP440/NuGet version string or range spec
/// (e.g., `1.2.3`, `^1.2.3-rc.1`, `>=2.31.0, <3.0`, `[1.0.0, 2.0.0)`, `workspace:^1.2.0`).
///
/// When `allow_four_part` is `false`, bare 4-octet IPv4-like strings (e.g., `10.0.0.1`) are
/// rejected so non-version numeric dotted quads cannot slip through.
#[must_use]
pub(crate) fn looks_like_version_spec(raw: &str, allow_four_part: bool) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return false;
    }

    let mut has_dotted_version = false;
    for part in trimmed.split(',') {
        let cleaned = part.trim().trim_matches(['[', ']', '(', ')']).trim();
        if cleaned.is_empty() {
            continue;
        }
        if !looks_like_single_version(cleaned, allow_four_part) {
            return false;
        }
        has_dotted_version = true;
    }

    has_dotted_version
}

fn looks_like_single_version(raw: &str, allow_four_part: bool) -> bool {
    let s = raw.strip_prefix("workspace:").unwrap_or(raw).trim_start();

    let after_op = s
        .strip_prefix("===")
        .or_else(|| s.strip_prefix(">="))
        .or_else(|| s.strip_prefix("<="))
        .or_else(|| s.strip_prefix("~="))
        .or_else(|| s.strip_prefix("=="))
        .or_else(|| s.strip_prefix("!="))
        .or_else(|| s.strip_prefix('^'))
        .or_else(|| s.strip_prefix('~'))
        .or_else(|| s.strip_prefix('>'))
        .or_else(|| s.strip_prefix('<'))
        .or_else(|| s.strip_prefix('='))
        .unwrap_or(s)
        .trim_start();

    let had_prefix = after_op.len() != s.len() || raw.starts_with("workspace:");
    let core = after_op
        .strip_prefix('v')
        .or_else(|| after_op.strip_prefix('V'))
        .unwrap_or(after_op);

    let bytes = core.as_bytes();
    if bytes.first().is_none_or(|b| !b.is_ascii_digit()) {
        return false;
    }

    // Must have `digits.digits` (or `digits.*` / `digits.x`) so plain integers or words never match.
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if bytes.get(i) != Some(&b'.') {
        return false;
    }
    i += 1;
    if bytes
        .get(i)
        .is_none_or(|&b| !b.is_ascii_digit() && !matches!(b, b'*' | b'x' | b'X'))
    {
        return false;
    }

    if !bytes[i..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'_' | b'*'))
    {
        return false;
    }

    if !allow_four_part && !had_prefix && looks_like_bare_ipv4(core) {
        return false;
    }

    true
}

fn looks_like_bare_ipv4(core: &str) -> bool {
    let mut count = 0usize;
    for part in core.split('.') {
        count += 1;
        if count > 4 || part.is_empty() || part.parse::<u8>().is_err() {
            return false;
        }
    }
    count == 4
}

#[cfg(test)]
mod tests {
    use super::{ManifestFormat, is_version_only_line_change, looks_like_version_spec};

    #[test]
    fn recognizes_valid_version_specs_and_rejects_non_versions() {
        for valid in [
            "0.1.0",
            "1.2.3-rc.1+build.42",
            "^18.2.0",
            "~1.4.2",
            "workspace:^0.2.0",
            ">=2.31.0, <3.0.0",
            "[13.0.1, 14.0.0)",
            "1.2.*",
            "v2.0.1",
        ] {
            assert!(
                looks_like_version_spec(valid, false),
                "expected valid: {valid}"
            );
        }

        // 4-part .NET version allowed on explicit version fields, rejected as bare IPv4 elsewhere
        assert!(looks_like_version_spec("1.2.3.4", true));
        assert!(!looks_like_version_spec("10.0.0.1", false));

        for invalid in [
            "",
            "42",
            "MIT",
            "net9.0",
            "2024",
            "hello world",
            "AKIAIOSFODNN7EXAMPLE",
            "https://example.com/1.2.3",
        ] {
            assert!(
                !looks_like_version_spec(invalid, true),
                "expected invalid: {invalid}"
            );
        }
    }

    #[test]
    fn matches_manifest_version_lines_and_rejects_non_version_edits() {
        assert!(is_version_only_line_change(
            ManifestFormat::Xml,
            "<Version>1.2.3</Version>",
            "<Version>1.2.4</Version>",
            false,
        ));
        assert!(is_version_only_line_change(
            ManifestFormat::Xml,
            "<AssemblyVersion>1.2.3.4</AssemblyVersion>",
            "<AssemblyVersion>1.2.3.5</AssemblyVersion>",
            false,
        ));
        assert!(is_version_only_line_change(
            ManifestFormat::Xml,
            r#"<PackageReference Include="Serilog" Version="3.1.0" />"#,
            r#"<PackageReference Include="Serilog" Version="3.1.1" />"#,
            false,
        ));
        assert!(!is_version_only_line_change(
            ManifestFormat::Xml,
            r#"<PackageReference Include="Serilog" Version="3.1.0" />"#,
            r#"<PackageReference Include="NLog" Version="3.1.1" />"#,
            false,
        ));
        assert!(!is_version_only_line_change(
            ManifestFormat::Xml,
            "<TargetFramework>net8.0</TargetFramework>",
            "<TargetFramework>net9.0</TargetFramework>",
            false,
        ));

        assert!(is_version_only_line_change(
            ManifestFormat::Json,
            r#""version": "1.0.0","#,
            r#""version": "1.0.1","#,
            false,
        ));
        assert!(is_version_only_line_change(
            ManifestFormat::Json,
            r#""@acme/core": "^1.0.0","#,
            r#""@acme/core": "^1.0.1","#,
            true,
        ));
        // Non-version keys outside dependency sections MUST be rejected (e.g., IP or decimal config)
        assert!(!is_version_only_line_change(
            ManifestFormat::Json,
            r#""host": "10.0.0.1","#,
            r#""host": "10.0.0.2","#,
            false,
        ));
        assert!(!is_version_only_line_change(
            ManifestFormat::Json,
            r#""rate": "0.05","#,
            r#""rate": "0.10","#,
            false,
        ));
        assert!(!is_version_only_line_change(
            ManifestFormat::Json,
            r#""build": "tsc --noEmit","#,
            r#""build": "vite build","#,
            false,
        ));

        assert!(is_version_only_line_change(
            ManifestFormat::Toml,
            r#"version = "0.1.0""#,
            r#"version = "0.2.0""#,
            false,
        ));
        assert!(is_version_only_line_change(
            ManifestFormat::Toml,
            r#"diffvet-core = { path = "crates/diffvet-core", version = "0.1.0" }"#,
            r#"diffvet-core = { path = "crates/diffvet-core", version = "0.2.0" }"#,
            true,
        ));
        assert!(!is_version_only_line_change(
            ManifestFormat::Toml,
            r#"diffvet-core = { path = "crates/diffvet-core", version = "0.1.0" }"#,
            r#"diffvet-core = { path = "crates/diffvet-core", version = "0.2.0", features = ["extra"] }"#,
            true,
        ));
        assert!(is_version_only_line_change(
            ManifestFormat::Toml,
            r#""requests>=2.31.0","#,
            r#""requests>=2.32.0","#,
            false,
        ));
        // Non-dependency TOML keys with version-like strings (e.g., `[tool.coverage]`) MUST be rejected
        assert!(!is_version_only_line_change(
            ManifestFormat::Toml,
            r#"fail_under = "80.0""#,
            r#"fail_under = "10.0""#,
            false,
        ));
        assert!(!is_version_only_line_change(
            ManifestFormat::Toml,
            r#"rust-version = "1.85""#,
            r#"rust-version = "1.86""#,
            false,
        ));
    }
}
