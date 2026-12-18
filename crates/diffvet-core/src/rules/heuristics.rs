//! Declarative, extensible Tier 1 language heuristic profiles and lockfile pairings.
//!
//! Mirrors the modular `LanguageSupport`/`LanguageRegistry` model of `diffvet-langs` while
//! keeping `diffvet-core` completely free of Tree-sitter dependencies. Adding a new language
//! or dependency ecosystem requires registering a single [`LanguageHeuristics`] or
//! [`LockfileSpec`] entry rather than modifying individual Tier 1 rule implementations.

use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

use super::helpers::{find_with_leading_boundary, find_word, is_ident_byte};

/// How single-quote characters (`'`) behave in source lines when splitting code from comments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SingleQuoteMode {
    /// Single quotes delimit string literals (JavaScript, TypeScript, Python, Ruby, PHP, SQL, etc.).
    #[default]
    StringLiteral,
    /// Single quotes delimit character literals (`'a'`, `'\n'`) or lifetimes (`'a`, `'static`),
    /// never multi-character strings (Rust).
    CharOrLifetime,
}

/// Boundary rule used when matching a [`CodePattern`] against a line's non-comment code portion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeMatchKind {
    /// Plain substring match (e.g., `".LogInformation("`, `"@pytest.mark.skip"`).
    Substring,
    /// Preceded by a non-identifier byte (e.g., `"Task.Delay("`, `"todo!("`, `"t.Skip("`).
    LeadingBoundary,
    /// Bounded by non-identifier bytes on both ends (e.g., `"NotImplementedException"`).
    Word,
    /// Preceded by a non-identifier byte that is also not `:` (e.g., standalone Rust `"info!("`).
    RustMacro,
    /// Preceded by a non-identifier byte and followed immediately by `(` or `.`
    /// (e.g., `"xit"` matching `xit(...)` or `xit.each(...)`).
    CallOrMember,
}

/// Declarative code-level token pattern used by Tier 1 rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodePattern {
    /// Canonical display label surfaced in findings (e.g., `"Task.Delay"`, `"todo!()"`, `"t.Skip"`).
    pub label: &'static str,
    /// Substring to match in the non-comment code portion of a line.
    pub needle: &'static str,
    /// Boundary matching rule applied to `needle`.
    pub match_kind: CodeMatchKind,
}

impl CodePattern {
    /// Creates a plain substring [`CodePattern`].
    #[must_use]
    pub const fn substring(label: &'static str, needle: &'static str) -> Self {
        Self {
            label,
            needle,
            match_kind: CodeMatchKind::Substring,
        }
    }

    /// Creates a leading-identifier-boundary [`CodePattern`].
    #[must_use]
    pub const fn leading(label: &'static str, needle: &'static str) -> Self {
        Self {
            label,
            needle,
            match_kind: CodeMatchKind::LeadingBoundary,
        }
    }

    /// Creates a full-word-boundary [`CodePattern`].
    #[must_use]
    pub const fn word(label: &'static str, needle: &'static str) -> Self {
        Self {
            label,
            needle,
            match_kind: CodeMatchKind::Word,
        }
    }

    /// Creates a standalone Rust macro [`CodePattern`] (disallowing a preceding `:`).
    #[must_use]
    pub const fn rust_macro(label: &'static str, needle: &'static str) -> Self {
        Self {
            label,
            needle,
            match_kind: CodeMatchKind::RustMacro,
        }
    }

    /// Creates a call-or-member [`CodePattern`] (word followed by `(` or `.`).
    #[must_use]
    pub const fn call_or_member(label: &'static str, needle: &'static str) -> Self {
        Self {
            label,
            needle,
            match_kind: CodeMatchKind::CallOrMember,
        }
    }

    /// Returns `true` if `code` matches this pattern.
    #[must_use]
    pub fn matches(&self, code: &str) -> bool {
        if self.needle.is_empty() || self.needle.len() > code.len() {
            return false;
        }
        match self.match_kind {
            CodeMatchKind::Substring => code.contains(self.needle),
            CodeMatchKind::LeadingBoundary => {
                find_with_leading_boundary(code, self.needle).is_some()
            }
            CodeMatchKind::Word => find_word(code, self.needle).is_some(),
            CodeMatchKind::RustMacro => matches_rust_macro(code, self.needle),
            CodeMatchKind::CallOrMember => matches_call_or_member(code, self.needle),
        }
    }
}

