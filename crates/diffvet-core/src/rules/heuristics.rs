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
#[non_exhaustive]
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
#[non_exhaustive]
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
    /// Shell command invocation in command position outside quoted strings and variable
    /// assignments, requiring at least one non-flag argument (e.g., `sleep 5`, `logger "msg"`).
    ShellCommand,
    /// Shell command invocation in command position whose stdout is neither piped (`|`),
    /// redirected to a file (`>`/`>>`), nor captured inside `$(...)` (stderr redirections
    /// such as `>&2` still match). Used for debug `echo` detection without flagging data pipes.
    ShellUnredirectedCommand,
    /// Shell `set` invocation disabling an option via `+e` (single-letter short option) or
    /// `+o errexit` (long option name).
    ShellDisableOption,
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

    /// Creates a shell command invocation [`CodePattern`] matching `needle` in command position
    /// with at least one non-flag argument.
    #[must_use]
    pub const fn shell_command(label: &'static str, needle: &'static str) -> Self {
        Self {
            label,
            needle,
            match_kind: CodeMatchKind::ShellCommand,
        }
    }

    /// Creates an unredirected shell command [`CodePattern`] (e.g., debug `echo` bursts) that
    /// ignores piped, file-redirected, or command-substituted invocations.
    #[must_use]
    pub const fn shell_unredirected_command(label: &'static str, needle: &'static str) -> Self {
        Self {
            label,
            needle,
            match_kind: CodeMatchKind::ShellUnredirectedCommand,
        }
    }

    /// Creates a shell `set` option-disabling [`CodePattern`] matching either a single-letter
    /// short flag (`+e` for `"e"`) or a long option (`+o errexit` for `"errexit"`).
    #[must_use]
    pub const fn shell_disable_option(label: &'static str, needle: &'static str) -> Self {
        Self {
            label,
            needle,
            match_kind: CodeMatchKind::ShellDisableOption,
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
            CodeMatchKind::ShellCommand => matches_shell_command(code, self.needle, false),
            CodeMatchKind::ShellUnredirectedCommand => {
                matches_shell_command(code, self.needle, true)
            }
            CodeMatchKind::ShellDisableOption => matches_shell_disable_option(code, self.needle),
        }
    }
}

/// Matching mode for comment-based suppression directives.
#[non_exhaustive]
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
    /// Matches a leading comment directive `head` (e.g., `"shellcheck"`) whose remaining directive
    /// arguments contain `subtoken` (e.g., `"disable="`) at a non-identifier leading boundary.
    LeadingSubdirective {
        /// Comment opener prefix (`"//"` or `"#"`).
        prefix: &'static str,
        /// Leading directive keyword immediately after `prefix` + optional whitespace.
        head: &'static str,
        /// Case-insensitive sub-directive token searched in the directive arguments.
        subtoken: &'static str,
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

    /// Creates a leading-comment-subdirective [`CommentDirective`] (e.g., `# shellcheck ... disable=`).
    #[must_use]
    pub const fn leading_subdirective(
        label: &'static str,
        prefix: &'static str,
        head: &'static str,
        subtoken: &'static str,
    ) -> Self {
        Self {
            label,
            kind: CommentDirectiveKind::LeadingSubdirective {
                prefix,
                head,
                subtoken,
            },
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
            CommentDirectiveKind::LeadingSubdirective {
                prefix,
                head,
                subtoken,
            } => matches_leading_subdirective(comment, prefix, head, subtoken),
        }
    }
}

/// Opt-in structural matchers for language-specific syntax that needs richer checks than literal tokens.
#[non_exhaustive]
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
    /// Ruby standalone `skip` / `skip "reason"` / `skip(...)` test skip detection.
    RubyTestSkip,
    /// Ruby bare `p(...)` / `p <expr>` debug print detection without false-matching variables like `p = 1`.
    RubyDebugPrint,
    /// C/C++ `GoogleTest` `DISABLED_` test/suite prefix inside `TEST*` macros without matching production constants.
    CppGTestDisabled,
}

/// Declarative Tier 1 heuristic profile for a single language or language family.
///
/// Built-in profiles cover `csharp`, `typescript`, `rust`, `go`, `python`, `bash`, `java`,
/// `kotlin`, `cpp`, `ruby`, `php`, `swift`, `fsharp`, `scala`, `elixir`, `dart`, `zig`, and
/// `lua`. Additional languages can be registered at runtime via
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
    /// (`csharp`, `typescript`, `rust`, `go`, `python`, `bash`, `java`, `kotlin`, `cpp`, `ruby`,
    /// `php`, `swift`, `fsharp`, `scala`, `elixir`, `dart`, `zig`, `lua`) and lockfile specs.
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

/// Built-in Tier 1 language profiles aligned with all `diffvet-langs` programming packs.
#[must_use]
pub fn builtin_language_heuristics() -> Vec<LanguageHeuristics> {
    vec![
        csharp_heuristics(),
        typescript_heuristics(),
        rust_heuristics(),
        go_heuristics(),
        python_heuristics(),
        bash_heuristics(),
        java_heuristics(),
        kotlin_heuristics(),
        cpp_heuristics(),
        ruby_heuristics(),
        PHP_HEURISTICS,
        SWIFT_HEURISTICS,
        fsharp_heuristics(),
        scala_heuristics(),
        elixir_heuristics(),
        dart_heuristics(),
        zig_heuristics(),
        lua_heuristics(),
    ]
}

const BUILTIN_LOCKFILE_SPECS: &[LockfileSpec] = &[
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
    LockfileSpec {
        lockfile_name: "gradle.lockfile",
        expected_manifests_description: "`build.gradle`, `build.gradle.kts`, `libs.versions.toml`, or `pom.xml`",
        manifest_names: &[
            "build.gradle",
            "build.gradle.kts",
            "settings.gradle",
            "settings.gradle.kts",
            "gradle.properties",
            "libs.versions.toml",
            "pom.xml",
        ],
        manifest_extensions: &["gradle"],
        ancestor_manifests: &[
            "settings.gradle",
            "settings.gradle.kts",
            "libs.versions.toml",
            "pom.xml",
        ],
        allow_descendant_manifests: true,
    },
    LockfileSpec {
        lockfile_name: "Gemfile.lock",
        expected_manifests_description: "`Gemfile` or `*.gemspec`",
        manifest_names: &["Gemfile"],
        manifest_extensions: &["gemspec"],
        ancestor_manifests: &[],
        allow_descendant_manifests: true,
    },
    LockfileSpec {
        lockfile_name: "composer.lock",
        expected_manifests_description: "`composer.json`",
        manifest_names: &["composer.json"],
        manifest_extensions: &[],
        ancestor_manifests: &[],
        allow_descendant_manifests: true,
    },
    LockfileSpec {
        lockfile_name: "Package.resolved",
        expected_manifests_description: "`Package.swift`",
        manifest_names: &["Package.swift"],
        manifest_extensions: &[],
        ancestor_manifests: &["Package.swift"],
        allow_descendant_manifests: true,
    },
    LockfileSpec {
        lockfile_name: "paket.lock",
        expected_manifests_description: "`paket.dependencies`, `paket.references`, or `.fsproj`/`.csproj`",
        manifest_names: &["paket.dependencies", "paket.references"],
        manifest_extensions: &["fsproj", "csproj", "vbproj"],
        ancestor_manifests: &["paket.dependencies"],
        allow_descendant_manifests: true,
    },
    LockfileSpec {
        lockfile_name: "mix.lock",
        expected_manifests_description: "`mix.exs`",
        manifest_names: &["mix.exs"],
        manifest_extensions: &[],
        ancestor_manifests: &[],
        allow_descendant_manifests: true,
    },
    LockfileSpec {
        lockfile_name: "pubspec.lock",
        expected_manifests_description: "`pubspec.yaml`",
        manifest_names: &["pubspec.yaml"],
        manifest_extensions: &[],
        ancestor_manifests: &[],
        allow_descendant_manifests: true,
    },
    LockfileSpec {
        lockfile_name: "build.zig.zon",
        expected_manifests_description: "`build.zig`",
        manifest_names: &["build.zig"],
        manifest_extensions: &[],
        ancestor_manifests: &[],
        allow_descendant_manifests: true,
    },
];

