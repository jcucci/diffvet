//! Integration tests for `[languages.overrides]`, shebang sniffing, and `LanguageTier`
//! behavior across config loading, `RuleEngine`, `AstDiffRunner`, and mechanical/lane analysis.

use std::fs;
use std::path::{Path, PathBuf};

use diffvet_core::{
    Config, ConfigError, ConfigLoadOptions, DiffLine, DiffLineKind, DiffSet, Error, FileDiff,
    FileStatus, Hunk, HunkId, MechanicalReason, ReviewLane, RuleEngine, RuleId,
};
use diffvet_langs::packs::rust::RustLanguage;
use diffvet_langs::{Language, LanguageRegistry, LanguageSupport, LanguageTier, QueryPack};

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
                "diffvet-core-langs-{label}-{}-{id}",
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

fn make_added_file_diff(path: &str, source: &str) -> DiffSet {
    let lines: Vec<DiffLine> = source
        .lines()
        .enumerate()
        .map(|(idx, content)| DiffLine {
            kind: DiffLineKind::Added,
            old_line_no: None,
            new_line_no: Some(u32::try_from(idx + 1).unwrap_or(u32::MAX)),
            content: content.to_owned(),
        })
        .collect();
    let count = u32::try_from(lines.len()).unwrap_or(u32::MAX);
    let hunk = Hunk {
        id: HunkId::compute(Path::new(path), 0, 0, 1, count, &lines),
        header: format!("@@ -0,0 +1,{count} @@"),
        section_header: None,
        old_start: 0,
        old_count: 0,
        new_start: 1,
        new_count: count,
        lines,
    };
    DiffSet {
        source_label: "test".to_owned(),
        repo_root: None,
        files: vec![
            FileDiff::new(PathBuf::from(path), None, FileStatus::Added, vec![hunk])
                .with_contents(None, Some(source.as_bytes().to_vec())),
        ],
    }
}

fn make_modified_file_diff(path: &str, before: &str, after: &str) -> DiffSet {
    let mut lines = Vec::new();
    for (idx, content) in before.lines().enumerate() {
        lines.push(DiffLine {
            kind: DiffLineKind::Removed,
            old_line_no: Some(u32::try_from(idx + 1).unwrap_or(u32::MAX)),
            new_line_no: None,
            content: content.to_owned(),
        });
    }
    for (idx, content) in after.lines().enumerate() {
        lines.push(DiffLine {
            kind: DiffLineKind::Added,
            old_line_no: None,
            new_line_no: Some(u32::try_from(idx + 1).unwrap_or(u32::MAX)),
            content: content.to_owned(),
        });
    }
    let old_count = u32::try_from(before.lines().count()).unwrap_or(u32::MAX);
    let new_count = u32::try_from(after.lines().count()).unwrap_or(u32::MAX);
    let hunk = Hunk {
        id: HunkId::compute(Path::new(path), 1, old_count, 1, new_count, &lines),
        header: format!("@@ -1,{old_count} +1,{new_count} @@"),
        section_header: None,
        old_start: 1,
        old_count,
        new_start: 1,
        new_count,
        lines,
    };
    DiffSet {
        source_label: "test".to_owned(),
        repo_root: None,
        files: vec![
            FileDiff::new(PathBuf::from(path), None, FileStatus::Modified, vec![hunk])
                .with_contents(
                    Some(before.as_bytes().to_vec()),
                    Some(after.as_bytes().to_vec()),
                ),
        ],
    }
}

