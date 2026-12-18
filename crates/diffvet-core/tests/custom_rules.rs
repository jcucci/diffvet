//! Comprehensive tests for user-extensible custom Tree-sitter smell rules (`[[custom_rules]]`):
//! layered config parsing, validation, strict repository `query_file` path confinement
//! (path traversal and symlink escapes), hunk-scoped execution (`added` vs `changed_hunk`),
//! `[rules]` & CLI overrides, `Flagged` lane promotion, and AIDLC prompt compilation.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use diffvet_core::{
    CliOverrides, Config, ConfigError, ConfigLoadOptions, CustomRuleMatchMode, Error,
    FindingRuleId, FlagReason, GateVerdict, PromptInput, REPO_CONFIG_FILE_NAME, ReviewLane,
    RuleCategory, RuleEngine, RuleSeverity, compile_prompt,
};

#[cfg(test)]
mod helpers {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use diffvet_core::{Config, ConfigLoadOptions, DiffSet, parse_unified_diff};

    pub struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        pub fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "diffvet-custom-rules-{label}-{}-{id}",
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

    pub fn load_repo_config(repo_dir: &Path) -> diffvet_core::Result<Config> {
        let mut opts = ConfigLoadOptions::for_dir(repo_dir);
        opts.skip_user_config = true;
        Config::load_with_options(&opts).map(|loaded| loaded.config)
    }

    pub fn build_diff_with_after(patch: &str, after_contents: &[(&str, &str)]) -> DiffSet {
        let mut files = parse_unified_diff(patch.as_bytes()).expect("parse patch");
        for (target_path, content) in after_contents {
            if let Some(file) = files.iter_mut().find(|f| f.path == Path::new(target_path)) {
                file.set_contents(None, Some(content.as_bytes().to_vec()));
            }
        }
        DiffSet::new("working tree", None, files)
    }
}

use helpers::{TempDir, build_diff_with_after, load_repo_config};