/// Built-in dependency lockfile ↔ manifest pairings from `PRD.md` section 4.3, Wave 1, and Wave 2 packs.
#[must_use]
pub const fn builtin_lockfile_specs() -> &'static [LockfileSpec] {
    BUILTIN_LOCKFILE_SPECS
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
    LanguageHeuristics::new("csharp", &["cs", "csx"])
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

const BASH_STRUCTURED_LOGS: &[CodePattern] = &[CodePattern::shell_command("logger", "logger")];

const BASH_DEBUG_LOGS: &[CodePattern] = &[CodePattern::shell_unredirected_command("echo", "echo")];

const BASH_COMMENT_SUPPRESSIONS: &[CommentDirective] = &[CommentDirective::leading_subdirective(
    "shellcheck disable",
    "#",
    "shellcheck",
    "disable=",
)];

const BASH_CODE_SUPPRESSIONS: &[CodePattern] = &[
    CodePattern::shell_disable_option("set +e", "e"),
    CodePattern::shell_disable_option("set +o errexit", "errexit"),
];

const BASH_SLEEPS: &[CodePattern] = &[CodePattern::shell_command("sleep", "sleep")];

const fn bash_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new("bash", &["sh", "bash", "zsh"])
        .with_structured_logs(BASH_STRUCTURED_LOGS)
        .with_debug_logs(BASH_DEBUG_LOGS)
        .with_comment_suppressions(BASH_COMMENT_SUPPRESSIONS)
        .with_code_suppressions(BASH_CODE_SUPPRESSIONS)
        .with_sleeps(BASH_SLEEPS)
}

const JAVA_STRUCTURED_LOGS: &[CodePattern] = &[
    CodePattern::substring(".severe(", ".severe("),
    CodePattern::substring(".fine(", ".fine("),
    CodePattern::substring(".finer(", ".finer("),
    CodePattern::substring(".finest(", ".finest("),
    CodePattern::substring(".entering(", ".entering("),
    CodePattern::substring(".exiting(", ".exiting("),
];

const JAVA_DEBUG_LOGS: &[CodePattern] = &[
    CodePattern::leading("System.out.println", "System.out.println("),
    CodePattern::leading("System.out.print", "System.out.print("),
    CodePattern::leading("System.out.printf", "System.out.printf("),
    CodePattern::leading("System.err.println", "System.err.println("),
];

const JAVA_COMMENT_SUPPRESSIONS: &[CommentDirective] = &[
    CommentDirective::contains("NOSONAR", "NOSONAR"),
    CommentDirective::contains("NOPMD", "NOPMD"),
    CommentDirective::contains("CHECKSTYLE:OFF", "CHECKSTYLE:OFF"),
];

const JAVA_CODE_SUPPRESSIONS: &[CodePattern] = &[
    CodePattern::leading("@SuppressWarnings", "@SuppressWarnings("),
    CodePattern::leading("@SuppressFBWarnings", "@SuppressFBWarnings("),
];

const JAVA_STUBS: &[CodePattern] = &[CodePattern::word(
    "UnsupportedOperationException",
    "UnsupportedOperationException",
)];

const JAVA_SLEEPS: &[CodePattern] = &[CodePattern::leading("Thread.sleep", "Thread.sleep(")];

const JAVA_TEST_SKIPS: &[CodePattern] = &[
    CodePattern::word("@Disabled", "@Disabled"),
    CodePattern::word("@Ignore", "@Ignore"),
];

const JAVA_HOOKS: &[SyntaxHook] = &[SyntaxHook::PascalCaseTestSuffixes];

const fn java_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new("java", &["java"])
        .with_structured_logs(JAVA_STRUCTURED_LOGS)
        .with_debug_logs(JAVA_DEBUG_LOGS)
        .with_comment_suppressions(JAVA_COMMENT_SUPPRESSIONS)
        .with_code_suppressions(JAVA_CODE_SUPPRESSIONS)
        .with_stubs(JAVA_STUBS)
        .with_sleeps(JAVA_SLEEPS)
        .with_test_skips(JAVA_TEST_SKIPS)
        .with_hooks(JAVA_HOOKS)
}

const KOTLIN_DEBUG_LOGS: &[CodePattern] = &[
    CodePattern::leading("println", "println("),
    CodePattern::leading("System.out.println", "System.out.println("),
];

const KOTLIN_COMMENT_SUPPRESSIONS: &[CommentDirective] = &[
    CommentDirective::contains("NOSONAR", "NOSONAR"),
    CommentDirective::contains("ktlint-disable", "ktlint-disable"),
];

const KOTLIN_CODE_SUPPRESSIONS: &[CodePattern] = &[
    CodePattern::leading("@Suppress", "@Suppress("),
    CodePattern::leading("@file:Suppress", "@file:Suppress("),
    CodePattern::leading("@SuppressWarnings", "@SuppressWarnings("),
];

const KOTLIN_STUBS: &[CodePattern] = &[
    CodePattern::leading("TODO()", "TODO("),
    CodePattern::word("NotImplementedError", "NotImplementedError"),
    CodePattern::word(
        "UnsupportedOperationException",
        "UnsupportedOperationException",
    ),
];

const KOTLIN_SLEEPS: &[CodePattern] = &[CodePattern::leading("Thread.sleep", "Thread.sleep(")];

const KOTLIN_TEST_SKIPS: &[CodePattern] = &[
    CodePattern::word("@Ignore", "@Ignore"),
    CodePattern::word("@Disabled", "@Disabled"),
];

const KOTLIN_HOOKS: &[SyntaxHook] = &[
    SyntaxHook::PascalCaseTestSuffixes,
    SyntaxHook::BarePrintCall,
];

const fn kotlin_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new("kotlin", &["kt", "kts"])
        .with_debug_logs(KOTLIN_DEBUG_LOGS)
        .with_comment_suppressions(KOTLIN_COMMENT_SUPPRESSIONS)
        .with_code_suppressions(KOTLIN_CODE_SUPPRESSIONS)
        .with_stubs(KOTLIN_STUBS)
        .with_sleeps(KOTLIN_SLEEPS)
        .with_test_skips(KOTLIN_TEST_SKIPS)
        .with_hooks(KOTLIN_HOOKS)
}