/// Matching mode for comment-based suppression directives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommentDirectiveKind {
    /// Matches anywhere inside an extracted comment slice (e.g., `"@ts-ignore"`, `"eslint-disable"`).
    Contains(&'static str),
    /// Matches a directive immediately after `prefix` (`"//"` or `"#"`) + optional whitespace,
    /// case-insensitively, allowing optional whitespace after `:` inside `token` (so `"type: ignore"`
    /// matches `"type:  ignore"`), bounded by end-of-line, whitespace, `:`, `(`, `[`, `,`, or `#`.
    LeadingDirective {
        /// Comment opener prefix (`"//"` or `"#"`).
        prefix: &'static str,
        /// Case-insensitive directive token (e.g., `"nolint"`, `"noqa"`, `"type: ignore"`, `"rubocop:disable"`).
        token: &'static str,
    },
}

/// Declarative comment-based linter/compiler suppression descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommentDirective {
    /// Canonical label surfaced in findings (e.g., `"@ts-ignore"`, `"noqa"`, `"//nolint"`).
    pub label: &'static str,
    /// Matcher applied to extracted comment slices.
    pub kind: CommentDirectiveKind,
}

impl CommentDirective {
    /// Creates a substring-in-comment [`CommentDirective`].
    #[must_use]
    pub const fn contains(label: &'static str, needle: &'static str) -> Self {
        Self {
            label,
            kind: CommentDirectiveKind::Contains(needle),
        }
    }

    /// Creates a leading-comment-directive [`CommentDirective`].
    #[must_use]
    pub const fn leading(label: &'static str, prefix: &'static str, token: &'static str) -> Self {
        Self {
            label,
            kind: CommentDirectiveKind::LeadingDirective { prefix, token },
        }
    }

    /// Returns `true` if `comment` matches this directive.
    #[must_use]
    pub fn matches(&self, comment: &str) -> bool {
        match self.kind {
            CommentDirectiveKind::Contains(needle) => comment.contains(needle),
            CommentDirectiveKind::LeadingDirective { prefix, token } => {
                matches_leading_directive(comment, prefix, token)
            }
        }
    }
}

/// Opt-in structural matchers for language-specific syntax that needs richer checks than literal tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyntaxHook {
    /// C#/JVM `PascalCase` `*Tests`/`*Test`/`*Specs`/`*Spec` file stem test classification.
    PascalCaseTestSuffixes,
    /// Rust `#[cfg(test)] mod ...` inline test-module awareness.
    RustCfgTestModules,
    /// Bare `print(...)` debug-call detection (excluding method `.print(` and declarations).
    BarePrintCall,
    /// C#/C++ `#pragma warning disable` suppression detection.
    PragmaWarningDisable,
    /// C# `[SuppressMessage(...)]` attribute suppression detection.
    CSharpSuppressMessageAttr,
    /// Rust `#[allow(...)]` / `#![allow(...)]` suppression detection (excluding `#[expect(...)]`).
    RustAllowAttr,
    /// Rust `#[ignore]` / `#[test] #[ignore]` test skip detection.
    RustIgnoreAttr,
    /// C# `[Fact(Skip = "...")]` and `[Ignore]` attribute skip detection.
    CSharpSkipAndIgnoreAttr,
    /// JS/TS `<runner>.skip(...)` skip detection (excluding numeric `.skip(n)` iterators).
    JsDotSkipCall,
}

/// Declarative Tier 1 heuristic profile for a single language or language family.
///
/// Built-in profiles cover `csharp`, `typescript`, `rust`, `go`, `python`, and `jvm`.
/// Additional languages (such as Ruby, Swift, or PHP) can be registered at runtime via
/// [`HeuristicRegistry::register_language`] or [`crate::RuleEngine::register_language`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LanguageHeuristics {
    /// Stable lowercase identifier (matching `diffvet-langs` `LanguageSupport::id`, e.g., `"rust"`).
    pub id: &'static str,
    /// Lowercase file extensions without leading dots (e.g., `&["ts", "tsx", "js", "jsx"]`).
    pub extensions: &'static [&'static str],
    /// Exact filenames handled by this profile (e.g., `&["Gemfile", "Rakefile"]`).
    pub filenames: &'static [&'static str],
    /// How single quotes behave when splitting code from comments.
    pub single_quote_mode: SingleQuoteMode,
    /// Language-specific structured logger patterns (in addition to universal `logger.*` receivers).
    pub structured_logs: &'static [CodePattern],
    /// Language-specific debug/console print patterns.
    pub debug_logs: &'static [CodePattern],
    /// Language-specific comment suppression directives.
    pub comment_suppressions: &'static [CommentDirective],
    /// Language-specific code-level suppression patterns (e.g., `@SuppressWarnings`).
    pub code_suppressions: &'static [CodePattern],
    /// Language-specific stub/placeholder code patterns (in addition to universal `TODO`/`FIXME`).
    pub stubs: &'static [CodePattern],
    /// Language-specific hardcoded sleep/delay patterns.
    pub sleeps: &'static [CodePattern],
    /// Language-specific test skip/ignore code patterns.
    pub test_skips: &'static [CodePattern],
    /// Opt-in structural syntax hooks enabled for this language.
    pub hooks: &'static [SyntaxHook],
}

