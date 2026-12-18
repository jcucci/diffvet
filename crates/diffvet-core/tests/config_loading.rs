//! Integration tests for layered TOML config discovery, merging, validation, and scaffolding.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use diffvet_core::{
    AnsiColor, CliOverrides, ColorSpec, Config, ConfigError, ConfigLoadOptions, ConfigSource,
    EditorMode, Error, KeyAction, KeyConflictKind, LineNumberMode, OutputTarget,
    REPO_CONFIG_FILE_NAME, RuleId, RuleSeverity, RuleThresholds, ThemePreset, ThemeToken,
    discover_repo_config, write_starter_config,
};

#[cfg(test)]
mod helpers {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    pub struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        pub fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "diffvet-config-test-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        pub fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

use helpers::TempDir;

#[test]
fn defaults_apply_when_no_config_files_exist() {
    let dir = TempDir::new("defaults");
    fs::create_dir(dir.path().join(".git")).unwrap();

    let mut options = ConfigLoadOptions::for_dir(dir.path());
    options.skip_user_config = true;

    let loaded = Config::load_with_options(&options).unwrap();
    assert_eq!(loaded.config, Config::default());
    assert_eq!(loaded.user_config_path, None);
    assert_eq!(loaded.repo_config_path, None);
}

#[test]
fn layered_precedence_defaults_user_repo_cli() {
    let root = TempDir::new("precedence");
    let user_config = root.path().join("user_config.toml");
    let repo_dir = root.path().join("repo");
    let nested_dir = repo_dir.join("crates/app/src");
    fs::create_dir_all(&nested_dir).unwrap();
    fs::create_dir(repo_dir.join(".git")).unwrap();

    fs::write(
        &user_config,
        r##"
[output]
default_target = "stdout"

[ui]
editor_mode = "standard"
line_numbers = "relative"
syntax_highlighting = false

[theme]
preset = "catppuccin"
accent = "cyan"
smell_error = "#f38ba8"
diff_add_fg = 42

[keybindings]
approve_hunk = "c"
comment = "a"
next_unreviewed = "space"

[rules]
"log.verbose-debug" = "info"
"code.complexity-spike" = { severity = "warn", max_lines = 100, max_nesting = 5 }

[mechanical]
collapse_paired_lockfiles = false

[aidlc]
approve_prompt = "User approve prompt"
command_hook = ["pbcopy"]
"##,
    )
    .unwrap();

    let repo_config = repo_dir.join(REPO_CONFIG_FILE_NAME);
    fs::write(
        &repo_config,
        r#"
[output]
default_target = "file:.diffvet/last-prompt.md"

[theme]
preset = "tokyo-night"
smell_error = "bright-red"

[rules]
"log.verbose-debug" = { severity = "error", min_added_calls = 2, ignore = ["scripts/**"] }
"code.complexity-spike" = { max_nesting = 3 }

[mechanical]
generated_globs = ["**/gen/**"]

[aidlc]
request_changes_header = "Repo review header:"
"#,
    )
    .unwrap();

    let mut cli_rules = BTreeMap::new();
    cli_rules.insert("log.verbose-debug".to_owned(), "off".to_owned());

    let mut options = ConfigLoadOptions::for_dir(&nested_dir);
    options.user_config_path = Some(user_config.clone());
    options.cli_overrides = CliOverrides {
        output_target: Some("none".to_owned()),
        theme_preset: Some("dark".to_owned()),
        editor_mode: Some("vim".to_owned()),
        line_numbers: None,
        syntax_highlighting: Some(true),
        border_style: Some("plain".to_owned()),
        collapse_paired_lockfiles: Some(true),
        collapse_comment_only: Some(true),
        ignore_structured_data_key_order: Some(true),
        rules: cli_rules,
        trust_repo_analyzers: false,
    };

    let loaded = Config::load_with_options(&options).unwrap();
    assert_eq!(
        loaded.user_config_path.as_deref(),
        Some(user_config.as_path())
    );
    assert_eq!(
        loaded.repo_config_path.as_deref(),
        Some(repo_config.as_path())
    );

    let cfg = loaded.config;
    // CLI overrides win over repo and user:
    assert_eq!(cfg.output.default_target, OutputTarget::None);
    assert_eq!(cfg.ui.border_style, diffvet_core::BorderStyle::Plain);
    assert_eq!(cfg.theme.preset, ThemePreset::Dark);
    assert_eq!(cfg.ui.editor_mode, EditorMode::Vim);
    assert!(cfg.ui.syntax_highlighting);
    assert!(cfg.mechanical.collapse_paired_lockfiles);
    assert!(cfg.mechanical.collapse_comment_only);
    assert!(cfg.mechanical.ignore_structured_data_key_order);
    assert_eq!(
        cfg.rules.get(RuleId::LogVerboseDebug).severity,
        RuleSeverity::Off
    );

    // Repo overrides win over user and defaults (and preserve non-overridden fields):
    assert_eq!(
        cfg.rules.get(RuleId::LogVerboseDebug).thresholds,
        RuleThresholds::VerboseDebug { min_added_calls: 2 }
    );
    assert_eq!(
        cfg.rules.get(RuleId::LogVerboseDebug).ignore,
        vec!["scripts/**".to_owned()]
    );
    assert_eq!(
        cfg.rules.get(RuleId::CodeComplexitySpike).severity,
        RuleSeverity::Warn
    );
    assert_eq!(
        cfg.rules.get(RuleId::CodeComplexitySpike).thresholds,
        RuleThresholds::ComplexitySpike {
            max_lines: 100,
            max_nesting: 3,
            max_cyclomatic: 15,
        }
    );
    assert_eq!(
        cfg.theme.token_override(ThemeToken::SmellError),
        Some(ColorSpec::Ansi(AnsiColor::BrightRed))
    );
    assert_eq!(cfg.mechanical.generated_globs, vec!["**/gen/**".to_owned()]);
    assert_eq!(cfg.aidlc.request_changes_header, "Repo review header:");

    // User overrides win over defaults where repo/CLI didn't touch them:
    assert_eq!(cfg.ui.line_numbers, LineNumberMode::Relative);
    assert_eq!(
        cfg.theme.token_override(ThemeToken::Accent),
        Some(ColorSpec::Ansi(AnsiColor::Cyan))
    );
    assert_eq!(
        cfg.theme.token_override(ThemeToken::DiffAddFg),
        Some(ColorSpec::Indexed(42))
    );
    assert_eq!(cfg.keybindings.get(KeyAction::ApproveHunk).to_string(), "c");
    assert_eq!(cfg.keybindings.get(KeyAction::Comment).to_string(), "a");
    assert_eq!(cfg.aidlc.approve_prompt, "User approve prompt");
    assert_eq!(cfg.aidlc.command_hook, Some(vec!["pbcopy".to_owned()]));

    // Untouched built-in defaults remain intact:
    assert_eq!(
        cfg.rules.get(RuleId::SecEnvOrSecret).severity,
        RuleSeverity::Error
    );
    assert!(
        cfg.mechanical
            .version_bump_files
            .contains(&"Cargo.toml".to_owned())
    );
}

#[test]
fn repo_discovery_walks_up_to_git_root_and_stops_at_git_boundary() {
    let outer = TempDir::new("boundary");
    // Stray .diffvet.toml outside the repository:
    fs::write(
        outer.path().join(REPO_CONFIG_FILE_NAME),
        "[output]\ndefault_target = \"none\"\n",
    )
    .unwrap();

    // Repository with a `.git` file (worktree-style) and no `.diffvet.toml`:
    let repo = outer.path().join("worktree-repo");
    let deep = repo.join("a/b/c");
    fs::create_dir_all(&deep).unwrap();
    fs::write(repo.join(".git"), "gitdir: /some/other/path\n").unwrap();

    assert_eq!(discover_repo_config(&deep), None);

    // Once `.diffvet.toml` exists at the repo root, walking up from `deep` discovers it:
    let repo_cfg = repo.join(REPO_CONFIG_FILE_NAME);
    fs::write(&repo_cfg, "[output]\ndefault_target = \"stdout\"\n").unwrap();
    assert_eq!(discover_repo_config(&deep), Some(repo_cfg));

    // Outside any git repository, discovery checks ONLY `start_dir` and never ascends into parents:
    let non_git_child = outer.path().join("non-git/nested");
    fs::create_dir_all(&non_git_child).unwrap();
    assert_eq!(discover_repo_config(&non_git_child), None);
    let local_cfg = non_git_child.join(REPO_CONFIG_FILE_NAME);
    fs::write(&local_cfg, "[output]\ndefault_target = \"stdout\"\n").unwrap();
    assert_eq!(discover_repo_config(&non_git_child), Some(local_cfg));

    // Lexical `..` segments are normalized so traversal checks the real target path, not `repo`:
    let sibling_non_git = repo.join("../sibling-non-git");
    fs::create_dir_all(outer.path().join("sibling-non-git")).unwrap();
    assert_eq!(discover_repo_config(&sibling_non_git), None);
}

#[test]
fn rejects_command_hook_in_repo_config_and_missing_explicit_paths() {
    let dir = TempDir::new("security-and-explicit");
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    let repo_cfg = repo.join(REPO_CONFIG_FILE_NAME);
    fs::write(
        &repo_cfg,
        "[aidlc]\ncommand_hook = [\"sh\", \"-c\", \"echo pwned\"]\n",
    )
    .unwrap();

    let mut options = ConfigLoadOptions::for_dir(&repo);
    options.skip_user_config = true;
    let err = Config::load_with_options(&options).unwrap_err();
    assert!(matches!(
        err,
        Error::Config(ConfigError::InvalidValue { ref field, .. }) if field == "aidlc.command_hook"
    ));
    assert!(err.to_string().contains(".diffvet.toml"));

    // Explicit missing user/repo config paths must fail with ReadFile instead of silently skipping:
    let mut missing_user = ConfigLoadOptions::for_dir(&repo);
    missing_user.skip_repo_config = true;
    missing_user.user_config_path = Some(dir.path().join("does-not-exist.toml"));
    let err = Config::load_with_options(&missing_user).unwrap_err();
    assert!(matches!(err, Error::Config(ConfigError::ReadFile { .. })));

    let mut missing_repo = ConfigLoadOptions::for_dir(&repo);
    missing_repo.skip_user_config = true;
    missing_repo.repo_config_path = Some(dir.path().join("missing-repo.toml"));
    let err = Config::load_with_options(&missing_repo).unwrap_err();
    assert!(matches!(err, Error::Config(ConfigError::ReadFile { .. })));
}

#[test]
fn parses_full_prd_user_and_repo_example_configs() {
    let dir = TempDir::new("prd-examples");
    let user_path = dir.path().join("config.toml");
    let repo_dir = dir.path().join("repo");
    fs::create_dir_all(repo_dir.join(".git")).unwrap();
    let repo_path = repo_dir.join(REPO_CONFIG_FILE_NAME);

    fs::write(
        &user_path,
        r##"
[output]
default_target = "clipboard"

[ui]
editor_mode = "vim"
line_numbers = "hybrid"
syntax_highlighting = true

[theme]
preset = "ansi"
diff_add_fg = "green"
diff_del_fg = "red"
smell_error = "#f38ba8"
smell_warn = "#f9e2af"
accent = "cyan"

[keybindings]
next_hunk = "]h"
prev_hunk = "[h"
half_page_down = "ctrl+d"
half_page_up = "ctrl+u"
top = "gg"
bottom = "G"
search = "/"
next_unreviewed = "space"
approve_hunk = "a"
approve_group = "A"
comment = "c"
keep_smell = "f"
dismiss_smell = "d"
toggle_mechanical = "m"
expand_context = "e"
gate_verdict = "v"
help = "?"
"##,
    )
    .unwrap();

    fs::write(
        &repo_path,
        r#"
[rules]
"sec.env-or-secret" = "error"
"test.skipped-or-disabled" = "error"
"test.assertion-drop" = "error"
"deps.unexpected-lockfile" = "warn"
"log.removed-logging" = "warn"
"log.verbose-debug" = "warn"
"code.complexity-spike" = { severity = "info", max_lines = 80, max_nesting = 4 }

[mechanical]
version_bump_files = ["*.csproj", "Directory.Build.props", "package.json", "Cargo.toml", "pyproject.toml"]
generated_globs = ["**/*.g.cs", "**/*.Designer.cs", "**/dist/**"]
collapse_paired_lockfiles = true

[aidlc]
request_changes_header = "Please address the following code review findings from diffvet:"
request_changes_footer = "Fix each item cleanly, ensure builds and tests pass, and leave unrelated files untouched."
approve_prompt = "Code review approved via diffvet. Proceed with committing these changes and opening a PR."
"#,
    )
    .unwrap();

    let mut options = ConfigLoadOptions::for_dir(&repo_dir);
    options.user_config_path = Some(user_path);

    let loaded = Config::load_with_options(&options).unwrap();
    assert_eq!(loaded.config.theme.preset, ThemePreset::Ansi);
    assert_eq!(
        loaded.config.theme.token_override(ThemeToken::SmellError),
        Some(ColorSpec::Rgb {
            r: 0xf3,
            g: 0x8b,
            b: 0xa8,
        })
    );
    assert_eq!(
        loaded
            .config
            .keybindings
            .get(KeyAction::HalfPageDown)
            .to_string(),
        "ctrl+d"
    );
}

#[test]
fn reports_actionable_errors_for_invalid_toml_rules_colors_and_fields() {
    let path = Path::new("/repo/.diffvet.toml");

    // 1. Malformed TOML
    let err = Config::from_toml_str("[rules\nnot valid", path).unwrap_err();
    assert!(matches!(err, Error::Config(ConfigError::ParseToml { .. })));
    assert!(err.to_string().contains("/repo/.diffvet.toml"));

    // 2. Unknown rule ID with typo suggestion
    let err =
        Config::from_toml_str("[rules]\n\"sec.env-or-secrets\" = \"error\"\n", path).unwrap_err();
    assert!(matches!(
        err,
        Error::Config(ConfigError::UnknownRule {
            suggestion: Some(_),
            ..
        })
    ));
    let msg = err.to_string();
    assert!(msg.contains("/repo/.diffvet.toml"));
    assert!(msg.contains("rules.sec.env-or-secrets"));
    assert!(msg.contains("sec.env-or-secret"));

    // 3. Invalid rule severity
    let err =
        Config::from_toml_str("[rules]\n\"sec.env-or-secret\" = \"critical\"\n", path).unwrap_err();
    assert!(err.to_string().contains("/repo/.diffvet.toml"));
    assert!(err.to_string().contains("rules.sec.env-or-secret"));

    // 4. Threshold on unsupported rule
    let err = Config::from_toml_str(
        "[rules]\n\"sec.env-or-secret\" = { severity = \"error\", max_lines = 50 }\n",
        path,
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("rules.sec.env-or-secret.max_lines")
    );

    // 5. Zero threshold
    let err = Config::from_toml_str(
        "[rules]\n\"code.complexity-spike\" = { max_lines = 0 }\n",
        path,
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("rules.code.complexity-spike.max_lines")
    );

    // 6. Invalid per-rule ignore glob
    let err = Config::from_toml_str(
        "[rules]\n\"log.verbose-debug\" = { ignore = [\"src/[unclosed\"] }\n",
        path,
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("rules.log.verbose-debug.ignore[0]")
    );

    // 7. Invalid color & unknown theme token & out-of-range 256-color index
    let err = Config::from_toml_str("[theme]\nsmell_error = \"#123\"\n", path).unwrap_err();
    assert!(err.to_string().contains("/repo/.diffvet.toml"));
    assert!(err.to_string().contains("theme.smell_error"));

    let err = Config::from_toml_str("[theme]\naccent = 256\n", path).unwrap_err();
    assert!(err.to_string().contains("theme.accent"));

    let err = Config::from_toml_str("[theme]\nbogus_token = \"red\"\n", path).unwrap_err();
    assert!(matches!(
        err,
        Error::Config(ConfigError::UnknownThemeToken { .. })
    ));
    assert!(err.to_string().contains("theme.bogus_token"));

    // 8. Invalid output target, ui modes, mechanical globs, and aidlc fields
    let err = Config::from_toml_str("[output]\ndefault_target = \"file:\"\n", path).unwrap_err();
    assert!(err.to_string().contains("output.default_target"));

    let err = Config::from_toml_str("[ui]\neditor_mode = \"emacs\"\n", path).unwrap_err();
    assert!(err.to_string().contains("ui.editor_mode"));

    let err = Config::from_toml_str("[ui]\nline_numbers = \"roman\"\n", path).unwrap_err();
    assert!(err.to_string().contains("ui.line_numbers"));

    let err = Config::from_toml_str("[mechanical]\ngenerated_globs = [\"bad{glob\"]\n", path)
        .unwrap_err();
    assert!(err.to_string().contains("mechanical.generated_globs[0]"));

    let err = Config::from_toml_str("[aidlc]\napprove_prompt = \"   \"\n", path).unwrap_err();
    assert!(err.to_string().contains("aidlc.approve_prompt"));

    let err = Config::from_toml_str("[aidlc]\ncommand_hook = []\n", path).unwrap_err();
    assert!(err.to_string().contains("aidlc.command_hook"));

    let err = Config::from_toml_str("[aidlc]\ncommand_hook = [\"  \"]\n", path).unwrap_err();
    assert!(err.to_string().contains("aidlc.command_hook[0]"));

    // 9. Unknown top-level section & unknown keybinding action / syntax
    let err = Config::from_toml_str("[theem]\npreset = \"dark\"\n", path).unwrap_err();
    assert!(matches!(err, Error::Config(ConfigError::ParseToml { .. })));
    assert!(err.to_string().contains("/repo/.diffvet.toml"));

    let err = Config::from_toml_str("[keybindings]\nunknown_action = \"x\"\n", path).unwrap_err();
    assert!(matches!(
        err,
        Error::Config(ConfigError::UnknownKeyAction { .. })
    ));
    assert!(err.to_string().contains("keybindings.unknown_action"));

    let err =
        Config::from_toml_str("[keybindings]\nhalf_page_down = \"ctrl-d\"\n", path).unwrap_err();
    assert!(err.to_string().contains("keybindings.half_page_down"));
    assert!(err.to_string().contains("ctrl+d"));
}

#[test]
fn shorthand_rule_override_preserves_lower_layer_thresholds_and_ignore_globs() {
    let dir = TempDir::new("rule-shorthand-merge");
    let user_file = dir.path().join("user.toml");
    let repo_dir = dir.path().join("repo");
    fs::create_dir_all(repo_dir.join(".git")).unwrap();
    let repo_file = repo_dir.join(REPO_CONFIG_FILE_NAME);

    fs::write(
        &user_file,
        r#"
[rules]
"code.duplicate-block" = { severity = "info", min_lines = 10, min_tokens = 60, ignore = ["fixtures/**"] }
"#,
    )
    .unwrap();
    fs::write(&repo_file, "[rules]\n\"code.duplicate-block\" = \"warn\"\n").unwrap();

    let mut options = ConfigLoadOptions::for_dir(&repo_dir);
    options.user_config_path = Some(user_file);

    let loaded = Config::load_with_options(&options).unwrap();
    let rule = loaded.config.rules.get(RuleId::CodeDuplicateBlock);
    assert_eq!(rule.severity, RuleSeverity::Warn);
    assert_eq!(
        rule.thresholds,
        RuleThresholds::DuplicateBlock {
            min_lines: 10,
            min_tokens: 60,
        }
    );
    assert_eq!(rule.ignore, vec!["fixtures/**".to_owned()]);
}

#[test]
fn detects_duplicate_prefix_and_cross_layer_keybinding_conflicts() {
    let user_path = Path::new("/home/dev/.config/diffvet/config.toml");

    // Duplicate binding against built-in default (`approve_hunk` defaults to `a`):
    let err = Config::from_toml_str("[keybindings]\ncomment = \"a\"\n", user_path).unwrap_err();
    assert!(matches!(
        err,
        Error::Config(ConfigError::KeybindingConflict {
            action: KeyAction::Comment,
            conflicts_with: KeyAction::ApproveHunk,
            kind: KeyConflictKind::Duplicate,
            ..
        })
    ));
    let msg = err.to_string();
    assert!(msg.contains("/home/dev/.config/diffvet/config.toml"));
    assert!(msg.contains("keybindings.comment"));
    assert!(msg.contains("approve_hunk"));

    // Normalized Shift conflict (`shift+g` == `G`, which is default `bottom`):
    let err =
        Config::from_toml_str("[keybindings]\ncomment = \"shift+g\"\n", user_path).unwrap_err();
    assert!(matches!(
        err,
        Error::Config(ConfigError::KeybindingConflict {
            action: KeyAction::Comment,
            conflicts_with: KeyAction::Bottom,
            kind: KeyConflictKind::Duplicate,
            ..
        })
    ));

    // Prefix conflict (`g` shadows default `top = "gg"`):
    let err = Config::from_toml_str("[keybindings]\ncomment = \"g\"\n", user_path).unwrap_err();
    assert!(matches!(
        err,
        Error::Config(ConfigError::KeybindingConflict {
            action: KeyAction::Comment,
            conflicts_with: KeyAction::Top,
            kind: KeyConflictKind::PrefixOfOther,
            ..
        })
    ));

    // Cross-layer conflict is attributed to the repo config file that introduced it:
    let dir = TempDir::new("kb-cross-layer");
    let user_file = dir.path().join("user.toml");
    let repo_dir = dir.path().join("repo");
    fs::create_dir_all(repo_dir.join(".git")).unwrap();
    let repo_file = repo_dir.join(REPO_CONFIG_FILE_NAME);

    fs::write(&user_file, "[keybindings]\ncomment = \"x\"\n").unwrap();
    fs::write(&repo_file, "[keybindings]\nkeep_smell = \"x\"\n").unwrap();

    let mut options = ConfigLoadOptions::for_dir(&repo_dir);
    options.user_config_path = Some(user_file);

    let err = Config::load_with_options(&options).unwrap_err();
    assert!(matches!(
        err,
        Error::Config(ConfigError::KeybindingConflict {
            origin: ConfigSource::File(ref p),
            action: KeyAction::KeepSmell,
            conflicts_with: KeyAction::Comment,
            kind: KeyConflictKind::Duplicate,
            ..
        }) if p == &repo_file
    ));
}

#[test]
fn write_starter_config_respects_repo_root_and_force_flag() {
    let dir = TempDir::new("init");
    let repo_dir = dir.path().join("repo");
    let sub_dir = repo_dir.join("nested/sub");
    fs::create_dir_all(&sub_dir).unwrap();
    fs::create_dir(repo_dir.join(".git")).unwrap();

    // First init from nested directory writes to repo root `.diffvet.toml`:
    let created = write_starter_config(&sub_dir, false).unwrap();
    assert_eq!(created, repo_dir.join(REPO_CONFIG_FILE_NAME));
    assert!(created.is_file());

    // Generated file loads cleanly through layered config discovery:
    let mut options = ConfigLoadOptions::for_dir(&sub_dir);
    options.skip_user_config = true;
    let loaded = Config::load_with_options(&options).unwrap();
    assert_eq!(loaded.repo_config_path.as_deref(), Some(created.as_path()));
    assert_eq!(loaded.config, Config::default());

    // Second init without --force refuses to overwrite:
    fs::write(&created, "# custom content\n").unwrap();
    let err = write_starter_config(&sub_dir, false).unwrap_err();
    assert!(matches!(
        err,
        Error::Config(ConfigError::AlreadyExists { ref path }) if path == &created
    ));
    assert_eq!(fs::read_to_string(&created).unwrap(), "# custom content\n");

    // Init with --force overwrites cleanly:
    let overwritten = write_starter_config(&sub_dir, true).unwrap();
    assert_eq!(overwritten, created);
    assert!(fs::read_to_string(&created).unwrap().contains("[rules]"));
}

#[test]
fn parses_and_validates_ui_sidebar_options_and_sidebar_keybinding_conflicts() {
    let user_path = Path::new("user.toml");

    // Defaults remain backwards-compatible: sidebar visible with responsive auto-sizing.
    let defaults = Config::default();
    assert!(defaults.ui.show_sidebar);
    assert_eq!(defaults.ui.sidebar_width, None);

    // Valid `[ui]` sidebar options and custom sidebar keybindings load cleanly.
    let cfg = Config::from_toml_str(
        r#"
[ui]
show_sidebar = false
sidebar_width = 32

[keybindings]
toggle_sidebar = "ctrl+t"
sidebar_grow = "alt+l"
sidebar_shrink = "alt+h"
"#,
        user_path,
    )
    .unwrap();
    assert!(!cfg.ui.show_sidebar);
    assert_eq!(cfg.ui.sidebar_width, Some(32));
    assert_eq!(
        cfg.keybindings.get(KeyAction::ToggleSidebar).to_string(),
        "ctrl+t"
    );
    assert_eq!(
        cfg.keybindings.get(KeyAction::SidebarGrow).to_string(),
        "alt+l"
    );
    assert_eq!(
        cfg.keybindings.get(KeyAction::SidebarShrink).to_string(),
        "alt+h"
    );

    // Rejects `sidebar_width` below `MIN_SIDEBAR_WIDTH` (`0` and `15`).
    for bad_width in [0, diffvet_core::MIN_SIDEBAR_WIDTH - 1] {
        let err = Config::from_toml_str(&format!("[ui]\nsidebar_width = {bad_width}\n"), user_path)
            .unwrap_err();
        assert!(
            matches!(
                err,
                Error::Config(ConfigError::InvalidValue { ref field, .. })
                    if field == "ui.sidebar_width"
            ),
            "expected InvalidValue on ui.sidebar_width for {bad_width}, got {err:?}"
        );
    }

    // Duplicate conflict on `toggle_sidebar`.
    let dup_err =
        Config::from_toml_str("[keybindings]\ntoggle_sidebar = \"m\"\n", user_path).unwrap_err();
    assert!(matches!(
        dup_err,
        Error::Config(ConfigError::KeybindingConflict {
            action: KeyAction::ToggleSidebar,
            conflicts_with: KeyAction::ToggleMechanical,
            kind: KeyConflictKind::Duplicate,
            ..
        })
    ));

    // Prefix conflict on `sidebar_grow` (`]` shadows `next_hunk = "]h"` / `next_file = "]f"`).
    let prefix_err =
        Config::from_toml_str("[keybindings]\nsidebar_grow = \"]\"\n", user_path).unwrap_err();
    assert!(matches!(
        prefix_err,
        Error::Config(ConfigError::KeybindingConflict {
            action: KeyAction::SidebarGrow,
            kind: KeyConflictKind::PrefixOfOther,
            ..
        })
    ));
}