const FSHARP_DEBUG_LOGS: &[CodePattern] = &[
    CodePattern::leading("printfn", "printfn "),
    CodePattern::leading("printf", "printf "),
    CodePattern::leading("eprintfn", "eprintfn "),
    CodePattern::leading("eprintf", "eprintf "),
    CodePattern::leading("Debug.WriteLine", "Debug.WriteLine("),
    CodePattern::leading("Debug.Write", "Debug.Write("),
    CodePattern::leading("Trace.WriteLine", "Trace.WriteLine("),
];

const FSHARP_COMMENT_SUPPRESSIONS: &[CommentDirective] = &[
    CommentDirective::leading("#nowarn", "#", "nowarn"),
    CommentDirective::contains("fsharplint:disable", "fsharplint:disable"),
    CommentDirective::contains("NOSONAR", "NOSONAR"),
];

const FSHARP_SLEEPS: &[CodePattern] = &[
    CodePattern::leading("Async.Sleep", "Async.Sleep"),
    CodePattern::leading("Task.Delay", "Task.Delay("),
    CodePattern::leading("Thread.Sleep", "Thread.Sleep("),
];

const FSHARP_TEST_SKIPS: &[CodePattern] = &[
    CodePattern::substring("[<Ignore", "[<Ignore"),
    CodePattern::leading("ptestCase", "ptestCase"),
    CodePattern::leading("ptestList", "ptestList"),
    CodePattern::leading("ptestAsync", "ptestAsync"),
    CodePattern::leading("ptestTask", "ptestTask"),
];

const fn fsharp_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new("fsharp", &["fs", "fsi", "fsx"])
        .with_single_quote_mode(SingleQuoteMode::CharOrLifetime)
        .with_structured_logs(CSHARP_STRUCTURED_LOGS)
        .with_debug_logs(FSHARP_DEBUG_LOGS)
        .with_comment_suppressions(FSHARP_COMMENT_SUPPRESSIONS)
        .with_stubs(CSHARP_STUBS)
        .with_sleeps(FSHARP_SLEEPS)
        .with_test_skips(FSHARP_TEST_SKIPS)
        .with_hooks(CSHARP_HOOKS)
}

const SCALA_DEBUG_LOGS: &[CodePattern] = &[
    CodePattern::leading("println", "println("),
    CodePattern::leading("Console.println", "Console.println("),
    CodePattern::leading("System.out.println", "System.out.println("),
];

const SCALA_COMMENT_SUPPRESSIONS: &[CommentDirective] = &[
    CommentDirective::contains("scalafix:off", "scalafix:off"),
    CommentDirective::contains("scalastyle:off", "scalastyle:off"),
    CommentDirective::contains("wartremover:Suppress", "wartremover:Suppress"),
    CommentDirective::contains("NOSONAR", "NOSONAR"),
];

const SCALA_CODE_SUPPRESSIONS: &[CodePattern] = &[
    CodePattern::word("@nowarn", "@nowarn"),
    CodePattern::leading("@SuppressWarnings", "@SuppressWarnings("),
    CodePattern::leading("@Suppress", "@Suppress("),
];

const SCALA_STUBS: &[CodePattern] = &[
    CodePattern::leading("???", "???"),
    CodePattern::word("NotImplementedError", "NotImplementedError"),
    CodePattern::word(
        "UnsupportedOperationException",
        "UnsupportedOperationException",
    ),
];

const SCALA_SLEEPS: &[CodePattern] = &[CodePattern::leading("Thread.sleep", "Thread.sleep(")];

const SCALA_TEST_SKIPS: &[CodePattern] = &[
    CodePattern::word("@Disabled", "@Disabled"),
    CodePattern::word("@Ignore", "@Ignore"),
    CodePattern::leading("ignore(", "ignore(\""),
    CodePattern::substring(".ignore)", ".ignore)"),
];

const SCALA_HOOKS: &[SyntaxHook] = &[
    SyntaxHook::PascalCaseTestSuffixes,
    SyntaxHook::BarePrintCall,
];

const fn scala_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new("scala", &["scala", "sc", "sbt"])
        .with_single_quote_mode(SingleQuoteMode::CharOrLifetime)
        .with_structured_logs(JAVA_STRUCTURED_LOGS)
        .with_debug_logs(SCALA_DEBUG_LOGS)
        .with_comment_suppressions(SCALA_COMMENT_SUPPRESSIONS)
        .with_code_suppressions(SCALA_CODE_SUPPRESSIONS)
        .with_stubs(SCALA_STUBS)
        .with_sleeps(SCALA_SLEEPS)
        .with_test_skips(SCALA_TEST_SKIPS)
        .with_hooks(SCALA_HOOKS)
}

const ELIXIR_STRUCTURED_LOGS: &[CodePattern] = &[
    CodePattern::leading("Logger.debug", "Logger.debug "),
    CodePattern::leading("Logger.info", "Logger.info "),
    CodePattern::leading("Logger.notice", "Logger.notice "),
    CodePattern::leading("Logger.notice", "Logger.notice("),
    CodePattern::leading("Logger.warning", "Logger.warning "),
    CodePattern::leading("Logger.warn", "Logger.warn "),
    CodePattern::leading("Logger.error", "Logger.error "),
    CodePattern::leading("Logger.critical", "Logger.critical "),
    CodePattern::leading("Logger.alert", "Logger.alert "),
    CodePattern::leading("Logger.alert", "Logger.alert("),
    CodePattern::leading("Logger.emergency", "Logger.emergency "),
    CodePattern::leading("Logger.emergency", "Logger.emergency("),
];

const ELIXIR_DEBUG_LOGS: &[CodePattern] = &[
    CodePattern::leading("IO.inspect", "IO.inspect("),
    CodePattern::leading("IO.inspect", "IO.inspect "),
    CodePattern::leading("IO.puts", "IO.puts("),
    CodePattern::leading("IO.puts", "IO.puts "),
    CodePattern::leading("dbg", "dbg("),
    CodePattern::leading("dbg", "dbg "),
    CodePattern::leading("IEx.pry", "IEx.pry("),
];

const ELIXIR_COMMENT_SUPPRESSIONS: &[CommentDirective] = &[
    CommentDirective::contains("credo:disable", "credo:disable"),
    CommentDirective::contains("NOSONAR", "NOSONAR"),
];

const ELIXIR_CODE_SUPPRESSIONS: &[CodePattern] = &[
    CodePattern::leading("@dialyzer {:nowarn", "@dialyzer {:nowarn"),
    CodePattern::leading("@dialyzer nowarn_function:", "@dialyzer nowarn_function:"),
    CodePattern::leading("@dialyzer [nowarn_function:", "@dialyzer [nowarn_function:"),
];

const ELIXIR_SLEEPS: &[CodePattern] = &[
    CodePattern::leading("Process.sleep", "Process.sleep("),
    CodePattern::leading(":timer.sleep", ":timer.sleep("),
];

