//! Hunk-scoped evaluation for user-defined Tree-sitter `.scm` smell rules (`[[custom_rules]]`).
//!
//! Custom rules compile lazily (and cache compiled queries for the shared default registry),
//! reuse [`HunkLineMap`] and skip information from [`AstDiffSet`] when available, parse each
//! relevant after-file once via [`LanguageRegistry`], filter `@match` captures strictly against
//! each rule's [`CustomRuleMatchMode`] (`added` or `changed_hunk`), and apply `[rules]` severity
//! and path-ignore overrides before returning normalized [`Finding`]s.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use diffvet_langs::{CompiledCustomQuery, LanguageRegistry, TextSpan, compile_custom_query};

use crate::config::glob::GlobSet;
use crate::config::{Config, CustomRuleConfig, CustomRuleMatchMode, FindingRuleId, RuleSeverity};
use crate::diff::{DiffSet, FileDiff, FileStatus, HunkId};

use super::Finding;
use super::ast_diff::{AstDiffSet, HunkLineMap};

/// Maximum character length for matched source snippets included in auto-generated explanations.
const MAX_EXPLANATION_SNIPPET_CHARS: usize = 80;

/// Maximum number of compiled custom Tree-sitter queries retained in the shared process cache.
const MAX_CACHED_CUSTOM_QUERIES: usize = 256;

type SharedQueryCache = Mutex<HashMap<(&'static str, String), Arc<CompiledCustomQuery>>>;

struct ActiveCustomRule<'a> {
    config: &'a CustomRuleConfig,
    severity: RuleSeverity,
    rule_ignores: GlobSet,
    override_ignores: Option<GlobSet>,
}

impl ActiveCustomRule<'_> {
    fn is_ignored(&self, path: &Path) -> bool {
        self.rule_ignores.is_match(path)
            || self
                .override_ignores
                .as_ref()
                .is_some_and(|set| set.is_match(path))
    }

    fn targets_language(&self, language_id: &str) -> bool {
        self.config.languages.iter().any(|lang| lang == language_id)
    }
}

/// Evaluates all enabled `[[custom_rules]]` configured in `config` against `diff` using
/// `registry` and returns hunk-scoped [`Finding`]s.
///
/// Returns immediately with an empty vector when `config.custom_rules` is empty, all custom rules
/// are disabled (`severity = "off"`), or `diff` is empty.
#[must_use]
pub fn evaluate_custom_rules(
    diff: &DiffSet,
    config: &Config,
    registry: &LanguageRegistry,
) -> Vec<Finding> {
    evaluate_custom_rules_with_ast(diff, config, registry, None)
}

/// Internal entry point used by [`crate::RuleEngine`] that reuses precomputed [`HunkLineMap`]s
/// and skip decisions from `ast_diff` when available.
#[must_use]
pub(crate) fn evaluate_custom_rules_with_ast(
    diff: &DiffSet,
    config: &Config,
    registry: &LanguageRegistry,
    ast_diff: Option<&AstDiffSet>,
) -> Vec<Finding> {
    if config.custom_rules.is_empty() || diff.is_empty() {
        return Vec::new();
    }

    let active_rules = build_active_rules(config);
    if active_rules.is_empty() {
        return Vec::new();
    }

    let ast_hunks: HashMap<usize, &HunkLineMap> = ast_diff
        .map(|ast| {
            ast.files
                .iter()
                .map(|af| (af.file_index, &af.hunks))
                .collect()
        })
        .unwrap_or_default();
    let ast_skipped: HashSet<&Path> = ast_diff
        .map(|ast| ast.skipped.iter().map(|(p, _)| p.as_path()).collect())
        .unwrap_or_default();

    let use_shared_cache =
        LanguageRegistry::shared_defaults().is_ok_and(|shared| std::ptr::eq(shared, registry));
    let mut local_cache: HashMap<(usize, &'static str), Option<Arc<CompiledCustomQuery>>> =
        HashMap::new();
    let mut findings = Vec::new();

    for (file_index, file) in diff.files.iter().enumerate() {
        if !is_analyzable_file(file) || ast_skipped.contains(file.path.as_path()) {
            continue;
        }

        let Some(lang_support) = registry.for_path(&file.path) else {
            continue;
        };
        let lang_id = lang_support.id();

        let applicable_indices: Vec<usize> = active_rules
            .iter()
            .enumerate()
            .filter_map(|(idx, rule)| {
                (rule.targets_language(lang_id) && !rule.is_ignored(&file.path)).then_some(idx)
            })
            .collect();

        if applicable_indices.is_empty() {
            continue;
        }

        let Some(after_source) = file.after_content_utf8() else {
            continue;
        };
        let Ok(Some(parsed)) = registry.parse_for_path(&file.path, after_source) else {
            continue;
        };
        if parsed.has_syntax_errors() {
            continue;
        }

        let hunk_map: Cow<'_, HunkLineMap> = match ast_hunks.get(&file_index) {
            Some(existing) => Cow::Borrowed(existing),
            None => Cow::Owned(HunkLineMap::from_file(file)),
        };

        for rule_idx in applicable_indices {
            let rule = &active_rules[rule_idx];
            let compiled = local_cache.entry((rule_idx, lang_id)).or_insert_with(|| {
                get_or_compile_query(registry, lang_id, &rule.config.query, use_shared_cache)
            });

            let Some(query) = compiled.as_deref() else {
                continue;
            };

            for matched in query.execute(&parsed) {
                let HunkMatch::Inside(hunk_id) = match_hunk_scope(
                    file,
                    hunk_map.as_ref(),
                    matched.span,
                    rule.config.match_mode,
                ) else {
                    continue;
                };

                findings.push(Finding {
                    rule_id: FindingRuleId::External(rule.config.id.clone()),
                    severity: rule.severity,
                    path: file.path.clone(),
                    line_start: matched.span.start_line,
                    line_end: matched.span.end_line,
                    title: rule.config.title.clone(),
                    explanation: build_explanation(
                        rule.config,
                        matched.node_kind,
                        matched.text(after_source),
                    ),
                    remediation_hint: rule.config.remediation_hint.clone(),
                    hunk_id,
                    analyzer: None,
                    category: rule.config.category,
                });
            }
        }
    }

    findings
}