impl LanguageHeuristics {
    /// Creates an empty [`LanguageHeuristics`] profile for `id` and `extensions`.
    #[must_use]
    pub const fn new(id: &'static str, extensions: &'static [&'static str]) -> Self {
        Self {
            id,
            extensions,
            filenames: &[],
            single_quote_mode: SingleQuoteMode::StringLiteral,
            structured_logs: &[],
            debug_logs: &[],
            comment_suppressions: &[],
            code_suppressions: &[],
            stubs: &[],
            sleeps: &[],
            test_skips: &[],
            hooks: &[],
        }
    }

    /// Sets exact filenames matched by this profile.
    #[must_use]
    pub const fn with_filenames(mut self, filenames: &'static [&'static str]) -> Self {
        self.filenames = filenames;
        self
    }

    /// Sets the single-quote comment-splitting mode.
    #[must_use]
    pub const fn with_single_quote_mode(mut self, mode: SingleQuoteMode) -> Self {
        self.single_quote_mode = mode;
        self
    }

    /// Sets language-specific structured logger patterns.
    #[must_use]
    pub const fn with_structured_logs(mut self, patterns: &'static [CodePattern]) -> Self {
        self.structured_logs = patterns;
        self
    }

    /// Sets language-specific debug print patterns.
    #[must_use]
    pub const fn with_debug_logs(mut self, patterns: &'static [CodePattern]) -> Self {
        self.debug_logs = patterns;
        self
    }

    /// Sets language-specific comment suppression directives.
    #[must_use]
    pub const fn with_comment_suppressions(
        mut self,
        directives: &'static [CommentDirective],
    ) -> Self {
        self.comment_suppressions = directives;
        self
    }

    /// Sets language-specific code-level suppression patterns.
    #[must_use]
    pub const fn with_code_suppressions(mut self, patterns: &'static [CodePattern]) -> Self {
        self.code_suppressions = patterns;
        self
    }

    /// Sets language-specific stub/placeholder code patterns.
    #[must_use]
    pub const fn with_stubs(mut self, patterns: &'static [CodePattern]) -> Self {
        self.stubs = patterns;
        self
    }

    /// Sets language-specific hardcoded sleep/delay patterns.
    #[must_use]
    pub const fn with_sleeps(mut self, patterns: &'static [CodePattern]) -> Self {
        self.sleeps = patterns;
        self
    }

    /// Sets language-specific test skip/ignore code patterns.
    #[must_use]
    pub const fn with_test_skips(mut self, patterns: &'static [CodePattern]) -> Self {
        self.test_skips = patterns;
        self
    }

    /// Sets opt-in structural [`SyntaxHook`]s enabled for this profile.
    #[must_use]
    pub const fn with_hooks(mut self, hooks: &'static [SyntaxHook]) -> Self {
        self.hooks = hooks;
        self
    }

    /// Returns `true` if `hook` is enabled on this language profile.
    #[must_use]
    pub fn has_hook(&self, hook: SyntaxHook) -> bool {
        self.hooks.contains(&hook)
    }
}

/// Declarative pairing between a dependency lockfile and its corresponding manifest files,
/// consumed by `deps.unexpected-lockfile`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockfileSpec {
    /// Exact lockfile filename (e.g., `"Cargo.lock"`, `"Gemfile.lock"`).
    pub lockfile_name: &'static str,
    /// Human-readable description of expected manifests shown in finding explanations.
    pub expected_manifests_description: &'static str,
    /// Exact manifest filenames paired in the lockfile's directory (or subdirectories when
    /// `allow_descendant_manifests` is `true`).
    pub manifest_names: &'static [&'static str],
    /// Case-insensitive manifest extensions without leading dots (e.g., `&["csproj", "fsproj"]`).
    pub manifest_extensions: &'static [&'static str],
    /// Case-insensitive manifest filenames that may live in the same, ancestor, or descendant
    /// directory (e.g., `&["Directory.Packages.props", "Directory.Build.props"]`).
    pub ancestor_manifests: &'static [&'static str],
    /// Whether manifests inside subdirectories of the lockfile's directory satisfy pairing.
    pub allow_descendant_manifests: bool,
}