const ELIXIR_TEST_SKIPS: &[CodePattern] = &[
    CodePattern::leading("@tag :skip", "@tag :skip"),
    CodePattern::leading("@tag skip:", "@tag skip:"),
    CodePattern::leading("@moduletag :skip", "@moduletag :skip"),
    CodePattern::leading("@moduletag skip:", "@moduletag skip:"),
];

const fn elixir_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new("elixir", &["ex", "exs"])
        .with_structured_logs(ELIXIR_STRUCTURED_LOGS)
        .with_debug_logs(ELIXIR_DEBUG_LOGS)
        .with_comment_suppressions(ELIXIR_COMMENT_SUPPRESSIONS)
        .with_code_suppressions(ELIXIR_CODE_SUPPRESSIONS)
        .with_sleeps(ELIXIR_SLEEPS)
        .with_test_skips(ELIXIR_TEST_SKIPS)
}

const DART_STRUCTURED_LOGS: &[CodePattern] = &[
    CodePattern::leading("developer.log", "developer.log("),
    CodePattern::substring(".fine(", ".fine("),
    CodePattern::substring(".finer(", ".finer("),
    CodePattern::substring(".finest(", ".finest("),
    CodePattern::substring(".severe(", ".severe("),
    CodePattern::substring(".shout(", ".shout("),
];

const DART_DEBUG_LOGS: &[CodePattern] = &[CodePattern::leading("debugPrint", "debugPrint(")];

const DART_COMMENT_SUPPRESSIONS: &[CommentDirective] = &[
    CommentDirective::contains("// ignore:", "// ignore:"),
    CommentDirective::contains("// ignore_for_file:", "// ignore_for_file:"),
    CommentDirective::contains("NOSONAR", "NOSONAR"),
];

const DART_STUBS: &[CodePattern] = &[
    CodePattern::word("UnimplementedError", "UnimplementedError"),
    CodePattern::word("UnsupportedError", "UnsupportedError"),
];

const DART_SLEEPS: &[CodePattern] = &[CodePattern::leading("Future.delayed", "Future.delayed(")];

const DART_TEST_SKIPS: &[CodePattern] = &[
    CodePattern::leading("skip: true", "skip: true"),
    CodePattern::leading("skip:", "skip: '"),
    CodePattern::leading("skip:", "skip: \""),
    CodePattern::substring("@Skip(", "@Skip("),
];

const DART_HOOKS: &[SyntaxHook] = &[SyntaxHook::BarePrintCall];

const fn dart_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new("dart", &["dart"])
        .with_structured_logs(DART_STRUCTURED_LOGS)
        .with_debug_logs(DART_DEBUG_LOGS)
        .with_comment_suppressions(DART_COMMENT_SUPPRESSIONS)
        .with_stubs(DART_STUBS)
        .with_sleeps(DART_SLEEPS)
        .with_test_skips(DART_TEST_SKIPS)
        .with_hooks(DART_HOOKS)
}

const ZIG_DEBUG_LOGS: &[CodePattern] =
    &[CodePattern::leading("std.debug.print", "std.debug.print(")];

const ZIG_COMMENT_SUPPRESSIONS: &[CommentDirective] = &[
    CommentDirective::contains("zig-lint:disable", "zig-lint:disable"),
    CommentDirective::leading("//nolint", "//", "nolint"),
];

const ZIG_STUBS: &[CodePattern] = &[
    CodePattern::substring("error.NotImplemented", "error.NotImplemented"),
    CodePattern::leading("@panic(\"TODO", "@panic(\"TODO"),
];

const ZIG_SLEEPS: &[CodePattern] = &[
    CodePattern::leading("std.time.sleep", "std.time.sleep("),
    CodePattern::leading("std.Thread.sleep", "std.Thread.sleep("),
];

const ZIG_TEST_SKIPS: &[CodePattern] = &[CodePattern::substring(
    "error.SkipZigTest",
    "error.SkipZigTest",
)];

const fn zig_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new("zig", &["zig"])
        .with_single_quote_mode(SingleQuoteMode::CharOrLifetime)
        .with_debug_logs(ZIG_DEBUG_LOGS)
        .with_comment_suppressions(ZIG_COMMENT_SUPPRESSIONS)
        .with_stubs(ZIG_STUBS)
        .with_sleeps(ZIG_SLEEPS)
        .with_test_skips(ZIG_TEST_SKIPS)
}

const LUA_STRUCTURED_LOGS: &[CodePattern] = &[
    CodePattern::leading("ngx.log", "ngx.log("),
    CodePattern::leading("vim.notify", "vim.notify("),
];

const LUA_COMMENT_SUPPRESSIONS: &[CommentDirective] = &[
    CommentDirective::contains("@diagnostic disable", "@diagnostic disable"),
    CommentDirective::contains("luacheck: ignore", "luacheck: ignore"),
    CommentDirective::contains("selene: allow", "selene: allow"),
];

const LUA_SLEEPS: &[CodePattern] = &[
    CodePattern::leading("socket.sleep", "socket.sleep("),
    CodePattern::leading("ngx.sleep", "ngx.sleep("),
    CodePattern::leading("vim.uv.sleep", "vim.uv.sleep("),
];

const LUA_TEST_SKIPS: &[CodePattern] = &[
    CodePattern::leading("pending(", "pending(\""),
    CodePattern::leading("pending(", "pending('"),
];

const LUA_HOOKS: &[SyntaxHook] = &[SyntaxHook::BarePrintCall];

const fn lua_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new("lua", &["lua"])
        .with_structured_logs(LUA_STRUCTURED_LOGS)
        .with_comment_suppressions(LUA_COMMENT_SUPPRESSIONS)
        .with_sleeps(LUA_SLEEPS)
        .with_test_skips(LUA_TEST_SKIPS)
        .with_hooks(LUA_HOOKS)
}

const CPP_STRUCTURED_LOGS: &[CodePattern] = &[
    CodePattern::leading("SPDLOG_TRACE", "SPDLOG_TRACE("),
    CodePattern::leading("SPDLOG_DEBUG", "SPDLOG_DEBUG("),
    CodePattern::leading("SPDLOG_INFO", "SPDLOG_INFO("),
    CodePattern::leading("SPDLOG_WARN", "SPDLOG_WARN("),
    CodePattern::leading("SPDLOG_ERROR", "SPDLOG_ERROR("),
    CodePattern::leading("SPDLOG_CRITICAL", "SPDLOG_CRITICAL("),
    CodePattern::leading("spdlog::trace", "spdlog::trace("),
    CodePattern::leading("spdlog::debug", "spdlog::debug("),
    CodePattern::leading("spdlog::info", "spdlog::info("),
    CodePattern::leading("spdlog::warn", "spdlog::warn("),
    CodePattern::leading("spdlog::error", "spdlog::error("),
    CodePattern::leading("spdlog::critical", "spdlog::critical("),
    CodePattern::leading("LOG(INFO)", "LOG(INFO)"),
    CodePattern::leading("LOG(WARNING)", "LOG(WARNING)"),
    CodePattern::leading("LOG(ERROR)", "LOG(ERROR)"),
    CodePattern::leading("LOG(FATAL)", "LOG(FATAL)"),
    CodePattern::leading("syslog", "syslog("),
];

