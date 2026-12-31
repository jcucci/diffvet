//! Shared path-classification, comment-parsing, and hunk-anchoring helpers for Tier 1 rules.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;

use crate::diff::{DiffLineKind, FileDiff, Hunk, HunkId};

use super::heuristics::{LanguageHeuristics, SingleQuoteMode, SyntaxHook};

/// Parsed non-comment code and comment segments extracted from a single source line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LineParts<'a> {
    /// Non-comment code portion of the line (borrowed with zero allocation when no inline
    /// `/* ... */` block comment precedes trailing code).
    pub(crate) code: Cow<'a, str>,
    /// Ordered comment slices discovered on the line (inline `/* ... */` and/or trailing comments).
    pub(crate) comments: Vec<&'a str>,
}

/// Returns `true` if `path` looks like a test, spec, or test-fixture file.
///
/// Uses universal directory/filename conventions plus optional language-specific rules from
/// `profile` (such as [`SyntaxHook::PascalCaseTestSuffixes`]).
#[must_use]
pub(crate) fn is_test_file(path: &Path, profile: Option<&LanguageHeuristics>) -> bool {
    for component in path.components() {
        let seg = component.as_os_str().to_string_lossy().to_ascii_lowercase();
        if matches!(
            seg.as_str(),
            "test"
                | "tests"
                | "__tests__"
                | "spec"
                | "specs"
                | "testing"
                | "testdata"
                | "fixtures"
                | "__fixtures__"
                | "e2e"
                | "integration_tests"
                | "unit_tests"
        ) || has_any_extension(
            Path::new(&seg),
            &["tests", "test", "unittests", "integrationtests"],
        ) {
            return true;
        }
    }

    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = file_name.to_ascii_lowercase();

    if lower.starts_with("test_") || lower.starts_with("spec_") {
        return true;
    }

    let orig_stem = match file_name.rsplit_once('.') {
        Some((stem, _)) => stem,
        None => file_name,
    };
    let stem = match lower.rsplit_once('.') {
        Some((stem, _)) => stem,
        None => lower.as_str(),
    };

    if matches!(stem, "test" | "tests" | "spec" | "specs") {
        return true;
    }

    if stem.ends_with("_test")
        || stem.ends_with("_tests")
        || stem.ends_with("_spec")
        || has_any_extension(Path::new(stem), &["test", "tests", "spec", "specs"])
    {
        return true;
    }

    // C# / JVM PascalCase test naming (e.g., `OrderServiceTests.cs`, `OrderServiceTest.java`)
    // without misclassifying production stems like `contests.ts` or `protests.rs`.
    profile.is_some_and(|p| p.has_hook(SyntaxHook::PascalCaseTestSuffixes))
        && (orig_stem.ends_with("Tests")
            || orig_stem.ends_with("Test")
            || orig_stem.ends_with("Specs")
            || orig_stem.ends_with("Spec"))
}

fn has_any_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            extensions
                .iter()
                .any(|&cand| ext.eq_ignore_ascii_case(cand))
        })
}

/// Returns `true` if `path` is a prose documentation file (Markdown, plain text, reST, `AsciiDoc`).
#[must_use]
pub(crate) fn is_doc_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "md" | "markdown" | "mdx" | "txt" | "rst" | "adoc" | "asciidoc"
    )
}

/// Returns the [`SingleQuoteMode`] for `profile`, defaulting to [`SingleQuoteMode::StringLiteral`].
#[must_use]
pub(crate) fn single_quote_mode(profile: Option<&LanguageHeuristics>) -> SingleQuoteMode {
    profile.map_or(SingleQuoteMode::StringLiteral, |p| p.single_quote_mode)
}

fn supports_rust_cfg_test(profile: Option<&LanguageHeuristics>) -> bool {
    profile.is_some_and(|p| p.has_hook(SyntaxHook::RustCfgTestModules))
}

fn is_cfg_test_attr_line(trimmed: &str) -> bool {
    trimmed.starts_with("#[cfg(test)]") || trimmed.starts_with("#[cfg(all(test,")
}