impl LockfileSpec {
    /// Returns `true` when `candidate_path` is a matching dependency manifest for a lockfile
    /// located in `lock_dir`.
    #[must_use]
    pub fn matches_manifest(&self, lock_dir: &Path, candidate_path: &Path) -> bool {
        let Some(name) = candidate_path.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        let candidate_dir = candidate_path.parent().unwrap_or_else(|| Path::new(""));

        let dir_matches = |cand_dir: &Path| {
            if self.allow_descendant_manifests {
                is_same_or_descendant(cand_dir, lock_dir)
            } else {
                cand_dir == lock_dir
            }
        };

        if self
            .manifest_names
            .iter()
            .any(|&expected| name.eq_ignore_ascii_case(expected))
            && dir_matches(candidate_dir)
        {
            return true;
        }

        if let Some(ext) = candidate_path.extension().and_then(|e| e.to_str()) {
            if self
                .manifest_extensions
                .iter()
                .any(|&expected| ext.eq_ignore_ascii_case(expected))
                && dir_matches(candidate_dir)
            {
                return true;
            }
        }

        self.ancestor_manifests
            .iter()
            .any(|&expected| name.eq_ignore_ascii_case(expected))
            && (is_same_or_descendant(lock_dir, candidate_dir)
                || is_same_or_descendant(candidate_dir, lock_dir))
    }
}

/// Extensible registry of Tier 1 [`LanguageHeuristics`] profiles and [`LockfileSpec`] pairings.
#[derive(Debug, Clone)]
pub struct HeuristicRegistry {
    languages: Vec<LanguageHeuristics>,
    by_extension: HashMap<String, usize>,
    by_filename: HashMap<String, usize>,
    lockfiles: Vec<LockfileSpec>,
    lockfiles_by_name: HashMap<&'static str, usize>,
}

impl Default for HeuristicRegistry {
    fn default() -> Self {
        Self::with_builtin_defaults()
    }
}

impl HeuristicRegistry {
    /// Creates an empty [`HeuristicRegistry`] with no languages or lockfiles registered.
    #[must_use]
    pub fn new() -> Self {
        Self {
            languages: Vec::new(),
            by_extension: HashMap::new(),
            by_filename: HashMap::new(),
            lockfiles: Vec::new(),
            lockfiles_by_name: HashMap::new(),
        }
    }

    /// Creates a [`HeuristicRegistry`] pre-populated with all built-in Tier 1 language profiles
    /// (`csharp`, `typescript`, `rust`, `go`, `python`, `jvm`) and lockfile specs.
    #[must_use]
    pub fn with_builtin_defaults() -> Self {
        let mut registry = Self::new();
        for profile in builtin_language_heuristics() {
            registry.register_language(profile);
        }
        for &spec in builtin_lockfile_specs() {
            registry.register_lockfile(spec);
        }
        registry
    }

    /// Returns a shared reference to the lazily initialized built-in default registry.
    #[must_use]
    pub(crate) fn shared_defaults() -> &'static Self {
        static DEFAULTS: LazyLock<HeuristicRegistry> =
            LazyLock::new(HeuristicRegistry::with_builtin_defaults);
        &DEFAULTS
    }

    /// Registers a [`LanguageHeuristics`] profile (replacing any existing profile with the same `id`).
    pub fn register_language(&mut self, profile: LanguageHeuristics) {
        if let Some(existing_idx) = self.languages.iter().position(|p| p.id == profile.id) {
            self.languages[existing_idx] = profile;
            self.rebuild_language_indexes();
            return;
        }

        let idx = self.languages.len();
        self.languages.push(profile);
        for &ext in profile.extensions {
            self.by_extension.insert(ext.to_ascii_lowercase(), idx);
        }
        for &name in profile.filenames {
            self.by_filename.insert(name.to_owned(), idx);
        }
    }

    /// Registers a [`LockfileSpec`] (replacing any existing spec for the same `lockfile_name`).
    pub fn register_lockfile(&mut self, spec: LockfileSpec) {
        if let Some(&existing_idx) = self.lockfiles_by_name.get(spec.lockfile_name) {
            self.lockfiles[existing_idx] = spec;
            return;
        }

        let idx = self.lockfiles.len();
        self.lockfiles.push(spec);
        self.lockfiles_by_name.insert(spec.lockfile_name, idx);
    }

    /// Looks up a registered [`LanguageHeuristics`] profile by its canonical identifier
    /// (e.g., `"csharp"`, `"python"`, `"rust"`).
    #[must_use]
    pub fn language_by_id(&self, id: &str) -> Option<&LanguageHeuristics> {
        self.languages.iter().find(|profile| profile.id == id)
    }

    /// Looks up the registered [`LanguageHeuristics`] profile for `path`.
    ///
    /// Exact filename matches take precedence over extension matches, mirroring
    /// `diffvet-langs`'s `LanguageRegistry::for_path`.
    #[must_use]
    pub fn language_for_path(&self, path: &Path) -> Option<&LanguageHeuristics> {
        if let Some(file_name) = path.file_name().and_then(|n| n.to_str()) {
            if let Some(&idx) = self.by_filename.get(file_name) {
                return self.languages.get(idx);
            }
        }
        let ext = path.extension()?.to_str()?;
        let lower = ext.to_ascii_lowercase();
        let &idx = self.by_extension.get(&lower)?;
        self.languages.get(idx)
    }

    /// Returns all registered [`LanguageHeuristics`] profiles.
    #[must_use]
    pub fn languages(&self) -> &[LanguageHeuristics] {
        &self.languages
    }

    /// Looks up the registered [`LockfileSpec`] for `path`, if `path` is a known lockfile.
    #[must_use]
    pub fn lockfile_for_path(&self, path: &Path) -> Option<&LockfileSpec> {
        let name = path.file_name()?.to_str()?;
        let &idx = self.lockfiles_by_name.get(name)?;
        self.lockfiles.get(idx)
    }

    /// Returns all registered [`LockfileSpec`] entries.
    #[must_use]
    pub fn lockfiles(&self) -> &[LockfileSpec] {
        &self.lockfiles
    }

    fn rebuild_language_indexes(&mut self) {
        self.by_extension.clear();
        self.by_filename.clear();
        for (idx, profile) in self.languages.iter().enumerate() {
            for &ext in profile.extensions {
                self.by_extension.insert(ext.to_ascii_lowercase(), idx);
            }
            for &name in profile.filenames {
                self.by_filename.insert(name.to_owned(), idx);
            }
        }
    }
}