const CPP_DEBUG_LOGS: &[CodePattern] = &[
    CodePattern::leading("printf", "printf("),
    CodePattern::leading("std::cout", "std::cout"),
];

const CPP_COMMENT_SUPPRESSIONS: &[CommentDirective] = &[
    CommentDirective::leading("// NOLINT", "//", "nolint"),
    CommentDirective::leading("// NOLINTNEXTLINE", "//", "nolintnextline"),
    CommentDirective::leading("// NOLINTBEGIN", "//", "nolintbegin"),
];

const CPP_CODE_SUPPRESSIONS: &[CodePattern] = &[
    CodePattern::leading(
        "#pragma GCC diagnostic ignored",
        "#pragma GCC diagnostic ignored",
    ),
    CodePattern::leading(
        "#pragma clang diagnostic ignored",
        "#pragma clang diagnostic ignored",
    ),
    CodePattern::leading("#pragma warning(disable", "#pragma warning(disable"),
];

const CPP_SLEEPS: &[CodePattern] = &[
    CodePattern::leading("sleep_for", "sleep_for("),
    CodePattern::leading("usleep", "usleep("),
    CodePattern::leading("nanosleep", "nanosleep("),
];

const CPP_TEST_SKIPS: &[CodePattern] = &[CodePattern::leading("GTEST_SKIP", "GTEST_SKIP(")];

const CPP_HOOKS: &[SyntaxHook] = &[
    SyntaxHook::PragmaWarningDisable,
    SyntaxHook::CppGTestDisabled,
];

const fn cpp_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new("cpp", &["c", "cc", "cpp", "cxx", "h", "hh", "hpp", "hxx"])
        .with_single_quote_mode(SingleQuoteMode::CharOrLifetime)
        .with_structured_logs(CPP_STRUCTURED_LOGS)
        .with_debug_logs(CPP_DEBUG_LOGS)
        .with_comment_suppressions(CPP_COMMENT_SUPPRESSIONS)
        .with_code_suppressions(CPP_CODE_SUPPRESSIONS)
        .with_sleeps(CPP_SLEEPS)
        .with_test_skips(CPP_TEST_SKIPS)
        .with_hooks(CPP_HOOKS)
}

const RUBY_STRUCTURED_LOGS: &[CodePattern] = &[
    CodePattern::substring("logger.debug ", "logger.debug "),
    CodePattern::substring("logger.info ", "logger.info "),
    CodePattern::substring("logger.warn ", "logger.warn "),
    CodePattern::substring("logger.error ", "logger.error "),
    CodePattern::substring("logger.fatal ", "logger.fatal "),
];

const RUBY_DEBUG_LOGS: &[CodePattern] = &[
    CodePattern::leading("puts", "puts "),
    CodePattern::leading("puts", "puts("),
    CodePattern::leading("pp", "pp "),
    CodePattern::leading("pp", "pp("),
    CodePattern::word("byebug", "byebug"),
    CodePattern::leading("binding.pry", "binding.pry"),
    CodePattern::leading("binding.irb", "binding.irb"),
];

const RUBY_COMMENT_SUPPRESSIONS: &[CommentDirective] = &[
    CommentDirective::leading("rubocop:disable", "#", "rubocop:disable"),
    CommentDirective::leading("standard:disable", "#", "standard:disable"),
];

const RUBY_STUBS: &[CodePattern] = &[CodePattern::word(
    "NotImplementedError",
    "NotImplementedError",
)];

const RUBY_SLEEPS: &[CodePattern] = &[CodePattern::leading("sleep", "sleep(")];

const RUBY_TEST_SKIPS: &[CodePattern] = &[
    CodePattern::call_or_member("xit", "xit"),
    CodePattern::leading("xit", "xit "),
    CodePattern::call_or_member("xdescribe", "xdescribe"),
    CodePattern::leading("xdescribe", "xdescribe "),
    CodePattern::call_or_member("xcontext", "xcontext"),
    CodePattern::leading("xcontext", "xcontext "),
    CodePattern::call_or_member("xspecify", "xspecify"),
    CodePattern::leading("xspecify", "xspecify "),
];

const RUBY_HOOKS: &[SyntaxHook] = &[SyntaxHook::RubyTestSkip, SyntaxHook::RubyDebugPrint];

const fn ruby_heuristics() -> LanguageHeuristics {
    LanguageHeuristics::new("ruby", &["rb", "rake"])
        .with_filenames(&["Gemfile", "Rakefile"])
        .with_structured_logs(RUBY_STRUCTURED_LOGS)
        .with_debug_logs(RUBY_DEBUG_LOGS)
        .with_comment_suppressions(RUBY_COMMENT_SUPPRESSIONS)
        .with_stubs(RUBY_STUBS)
        .with_sleeps(RUBY_SLEEPS)
        .with_test_skips(RUBY_TEST_SKIPS)
        .with_hooks(RUBY_HOOKS)
}

const PHP_STRUCTURED_LOGS: &[CodePattern] = &[
    CodePattern::substring("logger->debug(", "logger->debug("),
    CodePattern::substring("logger->info(", "logger->info("),
    CodePattern::substring("logger->notice(", "logger->notice("),
    CodePattern::substring("logger->warning(", "logger->warning("),
    CodePattern::substring("logger->error(", "logger->error("),
    CodePattern::substring("logger->critical(", "logger->critical("),
    CodePattern::substring("logger->alert(", "logger->alert("),
    CodePattern::substring("logger->emergency(", "logger->emergency("),
    CodePattern::leading("Log::debug", "Log::debug("),
    CodePattern::leading("Log::info", "Log::info("),
    CodePattern::leading("Log::notice", "Log::notice("),
    CodePattern::leading("Log::warning", "Log::warning("),
    CodePattern::leading("Log::error", "Log::error("),
    CodePattern::leading("Log::critical", "Log::critical("),
    CodePattern::leading("Log::alert", "Log::alert("),
    CodePattern::leading("Log::emergency", "Log::emergency("),
];

const PHP_DEBUG_LOGS: &[CodePattern] = &[
    CodePattern::leading("var_dump", "var_dump("),
    CodePattern::leading("dd", "dd("),
    CodePattern::leading("print_r", "print_r("),
];

const PHP_COMMENT_SUPPRESSIONS: &[CommentDirective] = &[
    CommentDirective::contains("@phpstan-ignore", "@phpstan-ignore"),
    CommentDirective::contains("@psalm-suppress", "@psalm-suppress"),
    CommentDirective::contains("phpcs:ignore", "phpcs:ignore"),
    CommentDirective::contains("phpcs:disable", "phpcs:disable"),
];

const PHP_SLEEPS: &[CodePattern] = &[
    CodePattern::leading("sleep", "sleep("),
    CodePattern::leading("usleep", "usleep("),
];

const PHP_TEST_SKIPS: &[CodePattern] = &[
    CodePattern::leading("markTestSkipped", "markTestSkipped("),
    CodePattern::leading("markTestIncomplete", "markTestIncomplete("),
];

const PHP_HOOKS: &[SyntaxHook] = &[SyntaxHook::PascalCaseTestSuffixes];