fn is_mod_declaration(trimmed: &str) -> bool {
    if trimmed.starts_with("mod ") {
        return true;
    }
    if let Some(after_pub) = trimmed.strip_prefix("pub") {
        let rest = if let Some(after_vis) = after_pub.strip_prefix('(') {
            let Some((_, tail)) = after_vis.split_once(')') else {
                return false;
            };
            tail.trim_start()
        } else {
            after_pub.trim_start()
        };
        return rest.starts_with("mod ");
    }
    false
}

/// Returns `true` if `#[cfg(test)]` annotates a `mod` item (either on the same line or after
/// blank/comment/attribute lines), rather than a single top-of-file `use` or helper.
fn cfg_test_annotates_mod<'a, I>(first_line: &str, mut following_lines: I) -> bool
where
    I: Iterator<Item = &'a str>,
{
    if let Some(after_bracket) = first_line.find(']').map(|idx| first_line[idx + 1..].trim()) {
        if !after_bracket.is_empty() && !after_bracket.starts_with("//") {
            return is_mod_declaration(after_bracket);
        }
    }

    for next in &mut following_lines {
        let trimmed = next.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with("#[") {
            continue;
        }
        return is_mod_declaration(trimmed);
    }

    false
}

/// Returns the 1-based line number of the first `#[cfg(test)] mod ...` block in a file's
/// after-content, when `profile` enables [`SyntaxHook::RustCfgTestModules`].
#[must_use]
pub(crate) fn rust_cfg_test_start_line(
    file: &FileDiff,
    profile: Option<&LanguageHeuristics>,
) -> Option<u32> {
    let content = file.after_content_utf8()?;
    rust_cfg_test_ranges(content, profile)
        .first()
        .map(|&(start, _)| start)
}

/// Returns 1-based inclusive `(start_line, end_line)` spans for every `#[cfg(test)] mod ...`
/// block (inline `{ ... }` or external `mod tests;`) in `content`, when `profile` enables
/// [`SyntaxHook::RustCfgTestModules`].
#[must_use]
pub(crate) fn rust_cfg_test_ranges(
    content: &str,
    profile: Option<&LanguageHeuristics>,
) -> Vec<(u32, u32)> {
    if !supports_rust_cfg_test(profile) {
        return Vec::new();
    }
    let lines: Vec<&str> = content.lines().collect();
    let mut ranges = Vec::new();
    let mut idx = 0usize;

    while idx < lines.len() {
        let trimmed = lines[idx].trim();
        if !is_cfg_test_attr_line(trimmed)
            || !cfg_test_annotates_mod(trimmed, lines[idx + 1..].iter().copied())
        {
            idx += 1;
            continue;
        }

        let start_line = u32::try_from(idx + 1).unwrap_or(u32::MAX);
        let end_idx = find_cfg_test_mod_end_idx(&lines, idx);
        let end_line = u32::try_from(end_idx + 1).unwrap_or(u32::MAX);
        ranges.push((start_line, end_line));
        idx = end_idx + 1;
    }

    ranges
}

fn find_cfg_test_mod_end_idx(lines: &[&str], start_idx: usize) -> usize {
    let mut end_idx = start_idx;
    let mut saw_open_brace = false;
    let mut brace_depth = 0usize;

    for (scan, line) in lines.iter().enumerate().skip(start_idx) {
        end_idx = scan;
        let parts = split_line_code_and_comments(line, SingleQuoteMode::CharOrLifetime);
        let code =
            strip_string_literal_contents(parts.code.as_ref(), SingleQuoteMode::CharOrLifetime);
        if advance_mod_brace_depth(code.as_ref(), &mut saw_open_brace, &mut brace_depth) {
            break;
        }
    }

    end_idx
}

fn advance_mod_brace_depth(code: &str, saw_open_brace: &mut bool, brace_depth: &mut usize) -> bool {
    for ch in code.chars() {
        match ch {
            '{' => {
                *saw_open_brace = true;
                *brace_depth = brace_depth.saturating_add(1);
            }
            '}' if *saw_open_brace => {
                *brace_depth = brace_depth.saturating_sub(1);
                if *brace_depth == 0 {
                    return true;
                }
            }
            ';' if !*saw_open_brace => return true,
            _ => {}
        }
    }
    false
}