#[test]
fn loads_inline_and_query_file_custom_rules_with_layered_overrides() {
    let root = TempDir::new("layered");
    let user_dir = root.path().join("user-config");
    let repo_dir = root.path().join("repo");
    fs::create_dir_all(user_dir.join("rules")).unwrap();
    fs::create_dir_all(repo_dir.join(".git")).unwrap();
    fs::create_dir_all(repo_dir.join(".diffvet/rules")).unwrap();

    fs::write(
        user_dir.join("rules/no-unwrap.scm"),
        r#"
(call_expression
  function: (field_expression
    field: (field_identifier) @_fn)
  (#eq? @_fn "unwrap")) @match
"#,
    )
    .unwrap();

    let user_config = user_dir.join("config.toml");
    fs::write(
        &user_config,
        r#"
[[custom_rules]]
id = "custom.no-unwrap"
languages = ["rust"]
severity = "warn"
category = "reliability"
title = "Avoid unwrap() in production code"
remediation_hint = "Propagate the error with `?` or handle `None`/`Err` explicitly."
query_file = "rules/no-unwrap.scm"
"#,
    )
    .unwrap();

    fs::write(
        repo_dir.join(".diffvet/rules/no-raw-sql.scm"),
        r#"
(invocation_expression
  function: (member_access_expression
    name: (identifier) @_method)
  (#eq? @_method "FromSqlRaw")) @match
"#,
    )
    .unwrap();

    fs::write(
        repo_dir.join(REPO_CONFIG_FILE_NAME),
        r#"
[[custom_rules]]
id = "custom.no-unwrap"
severity = "error"
match_mode = "changed_hunk"

[[custom_rules]]
id = "custom.no-raw-sql"
languages = ["csharp"]
severity = "error"
category = "security"
title = "Raw SQL execution detected"
remediation_hint = "Use parameterized LINQ or FormattableString queries."
query_file = ".diffvet/rules/no-raw-sql.scm"

[[custom_rules]]
id = "custom.no-eval"
languages = ["python"]
severity = "warn"
category = "security"
title = "Dynamic eval() call detected"
remediation_hint = "Replace eval() with safe parsing such as ast.literal_eval."
query = '(call function: (identifier) @_fn (#eq? @_fn "eval")) @match'

[rules]
"custom.no-eval" = { severity = "error", ignore = ["scripts/**"] }
"#,
    )
    .unwrap();

    let mut opts = ConfigLoadOptions::for_dir(&repo_dir);
    opts.user_config_path = Some(user_config);
    opts.cli_overrides = CliOverrides {
        rules: BTreeMap::from([("custom.no-raw-sql".to_owned(), "warn".to_owned())]),
        ..CliOverrides::default()
    };

    let loaded = Config::load_with_options(&opts).expect("load layered config");
    assert_eq!(loaded.config.custom_rules.len(), 3);

    let unwrap_rule = &loaded.config.custom_rules[0];
    assert_eq!(unwrap_rule.id, "custom.no-unwrap");
    assert_eq!(unwrap_rule.languages, vec!["rust"]);
    assert_eq!(unwrap_rule.severity, RuleSeverity::Error);
    assert_eq!(unwrap_rule.category, Some(RuleCategory::Reliability));
    assert_eq!(unwrap_rule.match_mode, CustomRuleMatchMode::ChangedHunk);
    assert!(unwrap_rule.query.contains("unwrap"));

    let sql_rule = &loaded.config.custom_rules[1];
    assert_eq!(sql_rule.id, "custom.no-raw-sql");
    assert_eq!(sql_rule.match_mode, CustomRuleMatchMode::Added);
    assert_eq!(
        sql_rule.query_file.as_deref(),
        Some(Path::new(".diffvet/rules/no-raw-sql.scm"))
    );
    assert_eq!(
        loaded
            .config
            .rules
            .external("custom.no-raw-sql")
            .and_then(|e| e.severity),
        Some(RuleSeverity::Warn)
    );

    let eval_override = loaded
        .config
        .rules
        .external("custom.no-eval")
        .expect("eval override");
    assert_eq!(eval_override.severity, Some(RuleSeverity::Error));
    assert_eq!(eval_override.ignore, vec!["scripts/**"]);
}

const INVALID_CUSTOM_RULE_CASES: &[(&str, &str)] = &[
    (
        "unknown language",
        r#"
[[custom_rules]]
id = "custom.bad-lang"
languages = ["cobol"]
title = "Bad language"
query = "(identifier) @match"
"#,
    ),
    (
        "empty languages",
        r#"
[[custom_rules]]
id = "custom.empty-langs"
languages = []
title = "Empty languages"
query = "(identifier) @match"
"#,
    ),
    (
        "missing query and query_file",
        r#"
[[custom_rules]]
id = "custom.missing-query"
languages = ["rust"]
title = "Missing query"
"#,
    ),
    (
        "conflicting query and query_file",
        r#"
[[custom_rules]]
id = "custom.both-queries"
languages = ["rust"]
title = "Conflicting query"
query = "(call_expression) @match"
query_file = ".diffvet/rules/foo.scm"
"#,
    ),
    (
        "invalid scm syntax",
        r#"
[[custom_rules]]
id = "custom.bad-scm"
languages = ["rust"]
title = "Broken syntax"
query = "(call_expression @match"
"#,
    ),
    (
        "unknown ast node in scm",
        r#"
[[custom_rules]]
id = "custom.bad-node"
languages = ["rust"]
title = "Unknown node"
query = "(totally_fake_node_xyz) @match"
"#,
    ),
    (
        "missing @match capture",
        r#"
[[custom_rules]]
id = "custom.no-match-capture"
languages = ["rust"]
title = "Missing @match"
query = "(call_expression) @finding"
"#,
    ),
    (
        "query incompatible with second target language",
        r#"
[[custom_rules]]
id = "custom.cross-lang-mismatch"
languages = ["typescript", "csharp"]
title = "TS node used for C#"
query = "(call_expression) @match"
"#,
    ),
    (
        "colliding built-in rule id",
        r#"
[[custom_rules]]
id = "sec.env-or-secret"
languages = ["rust"]
title = "Shadow builtin"
query = "(call_expression) @match"
"#,
    ),
    (
        "duplicate custom rule id in same file",
        r#"
[[custom_rules]]
id = "custom.dup"
languages = ["rust"]
title = "First"
query = "(call_expression) @match"

[[custom_rules]]
id = "custom.dup"
languages = ["rust"]
title = "Second"
query = "(call_expression) @match"
"#,
    ),
    (
        "invalid match_mode",
        r#"
[[custom_rules]]
id = "custom.bad-mode"
languages = ["rust"]
title = "Bad mode"
query = "(call_expression) @match"
match_mode = "whole_file"
"#,
    ),
    (
        "invalid category",
        r#"
[[custom_rules]]
id = "custom.bad-cat"
languages = ["rust"]
title = "Bad category"
category = "nonsense"
query = "(call_expression) @match"
"#,
    ),
    (
        "unsupported threshold on custom rule in [rules]",
        r#"
[[custom_rules]]
id = "custom.no-unwrap"
languages = ["rust"]
title = "No unwrap"
query = "(call_expression) @match"

[rules]
"custom.no-unwrap" = { severity = "warn", max_lines = 10 }
"#,
    ),
];

#[test]
fn rejects_invalid_custom_rule_configs_with_structured_errors() {
    for (label, toml_src) in INVALID_CUSTOM_RULE_CASES {
        let err = Config::from_toml_str(toml_src, Path::new(".diffvet.toml"))
            .expect_err(&format!("expected validation failure for case: {label}"));
        assert!(
            matches!(err, Error::Config(ConfigError::InvalidValue { .. })),
            "case `{label}` expected ConfigError::InvalidValue, got: {err:?}"
        );
    }

    // Typo in `[rules]` targeting an undeclared custom rule ID must still produce UnknownRule.
    let typo_err = Config::from_toml_str(
        r#"
[[custom_rules]]
id = "custom.no-unwrap"
languages = ["rust"]
title = "No unwrap"
query = "(call_expression) @match"

[rules]
"custom.no-unwrapp" = "off"
"#,
        Path::new(".diffvet.toml"),
    )
    .expect_err("expected UnknownRule");
    assert!(matches!(
        typo_err,
        Error::Config(ConfigError::UnknownRule { .. })
    ));
}

#[test]
fn enforces_strict_repo_query_file_path_confinement() {
    let root = TempDir::new("path-confinement");
    let repo_dir = root.path().join("repo");
    let outside_dir = root.path().join("outside");
    fs::create_dir_all(repo_dir.join(".git")).unwrap();
    fs::create_dir_all(repo_dir.join(".diffvet/rules")).unwrap();
    fs::create_dir_all(&outside_dir).unwrap();

    let valid_scm = "(call_expression) @match\n";
    let outside_file = outside_dir.join("secret.scm");
    fs::write(&outside_file, valid_scm).unwrap();
    let inside_file = repo_dir.join(".diffvet/rules/real.scm");
    fs::write(&inside_file, valid_scm).unwrap();

    let write_repo_toml = |query_file: &str| {
        fs::write(
            repo_dir.join(REPO_CONFIG_FILE_NAME),
            format!(
                r#"
[[custom_rules]]
id = "custom.confinement"
languages = ["rust"]
title = "Confinement check"
query_file = "{query_file}"
"#
            ),
        )
        .unwrap();
    };

    // 1. Reject `..` parent traversal escaping repo_root.
    write_repo_toml("../outside/secret.scm");
    let err = load_repo_config(&repo_dir).expect_err("must reject ../ traversal");
    assert!(err.to_string().contains(".."), "unexpected error: {err}");

    // 2. Reject nested `..` traversal even when starting inside `.diffvet/rules`.
    write_repo_toml(".diffvet/rules/../../../outside/secret.scm");
    let err = load_repo_config(&repo_dir).expect_err("must reject nested .. traversal");
    assert!(err.to_string().contains(".."), "unexpected error: {err}");

    // 3. Reject Windows-style backslash parent traversal.
    write_repo_toml("..\\\\outside\\\\secret.scm");
    let err = load_repo_config(&repo_dir).expect_err("must reject backslash .. traversal");
    assert!(err.to_string().contains(".."), "unexpected error: {err}");

    // 4. Reject absolute path to an existing file outside repo_root.
    let abs_outside = outside_file.to_string_lossy().replace('\\', "/");
    write_repo_toml(&abs_outside);
    let err = load_repo_config(&repo_dir).expect_err("must reject absolute path");
    assert!(
        err.to_string().contains("relative path"),
        "unexpected error: {err}"
    );

    // 5. Reject directory target.
    write_repo_toml(".diffvet/rules");
    let err = load_repo_config(&repo_dir).expect_err("must reject directory query_file");
    assert!(
        err.to_string().contains("regular file"),
        "unexpected error: {err}"
    );

    // 6. Reject missing file cleanly.
    write_repo_toml(".diffvet/rules/does-not-exist.scm");
    assert!(load_repo_config(&repo_dir).is_err());

    // 7. Reject symlinks escaping repo_root (file symlink, directory symlink, dangling symlink),
    //    while allowing an internal symlink staying inside repo_root.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let escaping_file_link = repo_dir.join(".diffvet/rules/escape-file.scm");
        symlink(&outside_file, &escaping_file_link).unwrap();
        write_repo_toml(".diffvet/rules/escape-file.scm");
        let err = load_repo_config(&repo_dir).expect_err("must block escaping file symlink");
        assert!(
            err.to_string().contains("outside the repository root"),
            "unexpected error: {err}"
        );

        let escaping_dir_link = repo_dir.join(".diffvet/linked-outside");
        symlink(&outside_dir, &escaping_dir_link).unwrap();
        write_repo_toml(".diffvet/linked-outside/secret.scm");
        let err = load_repo_config(&repo_dir).expect_err("must block escaping dir symlink");
        assert!(
            err.to_string().contains("outside the repository root"),
            "unexpected error: {err}"
        );

        let dangling_link = repo_dir.join(".diffvet/rules/dangling.scm");
        symlink(outside_dir.join("missing.scm"), &dangling_link).unwrap();
        write_repo_toml(".diffvet/rules/dangling.scm");
        assert!(load_repo_config(&repo_dir).is_err());

        let internal_link = repo_dir.join(".diffvet/rules/alias.scm");
        symlink(&inside_file, &internal_link).unwrap();
        write_repo_toml(".diffvet/rules/alias.scm");
        let cfg = load_repo_config(&repo_dir).expect("internal symlink within repo_root allowed");
        assert_eq!(cfg.custom_rules.len(), 1);
    }

    // 8. Trusted user config may reference an absolute query_file path.
    let user_config = root.path().join("user.toml");
    fs::write(
        &user_config,
        format!(
            r#"
[[custom_rules]]
id = "custom.user-abs"
languages = ["rust"]
title = "User absolute rule"
query_file = "{abs_outside}"
"#
        ),
    )
    .unwrap();
    let mut opts = ConfigLoadOptions::for_dir(&repo_dir);
    opts.user_config_path = Some(user_config);
    opts.skip_repo_config = true;
    let loaded = Config::load_with_options(&opts).expect("user absolute query_file allowed");
    assert_eq!(loaded.config.custom_rules.len(), 1);
    assert_eq!(loaded.config.custom_rules[0].id, "custom.user-abs");
}

#[test]
fn hunk_scoping_distinguishes_added_vs_changed_hunk_and_skips_untouched_lines() {
    let after_source = concat!(
        "fn untouched() {\n",
        "    let old_outside = Some(1).unwrap();\n",
        "}\n",
        "\n",
        "fn edited() {\n",
        "    let context_match = Some(2).unwrap();\n",
        "    let new_match = Some(3).unwrap();\n",
        "    let safe = Some(4).unwrap_or(0);\n",
        "}\n",
    );

    let patch = concat!(
        "diff --git a/src/lib.rs b/src/lib.rs\n",
        "--- a/src/lib.rs\n",
        "+++ b/src/lib.rs\n",
        "@@ -5,4 +5,5 @@\n",
        " fn edited() {\n",
        "     let context_match = Some(2).unwrap();\n",
        "+    let new_match = Some(3).unwrap();\n",
        "     let safe = Some(4).unwrap_or(0);\n",
        " }\n",
    );

    let diff = build_diff_with_after(patch, &[("src/lib.rs", after_source)]);
    let expected_hunk_id = diff.files[0].hunks[0].id.clone();

    // Mode 1: default `added` -> fires ONLY on line 7 (the newly added line), NOT line 2 (outside)
    // and NOT line 6 (context line inside the hunk).
    let added_cfg = Config::from_toml_str(
        r#"
[[custom_rules]]
id = "custom.no-unwrap"
languages = ["rust"]
severity = "warn"
category = "reliability"
title = "Avoid unwrap()"
remediation_hint = "Use `?` or unwrap_or instead."
query = '''
(call_expression
  function: (field_expression
    field: (field_identifier) @_method)
  (#eq? @_method "unwrap")) @match
'''
"#,
        Path::new(".diffvet.toml"),
    )
    .expect("parse added config");

    let engine = RuleEngine::new(Vec::new());
    let added_findings = engine.analyze(&diff, &added_cfg);
    assert_eq!(added_findings.len(), 1);
    let f = &added_findings[0];
    assert_eq!(
        f.rule_id,
        FindingRuleId::External("custom.no-unwrap".to_owned())
    );
    assert_eq!(f.severity, RuleSeverity::Warn);
    assert_eq!(f.line_start, 7);
    assert_eq!(f.line_end, 7);
    assert_eq!(f.hunk_id, Some(expected_hunk_id.clone()));
    assert_eq!(f.analyzer, None);
    assert_eq!(f.category, Some(RuleCategory::Reliability));
    assert!(f.explanation.contains("Some(3).unwrap()"));

    // Mode 2: `changed_hunk` -> fires on BOTH line 6 (context in changed hunk) AND line 7 (added),
    // but STILL ignores line 2 (outside all changed hunks).
    let hunk_cfg = Config::from_toml_str(
        r#"
[[custom_rules]]
id = "custom.no-unwrap"
languages = ["rust"]
severity = "warn"
category = "reliability"
title = "Avoid unwrap()"
remediation_hint = "Use `?` or unwrap_or instead."
match_mode = "changed_hunk"
query = '''
(call_expression
  function: (field_expression
    field: (field_identifier) @_method)
  (#eq? @_method "unwrap")) @match
'''
"#,
        Path::new(".diffvet.toml"),
    )
    .expect("parse changed_hunk config");

    let hunk_findings = engine.analyze(&diff, &hunk_cfg);
    assert_eq!(hunk_findings.len(), 2);
    assert_eq!(hunk_findings[0].line_start, 6);
    assert_eq!(hunk_findings[0].hunk_id, Some(expected_hunk_id.clone()));
    assert_eq!(hunk_findings[1].line_start, 7);
    assert_eq!(hunk_findings[1].hunk_id, Some(expected_hunk_id));
}

#[test]
fn integrates_with_rules_overrides_lanes_and_prompt_compiler_across_languages() {
    let cs_after = concat!(
        "public class OrderRepo\n",
        "{\n",
        "    public void Load(Db db, string id)\n",
        "    {\n",
        "        db.FromSqlRaw(\"SELECT * FROM Orders WHERE Id = \" + id);\n",
        "    }\n",
        "}\n",
    );
    let ts_after = concat!(
        "export function load(db: any, id: string) {\n",
        "  return db.executeRaw(`SELECT * FROM orders WHERE id = ${id}`);\n",
        "}\n",
    );

    let patch = concat!(
        "diff --git a/src/OrderRepo.cs b/src/OrderRepo.cs\n",
        "--- a/src/OrderRepo.cs\n",
        "+++ b/src/OrderRepo.cs\n",
        "@@ -3,4 +3,5 @@\n",
        "     public void Load(Db db, string id)\n",
        "     {\n",
        "+        db.FromSqlRaw(\"SELECT * FROM Orders WHERE Id = \" + id);\n",
        "     }\n",
        " }\n",
        "diff --git a/tests/repo.ts b/tests/repo.ts\n",
        "new file mode 100644\n",
        "--- /dev/null\n",
        "+++ b/tests/repo.ts\n",
        "@@ -0,0 +1,3 @@\n",
        "+export function load(db: any, id: string) {\n",
        "+  return db.executeRaw(`SELECT * FROM orders WHERE id = ${id}`);\n",
        "+}\n",
    );

    let diff = build_diff_with_after(
        patch,
        &[("src/OrderRepo.cs", cs_after), ("tests/repo.ts", ts_after)],
    );

    let config = Config::from_toml_str(
        r#"
[[custom_rules]]
id = "custom.no-raw-sql-cs"
languages = ["csharp"]
severity = "warn"
category = "security"
title = "Raw SQL invocation detected"
remediation_hint = "Use FromSqlInterpolated or parameterized queries."
query = '''
(invocation_expression
  function: (member_access_expression
    name: (identifier) @_method)
  (#eq? @_method "FromSqlRaw")) @match
'''

[[custom_rules]]
id = "custom.no-raw-sql-ts"
languages = ["typescript"]
severity = "error"
category = "security"
title = "Raw SQL call detected"
remediation_hint = "Use bound query parameters."
query = '''
(call_expression
  function: (member_expression
    property: (property_identifier) @_method)
  (#eq? @_method "executeRaw")) @match
'''

[rules]
"custom.no-raw-sql-cs" = "error"
"custom.no-raw-sql-ts" = { ignore = ["tests/**"] }
"#,
        Path::new(".diffvet.toml"),
    )
    .expect("parse config");

    let engine = RuleEngine::with_all_defaults();
    let report = engine.analyze_report(&diff, &config);

    // TS finding in `tests/repo.ts` was suppressed by `[rules]` ignore glob;
    // C# finding in `src/OrderRepo.cs` was promoted to `error` by `[rules]`.
    let custom_findings: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.rule_id.as_str().starts_with("custom."))
        .collect();
    assert_eq!(custom_findings.len(), 1);
    let finding = custom_findings[0];
    assert_eq!(finding.rule_id.as_str(), "custom.no-raw-sql-cs");
    assert_eq!(finding.severity, RuleSeverity::Error);
    assert_eq!(finding.line_start, 5);

    // Flagged lane promotion with SmellFinding + SecurityTouch.
    let cs_file = report
        .files
        .iter()
        .find(|f| f.path == Path::new("src/OrderRepo.cs"))
        .expect("OrderRepo.cs analysis");
    assert_eq!(cs_file.lane, ReviewLane::Flagged);
    assert!(cs_file.flag_reasons.contains(&FlagReason::SmellFinding));
    assert!(cs_file.flag_reasons.contains(&FlagReason::SecurityTouch));

    // AIDLC prompt compilation includes custom finding cleanly.
    let prompt_input = PromptInput {
        verdict: GateVerdict::RequestChanges,
        scope_label: "working tree".to_owned(),
        diff_summary: None,
        findings: vec![finding.clone()],
        comments: Vec::new(),
        remediation_overrides: BTreeMap::new(),
    };
    let compiled = compile_prompt(&prompt_input, &config.aidlc);
    assert_eq!(compiled.finding_count, 1);
    assert!(compiled.markdown.contains("`src/OrderRepo.cs:L5-L5`"));
    assert!(compiled.markdown.contains("`custom.no-raw-sql-cs`"));
    assert!(compiled.markdown.contains("**[error]**"));
    assert!(
        compiled
            .markdown
            .contains("Use FromSqlInterpolated or parameterized queries.")
    );

    // Disabling custom rule via `[rules]` `"off"` produces zero findings.
    let off_config = Config::from_toml_str(
        r#"
[[custom_rules]]
id = "custom.no-raw-sql-cs"
languages = ["csharp"]
severity = "error"
title = "Raw SQL invocation detected"
query = '''
(invocation_expression
  function: (member_access_expression
    name: (identifier) @_method)
  (#eq? @_method "FromSqlRaw")) @match
'''

[rules]
"custom.no-raw-sql-cs" = "off"
"#,
        Path::new(".diffvet.toml"),
    )
    .expect("parse off config");
    let off_findings = RuleEngine::new(Vec::new()).analyze(&diff, &off_config);
    assert_eq!(off_findings.len(), 0);
}

#[test]
fn gracefully_skips_syntax_errors_deleted_files_and_supports_multi_language_queries() {
    let broken_rust = "fn broken( {\n    let x = Some(1).unwrap();\n";
    let valid_py = "def run():\n    # FORBIDDEN_NOTE\n    return 1\n";
    let valid_go = "package main\n\n// FORBIDDEN_NOTE\nfunc main() {}\n";

    let patch = concat!(
        "diff --git a/src/broken.rs b/src/broken.rs\n",
        "new file mode 100644\n",
        "--- /dev/null\n",
        "+++ b/src/broken.rs\n",
        "@@ -0,0 +1,2 @@\n",
        "+fn broken( {\n",
        "+    let x = Some(1).unwrap();\n",
        "diff --git a/src/removed.py b/src/removed.py\n",
        "deleted file mode 100644\n",
        "--- a/src/removed.py\n",
        "+++ /dev/null\n",
        "@@ -1,2 +0,0 @@\n",
        "-# FORBIDDEN_NOTE\n",
        "-x = 1\n",
        "diff --git a/src/app.py b/src/app.py\n",
        "new file mode 100644\n",
        "--- /dev/null\n",
        "+++ b/src/app.py\n",
        "@@ -0,0 +1,3 @@\n",
        "+def run():\n",
        "+    # FORBIDDEN_NOTE\n",
        "+    return 1\n",
        "diff --git a/cmd/main.go b/cmd/main.go\n",
        "new file mode 100644\n",
        "--- /dev/null\n",
        "+++ b/cmd/main.go\n",
        "@@ -0,0 +1,4 @@\n",
        "+package main\n",
        "+\n",
        "+// FORBIDDEN_NOTE\n",
        "+func main() {}\n",
    );

    let diff = build_diff_with_after(
        patch,
        &[
            ("src/broken.rs", broken_rust),
            ("src/app.py", valid_py),
            ("cmd/main.go", valid_go),
        ],
    );

    let config = Config::from_toml_str(
        r#"
[[custom_rules]]
id = "custom.no-unwrap"
languages = ["rust"]
severity = "warn"
title = "Avoid unwrap()"
query = '(call_expression function: (field_expression field: (field_identifier) @_fn) (#eq? @_fn "unwrap")) @match'

[[custom_rules]]
id = "custom.forbidden-note"
languages = ["python", "go"]
severity = "info"
category = "contract"
title = "Forbidden comment marker"
explanation = "Internal marker comment must not ship."
remediation_hint = "Remove the internal marker comment."
query = '((comment) @match (#match? @match "FORBIDDEN_NOTE"))'
"#,
        Path::new(".diffvet.toml"),
    )
    .expect("parse multi-lang config");

    let report = RuleEngine::new(Vec::new()).analyze_report(&diff, &config);
    // Syntax-broken Rust file and deleted Python file produce zero findings; both valid
    // Python and Go files match the shared multi-language query.
    assert_eq!(report.findings.len(), 2);
    assert_eq!(report.findings[0].path, Path::new("cmd/main.go"));
    assert_eq!(report.findings[0].line_start, 3);
    assert_eq!(
        report.findings[0].explanation,
        "Internal marker comment must not ship."
    );
    assert_eq!(report.findings[1].path, Path::new("src/app.py"));
    assert_eq!(report.findings[1].line_start, 2);

    // `category = "contract"` promotes file to Flagged with PublicApiChange.
    let go_file = report
        .files
        .iter()
        .find(|f| f.path == Path::new("cmd/main.go"))
        .expect("go file analysis");
    assert_eq!(go_file.lane, ReviewLane::Flagged);
    assert!(go_file.flag_reasons.contains(&FlagReason::PublicApiChange));
}

#[test]
fn repo_custom_rules_override_lower_layer_user_rules_precedence() {
    let root = TempDir::new("layer-precedence");
    let user_dir = root.path().join("user");
    let repo_dir = root.path().join("repo");
    fs::create_dir_all(&user_dir).unwrap();
    fs::create_dir_all(repo_dir.join(".git")).unwrap();

    let user_config = user_dir.join("config.toml");
    fs::write(
        &user_config,
        r#"
[[custom_rules]]
id = "custom.no-unwrap"
languages = ["rust"]
severity = "warn"
title = "Avoid unwrap()"
query = '(call_expression function: (field_expression field: (field_identifier) @_fn) (#eq? @_fn "unwrap")) @match'

[rules]
"custom.no-unwrap" = { severity = "info", ignore = ["src/**"] }
"#,
    )
    .unwrap();

    // Repo layer explicitly overrides `severity = "error"` and clears `ignore = []` on `[[custom_rules]]`.
    fs::write(
        repo_dir.join(REPO_CONFIG_FILE_NAME),
        r#"
[[custom_rules]]
id = "custom.no-unwrap"
severity = "error"
ignore = []
"#,
    )
    .unwrap();

    let mut opts = ConfigLoadOptions::for_dir(&repo_dir);
    opts.user_config_path = Some(user_config);
    let loaded = Config::load_with_options(&opts).expect("load layered config");

    let after_source = "fn f() {\n    let _ = Some(1).unwrap();\n}\n";
    let patch = concat!(
        "diff --git a/src/lib.rs b/src/lib.rs\n",
        "new file mode 100644\n",
        "--- /dev/null\n",
        "+++ b/src/lib.rs\n",
        "@@ -0,0 +1,3 @@\n",
        "+fn f() {\n",
        "+    let _ = Some(1).unwrap();\n",
        "+}\n",
    );
    let diff = build_diff_with_after(patch, &[("src/lib.rs", after_source)]);

    let findings = RuleEngine::new(Vec::new()).analyze(&diff, &loaded.config);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].severity, RuleSeverity::Error);
}