const PHP_HEURISTICS: LanguageHeuristics = LanguageHeuristics {
    structured_logs: PHP_STRUCTURED_LOGS,
    debug_logs: PHP_DEBUG_LOGS,
    comment_suppressions: PHP_COMMENT_SUPPRESSIONS,
    sleeps: PHP_SLEEPS,
    test_skips: PHP_TEST_SKIPS,
    hooks: PHP_HOOKS,
    ..LanguageHeuristics::new("php", &["php"])
};

const SWIFT_STRUCTURED_LOGS: &[CodePattern] = &[
    CodePattern::leading("os_log", "os_log("),
    CodePattern::substring("logger.notice(", "logger.notice("),
    CodePattern::substring("logger.fault(", "logger.fault("),
];

const SWIFT_DEBUG_LOGS: &[CodePattern] = &[
    CodePattern::leading("debugPrint", "debugPrint("),
    CodePattern::leading("dump", "dump("),
];

const SWIFT_COMMENT_SUPPRESSIONS: &[CommentDirective] = &[CommentDirective::contains(
    "swiftlint:disable",
    "swiftlint:disable",
)];

const SWIFT_SLEEPS: &[CodePattern] = &[
    CodePattern::leading("Thread.sleep", "Thread.sleep("),
    CodePattern::leading("Task.sleep", "Task.sleep("),
];

const SWIFT_TEST_SKIPS: &[CodePattern] = &[
    CodePattern::leading("XCTSkip", "XCTSkip("),
    CodePattern::leading("XCTSkipIf", "XCTSkipIf("),
    CodePattern::leading("XCTSkipUnless", "XCTSkipUnless("),
    CodePattern::substring("@Test(.disabled", "@Test(.disabled"),
];

const SWIFT_HOOKS: &[SyntaxHook] = &[
    SyntaxHook::PascalCaseTestSuffixes,
    SyntaxHook::BarePrintCall,
];

const SWIFT_HEURISTICS: LanguageHeuristics = LanguageHeuristics {
    structured_logs: SWIFT_STRUCTURED_LOGS,
    debug_logs: SWIFT_DEBUG_LOGS,
    comment_suppressions: SWIFT_COMMENT_SUPPRESSIONS,
    sleeps: SWIFT_SLEEPS,
    test_skips: SWIFT_TEST_SKIPS,
    hooks: SWIFT_HOOKS,
    ..LanguageHeuristics::new("swift", &["swift"])
};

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

fn matches_leading_subdirective(comment: &str, prefix: &str, head: &str, subtoken: &str) -> bool {
    let Some(rest) = comment.strip_prefix(prefix) else {
        return false;
    };
    let trimmed = rest.trim_start();
    let Some(after_head) = strip_prefix_ignore_ascii_case(trimmed, head) else {
        return false;
    };
    if !after_head.starts_with(char::is_whitespace) {
        return false;
    }
    let args = after_head.trim_start();
    if subtoken.is_empty() || subtoken.len() > args.len() {
        return false;
    }
    let args_lower = args.to_ascii_lowercase();
    let sub_lower = subtoken.to_ascii_lowercase();
    find_with_leading_boundary(&args_lower, &sub_lower).is_some()
}

struct ShellSimpleCommand<'a> {
    name: &'a str,
    args: Vec<&'a str>,
    stdout_piped_or_file: bool,
    stderr_redirected: bool,
    in_command_subst: bool,
}

fn matches_shell_command(code: &str, cmd: &str, require_unredirected: bool) -> bool {
    parse_shell_commands(code).into_iter().any(|parsed| {
        if parsed.name != cmd {
            return false;
        }
        if !parsed.args.iter().any(|arg| !arg.starts_with('-')) {
            return false;
        }
        if require_unredirected {
            if parsed.stdout_piped_or_file {
                return false;
            }
            if parsed.in_command_subst && !parsed.stderr_redirected {
                return false;
            }
        }
        true
    })
}

fn matches_shell_disable_option(code: &str, option: &str) -> bool {
    parse_shell_commands(code).into_iter().any(|parsed| {
        if parsed.name != "set" {
            return false;
        }
        let end = parsed
            .args
            .iter()
            .position(|&arg| arg == "--")
            .unwrap_or(parsed.args.len());
        let opts = &parsed.args[..end];
        if option.len() == 1 {
            let Some(flag_byte) = option.as_bytes().first().copied() else {
                return false;
            };
            opts.iter().any(|arg| {
                let Some(flags) = arg.strip_prefix('+') else {
                    return false;
                };
                !flags.is_empty() && flags != "o" && flags.as_bytes().contains(&flag_byte)
            })
        } else {
            opts.windows(2)
                .any(|pair| pair[0] == "+o" && pair[1] == option)
        }
    })
}

fn parse_shell_commands(code: &str) -> Vec<ShellSimpleCommand<'_>> {
    ShellCommandParser::new(code).parse()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NextWordRole {
    Normal,
    FunctionName,
    RedirectTarget,
}

#[derive(Debug, Clone, Copy, Default)]
struct CommandIoFlags {
    stdout_piped_or_file: bool,
    stderr_redirected: bool,
    in_command_subst: bool,
}

struct SavedCommand<'a> {
    name: Option<&'a str>,
    args: Vec<&'a str>,
    io: CommandIoFlags,
    next_word_role: NextWordRole,
}

enum ParenFrame<'a> {
    Subshell,
    CommandSubst(Option<SavedCommand<'a>>),
}

struct ShellCommandParser<'a> {
    code: &'a str,
    bytes: &'a [u8],
    commands: Vec<ShellSimpleCommand<'a>>,
    paren_stack: Vec<ParenFrame<'a>>,
    cmd_subst_depth: usize,
    in_backtick: bool,
    current_name: Option<&'a str>,
    current_args: Vec<&'a str>,
    io: CommandIoFlags,
    next_word_role: NextWordRole,
}

impl<'a> ShellCommandParser<'a> {
    fn new(code: &'a str) -> Self {
        Self {
            code,
            bytes: code.as_bytes(),
            commands: Vec::new(),
            paren_stack: Vec::new(),
            cmd_subst_depth: 0,
            in_backtick: false,
            current_name: None,
            current_args: Vec::new(),
            io: CommandIoFlags::default(),
            next_word_role: NextWordRole::Normal,
        }
    }

