//! `[languages]` configuration for glob-to-language-ID detection overrides.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::error::{ConfigError, ConfigSource};
use super::glob::{GlobSet, validate_glob_pattern};

/// Resolved `[languages]` configuration section supporting glob-to-language-ID overrides.
#[derive(Debug, Clone, Default, Serialize)]
pub struct LanguagesConfig {
    /// Glob pattern to canonical `diffvet-langs` language pack ID mappings
    /// (e.g., `"*.csx" -> "csharp"`, `"scripts/*" -> "python"`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, String>,
    /// Override keys defined in the repository `.diffvet.toml` layer so repo overrides take
    /// precedence over user-level overrides even when both match the same path with different globs.
    #[serde(skip)]
    repo_override_keys: BTreeSet<String>,
}

impl PartialEq for LanguagesConfig {
    fn eq(&self, other: &Self) -> bool {
        self.overrides == other.overrides
    }
}

impl Eq for LanguagesConfig {}

impl LanguagesConfig {
    /// Returns `true` when no language overrides are configured.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.overrides.is_empty()
    }

    /// Compiles all configured `[languages.overrides]` globs into a reusable matcher ordered
    /// by layer precedence (repo over user) and descending pattern specificity.
    #[must_use]
    pub fn compile_overrides(&self) -> CompiledLanguageOverrides {
        CompiledLanguageOverrides::compile_with_repo_keys(&self.overrides, &self.repo_override_keys)
    }

    /// Resolves the highest-precedence language pack ID override matching `path`, if any.
    ///
    /// Callers matching many paths in a batch should prefer [`Self::compile_overrides`].
    #[must_use]
    pub fn resolve_override(&self, path: &Path) -> Option<&str> {
        if self.overrides.is_empty() {
            return None;
        }
        let mut best: Option<(bool, &str, &str)> = None;
        for (pattern, language_id) in &self.overrides {
            let is_repo = self.repo_override_keys.contains(pattern);
            // Skip compiling globs that cannot beat the already-matched pattern.
            if let Some((best_is_repo, best_pattern, _)) = best {
                if compare_override_precedence(is_repo, pattern, best_is_repo, best_pattern).is_ge()
                {
                    continue;
                }
            }
            let set = GlobSet::compile(std::slice::from_ref(pattern));
            if set.is_match(path) {
                best = Some((is_repo, pattern.as_str(), language_id.as_str()));
            }
        }
        best.map(|(_, _, lang)| lang)
    }

    /// Applies a partial `[languages]` layer onto this configuration, validating glob syntax
    /// and checking every target language ID against compiled `diffvet-langs` packs.
    pub(crate) fn merge_raw(
        &mut self,
        raw: RawLanguagesConfig,
        source: &ConfigSource,
        is_repo_layer: bool,
    ) -> Result<(), ConfigError> {
        if let Some(overrides) = raw.overrides {
            let valid_ids = diffvet_langs::enabled_language_packs();
            for (raw_glob, language_id) in overrides {
                validate_glob_pattern(
                    &raw_glob,
                    source,
                    &format!("languages.overrides.\"{raw_glob}\""),
                )?;
                let glob = normalize_override_glob(&raw_glob);
                if glob.is_empty() {
                    return Err(ConfigError::InvalidValue {
                        origin: source.clone(),
                        field: format!("languages.overrides.\"{raw_glob}\""),
                        message: "glob pattern cannot be empty".to_owned(),
                    });
                }

                let trimmed = language_id.trim();
                if trimmed.is_empty() {
                    return Err(ConfigError::InvalidValue {
                        origin: source.clone(),
                        field: format!("languages.overrides.\"{raw_glob}\""),
                        message: "language ID cannot be empty".to_owned(),
                    });
                }

                if !valid_ids.contains(&trimmed) {
                    let suggestion = suggest_language_id(trimmed, &valid_ids).map(str::to_owned);
                    return Err(ConfigError::UnknownLanguage {
                        origin: source.clone(),
                        glob: raw_glob,
                        language_id: trimmed.to_owned(),
                        suggestion,
                    });
                }

                if is_repo_layer {
                    self.repo_override_keys.insert(glob.clone());
                }
                self.overrides.insert(glob, trimmed.to_owned());
            }
        }
        Ok(())
    }
}

/// Precompiled `[languages.overrides]` glob matcher ordered by layer precedence and descending
/// pattern specificity.
#[derive(Debug, Clone, Default)]
pub struct CompiledLanguageOverrides {
    entries: Vec<CompiledOverrideEntry>,
}

#[derive(Debug, Clone)]
struct CompiledOverrideEntry {
    glob: GlobSet,
    language_id: String,
}

