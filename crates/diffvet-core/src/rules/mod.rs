//! Deterministic agent-smell rule engine, Tier 1 heuristics, and Tier 2 Tree-sitter AST rules.
//!
//! All rules implement [`Rule`] and run through [`RuleEngine`], which applies
//! configuration-driven severity overrides (`off`, `info`, `warn`, `error`),
//! per-rule path-glob suppressions from [`Config`], extensible language/lockfile
//! profiles from [`HeuristicRegistry`], and a shared before/after [`AstDiffRunner`]
//! backed by [`diffvet_langs::LanguageRegistry`].

pub mod ast_diff;
pub mod custom;
pub(crate) mod helpers;
pub mod heuristics;
pub mod metadata;
pub mod tier1;
pub mod tier2;

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};

use diffvet_langs::{AstAnalysisOptions, LanguageRegistry};
use serde::{Deserialize, Serialize};

use crate::analysis::{AnalysisReport, build_analysis_report_with_analyzers};
use crate::analyzer::run_analyzers;
use crate::config::glob::{GlobSet, matches_any_glob};
use crate::config::rules::{DEFAULT_DUPLICATE_MIN_LINES, DEFAULT_DUPLICATE_MIN_TOKENS};
use crate::config::{
    CompiledLanguageOverrides, Config, FindingRuleId, RuleConfig, RuleId, RuleSeverity,
    RuleThresholds,
};
use crate::diff::{DiffSet, FileDiff, HunkId};

pub use ast_diff::{
    AstDiffRunner, AstDiffSet, AstFileDiff, AstSkipReason, DeletedFileMoveBlocks, HunkLineMap,
};
pub use custom::evaluate_custom_rules;
pub use heuristics::{
    CodeMatchKind, CodePattern, CommentDirective, CommentDirectiveKind, HeuristicRegistry,
    LanguageHeuristics, LockfileSpec, SingleQuoteMode, SyntaxHook, builtin_language_heuristics,
    builtin_lockfile_specs,
};
pub use metadata::{RULE_CATALOG_HELP_URI, RuleMetadata, all_rule_metadata, rule_metadata};
pub use tier1::{
    CodeStubOrSleepRule, DepsUnexpectedLockfileRule, LintSuppressionAddedRule,
    LogRemovedLoggingRule, LogVerboseDebugRule, SecEnvOrSecretRule, TestSkippedOrDisabledRule,
    tier1_rules,
};
pub use tier2::{
    ApiVisibilityWidenedRule, CodeComplexitySpikeRule, CodeDuplicateBlockRule,
    ErrSwallowedCatchRule, TestAssertionDropRule, tier2_rules,
};

/// Returns all twelve built-in Tier 1 and Tier 2 agent-smell rules.
#[must_use]
pub fn all_rules() -> Vec<Box<dyn Rule>> {
    let mut rules = tier1_rules();
    rules.extend(tier2_rules());
    rules
}

/// High-level category for a smell rule per `PRD.md` section 4.3.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleCategory {
    /// Secret leaks, credential patterns, and sensitive environment file edits.
    Security,
    /// Out-of-scope repository or dependency churn (e.g., unexpected lockfile edits).
    Scope,
    /// Production observability and structured logging regressions.
    Observability,
    /// Temporary debug prints and verbose console noise left in production code.
    Noise,
    /// Newly added compiler, type-checker, or linter suppression directives.
    EscapeHatch,
    /// Incomplete stubs, placeholder markers, or hardcoded sleep/delay workarounds.
    Shortcut,
    /// Weakened, skipped, or disabled test coverage.
    Tests,
    /// Error-handling reliability smells (e.g., swallowed catch blocks).
    Reliability,
    /// Public API or symbol visibility contract changes.
    Contract,
    /// Function complexity or structural maintainability spikes.
    Maintainability,
    /// Duplicated logic blocks introduced in the diff.
    Duplication,
}

impl RuleCategory {
    /// Human-readable display label matching `PRD.md` section 4.3.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Security => "Security",
            Self::Scope => "Scope",
            Self::Observability => "Observability",
            Self::Noise => "Noise",
            Self::EscapeHatch => "Escape Hatch",
            Self::Shortcut => "Shortcut",
            Self::Tests => "Tests",
            Self::Reliability => "Reliability",
            Self::Contract => "Contract",
            Self::Maintainability => "Maintainability",
            Self::Duplication => "Duplication",
        }
    }
}

