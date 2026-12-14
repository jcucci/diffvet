//! Lightweight glob pattern syntax validation and path matching shared across `diffvet-core`.

use std::path::Path;

use super::error::{ConfigError, ConfigSource};

/// Maximum number of brace-expansion variants evaluated for a single pattern to avoid
/// exponential blowup on adversarial inputs.
const MAX_BRACE_EXPANSIONS: usize = 256;

/// Maximum recursion depth for nested/chained brace expansion to prevent stack overflow
/// on untrusted `.diffvet.toml` patterns.
const MAX_BRACE_DEPTH: usize = 16;

/// Validates that a glob pattern is non-empty and has balanced character classes and braces.
pub(crate) fn validate_glob_pattern(
    pattern: &str,
    source: &ConfigSource,
    field: &str,
) -> Result<(), ConfigError> {
    if pattern.trim().is_empty() {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: "glob pattern cannot be empty".to_owned(),
        });
    }

    if pattern.contains('\0') {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: "glob pattern cannot contain NUL bytes".to_owned(),
        });
    }

    let mut chars = pattern.chars().peekable();
    let mut in_class = false;
    let mut class_start = false;
    let mut brace_depth: usize = 0;

    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if chars.next().is_none() {
                return Err(ConfigError::InvalidValue {
                    origin: source.clone(),
                    field: field.to_owned(),
                    message: format!("glob pattern `{pattern}` has a trailing escape `\\`"),
                });
            }
            class_start = false;
            continue;
        }

        if in_class {
            if ch == ']' && !class_start {
                in_class = false;
            } else if class_start && (ch == '!' || ch == '^') {
                // Negation prefix right after `[` still allows a literal `]` next.
                continue;
            } else {
                class_start = false;
            }
            continue;
        }

        match ch {
            '[' => {
                in_class = true;
                class_start = true;
            }
            '{' => {
                brace_depth += 1;
            }
            '}' => {
                let Some(next_depth) = brace_depth.checked_sub(1) else {
                    return Err(ConfigError::InvalidValue {
                        origin: source.clone(),
                        field: field.to_owned(),
                        message: format!("glob pattern `{pattern}` has an unmatched `}}`"),
                    });
                };
                brace_depth = next_depth;
            }
            _ => {}
        }
    }

    if in_class {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!("glob pattern `{pattern}` has an unclosed `[` character class"),
        });
    }

    if brace_depth > 0 {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!("glob pattern `{pattern}` has an unclosed `{{` alternation"),
        });
    }

    Ok(())
}

/// Precompiled set of glob patterns for repeated path matching without re-parsing per file.
#[derive(Debug, Clone, Default)]
pub(crate) struct GlobSet {
    variants: Vec<CompiledPattern>,
}

impl GlobSet {
    /// Compiles all glob strings in `patterns` into a reusable [`GlobSet`].
    #[must_use]
    pub(crate) fn compile(patterns: &[String]) -> Self {
        let mut variants = Vec::new();
        for pattern in patterns {
            compile_pattern_into(pattern.as_str(), &mut variants);
        }
        Self { variants }
    }

    /// Returns `true` if `path` matches any compiled glob in this set.
    #[must_use]
    pub(crate) fn is_match(&self, path: &Path) -> bool {
        if self.variants.is_empty() {
            return false;
        }
        let normalized_path = normalize_path_for_glob(path);
        let path_str = normalized_path.trim_start_matches('/');
        let target_segments: Vec<&str> =
            path_str.split('/').filter(|seg| !seg.is_empty()).collect();
        let basename = target_segments.last().copied().unwrap_or(path_str);

        self.variants
            .iter()
            .any(|variant| variant.matches(path_str, basename, &target_segments))
    }
}