impl CompiledLanguageOverrides {
    /// Compiles a map of `glob -> language_id` overrides into a specificity-sorted matcher.
    #[must_use]
    pub fn compile(overrides: &BTreeMap<String, String>) -> Self {
        Self::compile_with_repo_keys(overrides, &BTreeSet::new())
    }

    fn compile_with_repo_keys(
        overrides: &BTreeMap<String, String>,
        repo_keys: &BTreeSet<String>,
    ) -> Self {
        let mut pairs: Vec<(bool, &String, &String)> = overrides
            .iter()
            .map(|(pattern, language_id)| (repo_keys.contains(pattern), pattern, language_id))
            .collect();
        pairs.sort_by(|(a_repo, a_pat, _), (b_repo, b_pat, _)| {
            compare_override_precedence(*a_repo, a_pat, *b_repo, b_pat)
        });

        let entries = pairs
            .into_iter()
            .map(|(_, pattern, language_id)| CompiledOverrideEntry {
                glob: GlobSet::compile(std::slice::from_ref(pattern)),
                language_id: language_id.clone(),
            })
            .collect();

        Self { entries }
    }

    /// Returns `true` when no override patterns are compiled.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Resolves the highest-specificity overridden language ID for `path`, if any.
    #[must_use]
    pub fn resolve(&self, path: &Path) -> Option<&str> {
        self.entries
            .iter()
            .find(|entry| entry.glob.is_match(path))
            .map(|entry| entry.language_id.as_str())
    }
}

/// Partial TOML representation of `[languages]`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawLanguagesConfig {
    #[serde(default)]
    pub(crate) overrides: Option<BTreeMap<String, String>>,
}

/// Compares two override patterns so repo-layer overrides sort before user-layer overrides,
/// and within the same layer more specific patterns sort earlier (`Ordering::Less`).
fn compare_override_precedence(
    a_is_repo: bool,
    a: &str,
    b_is_repo: bool,
    b: &str,
) -> std::cmp::Ordering {
    b_is_repo
        .cmp(&a_is_repo)
        .then_with(|| specificity_rank(b).cmp(&specificity_rank(a)))
        .then_with(|| a.cmp(b))
}

fn normalize_override_glob(raw: &str) -> String {
    let mut normalized = raw.trim();
    while let Some(rest) = normalized.strip_prefix("./") {
        normalized = rest;
    }
    normalized.to_owned()
}

fn specificity_rank(pattern: &str) -> (bool, bool, bool, usize, usize) {
    let normalized = pattern.trim_start_matches("./");
    let has_globstar = normalized.contains("**");
    let has_wildcard = normalized.contains('*')
        || normalized.contains('?')
        || normalized.contains('[')
        || normalized.contains('{');
    let has_slash = normalized.contains('/');
    let segment_count = normalized.split('/').filter(|seg| !seg.is_empty()).count();
    let literal_chars = normalized
        .chars()
        .filter(|c| !matches!(c, '*' | '?' | '[' | ']' | '{' | '}' | '/'))
        .count();

    (
        !has_globstar,
        !has_wildcard,
        has_slash,
        segment_count,
        literal_chars,
    )
}

/// Finds the closest valid language pack ID for typo suggestions using case-insensitive matching,
/// common shorthand aliases, and Levenshtein edit distance.
#[must_use]
pub fn suggest_language_id<'a>(input: &str, valid_ids: &[&'a str]) -> Option<&'a str> {
    if valid_ids.is_empty() || input.is_empty() || input.len() > 128 {
        return None;
    }

    let lower = input.to_ascii_lowercase();

    // 1. Case-insensitive exact match (e.g., `"Rust"` -> `"rust"`).
    if let Some(&exact) = valid_ids
        .iter()
        .find(|&&candidate| candidate.eq_ignore_ascii_case(&lower))
    {
        return Some(exact);
    }

    // 2. Common shorthand aliases when the target pack is compiled in.
    if let Some(target) = language_alias_target(&lower) {
        if let Some(&matched) = valid_ids.iter().find(|&&candidate| candidate == target) {
            return Some(matched);
        }
    }

    // 3. Levenshtein edit distance with an adaptive threshold so short IDs (like `go`)
    // do not produce spurious suggestions for completely unrelated words.
    let input_len = lower.chars().count();
    let mut best: Option<(&'a str, usize)> = None;
    for &candidate in valid_ids {
        let candidate_len = candidate.chars().count();
        let max_distance = (candidate_len / 2).clamp(1, 4);
        if input_len.abs_diff(candidate_len) > max_distance {
            continue;
        }
        let dist = levenshtein(&lower, candidate);
        if dist <= max_distance && best.is_none_or(|(_, best_dist)| dist < best_dist) {
            best = Some((candidate, dist));
        }
    }
    best.map(|(name, _)| name)
}