/// Built-in Tier 1 language profiles aligned with `diffvet-langs` packs plus JVM and C/C++ defaults.
#[must_use]
pub fn builtin_language_heuristics() -> Vec<LanguageHeuristics> {
    vec![
        csharp_heuristics(),
        typescript_heuristics(),
        rust_heuristics(),
        go_heuristics(),
        python_heuristics(),
        jvm_heuristics(),
        cpp_heuristics(),
    ]
}

/// Built-in dependency lockfile ↔ manifest pairings from `PRD.md` section 4.3.
#[must_use]
pub const fn builtin_lockfile_specs() -> &'static [LockfileSpec] {
    &[
        LockfileSpec {
            lockfile_name: "Cargo.lock",
            expected_manifests_description: "`Cargo.toml`",
            manifest_names: &["Cargo.toml"],
            manifest_extensions: &[],
            ancestor_manifests: &[],
            allow_descendant_manifests: true,
        },
        LockfileSpec {
            lockfile_name: "package-lock.json",
            expected_manifests_description: "`package.json`",
            manifest_names: &["package.json"],
            manifest_extensions: &[],
            ancestor_manifests: &[],
            allow_descendant_manifests: true,
        },
        LockfileSpec {
            lockfile_name: "pnpm-lock.yaml",
            expected_manifests_description: "`package.json` or `pnpm-workspace.yaml`",
            manifest_names: &["package.json", "pnpm-workspace.yaml"],
            manifest_extensions: &[],
            ancestor_manifests: &[],
            allow_descendant_manifests: true,
        },
        LockfileSpec {
            lockfile_name: "packages.lock.json",
            expected_manifests_description: "`.csproj`/`Directory.Packages.props`",
            manifest_names: &["packages.config"],
            manifest_extensions: &["csproj", "fsproj", "vbproj"],
            ancestor_manifests: &["Directory.Packages.props", "Directory.Build.props"],
            allow_descendant_manifests: true,
        },
        LockfileSpec {
            lockfile_name: "poetry.lock",
            expected_manifests_description: "`pyproject.toml`",
            manifest_names: &["pyproject.toml"],
            manifest_extensions: &[],
            ancestor_manifests: &[],
            allow_descendant_manifests: true,
        },
        LockfileSpec {
            lockfile_name: "go.sum",
            expected_manifests_description: "`go.mod`",
            manifest_names: &["go.mod"],
            manifest_extensions: &[],
            ancestor_manifests: &[],
            allow_descendant_manifests: false,
        },
    ]
}

const CSHARP_STRUCTURED_LOGS: &[CodePattern] = &[
    CodePattern::substring(".LogTrace(", ".LogTrace("),
    CodePattern::substring(".LogDebug(", ".LogDebug("),
    CodePattern::substring(".LogInformation(", ".LogInformation("),
    CodePattern::substring(".LogWarning(", ".LogWarning("),
    CodePattern::substring(".LogError(", ".LogError("),
    CodePattern::substring(".LogCritical(", ".LogCritical("),
    CodePattern::substring(".LogMetric(", ".LogMetric("),
    CodePattern::substring(".BeginScope(", ".BeginScope("),
];

const CSHARP_DEBUG_LOGS: &[CodePattern] = &[
    CodePattern::leading("Debug.WriteLine", "Debug.WriteLine("),
    CodePattern::leading("Debug.Write", "Debug.Write("),
    CodePattern::leading("Trace.WriteLine", "Trace.WriteLine("),
];

const CSHARP_STUBS: &[CodePattern] = &[CodePattern::word(
    "NotImplementedException",
    "NotImplementedException",
)];

const CSHARP_SLEEPS: &[CodePattern] = &[
    CodePattern::leading("Task.Delay", "Task.Delay("),
    CodePattern::leading("Thread.Sleep", "Thread.Sleep("),
];