#[test]
fn layered_language_overrides_merge_user_and_repo_and_validate_unknown_ids() {
    let dir = TempDir::new("layered-overrides");
    let user_cfg = dir.path().join("user.toml");
    let repo_dir = dir.path().join("repo");
    fs::create_dir_all(repo_dir.join(".git")).unwrap();
    let repo_cfg = repo_dir.join(".diffvet.toml");

    fs::write(
        &user_cfg,
        r#"
[languages.overrides]
"*.inc" = "python"
"scripts/**" = "python"
"#,
    )
    .unwrap();

    fs::write(
        &repo_cfg,
        r#"
[languages.overrides]
"*.inc" = "rust"
"scripts/special.tool" = "typescript"
"#,
    )
    .unwrap();

    let mut options = ConfigLoadOptions::for_dir(&repo_dir);
    options.user_config_path = Some(user_cfg);
    let loaded = Config::load_with_options(&options).expect("layered overrides should load");

    assert_eq!(
        loaded.config.languages.resolve_override(Path::new("a.inc")),
        Some("rust")
    );
    assert_eq!(
        loaded
            .config
            .languages
            .resolve_override(Path::new("scripts/sub/deploy")),
        Some("python")
    );
    assert_eq!(
        loaded
            .config
            .languages
            .resolve_override(Path::new("scripts/special.tool")),
        Some("typescript")
    );

    // Unknown language ID with typo suggestion
    let typo_err = Config::from_toml_str(
        r#"
[languages.overrides]
"*.py3" = "pyton"
"#,
        Path::new(".diffvet.toml"),
    )
    .unwrap_err();
    match typo_err {
        Error::Config(ConfigError::UnknownLanguage {
            glob,
            language_id,
            suggestion,
            ..
        }) => {
            assert_eq!(glob, "*.py3");
            assert_eq!(language_id, "pyton");
            assert_eq!(suggestion.as_deref(), Some("python"));
        }
        other => panic!("expected UnknownLanguage, got {other:?}"),
    }

    // Alias suggestion (`c#` -> `csharp`)
    let alias_err = Config::from_toml_str(
        r#"
[languages.overrides]
"*.csx" = "c#"
"#,
        Path::new(".diffvet.toml"),
    )
    .unwrap_err();
    assert!(alias_err.to_string().contains("did you mean `csharp`"));

    // Completely unrelated language ID -> no suggestion, points to `diffvet languages`
    let unknown_err = Config::from_toml_str(
        r#"
[languages.overrides]
"*.bf" = "brainfuck"
"#,
        Path::new(".diffvet.toml"),
    )
    .unwrap_err();
    assert!(matches!(
        unknown_err,
        Error::Config(ConfigError::UnknownLanguage {
            suggestion: None,
            ..
        })
    ));
    assert!(unknown_err.to_string().contains("diffvet languages"));

    // Invalid glob pattern rejected at load time
    let bad_glob = Config::from_toml_str(
        r#"
[languages.overrides]
"scripts/[unclosed" = "python"
"#,
        Path::new(".diffvet.toml"),
    )
    .unwrap_err();
    assert!(matches!(
        bad_glob,
        Error::Config(ConfigError::InvalidValue { .. })
    ));

    // Empty language ID rejected at load time
    let empty_lang = Config::from_toml_str(
        r#"
[languages.overrides]
"*.foo" = "   "
"#,
        Path::new(".diffvet.toml"),
    )
    .unwrap_err();
    assert!(matches!(
        empty_lang,
        Error::Config(ConfigError::InvalidValue { .. })
    ));
}

#[test]
fn language_overrides_apply_to_tier1_tier2_and_ast_formatting_in_rule_engine() {
    let config = Config::from_toml_str(
        r#"
[languages.overrides]
"*.csx" = "csharp"
"scripts/*.job" = "python"
"#,
        Path::new(".diffvet.toml"),
    )
    .unwrap();

    let csx_source = r"using System;
#pragma warning disable CS0168
public class Runner
{
    public void Execute()
    {
        try
        {
            DoWork();
        }
        catch (Exception)
        {
        }
    }
}
";
    let diff = make_added_file_diff("tools/Migrate.csx", csx_source);
    let engine = RuleEngine::with_all_defaults();
    let findings = engine.analyze(&diff, &config);

    assert!(
        findings
            .iter()
            .any(|f| f.rule_id == RuleId::LintSuppressionAdded),
        "expected Tier 1 lint.suppression-added on overridden .csx file, got {findings:?}"
    );
    assert!(
        findings
            .iter()
            .any(|f| f.rule_id == RuleId::ErrSwallowedCatch),
        "expected Tier 2 err.swallowed-catch on overridden .csx file, got {findings:?}"
    );

    // Formatting-only edit on a custom `.job` file overridden to Python collapses as Mechanical.
    let fmt_diff = make_modified_file_diff(
        "scripts/nightly.job",
        "def run(a, b):\n    return a + b\n",
        "def run(\n    a,\n    b,\n):\n    return a + b\n",
    );
    let report = engine.analyze_report(&fmt_diff, &config);
    assert_eq!(report.files.len(), 1);
    assert_eq!(report.files[0].lane, ReviewLane::Mechanical);
    assert_eq!(
        report.files[0].hunks[0].mechanical_reason,
        Some(MechanicalReason::FormattingOnly)
    );
}