impl fmt::Display for RuleCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Normalized smell finding produced by a [`Rule`] or Deep Analyzer sidecar and anchored to
/// exact diff coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// Canonical identifier of the rule that produced this finding.
    pub rule_id: FindingRuleId,
    /// Effective severity after applying `.diffvet.toml` and CLI overrides.
    pub severity: RuleSeverity,
    /// Repository-relative path of the affected file.
    pub path: PathBuf,
    /// 1-based starting line number in the affected file.
    pub line_start: u32,
    /// 1-based ending line number (inclusive) in the affected file.
    pub line_end: u32,
    /// Concise single-line summary shown inline in the TUI and reports.
    pub title: String,
    /// Detailed explanation of why the smell rule fired.
    pub explanation: String,
    /// Actionable fix instruction consumed by the AIDLC prompt compiler.
    pub remediation_hint: String,
    /// Stable enclosing [`HunkId`], when anchored to a specific diff hunk.
    pub hunk_id: Option<HunkId>,
    /// Optional configured analyzer name (e.g. `"roslyn"`) when emitted by a deep analyzer sidecar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analyzer: Option<String>,
    /// Optional high-level category hint (used for external sidecar findings in lane promotion and SARIF).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<RuleCategory>,
}

impl Finding {
    /// Returns the effective [`RuleCategory`] for this finding: explicit [`Self::category`] when
    /// set, or the built-in [`RuleMetadata::category`] when [`Self::rule_id`] is a built-in rule.
    #[must_use]
    pub fn effective_category(&self) -> Option<RuleCategory> {
        self.category
            .or_else(|| self.rule_id.as_builtin().map(|id| id.metadata().category))
    }
}

/// Shared read-only context passed to every [`Rule::analyze`] invocation.
#[derive(Debug, Clone, Copy)]
pub struct AnalysisContext<'a> {
    diff: &'a DiffSet,
    config: &'a Config,
    heuristics: &'a HeuristicRegistry,
    compiled_ignores: Option<&'a BTreeMap<RuleId, GlobSet>>,
    compiled_language_overrides: Option<&'a CompiledLanguageOverrides>,
    detected_content_languages: Option<&'a HashMap<&'a Path, &'static str>>,
    ast: Option<&'a AstDiffSet>,
}

impl<'a> AnalysisContext<'a> {
    /// Creates a new [`AnalysisContext`] for `diff` and resolved `config` using built-in
    /// language and lockfile heuristics.
    #[must_use]
    pub fn new(diff: &'a DiffSet, config: &'a Config) -> Self {
        Self::with_heuristics(diff, config, HeuristicRegistry::shared_defaults())
    }

    /// Creates a new [`AnalysisContext`] with an explicit [`HeuristicRegistry`].
    #[must_use]
    pub const fn with_heuristics(
        diff: &'a DiffSet,
        config: &'a Config,
        heuristics: &'a HeuristicRegistry,
    ) -> Self {
        Self {
            diff,
            config,
            heuristics,
            compiled_ignores: None,
            compiled_language_overrides: None,
            detected_content_languages: None,
            ast: None,
        }
    }

    /// Attaches a precomputed [`AstDiffSet`] for Tier 2 AST rules and returns the updated context.
    #[must_use]
    pub const fn with_ast(mut self, ast: &'a AstDiffSet) -> Self {
        self.ast = Some(ast);
        self
    }

    const fn with_engine_state(
        diff: &'a DiffSet,
        config: &'a Config,
        heuristics: &'a HeuristicRegistry,
        compiled_ignores: &'a BTreeMap<RuleId, GlobSet>,
        compiled_language_overrides: &'a CompiledLanguageOverrides,
        detected_content_languages: &'a HashMap<&'a Path, &'static str>,
        ast: Option<&'a AstDiffSet>,
    ) -> Self {
        Self {
            diff,
            config,
            heuristics,
            compiled_ignores: Some(compiled_ignores),
            compiled_language_overrides: Some(compiled_language_overrides),
            detected_content_languages: Some(detected_content_languages),
            ast,
        }
    }