fn get_or_compile_query(
    registry: &LanguageRegistry,
    lang_id: &'static str,
    query_source: &str,
    use_shared_cache: bool,
) -> Option<Arc<CompiledCustomQuery>> {
    static CACHE: OnceLock<SharedQueryCache> = OnceLock::new();

    if !use_shared_cache {
        return compile_custom_query(registry, lang_id, query_source)
            .ok()
            .map(Arc::new);
    }

    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (lang_id, query_source.to_owned());

    {
        let guard = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = guard.get(&key) {
            return Some(Arc::clone(existing));
        }
    }

    let compiled = Arc::new(compile_custom_query(registry, lang_id, query_source).ok()?);
    let mut guard = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.len() >= MAX_CACHED_CUSTOM_QUERIES {
        guard.clear();
    }
    guard.insert(key, Arc::clone(&compiled));
    Some(compiled)
}

fn build_active_rules(config: &Config) -> Vec<ActiveCustomRule<'_>> {
    let mut active = Vec::new();
    for rule in &config.custom_rules {
        let ext_override = config.rules.external(&rule.id);
        let severity = ext_override
            .and_then(|ovr| ovr.severity)
            .unwrap_or(rule.severity);
        if severity == RuleSeverity::Off {
            continue;
        }

        let rule_ignores = GlobSet::compile(&rule.ignore);
        let override_ignores = ext_override
            .filter(|ovr| !ovr.ignore.is_empty())
            .map(|ovr| GlobSet::compile(&ovr.ignore));

        active.push(ActiveCustomRule {
            config: rule,
            severity,
            rule_ignores,
            override_ignores,
        });
    }
    active
}

fn is_analyzable_file(file: &FileDiff) -> bool {
    match file.status {
        FileStatus::Binary | FileStatus::Deleted => false,
        FileStatus::Modified | FileStatus::Renamed => !file.hunks.is_empty(),
        FileStatus::Added => true,
    }
}

enum HunkMatch {
    Outside,
    Inside(Option<HunkId>),
}

/// Checks whether `span` falls within the configured [`CustomRuleMatchMode`] scope and returns
/// [`HunkMatch::Inside`] with the anchoring [`HunkId`] (or `None` for hunkless synthetic
/// `Added` files), or [`HunkMatch::Outside`] when filtered out.
fn match_hunk_scope(
    file: &FileDiff,
    hunk_map: &HunkLineMap,
    span: TextSpan,
    mode: CustomRuleMatchMode,
) -> HunkMatch {
    match mode {
        CustomRuleMatchMode::Added => {
            if hunk_map.overlaps_added(span) {
                HunkMatch::Inside(hunk_map.hunk_for_change(None, span))
            } else {
                HunkMatch::Outside
            }
        }
        CustomRuleMatchMode::ChangedHunk => {
            if hunk_map.overlaps_added(span) {
                return HunkMatch::Inside(hunk_map.hunk_for_change(None, span));
            }
            for hunk in &file.hunks {
                if hunk.new_count > 0 {
                    let new_end = hunk
                        .new_start
                        .saturating_add(hunk.new_count.saturating_sub(1));
                    if span.start_line <= new_end && span.end_line >= hunk.new_start {
                        return HunkMatch::Inside(Some(hunk.id.clone()));
                    }
                } else if hunk.new_start >= span.start_line && hunk.new_start < span.end_line {
                    return HunkMatch::Inside(Some(hunk.id.clone()));
                }
            }
            HunkMatch::Outside
        }
    }
}

fn build_explanation(
    rule: &CustomRuleConfig,
    node_kind: &str,
    matched_text: Option<&str>,
) -> String {
    if let Some(custom_explanation) = &rule.explanation {
        return custom_explanation.clone();
    }

    let snippet = matched_text
        .and_then(|text| text.lines().find(|line| !line.trim().is_empty()))
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| truncate_snippet(line, MAX_EXPLANATION_SNIPPET_CHARS));

    match snippet {
        Some(text) => format!(
            "Custom Tree-sitter rule `{}` matched `{text}` (`{node_kind}`).",
            rule.id
        ),
        None => format!(
            "Custom Tree-sitter rule `{}` matched AST node `{node_kind}`.",
            rule.id
        ),
    }
}

fn truncate_snippet(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = text.chars().take(keep).collect();
    out.push_str("...");
    out
}