/// Returns `true` if the removed hunk line at `idx` introduces a `#[cfg(test)] mod ...` section
/// in the before-version of a patch-only hunk.
#[must_use]
pub(crate) fn hunk_removed_line_starts_cfg_test_mod(
    profile: Option<&LanguageHeuristics>,
    hunk: &Hunk,
    idx: usize,
) -> bool {
    if !supports_rust_cfg_test(profile) {
        return false;
    }
    let trimmed = hunk.lines[idx].content.trim();
    if !is_cfg_test_attr_line(trimmed) {
        return false;
    }
    cfg_test_annotates_mod(
        trimmed,
        hunk.lines[idx + 1..]
            .iter()
            .filter(|l| l.kind != DiffLineKind::Added)
            .map(|l| l.content.as_str()),
    )
}

/// Returns `true` if the hunk line at `idx` introduces a `#[cfg(test)] mod ...` section.
#[must_use]
pub(crate) fn hunk_line_starts_cfg_test_mod(
    profile: Option<&LanguageHeuristics>,
    hunk: &Hunk,
    idx: usize,
) -> bool {
    if !supports_rust_cfg_test(profile) {
        return false;
    }
    let trimmed = hunk.lines[idx].content.trim();
    if !is_cfg_test_attr_line(trimmed) {
        return false;
    }
    cfg_test_annotates_mod(
        trimmed,
        hunk.lines[idx + 1..]
            .iter()
            .filter(|l| l.kind != DiffLineKind::Removed)
            .map(|l| l.content.as_str()),
    )
}

/// Returns `true` if a hunk's section header indicates a Rust `#[cfg(test)]` module.
#[must_use]
pub(crate) fn hunk_header_looks_like_rust_tests(
    profile: Option<&LanguageHeuristics>,
    hunk: &Hunk,
) -> bool {
    if !supports_rust_cfg_test(profile) {
        return false;
    }
    hunk.section_header.as_deref().is_some_and(|header| {
        let trimmed = header.trim();
        trimmed.starts_with("mod tests")
            || trimmed.starts_with("mod test")
            || trimmed.contains(" mod tests")
            || trimmed.contains(" mod test ")
            || trimmed.contains("#[cfg(test)]")
    })
}

/// Returns `true` if `new_line_no` (in new-file coordinates) falls within a Rust `#[cfg(test)]`
/// test module of the file.
#[must_use]
pub(crate) fn is_rust_test_line(
    profile: Option<&LanguageHeuristics>,
    hunk: &Hunk,
    cfg_test_line: Option<u32>,
    new_line_no: Option<u32>,
    saw_cfg_test_in_hunk: bool,
) -> bool {
    if !supports_rust_cfg_test(profile) {
        return false;
    }
    if saw_cfg_test_in_hunk || hunk_header_looks_like_rust_tests(profile, hunk) {
        return true;
    }
    match (cfg_test_line, new_line_no) {
        (Some(start), Some(current)) => current >= start,
        (Some(start), None) => hunk.new_start >= start,
        (None, _) => false,
    }
}

/// Returns `true` when a `#`-prefixed line is a language attribute or preprocessor directive
/// rather than a Python/shell/Ruby/YAML/TOML comment.
#[must_use]
pub(crate) fn is_hash_directive(trimmed: &str) -> bool {
    trimmed.starts_with("#[")
        || trimmed.starts_with("#![")
        || trimmed.starts_with("#pragma")
        || trimmed.starts_with("#include")
        || trimmed.starts_with("#define")
        || trimmed.starts_with("#undef")
        || trimmed.starts_with("#if")
        || trimmed.starts_with("#elif")
        || trimmed.starts_with("#else")
        || trimmed.starts_with("#endif")
        || trimmed.starts_with("#region")
        || trimmed.starts_with("#endregion")
        || trimmed.starts_with("#warning")
        || trimmed.starts_with("#error")
        || trimmed.starts_with("#nullable")
}