    /// Returns the normalized [`DiffSet`] being analyzed.
    #[must_use]
    pub const fn diff(&self) -> &'a DiffSet {
        self.diff
    }

    /// Returns the resolved layered [`Config`].
    #[must_use]
    pub const fn config(&self) -> &'a Config {
        self.config
    }

    /// Returns the active [`HeuristicRegistry`] of language profiles and lockfile pairings.
    #[must_use]
    pub const fn heuristics(&self) -> &'a HeuristicRegistry {
        self.heuristics
    }

    /// Returns the precomputed before/after [`AstDiffSet`], when AST analysis was executed.
    #[must_use]
    pub const fn ast(&self) -> Option<&'a AstDiffSet> {
        self.ast
    }

    /// Looks up the registered [`LanguageHeuristics`] profile for `path`, honoring configured
    /// `[languages.overrides]` first, then filename/extension heuristics, then detected AST or
    /// shebang language identity.
    #[must_use]
    pub fn language_for_path(&self, path: &Path) -> Option<&'a LanguageHeuristics> {
        let override_id = match self.compiled_language_overrides {
            Some(compiled) => compiled.resolve(path),
            None => self.config.languages.resolve_override(path),
        };
        if let Some(lang_id) = override_id {
            // Explicit overrides are authoritative: never fall through to extension heuristics
            // when the overridden language has no Tier 1 heuristic profile (e.g., StructuredData).
            return self.heuristics.language_by_id(lang_id);
        }

        if let Some(profile) = self.heuristics.language_for_path(path) {
            return Some(profile);
        }

        if let Some(detected) = self.detected_content_languages {
            return detected
                .get(path)
                .and_then(|&lang_id| self.heuristics.language_by_id(lang_id));
        }

        if let Some(ast_file) = self.ast.and_then(|ast| ast.file_for_path(path)) {
            if let Some(profile) = self.heuristics.language_by_id(ast_file.language_id) {
                return Some(profile);
            }
        }

        if let Some(file) = self.diff.files.iter().find(|file| file.path == path) {
            let content = file
                .after_content_utf8()
                .or_else(|| file.before_content_utf8());
            if let Some(source) = content {
                if let Ok(registry) = LanguageRegistry::shared_defaults() {
                    if let Some(pack) = registry.for_shebang(source) {
                        return self.heuristics.language_by_id(pack.id());
                    }
                }
            }
        }

        None
    }

    /// Returns the resolved [`RuleConfig`] for `rule_id`.
    #[must_use]
    pub fn rule_config(&self, rule_id: RuleId) -> &'a RuleConfig {
        self.config.rules.get(rule_id)
    }

    /// Returns `true` when `rule_id` is enabled (its severity is not [`RuleSeverity::Off`]).
    #[must_use]
    pub fn is_rule_enabled(&self, rule_id: RuleId) -> bool {
        self.rule_config(rule_id).is_enabled()
    }

    /// Returns `true` when `path` is suppressed by `rule_id`'s configured `ignore` globs.
    #[must_use]
    pub fn is_ignored(&self, rule_id: RuleId, path: &Path) -> bool {
        if let Some(map) = self.compiled_ignores {
            return map.get(&rule_id).is_some_and(|set| set.is_match(path));
        }
        matches_any_glob(&self.rule_config(rule_id).ignore, path)
    }

    /// Iterates over all files in the diff that are not suppressed by `rule_id`'s `ignore` globs.
    pub fn files_for_rule(&self, rule_id: RuleId) -> impl Iterator<Item = &'a FileDiff> {
        let compiled = self.compiled_ignores.and_then(|map| map.get(&rule_id));
        let raw_ignore = &self.rule_config(rule_id).ignore;
        self.diff.files.iter().filter(move |file| {
            if let Some(set) = compiled {
                !set.is_match(&file.path)
            } else {
                !matches_any_glob(raw_ignore, &file.path)
            }
        })
    }

    /// Iterates over all parsed [`AstFileDiff`] entries not suppressed by `rule_id`'s `ignore` globs.
    pub fn ast_files_for_rule(&self, rule_id: RuleId) -> impl Iterator<Item = &'a AstFileDiff> {
        let compiled = self.compiled_ignores.and_then(|map| map.get(&rule_id));
        let raw_ignore = &self.rule_config(rule_id).ignore;
        let files = self.ast.map_or(&[][..], |ast| ast.files.as_slice());
        files.iter().filter(move |file| {
            if let Some(set) = compiled {
                !set.is_match(&file.path)
            } else {
                !matches_any_glob(raw_ignore, &file.path)
            }
        })
    }
}

/// Deterministic agent-smell rule executed by [`RuleEngine`].
pub trait Rule: Send + Sync {
    /// Canonical rule identifier (matches `[rules]` keys in `.diffvet.toml`).
    fn id(&self) -> RuleId;