#[test]
fn rejects_oversized_and_non_utf8_query_files() {
    let root = TempDir::new("bounded-read");
    let repo_dir = root.path().join("repo");
    let rules_dir = repo_dir.join(".diffvet/rules");
    fs::create_dir_all(repo_dir.join(".git")).unwrap();
    fs::create_dir_all(&rules_dir).unwrap();

    // Oversized query_file (> MAX_CUSTOM_QUERY_FILE_BYTES).
    let oversized =
        vec![b' '; usize::try_from(diffvet_core::MAX_CUSTOM_QUERY_FILE_BYTES).unwrap() + 16];
    fs::write(rules_dir.join("huge.scm"), oversized).unwrap();
    fs::write(
        repo_dir.join(REPO_CONFIG_FILE_NAME),
        r#"
[[custom_rules]]
id = "custom.huge"
languages = ["rust"]
title = "Huge query"
query_file = ".diffvet/rules/huge.scm"
"#,
    )
    .unwrap();
    let err = load_repo_config(&repo_dir).expect_err("must reject oversized query_file");
    assert!(
        err.to_string().contains("maximum allowed size"),
        "unexpected error: {err}"
    );

    // Non-UTF-8 query_file.
    fs::write(rules_dir.join("binary.scm"), [0xff, 0xfe, 0x00, 0x80]).unwrap();
    fs::write(
        repo_dir.join(REPO_CONFIG_FILE_NAME),
        r#"
[[custom_rules]]
id = "custom.binary"
languages = ["rust"]
title = "Binary query"
query_file = ".diffvet/rules/binary.scm"
"#,
    )
    .unwrap();
    let utf8_err = load_repo_config(&repo_dir).expect_err("must reject non-utf8 query_file");
    assert!(
        utf8_err.to_string().contains("UTF-8"),
        "unexpected error: {utf8_err}"
    );
}