#[test]
fn extensionless_shebang_scripts_trigger_tier1_tier2_and_formatting_classification() {
    let python_script = r"#!/usr/bin/env python3
# type: ignore
def deploy():
    try:
        run_step()
    except Exception:
        pass
";
    let diff = make_added_file_diff("bin/deploy", python_script);
    let engine = RuleEngine::with_all_defaults();
    let config = Config::default();

    let findings = engine.analyze(&diff, &config);
    assert!(
        findings
            .iter()
            .any(|f| f.rule_id == RuleId::LintSuppressionAdded),
        "expected Tier 1 lint.suppression-added on extensionless python script, got {findings:?}"
    );
    assert!(
        findings
            .iter()
            .any(|f| f.rule_id == RuleId::ErrSwallowedCatch),
        "expected Tier 2 err.swallowed-catch on extensionless python script, got {findings:?}"
    );

    // Formatting-only reformat on an extensionless Node script collapses as FormattingOnly.
    let node_before = "#!/usr/bin/env node\nfunction run(a, b) { return a + b; }\n";
    let node_after = "#!/usr/bin/env node\nfunction run(\n  a,\n  b,\n) {\n  return a + b;\n}\n";
    let node_diff = make_modified_file_diff("bin/release-tool", node_before, node_after);
    let report = engine.analyze_report(&node_diff, &config);
    assert_eq!(report.files[0].lane, ReviewLane::Mechanical);
    assert_eq!(
        report.files[0].hunks[0].mechanical_reason,
        Some(MechanicalReason::FormattingOnly)
    );
}

#[test]
fn structured_data_pack_supports_formatting_equivalence_without_semantic_false_positives() {
    #[derive(Debug)]
    struct StructuredConfigPack;

    impl LanguageSupport for StructuredConfigPack {
        fn id(&self) -> &'static str {
            "sconf"
        }

        fn display_name(&self) -> &'static str {
            "Structured Config"
        }

        fn tier(&self) -> LanguageTier {
            LanguageTier::StructuredData
        }

        fn extensions(&self) -> &'static [&'static str] {
            &["sconf"]
        }

        fn language(&self) -> Language {
            RustLanguage.language()
        }

        fn queries(&self) -> QueryPack {
            QueryPack::structured_data("(line_comment) @comment\n\"struct\" @keyword\n")
        }
    }

    let mut registry = LanguageRegistry::new();
    registry
        .register(Box::new(StructuredConfigPack))
        .expect("structured data pack registers cleanly");

    let engine = RuleEngine::with_all_defaults().with_language_registry(registry);
    let config = Config::default();

    // Formatting-only reformat collapses into Mechanical lane.
    let fmt_diff = make_modified_file_diff(
        "config/app.sconf",
        "struct Settings { port: u16 }\n",
        "struct Settings {\n    port: u16,\n}\n",
    );
    let fmt_report = engine.analyze_report(&fmt_diff, &config);
    assert_eq!(fmt_report.files[0].lane, ReviewLane::Mechanical);
    assert_eq!(
        fmt_report.files[0].hunks[0].mechanical_reason,
        Some(MechanicalReason::FormattingOnly)
    );
    assert!(
        fmt_report.findings.is_empty(),
        "formatting-only structured-data edit should produce zero findings, got {:?}",
        fmt_report.findings
    );

    // Substantive change stays CoreLogic and emits zero Tier 2 semantic smell findings.
    let sem_diff = make_modified_file_diff(
        "config/app.sconf",
        "struct Settings { port: u16 }\n",
        "pub struct Settings { pub port: u16, pub host: u16 }\n",
    );
    let sem_report = engine.analyze_report(&sem_diff, &config);
    assert_eq!(sem_report.files[0].lane, ReviewLane::CoreLogic);
    assert!(
        sem_report.findings.is_empty(),
        "structured-data pack must not trigger Tier 2 semantic smell rules, got {:?}",
        sem_report.findings
    );
}