    /// High-level category for grouping and display.
    fn category(&self) -> RuleCategory;

    /// Built-in default severity when not overridden in configuration.
    fn default_severity(&self) -> RuleSeverity {
        self.id().default_severity()
    }

    /// Returns `true` when this rule requires the Tree-sitter before/after [`AstDiffSet`].
    ///
    /// [`RuleEngine`] skips AST parsing entirely when no enabled registered rule returns `true`.
    fn requires_ast(&self) -> bool {
        false
    }

    /// Actionable default remediation guidance used by the AIDLC prompt compiler.
    fn default_remediation_hint(&self) -> &'static str;

    /// Inspects `ctx` and returns any findings detected by this rule.
    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Vec<Finding>;
}

/// Configurable engine that executes registered [`Rule`]s against a [`DiffSet`].
///
/// For each registered rule, [`RuleEngine::analyze`] skips rules configured as
/// [`RuleSeverity::Off`], runs the before/after [`AstDiffRunner`] once if any enabled rule
/// requires AST analysis, filters findings matching per-rule `ignore` path globs, applies
/// configured severity overrides, and returns findings in deterministic order.
pub struct RuleEngine {
    rules: Vec<Box<dyn Rule>>,
    heuristics: HeuristicRegistry,
    custom_languages: Option<LanguageRegistry>,
}

impl fmt::Debug for RuleEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ids: Vec<RuleId> = self.rules.iter().map(|rule| rule.id()).collect();
        let langs: Vec<&str> = self.heuristics.languages().iter().map(|l| l.id).collect();
        f.debug_struct("RuleEngine")
            .field("rules", &ids)
            .field("languages", &langs)
            .field(
                "has_custom_language_registry",
                &self.custom_languages.is_some(),
            )
            .finish()
    }
}

impl Default for RuleEngine {
    fn default() -> Self {
        Self::with_all_defaults()
    }
}

impl RuleEngine {
    /// Creates an engine with an explicit list of rules and built-in heuristics/languages.
    #[must_use]
    pub fn new(rules: Vec<Box<dyn Rule>>) -> Self {
        Self {
            rules,
            heuristics: HeuristicRegistry::with_builtin_defaults(),
            custom_languages: None,
        }
    }

    /// Creates an engine pre-loaded with all built-in Tier 1 diff & repository smell rules.
    #[must_use]
    pub fn with_tier1_defaults() -> Self {
        Self::new(tier1_rules())
    }

    /// Creates an engine pre-loaded with all built-in Tier 2 Tree-sitter AST smell rules.
    #[must_use]
    pub fn with_tier2_defaults() -> Self {
        Self::new(tier2_rules())
    }

    /// Creates an engine pre-loaded with all built-in Tier 1 and Tier 2 smell rules.
    #[must_use]
    pub fn with_all_defaults() -> Self {
        Self::new(all_rules())
    }

    /// Replaces the engine's [`HeuristicRegistry`] and returns `self`.
    #[must_use]
    pub fn with_heuristics(mut self, heuristics: HeuristicRegistry) -> Self {
        self.heuristics = heuristics;
        self
    }

    /// Replaces the Tree-sitter [`LanguageRegistry`] used by Tier 2 AST rules and returns `self`.
    #[must_use]
    pub fn with_language_registry(mut self, registry: LanguageRegistry) -> Self {
        self.custom_languages = Some(registry);
        self
    }

    /// Returns a read-only reference to the engine's [`HeuristicRegistry`].
    #[must_use]
    pub const fn heuristics(&self) -> &HeuristicRegistry {
        &self.heuristics
    }

    /// Returns a mutable reference to the engine's [`HeuristicRegistry`].
    #[must_use]
    pub const fn heuristics_mut(&mut self) -> &mut HeuristicRegistry {
        &mut self.heuristics
    }

    /// Registers an additional (or updated) [`LanguageHeuristics`] profile on this engine.
    pub fn register_language(&mut self, profile: LanguageHeuristics) {
        self.heuristics.register_language(profile);
    }

    /// Registers an additional (or updated) [`LockfileSpec`] pairing on this engine.
    pub fn register_lockfile(&mut self, spec: LockfileSpec) {
        self.heuristics.register_lockfile(spec);
    }

    /// Appends an additional rule to this engine.
    pub fn register(&mut self, rule: Box<dyn Rule>) {
        self.rules.push(rule);
    }