/// Returns `true` if `path` matches any glob pattern in `patterns`.
#[must_use]
pub(crate) fn matches_any_glob(patterns: &[String], path: &Path) -> bool {
    if patterns.is_empty() {
        return false;
    }
    let normalized_path = normalize_path_for_glob(path);
    let path_str = normalized_path.trim_start_matches('/');
    let target_segments: Vec<&str> = path_str.split('/').filter(|seg| !seg.is_empty()).collect();
    let basename = target_segments.last().copied().unwrap_or(path_str);

    patterns.iter().any(|pattern| {
        let mut variants = Vec::new();
        compile_pattern_into(pattern.as_str(), &mut variants);
        variants
            .iter()
            .any(|variant| variant.matches(path_str, basename, &target_segments))
    })
}

/// Returns `true` if repository-relative `path` matches `pattern`.
///
/// Supported syntax matches [`validate_glob_pattern`]:
/// - `*` matches any sequence of characters within a single path segment
/// - `?` matches any single character within a single path segment
/// - `**` matches zero or more path segments
/// - `[abc]`, `[a-z]`, `[!a-z]`, `[^a-z]` match character classes
/// - `{a,b}` matches brace alternations
/// - `\x` matches a literal character `x`
///
/// Patterns without `/` match either the full normalized path or its file name (basename),
/// matching standard `.gitignore` / manifest glob conventions (e.g. `*.csproj` matches
/// `src/App/App.csproj`). Patterns containing `/` (including root-anchored patterns like
/// `/*.rs`) match against the full normalized path.
#[cfg(test)]
#[must_use]
pub(crate) fn glob_matches(pattern: &str, path: &Path) -> bool {
    let set = GlobSet::compile(&[pattern.to_owned()]);
    set.is_match(path)
}

#[derive(Debug, Clone)]
enum CompiledPattern {
    MatchAll,
    BasenameOrFull(Vec<SegmentToken>),
    Segments(Vec<CompiledSegment>),
}

#[derive(Debug, Clone)]
enum CompiledSegment {
    GlobStar,
    Tokens(Vec<SegmentToken>),
}

impl CompiledPattern {
    fn matches(&self, full_path: &str, basename: &str, target_segments: &[&str]) -> bool {
        match self {
            Self::MatchAll => true,
            Self::BasenameOrFull(tokens) => {
                match_tokens(tokens, full_path) || match_tokens(tokens, basename)
            }
            Self::Segments(pattern_segments) => {
                match_compiled_segments(pattern_segments, target_segments)
            }
        }
    }
}

fn compile_pattern_into(pattern: &str, out: &mut Vec<CompiledPattern>) {
    let trimmed_pattern = strip_leading_dot_slash(pattern);
    if trimmed_pattern.is_empty() {
        return;
    }

    let mut expanded = Vec::new();
    expand_braces(trimmed_pattern, 0, &mut expanded);

    for variant in expanded {
        out.push(compile_expanded_glob(&variant));
    }
}

fn compile_expanded_glob(raw_pattern: &str) -> CompiledPattern {
    let root_anchored = raw_pattern.starts_with('/');
    let pattern = raw_pattern.trim_start_matches('/');

    if pattern == "**" {
        return CompiledPattern::MatchAll;
    }

    if !root_anchored && !pattern.contains('/') {
        return CompiledPattern::BasenameOrFull(tokenize_segment(pattern));
    }

    let segments = pattern
        .split('/')
        .filter(|seg| !seg.is_empty())
        .map(|seg| {
            if seg == "**" {
                CompiledSegment::GlobStar
            } else {
                CompiledSegment::Tokens(tokenize_segment(seg))
            }
        })
        .collect();
    CompiledPattern::Segments(segments)
}

fn normalize_path_for_glob(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let slashed = raw.replace('\\', "/");
    strip_leading_dot_slash(&slashed).to_owned()
}

fn strip_leading_dot_slash(mut s: &str) -> &str {
    while let Some(rest) = s.strip_prefix("./") {
        s = rest;
    }
    s
}