const CSHARP_HOOKS: &[SyntaxHook] = &[
    SyntaxHook::PascalCaseTestSuffixes,
    SyntaxHook::PragmaWarningDisable,
    SyntaxHook::CSharpSuppressMessageAttr,
    SyntaxHook::CSharpSkipAndIgnoreAttr,
];

const fn csharp_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new("csharp", &["cs", "csx", "fs"])
        .with_structured_logs(CSHARP_STRUCTURED_LOGS)
        .with_debug_logs(CSHARP_DEBUG_LOGS)
        .with_stubs(CSHARP_STUBS)
        .with_sleeps(CSHARP_SLEEPS)
        .with_hooks(CSHARP_HOOKS)
}

const TS_DEBUG_LOGS: &[CodePattern] = &[
    CodePattern::leading("console.log", "console.log("),
    CodePattern::leading("console.debug", "console.debug("),
    CodePattern::leading("console.trace", "console.trace("),
];

const TS_COMMENT_SUPPRESSIONS: &[CommentDirective] = &[
    CommentDirective::contains("@ts-ignore", "@ts-ignore"),
    CommentDirective::contains("@ts-expect-error", "@ts-expect-error"),
    CommentDirective::contains("@ts-nocheck", "@ts-nocheck"),
    CommentDirective::contains("eslint-disable", "eslint-disable"),
];

const TS_SLEEPS: &[CodePattern] = &[CodePattern::leading("setTimeout", "setTimeout(")];

const TS_TEST_SKIPS: &[CodePattern] = &[
    CodePattern::leading("test.fixme(", "test.fixme("),
    CodePattern::call_or_member("xit", "xit"),
    CodePattern::call_or_member("xtest", "xtest"),
    CodePattern::call_or_member("xdescribe", "xdescribe"),
    CodePattern::call_or_member("xcontext", "xcontext"),
];

const TS_HOOKS: &[SyntaxHook] = &[SyntaxHook::JsDotSkipCall];

const fn typescript_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new(
        "typescript",
        &[
            "ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts", "vue", "svelte",
        ],
    )
    .with_debug_logs(TS_DEBUG_LOGS)
    .with_comment_suppressions(TS_COMMENT_SUPPRESSIONS)
    .with_sleeps(TS_SLEEPS)
    .with_test_skips(TS_TEST_SKIPS)
    .with_hooks(TS_HOOKS)
}

const RUST_STRUCTURED_LOGS: &[CodePattern] = &[
    CodePattern::substring("tracing::trace!", "tracing::trace!("),
    CodePattern::substring("tracing::debug!", "tracing::debug!("),
    CodePattern::substring("tracing::info!", "tracing::info!("),
    CodePattern::substring("tracing::warn!", "tracing::warn!("),
    CodePattern::substring("tracing::error!", "tracing::error!("),
    CodePattern::substring("tracing::event!", "tracing::event!("),
    CodePattern::substring("log::trace!", "log::trace!("),
    CodePattern::substring("log::debug!", "log::debug!("),
    CodePattern::substring("log::info!", "log::info!("),
    CodePattern::substring("log::warn!", "log::warn!("),
    CodePattern::substring("log::error!", "log::error!("),
    CodePattern::substring("log::log!", "log::log!("),
    CodePattern::substring("slog::trace!", "slog::trace!("),
    CodePattern::substring("slog::debug!", "slog::debug!("),
    CodePattern::substring("slog::info!", "slog::info!("),
    CodePattern::substring("slog::warn!", "slog::warn!("),
    CodePattern::substring("slog::error!", "slog::error!("),
    CodePattern::substring("slog::crit!", "slog::crit!("),
    CodePattern::rust_macro("trace!", "trace!("),
    CodePattern::rust_macro("debug!", "debug!("),
    CodePattern::rust_macro("info!", "info!("),
    CodePattern::rust_macro("warn!", "warn!("),
    CodePattern::rust_macro("error!", "error!("),
];

const RUST_DEBUG_LOGS: &[CodePattern] = &[
    CodePattern::leading("dbg!", "dbg!("),
    CodePattern::leading("println!", "println!("),
    CodePattern::leading("eprintln!", "eprintln!("),
];

const RUST_STUBS: &[CodePattern] = &[
    CodePattern::leading("todo!()", "todo!("),
    CodePattern::leading("unimplemented!()", "unimplemented!("),
];

const RUST_SLEEPS: &[CodePattern] = &[
    CodePattern::leading("thread::sleep", "thread::sleep("),
    CodePattern::leading("tokio::time::sleep", "tokio::time::sleep("),
];

const RUST_HOOKS: &[SyntaxHook] = &[
    SyntaxHook::RustCfgTestModules,
    SyntaxHook::RustAllowAttr,
    SyntaxHook::RustIgnoreAttr,
];