/// Strips the interior contents of single- and double-quoted string literals from `code`,
/// preserving the surrounding quote delimiters (e.g., `"skip 'x'"` -> `""`) so structural
/// keyword hooks cannot false-match text inside string literals.
#[must_use]
pub(crate) fn strip_string_literal_contents(
    code: &str,
    quote_mode: SingleQuoteMode,
) -> Cow<'_, str> {
    if !code.contains(['"', '\'']) {
        return Cow::Borrowed(code);
    }

    let mut out = String::with_capacity(code.len());
    let mut active_quote: Option<char> = None;
    let mut escaped = false;

    for ch in code.chars() {
        if let Some(q) = active_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                out.push(ch);
                active_quote = None;
            }
            continue;
        }

        if ch == '"' || (ch == '\'' && quote_mode == SingleQuoteMode::StringLiteral) {
            out.push(ch);
            active_quote = Some(ch);
        } else {
            out.push(ch);
        }
    }

    Cow::Owned(out)
}

/// Splits `line` into its non-comment code portion and any comment spans, respecting quoted
/// string literals, inline `/* ... */` block comments, and the active [`SingleQuoteMode`].
#[must_use]
pub(crate) fn split_line_code_and_comments(
    line: &str,
    quote_mode: SingleQuoteMode,
) -> LineParts<'_> {
    let trimmed = line.trim_start();
    let leading_ws = line.len() - trimmed.len();

    // Block comment continuation line (`* ...` or `*`).
    if trimmed == "*" || trimmed.starts_with("* ") || trimmed.starts_with("*\t") {
        return LineParts {
            code: Cow::Borrowed(""),
            comments: vec![&line[leading_ws..]],
        };
    }

    let bytes = line.as_bytes();
    let mut i = 0;
    let mut code_start = 0;
    let mut quote: Option<u8> = None;
    let mut first_span: Option<(usize, usize)> = None;
    let mut extra_spans: Vec<(usize, usize)> = Vec::new();
    let mut comments: Vec<&str> = Vec::new();

    // Handle lines starting with closing `*/` (possibly followed by code on the same line).
    if trimmed.starts_with("*/") {
        let close_end = leading_ws + 2;
        comments.push(&line[leading_ws..close_end]);
        i = close_end;
        code_start = close_end;
    }

    while i < bytes.len() {
        if let Some(q) = quote {
            i = advance_in_quote(bytes, i, q, &mut quote);
            continue;
        }

        if let Some(next_i) = try_consume_quote_start(bytes, i, quote_mode, &mut quote) {
            i = next_i;
            continue;
        }

        if let Some(comment_match) = match_comment_at(line, bytes, i) {
            if i > code_start {
                record_code_span((code_start, i), &mut first_span, &mut extra_spans);
            }
            match comment_match {
                CommentMatch::ToEndOfLine => {
                    comments.push(&line[i..]);
                    code_start = bytes.len();
                    break;
                }
                CommentMatch::Closed(close_end) => {
                    comments.push(&line[i..close_end]);
                    i = close_end;
                    code_start = close_end;
                }
            }
            continue;
        }

        i += 1;
    }

    if code_start < bytes.len() {
        record_code_span((code_start, bytes.len()), &mut first_span, &mut extra_spans);
    }

    LineParts {
        code: join_code_spans(line, first_span, &extra_spans),
        comments,
    }
}

fn record_code_span(
    span: (usize, usize),
    first_span: &mut Option<(usize, usize)>,
    extra_spans: &mut Vec<(usize, usize)>,
) {
    if first_span.is_none() {
        *first_span = Some(span);
    } else {
        extra_spans.push(span);
    }
}

enum CommentMatch {
    ToEndOfLine,
    Closed(usize),
}

fn advance_in_quote(bytes: &[u8], i: usize, q: u8, quote: &mut Option<u8>) -> usize {
    if bytes[i] == b'\\' && q != b'`' {
        return i + 2;
    }
    if bytes[i] == q {
        *quote = None;
    }
    i + 1
}