#[test]
fn adding_shebang_to_existing_extensionless_script_still_runs_tier2_ast_rules() {
    let before = "def deploy():\n    return 1\n";
    let after = "\
#!/usr/bin/env python3
def deploy():
    try:
        run_step()
    except Exception:
        pass
";
    let diff = make_modified_file_diff("bin/deploy", before, after);
    let engine = RuleEngine::with_all_defaults();
    let findings = engine.analyze(&diff, &Config::default());

    assert!(
        findings
            .iter()
            .any(|f| f.rule_id == RuleId::ErrSwallowedCatch),
        "adding a shebang to an existing extensionless script must still run Tier 2 AST rules, got {findings:?}"
    );
}

#[test]
fn repo_layer_overrides_take_precedence_over_user_layer_even_with_different_globs_or_dot_slash() {
    let dir = TempDir::new("repo-layer-precedence");
    let user_cfg = dir.path().join("user.toml");
    let repo_dir = dir.path().join("repo");
    fs::create_dir_all(repo_dir.join(".git")).unwrap();
    let repo_cfg = repo_dir.join(".diffvet.toml");

    fs::write(
        &user_cfg,
        r#"
[languages.overrides]
"./scripts/*.inc" = "python"
"scripts/deploy.tool" = "python"
"#,
    )
    .unwrap();

    fs::write(
        &repo_cfg,
        r#"
[languages.overrides]
"scripts/*.inc" = "rust"
"scripts/*" = "typescript"
"#,
    )
    .unwrap();

    let mut options = ConfigLoadOptions::for_dir(&repo_dir);
    options.user_config_path = Some(user_cfg);
    let loaded = Config::load_with_options(&options).expect("layered overrides should load");
    let compiled = loaded.config.languages.compile_overrides();

    // Normalized `./scripts/*.inc` was replaced by repo `scripts/*.inc`.
    assert_eq!(
        loaded
            .config
            .languages
            .resolve_override(Path::new("scripts/a.inc")),
        Some("rust")
    );
    assert_eq!(compiled.resolve(Path::new("scripts/a.inc")), Some("rust"));

    // Repo `scripts/*` takes precedence over user's `scripts/deploy.tool`.
    assert_eq!(
        loaded
            .config
            .languages
            .resolve_override(Path::new("scripts/deploy.tool")),
        Some("typescript")
    );
    assert_eq!(
        compiled.resolve(Path::new("scripts/deploy.tool")),
        Some("typescript")
    );
}

#[test]
fn explicit_language_override_does_not_fall_through_to_extension_heuristics() {
    use diffvet_core::{AnalysisContext, HeuristicRegistry};

    let mut config = Config::default();
    config
        .languages
        .overrides
        .insert("config/*.js".to_owned(), "json".to_owned());

    let diff = make_added_file_diff("config/app.js", "{\"key\": true}\n");
    let heuristics = HeuristicRegistry::with_builtin_defaults();
    let ctx = AnalysisContext::with_heuristics(&diff, &config, &heuristics);

    assert!(
        ctx.language_for_path(Path::new("config/app.js")).is_none(),
        "explicit override to a language without Tier 1 heuristics must not fall back to `.js`"
    );
    assert_eq!(
        ctx.language_for_path(Path::new("src/app.js")).map(|p| p.id),
        Some("typescript")
    );
}