    /// Replaces all registered rules sharing `rule.id()` with `rule` (preserving the first
    /// matching slot, or appending `rule` if none matches).
    ///
    /// Useful for upgrading a Tier 1 heuristic rule with a Tree-sitter AST-backed implementation
    /// without duplicating findings.
    pub fn replace(&mut self, rule: Box<dyn Rule>) {
        let target_id = rule.id();
        if let Some(first_idx) = self.rules.iter().position(|r| r.id() == target_id) {
            self.rules[first_idx] = rule;
            let mut idx = first_idx + 1;
            while idx < self.rules.len() {
                if self.rules[idx].id() == target_id {
                    self.rules.remove(idx);
                } else {
                    idx += 1;
                }
            }
        } else {
            self.rules.push(rule);
        }
    }

    /// Returns the slice of currently registered rules.
    #[must_use]
    pub fn rules(&self) -> &[Box<dyn Rule>] {
        &self.rules
    }

    /// Runs all enabled registered rules (and any configured `[[analyzers]]` sidecars) against
    /// `diff` using `config`.
    ///
    /// Findings are filtered by per-rule `ignore` globs, stamped with the effective
    /// configured [`RuleSeverity`], and sorted deterministically by
    /// `(path, line_start, line_end, severity desc, rule_id, title)`.
    #[must_use]
    pub fn analyze(&self, diff: &DiffSet, config: &Config) -> Vec<Finding> {
        self.run_rules(diff, config, false).0
    }

    /// Runs a complete single-pass analysis of `diff` using `config`, combining all enabled
    /// Tier 1 & Tier 2 smell rules, optional configured `[[analyzers]]` sidecars, mechanical
    /// churn classification, risk-based review lanes (`Flagged`, `CoreLogic`, `Mechanical`),
    /// and [`crate::ReviewBudget`] summary metrics.
    #[must_use]
    pub fn analyze_report(&self, diff: &DiffSet, config: &Config) -> AnalysisReport {
        let (findings, ast_diff, analyzer_output) = self.run_rules(diff, config, true);
        build_analysis_report_with_analyzers(
            diff,
            config,
            findings,
            ast_diff.as_ref(),
            &self.heuristics,
            analyzer_output.metadata,
            analyzer_output.diagnostics,
        )
    }

    fn run_rules(
        &self,
        diff: &DiffSet,
        config: &Config,
        force_ast: bool,
    ) -> (
        Vec<Finding>,
        Option<AstDiffSet>,
        crate::analyzer::AnalyzerRunOutput,
    ) {
        let mut compiled_ignores = BTreeMap::new();
        let mut needs_ast = force_ast;
        let mut needs_fingerprints = false;

        for rule in &self.rules {
            let rule_id = rule.id();
            let rule_cfg = config.rules.get(rule_id);
            if !rule_cfg.is_enabled() {
                continue;
            }
            if rule.requires_ast() {
                needs_ast = true;
            }
            if rule_id == RuleId::CodeDuplicateBlock {
                needs_fingerprints = true;
            }
            if !rule_cfg.ignore.is_empty() {
                compiled_ignores
                    .entry(rule_id)
                    .or_insert_with(|| GlobSet::compile(&rule_cfg.ignore));
            }
        }

        let compiled_language_overrides = config.languages.compile_overrides();

        let language_registry =
            if (needs_ast || !config.custom_rules.is_empty()) && !diff.is_empty() {
                self.custom_languages
                    .as_ref()
                    .or_else(|| LanguageRegistry::shared_defaults().ok())
            } else {
                None
            };

        let ast_diff = if needs_ast && !diff.is_empty() {
            language_registry.map(|reg| {
                run_ast_diff(
                    reg,
                    diff,
                    config,
                    needs_fingerprints,
                    force_ast,
                    &compiled_language_overrides,
                )
            })
        } else {
            None
        };

        let detected_content_languages =
            self.detect_content_languages(diff, &compiled_language_overrides, ast_diff.as_ref());

        let ctx = AnalysisContext::with_engine_state(
            diff,
            config,
            &self.heuristics,
            &compiled_ignores,
            &compiled_language_overrides,
            &detected_content_languages,
            ast_diff.as_ref(),
        );
        let mut findings = Vec::new();

        for rule in &self.rules {
            let rule_id = rule.id();
            let rule_cfg = config.rules.get(rule_id);
            if !rule_cfg.is_enabled() {
                continue;
            }

            let effective_severity = rule_cfg.severity;
            let ignore_set = compiled_ignores.get(&rule_id);
            for mut finding in rule.analyze(&ctx) {
                if ignore_set.is_some_and(|set| set.is_match(&finding.path)) {
                    continue;
                }
                finding.severity = effective_severity;
                findings.push(finding);
            }
        }

        if let Some(reg) = language_registry {
            findings.extend(custom::evaluate_custom_rules_with_ast(
                diff,
                config,
                reg,
                ast_diff.as_ref(),
            ));
        }

        let mut analyzer_output = run_analyzers(diff, config);
        findings.append(&mut analyzer_output.findings);

        findings.sort_by(|a, b| {
            a.path
                .cmp(&b.path)
                .then_with(|| a.line_start.cmp(&b.line_start))
                .then_with(|| a.line_end.cmp(&b.line_end))
                .then_with(|| Reverse(a.severity).cmp(&Reverse(b.severity)))
                .then_with(|| a.rule_id.cmp(&b.rule_id))
                .then_with(|| a.title.cmp(&b.title))
        });

        (findings, ast_diff, analyzer_output)
    }