fn try_consume_quote_start(
    bytes: &[u8],
    i: usize,
    quote_mode: SingleQuoteMode,
    quote: &mut Option<u8>,
) -> Option<usize> {
    match bytes[i] {
        b'"' | b'`' => {
            *quote = Some(bytes[i]);
            Some(i + 1)
        }
        b'\'' => match quote_mode {
            SingleQuoteMode::CharOrLifetime => {
                Some(skip_rust_char_literal(bytes, i).unwrap_or(i + 1))
            }
            SingleQuoteMode::StringLiteral => {
                *quote = Some(b'\'');
                Some(i + 1)
            }
        },
        _ => None,
    }
}

fn match_comment_at(line: &str, bytes: &[u8], i: usize) -> Option<CommentMatch> {
    match bytes[i] {
        b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => Some(CommentMatch::ToEndOfLine),
        b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => Some(
            line[i + 2..]
                .find("*/")
                .map_or(CommentMatch::ToEndOfLine, |rel| {
                    CommentMatch::Closed(i + 2 + rel + 2)
                }),
        ),
        b'-' if i + 1 < bytes.len()
            && bytes[i + 1] == b'-'
            && (i == 0 || bytes[i - 1].is_ascii_whitespace()) =>
        {
            Some(CommentMatch::ToEndOfLine)
        }
        b'<' if line[i..].starts_with("<!--") => Some(
            line[i + 4..]
                .find("-->")
                .map_or(CommentMatch::ToEndOfLine, |rel| {
                    CommentMatch::Closed(i + 4 + rel + 3)
                }),
        ),
        b'#' if !is_hash_directive(&line[i..])
            && (i == 0 || bytes[i - 1].is_ascii_whitespace()) =>
        {
            Some(CommentMatch::ToEndOfLine)
        }
        _ => None,
    }
}

fn join_code_spans<'a>(
    line: &'a str,
    first_span: Option<(usize, usize)>,
    extra_spans: &[(usize, usize)],
) -> Cow<'a, str> {
    let Some((first_start, first_end)) = first_span else {
        return Cow::Borrowed("");
    };
    if extra_spans.is_empty() {
        return Cow::Borrowed(&line[first_start..first_end]);
    }

    let extra_len: usize = extra_spans.iter().map(|(s, e)| e - s).sum();
    let mut joined =
        String::with_capacity((first_end - first_start) + extra_len + extra_spans.len());
    joined.push_str(&line[first_start..first_end]);
    for &(s, e) in extra_spans {
        joined.push(' ');
        joined.push_str(&line[s..e]);
    }
    Cow::Owned(joined)
}

/// If `bytes[idx]` starts a Rust character literal (`'a'`, `'\n'`, `'\x7f'`, `'\u{...}'`),
/// returns the byte index immediately following the closing `'`. Otherwise returns `None`
/// (e.g., for lifetimes like `'a` or `'static`).
fn skip_rust_char_literal(bytes: &[u8], idx: usize) -> Option<usize> {
    let next = *bytes.get(idx + 1)?;
    if next == b'\\' {
        // Escape char literal such as `'\n'`, `'\''`, `'\x41'`, `'\u{1F600}'`.
        let mut j = idx + 2;
        if j >= bytes.len() {
            return None;
        }
        j += 1;
        while j < bytes.len() && j <= idx + 12 {
            if bytes[j] == b'\'' {
                return Some(j + 1);
            }
            j += 1;
        }
        return None;
    }

    // Single ASCII character literal `'x'`.
    if next.is_ascii() {
        return (bytes.get(idx + 2) == Some(&b'\'')).then_some(idx + 3);
    }

    // Single multi-byte UTF-8 character literal (2..=4 bytes followed by `'`).
    for len in 2..=4 {
        if bytes.get(idx + 1 + len) == Some(&b'\'') {
            return Some(idx + 2 + len);
        }
    }
    None
}

/// Returns `true` if `b` is an ASCII identifier character (`[A-Za-z0-9_]`).
#[must_use]
pub(crate) const fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Returns `true` if `haystack` contains `needle` with identifier boundaries on both ends.
#[must_use]
pub(crate) fn contains_word(haystack: &str, needle: &str) -> bool {
    find_word(haystack, needle).is_some()
}