    fn save_current(&mut self) -> Option<SavedCommand<'a>> {
        if self.current_name.is_none()
            && self.current_args.is_empty()
            && self.next_word_role == NextWordRole::Normal
        {
            return None;
        }
        let saved = SavedCommand {
            name: self.current_name.take(),
            args: std::mem::take(&mut self.current_args),
            io: self.io,
            next_word_role: self.next_word_role,
        };
        self.io = CommandIoFlags::default();
        self.next_word_role = NextWordRole::Normal;
        Some(saved)
    }

    fn restore_saved(&mut self, saved: SavedCommand<'a>) {
        self.current_name = saved.name;
        self.current_args = saved.args;
        self.io = saved.io;
        self.next_word_role = saved.next_word_role;
    }

    fn flush(&mut self) {
        if let Some(name) = self.current_name.take() {
            self.commands.push(ShellSimpleCommand {
                name,
                args: std::mem::take(&mut self.current_args),
                stdout_piped_or_file: self.io.stdout_piped_or_file,
                stderr_redirected: self.io.stderr_redirected,
                in_command_subst: self.io.in_command_subst,
            });
        } else {
            self.current_args.clear();
        }
        self.io = CommandIoFlags::default();
        self.next_word_role = NextWordRole::Normal;
    }

    fn parse(mut self) -> Vec<ShellSimpleCommand<'a>> {
        let mut i = 0usize;
        while i < self.bytes.len() {
            let b = self.bytes[i];
            if b.is_ascii_whitespace() {
                i += 1;
                continue;
            }
            if b == b'`' {
                self.flush();
                self.in_backtick = !self.in_backtick;
                i += 1;
                continue;
            }
            if b == b'$' && self.bytes.get(i + 1) == Some(&b'(') {
                i = self.consume_dollar_paren(i);
                continue;
            }
            if b == b'|' {
                i = self.consume_pipe_or_or(i);
                continue;
            }
            if let Some((next_i, is_stdout_file, is_stderr, needs_target)) =
                try_consume_shell_redirect(self.bytes, i)
            {
                self.io.stdout_piped_or_file |= is_stdout_file;
                self.io.stderr_redirected |= is_stderr;
                if needs_target {
                    self.next_word_role = NextWordRole::RedirectTarget;
                }
                i = next_i;
                continue;
            }
            if matches!(b, b';' | b'&' | b'{' | b'}' | b'(' | b')') {
                i = self.consume_separator(i, b);
                continue;
            }

            i = self.consume_word(i);
        }

        self.flush();
        while let Some(frame) = self.paren_stack.pop() {
            if let ParenFrame::CommandSubst(Some(saved)) = frame {
                self.restore_saved(saved);
                self.flush();
            }
        }
        self.commands
    }

    fn consume_dollar_paren(&mut self, i: usize) -> usize {
        // Arithmetic expansion `$(( ... ))` counts as a non-flag argument to the current
        // command rather than splitting it or introducing inner commands.
        if self.bytes.get(i + 2) == Some(&b'(') {
            if self.next_word_role == NextWordRole::RedirectTarget {
                self.next_word_role = NextWordRole::Normal;
            } else if self.current_name.is_some() {
                self.current_args.push("$((...))");
            }
            return skip_balanced_arithmetic(self.bytes, i + 3);
        }

        // Command substitution `$( ... )`: preserve any outer command across the expansion
        // so trailing arguments, pipes, and redirections still bind to the outer command.
        if self.next_word_role == NextWordRole::RedirectTarget {
            self.next_word_role = NextWordRole::Normal;
        } else if self.current_name.is_some() {
            self.current_args.push("$(...)");
        }
        let saved = self.save_current();
        self.paren_stack.push(ParenFrame::CommandSubst(saved));
        self.cmd_subst_depth = self.cmd_subst_depth.saturating_add(1);
        i + 2
    }

    fn consume_separator(&mut self, i: usize, b: u8) -> usize {
        self.flush();
        match b {
            b'(' => {
                self.paren_stack.push(ParenFrame::Subshell);
                i + 1
            }
            b')' => {
                if let Some(ParenFrame::CommandSubst(saved)) = self.paren_stack.pop() {
                    self.cmd_subst_depth = self.cmd_subst_depth.saturating_sub(1);
                    if let Some(outer) = saved {
                        self.restore_saved(outer);
                    }
                }
                i + 1
            }
            b'&' if self.bytes.get(i + 1) == Some(&b'&') => i + 2,
            _ => i + 1,
        }
    }

    fn consume_pipe_or_or(&mut self, i: usize) -> usize {
        if self.bytes.get(i + 1) == Some(&b'|') {
            self.flush();
            return i + 2;
        }
        self.io.stdout_piped_or_file = true;
        self.flush();
        i + if self.bytes.get(i + 1) == Some(&b'&') {
            2
        } else {
            1
        }
    }

    fn consume_word(&mut self, start: usize) -> usize {
        let mut i = scan_shell_word(self.code, start);
        let word = &self.code[start..i];

        // Handle inline `VAR=$(...)` assignment where scanning stopped at `$(`.
        if word.ends_with('=')
            && self.bytes.get(i) == Some(&b'$')
            && self.bytes.get(i + 1) == Some(&b'(')
        {
            return i;
        }

        if self.next_word_role == NextWordRole::RedirectTarget {
            self.next_word_role = NextWordRole::Normal;
            return i;
        }

        if self.current_name.is_none() {
            // Skip POSIX function definition headers like `sleep() { ... }`.
            let after_ws = skip_ascii_whitespace(self.bytes, i);
            if self.bytes.get(after_ws) == Some(&b'(')
                && self.bytes.get(after_ws + 1) == Some(&b')')
            {
                i = after_ws + 2;
                return i;
            }
            if self.next_word_role == NextWordRole::FunctionName {
                self.next_word_role = NextWordRole::Normal;
                return i;
            }
            if word == "function" {
                self.next_word_role = NextWordRole::FunctionName;
                return i;
            }
            if is_shell_command_prefix(word) || is_shell_assignment(word) {
                return i;
            }
            self.current_name = Some(word);
            self.io.in_command_subst = self.cmd_subst_depth > 0 || self.in_backtick;
        } else {
            self.current_args.push(word);
        }

        i
    }
}

fn try_consume_shell_redirect(bytes: &[u8], i: usize) -> Option<(usize, bool, bool, bool)> {
    // Combined stdout+stderr redirect (`&>` or `&>>`)
    if bytes[i] == b'&' && bytes.get(i + 1) == Some(&b'>') {
        let len = if bytes.get(i + 2) == Some(&b'>') {
            3
        } else {
            2
        };
        return Some((i + len, true, false, true));
    }

    let (fd, op_idx) = leading_redirect_fd(bytes, i);
    match *bytes.get(op_idx)? {
        b'>' => Some(consume_output_redirect(bytes, fd, op_idx)),
        b'<' => Some(consume_input_redirect(bytes, op_idx)),
        _ => None,
    }
}

fn leading_redirect_fd(bytes: &[u8], i: usize) -> (Option<u8>, usize) {
    let at_boundary = i == 0
        || bytes[i - 1].is_ascii_whitespace()
        || matches!(bytes[i - 1], b';' | b'|' | b'&' | b'(' | b'{');
    if at_boundary && bytes[i].is_ascii_digit() && matches!(bytes.get(i + 1), Some(&b'>' | &b'<')) {
        (Some(bytes[i] - b'0'), i + 1)
    } else {
        (None, i)
    }
}

fn consume_output_redirect(
    bytes: &[u8],
    fd: Option<u8>,
    op_idx: usize,
) -> (usize, bool, bool, bool) {
    let affects_stdout = matches!(fd, None | Some(1));
    if bytes.get(op_idx + 1) == Some(&b'&') {
        let target = bytes.get(op_idx + 2).copied();
        let has_fd_target = target.is_some_and(|c| c.is_ascii_digit() || c == b'-');
        let end = op_idx + if has_fd_target { 3 } else { 2 };
        let is_stderr = affects_stdout && target == Some(b'2');
        return (end, affects_stdout && !is_stderr, is_stderr, !has_fd_target);
    }
    let len = if matches!(bytes.get(op_idx + 1), Some(&b'>' | &b'|')) {
        2
    } else {
        1
    };
    (op_idx + len, affects_stdout, false, true)
}