const fn rust_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new("rust", &["rs"])
        .with_single_quote_mode(SingleQuoteMode::CharOrLifetime)
        .with_structured_logs(RUST_STRUCTURED_LOGS)
        .with_debug_logs(RUST_DEBUG_LOGS)
        .with_stubs(RUST_STUBS)
        .with_sleeps(RUST_SLEEPS)
        .with_hooks(RUST_HOOKS)
}

const GO_DEBUG_LOGS: &[CodePattern] = &[
    CodePattern::leading("fmt.Println", "fmt.Println("),
    CodePattern::leading("fmt.Printf", "fmt.Printf("),
    CodePattern::leading("fmt.Print", "fmt.Print("),
];

const GO_COMMENT_SUPPRESSIONS: &[CommentDirective] =
    &[CommentDirective::leading("//nolint", "//", "nolint")];

const GO_SLEEPS: &[CodePattern] = &[CodePattern::leading("time.Sleep", "time.Sleep(")];

const GO_TEST_SKIPS: &[CodePattern] = &[
    CodePattern::leading("t.Skip", "t.Skip("),
    CodePattern::leading("t.Skipf", "t.Skipf("),
    CodePattern::leading("t.SkipNow", "t.SkipNow("),
    CodePattern::leading("b.Skip", "b.Skip("),
    CodePattern::leading("b.Skipf", "b.Skipf("),
    CodePattern::leading("b.SkipNow", "b.SkipNow("),
];

const fn go_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new("go", &["go"])
        .with_debug_logs(GO_DEBUG_LOGS)
        .with_comment_suppressions(GO_COMMENT_SUPPRESSIONS)
        .with_sleeps(GO_SLEEPS)
        .with_test_skips(GO_TEST_SKIPS)
}

const PYTHON_COMMENT_SUPPRESSIONS: &[CommentDirective] = &[
    CommentDirective::leading("noqa", "#", "noqa"),
    CommentDirective::leading("type: ignore", "#", "type: ignore"),
];

const PYTHON_STUBS: &[CodePattern] = &[CodePattern::word(
    "NotImplementedError",
    "NotImplementedError",
)];

const PYTHON_SLEEPS: &[CodePattern] = &[
    CodePattern::leading("time.sleep", "time.sleep("),
    CodePattern::leading("asyncio.sleep", "asyncio.sleep("),
];

const PYTHON_TEST_SKIPS: &[CodePattern] = &[
    CodePattern::substring("@pytest.mark.skip", "@pytest.mark.skip"),
    CodePattern::substring("@unittest.skip", "@unittest.skip"),
    CodePattern::leading("pytest.skip(", "pytest.skip("),
];

const PYTHON_HOOKS: &[SyntaxHook] = &[SyntaxHook::BarePrintCall];

const fn python_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new("python", &["py", "pyi"])
        .with_comment_suppressions(PYTHON_COMMENT_SUPPRESSIONS)
        .with_stubs(PYTHON_STUBS)
        .with_sleeps(PYTHON_SLEEPS)
        .with_test_skips(PYTHON_TEST_SKIPS)
        .with_hooks(PYTHON_HOOKS)
}

const JVM_DEBUG_LOGS: &[CodePattern] = &[CodePattern::leading(
    "System.out.println",
    "System.out.println(",
)];

const JVM_CODE_SUPPRESSIONS: &[CodePattern] = &[
    CodePattern::leading("@SuppressWarnings", "@SuppressWarnings("),
    CodePattern::leading("@Suppress", "@Suppress("),
];

const JVM_STUBS: &[CodePattern] = &[CodePattern::word(
    "UnsupportedOperationException",
    "UnsupportedOperationException",
)];

const JVM_SLEEPS: &[CodePattern] = &[CodePattern::leading("Thread.sleep", "Thread.sleep(")];

const JVM_TEST_SKIPS: &[CodePattern] = &[
    CodePattern::word("@Disabled", "@Disabled"),
    CodePattern::word("@Ignore", "@Ignore"),
];

const JVM_HOOKS: &[SyntaxHook] = &[SyntaxHook::PascalCaseTestSuffixes];

const fn jvm_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new("jvm", &["java", "kt", "kts", "scala"])
        .with_debug_logs(JVM_DEBUG_LOGS)
        .with_code_suppressions(JVM_CODE_SUPPRESSIONS)
        .with_stubs(JVM_STUBS)
        .with_sleeps(JVM_SLEEPS)
        .with_test_skips(JVM_TEST_SKIPS)
        .with_hooks(JVM_HOOKS)
}

const CPP_COMMENT_SUPPRESSIONS: &[CommentDirective] =
    &[CommentDirective::leading("// NOLINT", "//", "nolint")];