/// Finds the first byte offset of `needle` in `haystack` bounded by non-identifier bytes.
#[must_use]
pub(crate) fn find_word(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let bytes = haystack.as_bytes();
    let step = needle.chars().next().map_or(1, char::len_utf8);
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let idx = start + rel;
        let before_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        let end = idx + needle.len();
        let after_ok = end == bytes.len() || !is_ident_byte(bytes[end]);
        if before_ok && after_ok {
            return Some(idx);
        }
        start = idx + step;
    }
    None
}

/// Finds the first byte offset of `needle` in `haystack` preceded by a non-identifier byte.
#[must_use]
pub(crate) fn find_with_leading_boundary(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let bytes = haystack.as_bytes();
    let step = needle.chars().next().map_or(1, char::len_utf8);
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let idx = start + rel;
        let before_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        if before_ok {
            return Some(idx);
        }
        start = idx + step;
    }
    None
}

/// Builds a multiset of trimmed removed lines in `hunk` to avoid flagging re-indented existing lines.
#[must_use]
pub(crate) fn removed_line_counts(hunk: &Hunk) -> HashMap<&str, usize> {
    let mut counts = HashMap::new();
    for line in &hunk.lines {
        if line.kind == DiffLineKind::Removed {
            *counts.entry(line.content.trim()).or_insert(0) += 1;
        }
    }
    counts
}

/// Consumes one occurrence of `trimmed` from `removed_counts`, returning `true` if it matched
/// an identical removed line in the same hunk (e.g., pure re-indentation or line move).
pub(crate) fn consume_removed_match(
    removed_counts: &mut HashMap<&str, usize>,
    trimmed: &str,
) -> bool {
    if let Some(count) = removed_counts.get_mut(trimmed) {
        if *count > 0 {
            *count -= 1;
            return true;
        }
    }
    false
}

/// Computes a 1-based new-file line anchor near `removed_idx` inside `hunk`.
#[must_use]
pub(crate) fn anchor_line_for_removed_index(hunk: &Hunk, removed_idx: usize) -> u32 {
    if let Some(line_no) = hunk.lines[removed_idx..]
        .iter()
        .find_map(|line| line.new_line_no)
    {
        return line_no;
    }
    if let Some(line_no) = hunk.lines[..removed_idx]
        .iter()
        .rev()
        .find_map(|line| line.new_line_no)
    {
        return line_no;
    }
    hunk.new_start.max(1)
}