fn expand_braces(pattern: &str, depth: usize, out: &mut Vec<String>) {
    if out.len() >= MAX_BRACE_EXPANSIONS {
        return;
    }
    if depth >= MAX_BRACE_DEPTH {
        out.push(pattern.to_owned());
        return;
    }

    let Some((open_idx, close_idx, alternatives)) = find_first_brace_group(pattern) else {
        out.push(pattern.to_owned());
        return;
    };

    let prefix = &pattern[..open_idx];
    let suffix = &pattern[close_idx + 1..];

    for alt in alternatives {
        if out.len() >= MAX_BRACE_EXPANSIONS {
            break;
        }
        let mut combined = String::with_capacity(prefix.len() + alt.len() + suffix.len());
        combined.push_str(prefix);
        combined.push_str(alt);
        combined.push_str(suffix);
        expand_braces(&combined, depth + 1, out);
    }
}

fn find_first_brace_group(pattern: &str) -> Option<(usize, usize, Vec<&str>)> {
    let mut chars = pattern.char_indices().peekable();
    let mut in_class = false;
    let mut class_start = false;

    while let Some((idx, ch)) = chars.next() {
        if ch == '\\' {
            let _ = chars.next();
            class_start = false;
            continue;
        }

        if in_class {
            if ch == ']' && !class_start {
                in_class = false;
            } else if class_start && (ch == '!' || ch == '^') {
                continue;
            } else {
                class_start = false;
            }
            continue;
        }

        if ch == '[' {
            in_class = true;
            class_start = true;
            continue;
        }

        if ch == '{' {
            let open_idx = idx;
            let mut depth: usize = 1;
            let mut inner_class = false;
            let mut inner_class_start = false;
            let mut alternatives = Vec::new();
            let mut alt_start = idx + 1;

            while let Some((j, c)) = chars.next() {
                if c == '\\' {
                    let _ = chars.next();
                    inner_class_start = false;
                    continue;
                }
                if inner_class {
                    if c == ']' && !inner_class_start {
                        inner_class = false;
                    } else if inner_class_start && (c == '!' || c == '^') {
                        continue;
                    } else {
                        inner_class_start = false;
                    }
                    continue;
                }
                match c {
                    '[' => {
                        inner_class = true;
                        inner_class_start = true;
                    }
                    '{' => depth += 1,
                    ',' if depth == 1 => {
                        alternatives.push(&pattern[alt_start..j]);
                        alt_start = j + 1;
                    }
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            alternatives.push(&pattern[alt_start..j]);
                            // Only treat `{a,b}` with at least one comma as brace alternation;
                            // leave literal `{foo}` groups unexpanded.
                            if alternatives.len() > 1 {
                                return Some((open_idx, j, alternatives));
                            }
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    None
}

fn match_compiled_segments(pattern_segments: &[CompiledSegment], target_segments: &[&str]) -> bool {
    let m = target_segments.len();
    let mut dp = vec![false; m + 1];
    dp[0] = true;

    for pat_seg in pattern_segments {
        let mut next = vec![false; m + 1];
        match pat_seg {
            CompiledSegment::GlobStar => {
                // `**` matches zero or more path segments.
                let mut matched_so_far = false;
                for j in 0..=m {
                    matched_so_far = matched_so_far || dp[j];
                    next[j] = matched_so_far;
                }
            }
            CompiledSegment::Tokens(tokens) => {
                for j in 1..=m {
                    if dp[j - 1] && match_tokens(tokens, target_segments[j - 1]) {
                        next[j] = true;
                    }
                }
            }
        }
        dp = next;
    }

    dp[m]
}

#[derive(Debug, Clone)]
enum SegmentToken {
    Star,
    Any,
    Literal(char),
    Class {
        negated: bool,
        items: Vec<ClassItem>,
    },
}

#[derive(Debug, Clone)]
enum ClassItem {
    Single(char),
    Range(char, char),
}

fn tokenize_segment(pattern: &str) -> Vec<SegmentToken> {
    let mut tokens = Vec::new();
    let mut chars = pattern.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '*' => {
                if !matches!(tokens.last(), Some(SegmentToken::Star)) {
                    tokens.push(SegmentToken::Star);
                }
            }
            '?' => tokens.push(SegmentToken::Any),
            '\\' => {
                if let Some(escaped) = chars.next() {
                    tokens.push(SegmentToken::Literal(escaped));
                }
            }
            '[' => {
                let mut negated = false;
                if matches!(chars.peek(), Some('!' | '^')) {
                    negated = true;
                    let _ = chars.next();
                }

                let mut items = Vec::new();
                let mut first = true;
                let mut closed = false;

                while let Some(c) = chars.next() {
                    if c == ']' && !first {
                        closed = true;
                        break;
                    }
                    first = false;

                    let start_char = if c == '\\' {
                        match chars.next() {
                            Some(escaped) => escaped,
                            None => break,
                        }
                    } else {
                        c
                    };

                    if matches!(chars.peek(), Some('-')) {
                        let mut lookahead = chars.clone();
                        let _ = lookahead.next(); // consume '-'
                        match lookahead.next() {
                            Some(']') | None => {
                                items.push(ClassItem::Single(start_char));
                            }
                            Some(end_raw) => {
                                let _ = chars.next(); // consume '-'
                                let end_char = if end_raw == '\\' {
                                    let _ = chars.next();
                                    chars.next().unwrap_or(end_raw)
                                } else {
                                    let _ = chars.next();
                                    end_raw
                                };
                                items.push(ClassItem::Range(start_char, end_char));
                            }
                        }
                    } else {
                        items.push(ClassItem::Single(start_char));
                    }
                }

                if closed {
                    tokens.push(SegmentToken::Class { negated, items });
                } else {
                    tokens.push(SegmentToken::Literal('['));
                }
            }
            other => tokens.push(SegmentToken::Literal(other)),
        }
    }

    tokens
}

fn match_tokens(tokens: &[SegmentToken], text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();

    let mut token_idx = 0;
    let mut char_idx = 0;
    let mut star_token_idx: Option<usize> = None;
    let mut star_char_idx = 0;

    while char_idx < chars.len() {
        if let Some(token) = tokens.get(token_idx) {
            match token {
                SegmentToken::Star => {
                    star_token_idx = Some(token_idx);
                    star_char_idx = char_idx;
                    token_idx += 1;
                    continue;
                }
                SegmentToken::Any => {
                    token_idx += 1;
                    char_idx += 1;
                    continue;
                }
                SegmentToken::Literal(expected) if *expected == chars[char_idx] => {
                    token_idx += 1;
                    char_idx += 1;
                    continue;
                }
                SegmentToken::Class { negated, items }
                    if matches_class(*negated, items, chars[char_idx]) =>
                {
                    token_idx += 1;
                    char_idx += 1;
                    continue;
                }
                SegmentToken::Literal(_) | SegmentToken::Class { .. } => {}
            }
        }

        if let Some(saved_star) = star_token_idx {
            star_char_idx += 1;
            char_idx = star_char_idx;
            token_idx = saved_star + 1;
        } else {
            return false;
        }
    }

    while matches!(tokens.get(token_idx), Some(SegmentToken::Star)) {
        token_idx += 1;
    }

    token_idx == tokens.len()
}

fn matches_class(negated: bool, items: &[ClassItem], ch: char) -> bool {
    let matched = items.iter().any(|item| match item {
        ClassItem::Single(c) => *c == ch,
        ClassItem::Range(start, end) => (*start..=*end).contains(&ch),
    });
    if negated { !matched } else { matched }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{GlobSet, glob_matches, matches_any_glob, validate_glob_pattern};
    use crate::config::ConfigSource;

    #[test]
    fn accepts_common_glob_patterns() {
        for pat in [
            "*.csproj",
            "**/*.g.cs",
            "src/{a,b}/[0-9]*.rs",
            "tests/[]a]*.txt",
            "tests/[!a-z]*.txt",
            r"foo\[bar\].txt",
        ] {
            assert!(
                validate_glob_pattern(pat, &ConfigSource::Defaults, "test").is_ok(),
                "expected `{pat}` to be valid"
            );
        }
    }

    #[test]
    fn rejects_invalid_glob_patterns() {
        for pat in ["", "   ", "foo[bar", "foo{a,b", "foo}bar", "foo\\", "a\0b"] {
            assert!(
                validate_glob_pattern(pat, &ConfigSource::Defaults, "test").is_err(),
                "expected `{pat}` to be invalid"
            );
        }
    }

    #[test]
    fn matches_basename_recursive_wildcards_classes_and_braces() {
        // Basename matching for patterns without `/`
        assert!(glob_matches("*.csproj", Path::new("App.csproj")));
        assert!(glob_matches("*.csproj", Path::new("src/App/App.csproj")));
        assert!(!glob_matches("*.csproj", Path::new("src/App/App.fsproj")));

        // Root-anchored patterns with leading `/` must NOT fall back to basename matching
        assert!(glob_matches("/*.rs", Path::new("lib.rs")));
        assert!(!glob_matches("/*.rs", Path::new("src/lib.rs")));

        // Recursive `**` matching zero, one, or many directories
        assert!(glob_matches("**/*.g.cs", Path::new("Model.g.cs")));
        assert!(glob_matches("**/*.g.cs", Path::new("src/Model.g.cs")));
        assert!(glob_matches("**/*.g.cs", Path::new("a/b/c/Model.g.cs")));
        assert!(!glob_matches("**/*.g.cs", Path::new("a/b/Model.cs")));

        // Trailing `/**`
        assert!(glob_matches("scripts/**", Path::new("scripts/deploy.py")));
        assert!(glob_matches("scripts/**", Path::new("scripts/ci/check.sh")));
        assert!(!glob_matches("scripts/**", Path::new("src/scripts/run.sh")));

        // Single `*` does not cross `/`
        assert!(glob_matches("src/*.rs", Path::new("src/lib.rs")));
        assert!(!glob_matches("src/*.rs", Path::new("src/sub/lib.rs")));

        // Middle `/**/` matches zero or more directories
        assert!(glob_matches("src/**/mod.rs", Path::new("src/mod.rs")));
        assert!(glob_matches("src/**/mod.rs", Path::new("src/a/b/mod.rs")));

        // Character classes, negation, `?`, escapes, and brace alternation
        assert!(glob_matches(
            "src/{a,b}/[0-9]?.rs",
            Path::new("src/a/4x.rs")
        ));
        assert!(glob_matches(
            "src/{a,b}/[0-9]?.rs",
            Path::new("src/b/0_.rs")
        ));
        assert!(!glob_matches(
            "src/{a,b}/[0-9]?.rs",
            Path::new("src/c/4x.rs")
        ));
        assert!(!glob_matches(
            "src/{a,b}/[0-9]?.rs",
            Path::new("src/a/4xy.rs")
        ));
        assert!(glob_matches("tests/[]a]*.txt", Path::new("tests/]one.txt")));
        assert!(glob_matches("tests/[!a-z]*.txt", Path::new("tests/9.txt")));
        assert!(!glob_matches("tests/[!a-z]*.txt", Path::new("tests/a.txt")));
        assert!(glob_matches(r"foo\[bar\].txt", Path::new("foo[bar].txt")));

        // Literal single-element `{id}` group stays literal rather than stripping braces
        assert!(glob_matches("routes/{id}.ts", Path::new("routes/{id}.ts")));
        assert!(!glob_matches("routes/{id}.ts", Path::new("routes/id.ts")));

        // Normalized Windows separators and `./` prefixes
        assert!(glob_matches("scripts/**", Path::new(r".\scripts\dev.py")));
        assert!(matches_any_glob(
            &["docs/**".to_owned(), "scripts/**".to_owned()],
            Path::new("scripts/dev.py"),
        ));
    }

    #[test]
    fn deeply_nested_and_chained_braces_terminate_safely() {
        let nested = format!("{}{}{}", "{".repeat(200), "a,b", "}".repeat(200));
        let chained = "{a,b}".repeat(40);
        let single_chained = "{a}".repeat(200);
        let set = GlobSet::compile(&[nested, chained, single_chained]);
        assert!(!set.is_match(Path::new("unrelated.rs")));
    }
}