    fn detect_content_languages<'a>(
        &self,
        diff: &'a DiffSet,
        compiled_overrides: &CompiledLanguageOverrides,
        ast_diff: Option<&AstDiffSet>,
    ) -> HashMap<&'a Path, &'static str> {
        let mut detected: HashMap<&'a Path, &'static str> = HashMap::new();
        if let Some(ast) = ast_diff {
            for ast_file in &ast.files {
                if let Some(diff_file) = diff.files.get(ast_file.file_index) {
                    detected.insert(diff_file.path.as_path(), ast_file.language_id);
                }
            }
        }

        // Only initialize the shared Tree-sitter registry lazily when an unmatched file actually
        // carries content to sniff so Tier-1-only runs pay zero query compilation overhead.
        let mut registry: Option<&LanguageRegistry> = self.custom_languages.as_ref();
        let mut tried_defaults = registry.is_some();

        for file in &diff.files {
            let path = file.path.as_path();
            if detected.contains_key(path)
                || compiled_overrides.resolve(path).is_some()
                || self.heuristics.language_for_path(path).is_some()
            {
                continue;
            }
            let Some(source) = file
                .after_content_utf8()
                .or_else(|| file.before_content_utf8())
            else {
                continue;
            };
            if !tried_defaults {
                tried_defaults = true;
                registry = LanguageRegistry::shared_defaults().ok();
            }
            if let Some(pack) = registry.and_then(|reg| reg.for_shebang(source)) {
                detected.insert(path, pack.id());
            }
        }
        detected
    }
}

fn run_ast_diff(
    registry: &LanguageRegistry,
    diff: &DiffSet,
    config: &Config,
    needs_fingerprints: bool,
    collect_move_blocks: bool,
    compiled_language_overrides: &CompiledLanguageOverrides,
) -> AstDiffSet {
    let (duplicate_min_lines, duplicate_min_tokens) =
        match config.rules.get(RuleId::CodeDuplicateBlock).thresholds {
            RuleThresholds::DuplicateBlock {
                min_lines,
                min_tokens,
            } => (min_lines, min_tokens),
            _ => (DEFAULT_DUPLICATE_MIN_LINES, DEFAULT_DUPLICATE_MIN_TOKENS),
        };
    let options = AstAnalysisOptions {
        collect_fingerprints: needs_fingerprints,
        duplicate_min_lines,
        duplicate_min_tokens,
    };
    let equivalence_options = diffvet_langs::DiffEquivalenceOptions {
        ignore_structured_data_key_order: config.mechanical.ignore_structured_data_key_order,
    };
    let grouping_options = diffvet_langs::HunkGroupingOptions {
        group_delimiter_hunks: config.mechanical.group_delimiter_hunks,
        collapse_reindented_lines: config.mechanical.collapse_reindented_lines,
        refine_sliders: config.mechanical.group_delimiter_hunks
            || config.mechanical.collapse_reindented_lines,
    };
    let move_options = diffvet_langs::MoveFingerprintOptions {
        min_lines: config.mechanical.move_min_lines,
        min_tokens: config.mechanical.move_min_tokens,
    };
    AstDiffRunner::with_options(registry, options)
        .with_equivalence_options(equivalence_options)
        .with_grouping_options(grouping_options)
        .with_move_options(move_options)
        .with_collect_move_blocks(collect_move_blocks)
        .with_language_overrides(compiled_language_overrides)
        .run(diff)
}