/// Computes a representative `(line_start, line_end, hunk_id)` anchor for a file-level finding.
#[must_use]
pub(crate) fn first_hunk_anchor(file: &FileDiff) -> (u32, u32, Option<HunkId>) {
    let Some(hunk) = file.hunks.first() else {
        return (1, 1, None);
    };

    let line = hunk
        .lines
        .iter()
        .find(|line| line.kind == DiffLineKind::Added)
        .and_then(|line| line.new_line_no)
        .or_else(|| {
            hunk.lines
                .iter()
                .position(|line| line.kind == DiffLineKind::Removed)
                .map(|idx| anchor_line_for_removed_index(hunk, idx))
        })
        .unwrap_or_else(|| hunk.new_start.max(1));

    (line, line, Some(hunk.id.clone()))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        contains_word, is_doc_file, is_test_file, rust_cfg_test_ranges,
        split_line_code_and_comments,
    };
    use crate::rules::heuristics::{HeuristicRegistry, SingleQuoteMode};

    #[test]
    fn rust_cfg_test_ranges_tracks_balanced_braces_external_mods_and_string_braces() {
        let registry = HeuristicRegistry::with_builtin_defaults();
        let rust = registry.language_by_id("rust");
        let src = concat!(
            "pub fn prod() -> &'static str {\n",
            "    \"prod\"\n",
            "}\n",
            "\n",
            "#[cfg(test)]\n",
            "mod external_tests;\n",
            "\n",
            "#[cfg(test)]\n",
            "mod inline_tests {\n",
            "    #[test]\n",
            "    fn handles_braces() {\n",
            "        let s = \"{{{\";\n",
            "        assert_eq!(s.len(), 3);\n",
            "    }\n",
            "}\n",
            "\n",
            "fn prod_after_tests() -> i32 {\n",
            "    42\n",
            "}\n",
        );

        assert_eq!(rust_cfg_test_ranges(src, rust), vec![(5, 6), (8, 15)]);
        assert_eq!(
            rust_cfg_test_ranges(src, registry.language_by_id("python")),
            Vec::new()
        );
    }

    #[test]
    fn classifies_test_and_doc_paths() {
        let registry = HeuristicRegistry::with_builtin_defaults();
        let check_test = |p: &str| {
            let path = Path::new(p);
            is_test_file(path, registry.language_for_path(path))
        };

        assert!(check_test("tests/auth_test.rs"));
        assert!(check_test("src/Orders.Tests/OrderServiceTests.cs"));
        assert!(check_test("src/OrderServiceTests.cs"));
        assert!(check_test("web/src/App.spec.tsx"));
        assert!(check_test("pkg/handler_test.go"));
        assert!(check_test("app/test_billing.py"));
        assert!(!check_test("src/order_service.rs"));
        assert!(!check_test("src/attestation.rs"));
        assert!(!check_test("src/contests.ts"));
        assert!(!check_test("src/protests.rs"));

        assert!(is_doc_file(Path::new("README.md")));
        assert!(is_doc_file(Path::new("docs/PRD.markdown")));
        assert!(!is_doc_file(Path::new("src/main.rs")));
    }

    #[test]
    fn splits_comments_respecting_single_quoted_strings_rust_lifetimes_and_inline_blocks() {
        // Double-quoted URLs do not start `//` comments
        let parts = split_line_code_and_comments(
            r#"const url = "https://example.com"; // real comment"#,
            SingleQuoteMode::StringLiteral,
        );
        assert_eq!(parts.code.trim(), r#"const url = "https://example.com";"#);
        assert_eq!(parts.comments, vec!["// real comment"]);

        // Single-quoted strings in JS/TS/Python do NOT trigger Rust lifetime logic
        let py_parts = split_line_code_and_comments(
            "msg = 'hello # world'  # noqa: E501",
            SingleQuoteMode::StringLiteral,
        );
        assert_eq!(py_parts.code.trim(), "msg = 'hello # world'");
        assert_eq!(py_parts.comments, vec!["# noqa: E501"]);

        let js_parts = split_line_code_and_comments(
            "fetch('https://example.com/TODO'); setTimeout(fn, 100);",
            SingleQuoteMode::StringLiteral,
        );
        assert_eq!(
            js_parts.code.trim(),
            "fetch('https://example.com/TODO'); setTimeout(fn, 100);"
        );
        assert_eq!(js_parts.comments, Vec::<&str>::new());

        // Rust lifetimes still work without breaking trailing comments
        let rs_parts = split_line_code_and_comments(
            "let x: &'a str = \"hi\"; // note",
            SingleQuoteMode::CharOrLifetime,
        );
        assert_eq!(rs_parts.code.trim(), "let x: &'a str = \"hi\";");
        assert_eq!(rs_parts.comments, vec!["// note"]);

        // Inline `/* ... */` before code preserves both code and comment
        let inline_parts = split_line_code_and_comments(
            "/* flaky */ it.skip('renders', () => {});",
            SingleQuoteMode::StringLiteral,
        );
        assert_eq!(inline_parts.code.trim(), "it.skip('renders', () => {});");
        assert_eq!(inline_parts.comments, vec!["/* flaky */"]);

        // Directives are code, not comments
        let pragma = split_line_code_and_comments(
            "#pragma warning disable CS0168",
            SingleQuoteMode::StringLiteral,
        );
        assert_eq!(pragma.code.trim(), "#pragma warning disable CS0168");
        assert_eq!(pragma.comments, Vec::<&str>::new());

        assert!(contains_word("TODO: fix me", "TODO"));
        assert!(!contains_word("struct TodoList", "TODO"));
    }
}