fn consume_input_redirect(bytes: &[u8], op_idx: usize) -> (usize, bool, bool, bool) {
    match bytes.get(op_idx + 1) {
        Some(&b'<') => {
            let len = if matches!(bytes.get(op_idx + 2), Some(&b'<' | &b'-')) {
                3
            } else {
                2
            };
            (op_idx + len, false, false, true)
        }
        Some(&b'&') => {
            let has_fd_target = bytes
                .get(op_idx + 2)
                .is_some_and(|c| c.is_ascii_digit() || *c == b'-');
            let len = if has_fd_target { 3 } else { 2 };
            (op_idx + len, false, false, !has_fd_target)
        }
        _ => (op_idx + 1, false, false, true),
    }
}

fn scan_shell_word(code: &str, mut i: usize) -> usize {
    let bytes = code.as_bytes();
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && q == b'"' {
                i = advance_after_backslash(code, i);
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'\\' {
            i = advance_after_backslash(code, i);
            continue;
        }
        if b == b'\'' || b == b'"' {
            quote = Some(b);
            i += 1;
            continue;
        }
        if b == b'$' && bytes.get(i + 1) == Some(&b'(') {
            break;
        }
        if b.is_ascii_whitespace()
            || matches!(
                b,
                b';' | b'|' | b'&' | b'<' | b'>' | b'(' | b')' | b'{' | b'}' | b'`'
            )
        {
            break;
        }
        i += 1;
    }
    i
}

fn advance_after_backslash(code: &str, backslash_idx: usize) -> usize {
    let after = backslash_idx + 1;
    let next_len = code
        .get(after..)
        .and_then(|rest| rest.chars().next())
        .map_or(0, char::len_utf8);
    after + next_len
}

fn skip_balanced_arithmetic(bytes: &[u8], mut i: usize) -> usize {
    let mut depth = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            depth = depth.saturating_add(1);
            i += 1;
            continue;
        }
        if bytes[i] == b')' {
            if depth == 0 {
                return if bytes.get(i + 1) == Some(&b')') {
                    i + 2
                } else {
                    i + 1
                };
            }
            depth -= 1;
            i += 1;
            continue;
        }
        i += 1;
    }
    i
}

fn skip_ascii_whitespace(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn is_shell_command_prefix(word: &str) -> bool {
    matches!(
        word,
        "then"
            | "do"
            | "else"
            | "elif"
            | "fi"
            | "done"
            | "in"
            | "esac"
            | "!"
            | "time"
            | "command"
            | "builtin"
            | "exec"
            | "nohup"
            | "sudo"
            | "env"
    )
}

fn is_shell_assignment(word: &str) -> bool {
    let Some((lhs, _)) = word.split_once('=') else {
        return false;
    };
    let ident = lhs.strip_suffix('+').unwrap_or(lhs);
    let mut bytes = ident.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_') && bytes.all(is_ident_byte)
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
        assert_eq!(
            registry
                .language_for_path(Path::new("scripts/deploy.sh"))
                .map(|l| l.id),
            Some("bash")
        );
        assert_eq!(
            registry
                .language_for_path(Path::new("scripts/init.zsh"))
                .map(|l| l.id),
            Some("bash")
        );
    }

    #[test]
    fn bash_shell_heuristics_handle_positive_negative_and_utf8_edge_cases() {
        let sc = CommentDirective::leading_subdirective(
            "shellcheck disable",
            "#",
            "shellcheck",
            "disable=",
        );
        assert!(sc.matches("# shellcheck disable=SC2086"));
        assert!(sc.matches("#shellcheck disable=SC2086,SC2046"));
        assert!(sc.matches("# SHELLCHECK source=./lib.sh DISABLE=SC1091"));
        assert!(!sc.matches("# shellcheck source=./lib.sh"));
        assert!(!sc.matches("# shellcheck shell=bash"));
        assert!(!sc.matches("# note: avoid shellcheck disable=SC2086"));
        assert!(!sc.matches("# shellcheck nodisable=SC2086"));

        let sleep = CodePattern::shell_command("sleep", "sleep");
        assert!(sleep.matches("sleep 5"));
        assert!(sleep.matches("ENV=1 sleep 0.5"));
        assert!(sleep.matches("cmd && sleep 2s"));
        assert!(sleep.matches("if true; then sleep 1; fi"));
        assert!(sleep.matches("sleep $((1 + 2))"));
        assert!(sleep.matches("sleep $(get_delay)"));
        assert!(!sleep.matches("echo \"going to sleep 5\""));
        assert!(!sleep.matches("my_sleep 5"));
        assert!(!sleep.matches("sleep_ms=5"));
        assert!(!sleep.matches("sleep() { return 0; }"));
        assert!(!sleep.matches("function sleep { return 0; }"));
        assert!(!sleep.matches("grep sleep file.txt"));
        assert!(!sleep.matches("sleep --help"));
        assert!(!sleep.matches("sleep >&out.txt"));

        let set_plus_e = CodePattern::shell_disable_option("set +e", "e");
        let set_plus_errexit = CodePattern::shell_disable_option("set +o errexit", "errexit");
        assert!(set_plus_e.matches("set +e"));
        assert!(set_plus_e.matches("set +eu"));
        assert!(set_plus_e.matches("set +e -- arg1"));
        assert!(set_plus_e.matches("cmd && set -u +e"));
        assert!(set_plus_errexit.matches("set +o errexit"));
        assert!(!set_plus_e.matches("set -euo pipefail"));
        assert!(!set_plus_e.matches("set +x"));
        assert!(!set_plus_e.matches("set +o errexit"));
        assert!(!set_plus_e.matches("set -- +e"));
        assert!(!set_plus_errexit.matches("set -o errexit"));
        assert!(!set_plus_errexit.matches("set -- +o errexit"));
        assert!(!set_plus_e.matches("echo \"set +e\""));

        let debug_echo = CodePattern::shell_unredirected_command("echo", "echo");
        assert!(debug_echo.matches("echo \"debug: step 1\""));
        assert!(debug_echo.matches("echo -e \"val=$x\" >&2"));
        assert!(debug_echo.matches("echo \"debug\" 1>&2"));
        assert!(!debug_echo.matches("echo \"$payload\" | jq ."));
        assert!(!debug_echo.matches("echo \"hi\" $(whoami) | grep root"));
        assert!(!debug_echo.matches("echo $(date) > out.txt"));
        assert!(!debug_echo.matches("echo \"k=v\" > config.env"));
        assert!(!debug_echo.matches("echo \"k=v\" >> config.env"));
        assert!(!debug_echo.matches("val=$(echo \"$raw\")"));
        assert!(!debug_echo.matches("val=$( (echo a); echo b )"));
        assert!(!debug_echo.matches("echo"));
        assert!(!debug_echo.matches("my_echo \"hi\""));
        // Multibyte UTF-8 escape must never panic.
        assert!(debug_echo.matches("echo \\é"));
    }
}