const CPP_SLEEPS: &[CodePattern] = &[
    CodePattern::leading("sleep_for", "sleep_for("),
    CodePattern::leading("usleep", "usleep("),
];

const CPP_HOOKS: &[SyntaxHook] = &[SyntaxHook::PragmaWarningDisable];

const fn cpp_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new("cpp", &["c", "cc", "cpp", "cxx", "h", "hh", "hpp", "hxx"])
        .with_comment_suppressions(CPP_COMMENT_SUPPRESSIONS)
        .with_sleeps(CPP_SLEEPS)
        .with_hooks(CPP_HOOKS)
}

fn matches_rust_macro(code: &str, needle: &str) -> bool {
    let bytes = code.as_bytes();
    let step = needle.chars().next().map_or(1, char::len_utf8);
    let mut start = 0;
    while let Some(rel) = code[start..].find(needle) {
        let idx = start + rel;
        let before_ok = idx == 0 || (!is_ident_byte(bytes[idx - 1]) && bytes[idx - 1] != b':');
        if before_ok {
            return true;
        }
        start = idx + step;
    }
    false
}

fn matches_call_or_member(code: &str, keyword: &str) -> bool {
    let bytes = code.as_bytes();
    let step = keyword.chars().next().map_or(1, char::len_utf8);
    let mut start = 0;
    while let Some(rel) = code[start..].find(keyword) {
        let idx = start + rel;
        let before_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        let after_idx = idx + keyword.len();
        let after_ok = bytes
            .get(after_idx)
            .is_some_and(|&b| b == b'(' || b == b'.');
        if before_ok && after_ok {
            return true;
        }
        start = idx + step;
    }
    false
}

fn strip_prefix_ignore_ascii_case<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    if input.len() < prefix.len() || !input.is_char_boundary(prefix.len()) {
        return None;
    }
    let (head, tail) = input.split_at(prefix.len());
    head.eq_ignore_ascii_case(prefix).then_some(tail)
}

fn matches_leading_directive(comment: &str, prefix: &str, token: &str) -> bool {
    let Some(rest) = comment.strip_prefix(prefix) else {
        return false;
    };
    let trimmed = rest.trim_start();

    // Support optional whitespace after `:` in two-part tokens like `"type: ignore"`.
    let tail = if let Some((head, second)) = token.split_once(':') {
        let second_trimmed = second.trim_start();
        let Some(after_head) = strip_prefix_ignore_ascii_case(trimmed, head) else {
            return false;
        };
        let Some(after_colon) = after_head.strip_prefix(':') else {
            return false;
        };
        let Some(after_second) =
            strip_prefix_ignore_ascii_case(after_colon.trim_start(), second_trimmed)
        else {
            return false;
        };
        after_second
    } else {
        let Some(after_tok) = strip_prefix_ignore_ascii_case(trimmed, token) else {
            return false;
        };
        after_tok
    };

    tail.is_empty()
        || tail.starts_with(':')
        || tail.starts_with('(')
        || tail.starts_with('[')
        || tail.starts_with(',')
        || tail.starts_with('#')
        || tail.starts_with(char::is_whitespace)
}

/// Returns `true` if `candidate_dir` is equal to `base_dir` or nested inside `base_dir`.
fn is_same_or_descendant(candidate_dir: &Path, base_dir: &Path) -> bool {
    if base_dir.as_os_str().is_empty() {
        return true;
    }
    candidate_dir == base_dir || candidate_dir.starts_with(base_dir)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{CodePattern, CommentDirective, HeuristicRegistry};

    #[test]
    fn empty_code_pattern_never_matches_or_panics_on_multibyte_utf8() {
        let text = "café(1)";
        for pattern in [
            CodePattern::substring("empty", ""),
            CodePattern::leading("empty", ""),
            CodePattern::word("empty", ""),
            CodePattern::rust_macro("empty", ""),
            CodePattern::call_or_member("empty", ""),
        ] {
            assert!(!pattern.matches(text));
        }
    }

    #[test]
    fn leading_directives_match_case_insensitively_without_false_matches() {
        let noqa = CommentDirective::leading("noqa", "#", "noqa");
        assert!(noqa.matches("# NOQA: F401"));
        assert!(!noqa.matches("# noqa_count = 1"));

        let type_ignore = CommentDirective::leading("type: ignore", "#", "type: ignore");
        assert!(type_ignore.matches("# TYPE:   IGNORE[arg-type]"));
        assert!(!type_ignore.matches("# type: ignored"));

        let registry = HeuristicRegistry::with_builtin_defaults();
        assert_eq!(
            registry
                .language_for_path(Path::new("src/widget.vue"))
                .map(|l| l.id),
            Some("typescript")
        );
        assert_eq!(
            registry
                .language_for_path(Path::new("include/engine.hpp"))
                .map(|l| l.id),
            Some("cpp")
        );
    }
}