fn language_alias_target(lower: &str) -> Option<&'static str> {
    match lower {
        "cs" | "c#" | "c-sharp" | "c_sharp" | "dotnet" => Some("csharp"),
        "ts" | "tsx" | "js" | "jsx" | "javascript" | "node" | "nodejs" => Some("typescript"),
        "rs" | "rustlang" => Some("rust"),
        "golang" => Some("go"),
        "py" | "py3" | "python3" | "python2" => Some("python"),
        "kt" | "kts" => Some("kotlin"),
        "c" | "c++" | "cxx" | "cc" | "h" | "hpp" => Some("cpp"),
        "rb" | "rake" => Some("ruby"),
        _ => None,
    }
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0; b_chars.len() + 1];

    for (i, ca) in a.chars().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b_chars.iter().enumerate() {
            let cost = usize::from(ca != cb);
            let deletion = prev[j + 1] + 1;
            let insertion = curr[j] + 1;
            let substitution = prev[j] + cost;
            curr[j + 1] = deletion.min(insertion).min(substitution);
        }
        std::mem::swap(&mut prev, &mut curr);
    }

    prev[b_chars.len()]
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::{CompiledLanguageOverrides, LanguagesConfig, suggest_language_id};

    #[test]
    fn suggests_close_language_ids_case_aliases_and_typos() {
        let valid = ["csharp", "typescript", "rust", "go", "python"];

        assert_eq!(suggest_language_id("Python", &valid), Some("python"));
        assert_eq!(suggest_language_id("RUST", &valid), Some("rust"));
        assert_eq!(suggest_language_id("pyton", &valid), Some("python"));
        assert_eq!(suggest_language_id("typscript", &valid), Some("typescript"));
        assert_eq!(suggest_language_id("cshar", &valid), Some("csharp"));
        assert_eq!(suggest_language_id("ts", &valid), Some("typescript"));
        assert_eq!(suggest_language_id("js", &valid), Some("typescript"));
        assert_eq!(suggest_language_id("py", &valid), Some("python"));
        assert_eq!(suggest_language_id("c#", &valid), Some("csharp"));
        assert_eq!(suggest_language_id("golang", &valid), Some("go"));
        assert_eq!(suggest_language_id("goo", &valid), Some("go"));
        assert_eq!(suggest_language_id("zzzzz", &valid), None);
        assert_eq!(suggest_language_id("completely-unrelated", &valid), None);
        assert_eq!(suggest_language_id(&"a".repeat(256), &valid), None);
    }

    #[test]
    fn prefers_more_specific_glob_overrides_deterministically() {
        let mut overrides = BTreeMap::new();
        overrides.insert("scripts/**".to_owned(), "python".to_owned());
        overrides.insert("scripts/*.tool".to_owned(), "typescript".to_owned());
        overrides.insert("scripts/build.tool".to_owned(), "rust".to_owned());
        overrides.insert("*.inc".to_owned(), "go".to_owned());
        overrides.insert("src/special/*.inc".to_owned(), "csharp".to_owned());

        let config = LanguagesConfig {
            overrides,
            ..LanguagesConfig::default()
        };
        let compiled = CompiledLanguageOverrides::compile(&config.overrides);

        for resolved in [
            (
                config.resolve_override(Path::new("scripts/build.tool")),
                compiled.resolve(Path::new("scripts/build.tool")),
                Some("rust"),
            ),
            (
                config.resolve_override(Path::new("scripts/lint.tool")),
                compiled.resolve(Path::new("scripts/lint.tool")),
                Some("typescript"),
            ),
            (
                config.resolve_override(Path::new("scripts/sub/deploy")),
                compiled.resolve(Path::new("scripts/sub/deploy")),
                Some("python"),
            ),
            (
                config.resolve_override(Path::new("src/special/gen.inc")),
                compiled.resolve(Path::new("src/special/gen.inc")),
                Some("csharp"),
            ),
            (
                config.resolve_override(Path::new("other/gen.inc")),
                compiled.resolve(Path::new("other/gen.inc")),
                Some("go"),
            ),
            (
                config.resolve_override(Path::new("README.md")),
                compiled.resolve(Path::new("README.md")),
                None,
            ),
        ] {
            assert_eq!(resolved.0, resolved.2);
            assert_eq!(resolved.1, resolved.2);
        }
    }
}
