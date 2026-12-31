//! Integration tests for mechanical churn classifiers, risk-based review lanes,
//! module-proximity ordering, Review Budget summary metrics, language extensibility,
//! and end-to-end `RuleEngine::analyze_report` performance.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use diffvet_core::{
    Config, DiffLine, DiffLineKind, DiffSet, FileDiff, FileStatus, FlagReason, Hunk, HunkId,
    MechanicalReason, ReviewLane, RuleEngine, RuleId, RuleSeverity,
};
use diffvet_langs::{Language, LanguageRegistry, LanguageSupport, QueryPack};

fn to_line_no(idx: usize) -> u32 {
    u32::try_from(idx.saturating_add(1)).unwrap_or(u32::MAX)
}

fn to_count(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

/// Builds a [`FileDiff`] with exact LCS-derived unified hunks and attached before/after UTF-8 contents.
fn file_diff_from_versions(path: &str, before: Option<&str>, after: &str) -> FileDiff {
    let path_buf = PathBuf::from(path);
    match before {
        None => {
            let after_lines: Vec<&str> = after.lines().collect();
            let diff_lines: Vec<DiffLine> = after_lines
                .iter()
                .enumerate()
                .map(|(idx, line)| DiffLine {
                    kind: DiffLineKind::Added,
                    old_line_no: None,
                    new_line_no: Some(to_line_no(idx)),
                    content: (*line).to_owned(),
                })
                .collect();
            let new_count = to_count(diff_lines.len());
            let hunks = if diff_lines.is_empty() {
                Vec::new()
            } else {
                let id = HunkId::compute(&path_buf, 0, 0, 1, new_count, &diff_lines);
                vec![Hunk {
                    id,
                    header: format!("@@ -0,0 +1,{new_count} @@"),
                    section_header: None,
                    old_start: 0,
                    old_count: 0,
                    new_start: 1,
                    new_count,
                    lines: diff_lines,
                }]
            };
            FileDiff::new(path_buf, None, FileStatus::Added, hunks)
                .with_contents(None, Some(after.as_bytes().to_vec()))
        }
        Some(before_str) => {
            let ops = compute_lcs_ops(before_str, after);
            let hunks = group_ops_into_hunks(&path_buf, &ops, 3);
            FileDiff::new(path_buf, None, FileStatus::Modified, hunks).with_contents(
                Some(before_str.as_bytes().to_vec()),
                Some(after.as_bytes().to_vec()),
            )
        }
    }
}

fn compute_lcs_ops(before: &str, after: &str) -> Vec<DiffLine> {
    let old_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after.lines().collect();
    let (m, n) = (old_lines.len(), new_lines.len());

    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if old_lines[i] == new_lines[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut ops = Vec::with_capacity(m + n);
    let (mut i, mut j) = (0usize, 0usize);
    while i < m && j < n {
        if old_lines[i] == new_lines[j] {
            ops.push(DiffLine {
                kind: DiffLineKind::Context,
                old_line_no: Some(to_line_no(i)),
                new_line_no: Some(to_line_no(j)),
                content: old_lines[i].to_owned(),
            });
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            ops.push(DiffLine {
                kind: DiffLineKind::Removed,
                old_line_no: Some(to_line_no(i)),
                new_line_no: None,
                content: old_lines[i].to_owned(),
            });
            i += 1;
        } else {
            ops.push(DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(to_line_no(j)),
                content: new_lines[j].to_owned(),
            });
            j += 1;
        }
    }
    while i < m {
        ops.push(DiffLine {
            kind: DiffLineKind::Removed,
            old_line_no: Some(to_line_no(i)),
            new_line_no: None,
            content: old_lines[i].to_owned(),
        });
        i += 1;
    }
    while j < n {
        ops.push(DiffLine {
            kind: DiffLineKind::Added,
            old_line_no: None,
            new_line_no: Some(to_line_no(j)),
            content: new_lines[j].to_owned(),
        });
        j += 1;
    }

    ops
}

fn group_ops_into_hunks(path: &Path, ops: &[DiffLine], context: usize) -> Vec<Hunk> {
    let changed: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| (line.kind != DiffLineKind::Context).then_some(idx))
        .collect();
    if changed.is_empty() {
        return Vec::new();
    }

    let mut groups: Vec<(usize, usize)> = Vec::new();
    for idx in changed {
        let start = idx.saturating_sub(context);
        let end = (idx + context).min(ops.len().saturating_sub(1));
        if let Some((_, prev_end)) = groups.last_mut() {
            if start <= *prev_end + 1 {
                *prev_end = (*prev_end).max(end);
                continue;
            }
        }
        groups.push((start, end));
    }

    groups
        .into_iter()
        .map(|(start, end)| {
            let lines = ops[start..=end].to_vec();
            let old_count = to_count(
                lines
                    .iter()
                    .filter(|l| l.kind != DiffLineKind::Added)
                    .count(),
            );
            let new_count = to_count(
                lines
                    .iter()
                    .filter(|l| l.kind != DiffLineKind::Removed)
                    .count(),
            );
            let old_start = if old_count == 0 {
                0
            } else {
                lines.iter().find_map(|l| l.old_line_no).unwrap_or(1)
            };
            let new_start = if new_count == 0 {
                0
            } else {
                lines.iter().find_map(|l| l.new_line_no).unwrap_or(1)
            };
            let id = HunkId::compute(path, old_start, old_count, new_start, new_count, &lines);
            Hunk {
                id,
                header: format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@"),
                section_header: None,
                old_start,
                old_count,
                new_start,
                new_count,
                lines,
            }
        })
        .collect()
}

// ===========================================================================
// 1. Version-bump sweeps across multiple manifest ecosystems
// ===========================================================================

#[test]
fn version_bump_sweep_across_multiple_manifests_is_classified_as_mechanical() {
    let csproj_before = "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup>\n    <TargetFramework>net9.0</TargetFramework>\n    <Version>1.4.0</Version>\n  </PropertyGroup>\n  <ItemGroup>\n    <PackageReference Include=\"Acme.Core\" Version=\"1.4.0\" />\n  </ItemGroup>\n</Project>\n";
    let csproj_after = "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup>\n    <TargetFramework>net9.0</TargetFramework>\n    <Version>1.5.0</Version>\n  </PropertyGroup>\n  <ItemGroup>\n    <PackageReference Include=\"Acme.Core\" Version=\"1.5.0\" />\n  </ItemGroup>\n</Project>\n";
    let props_before = "<Project>\n  <PropertyGroup>\n    <VersionPrefix>1.4.0</VersionPrefix>\n    <PackageVersion>1.4.0</PackageVersion>\n  </PropertyGroup>\n</Project>\n";
    let props_after = "<Project>\n  <PropertyGroup>\n    <VersionPrefix>1.5.0</VersionPrefix>\n    <PackageVersion>1.5.0</PackageVersion>\n  </PropertyGroup>\n</Project>\n";
    let pkg_before = "{\n  \"name\": \"@acme/web\",\n  \"version\": \"1.4.0\",\n  \"dependencies\": {\n    \"@acme/shared\": \"^1.4.0\"\n  }\n}\n";
    let pkg_after = "{\n  \"name\": \"@acme/web\",\n  \"version\": \"1.5.0\",\n  \"dependencies\": {\n    \"@acme/shared\": \"^1.5.0\"\n  }\n}\n";
    let cargo_before = "[package]\nname = \"acme-cli\"\nversion = \"1.4.0\"\n\n[dependencies]\nacme-core = { path = \"../core\", version = \"1.4.0\" }\nserde = \"1.0.200\"\n";
    let cargo_after = "[package]\nname = \"acme-cli\"\nversion = \"1.5.0\"\n\n[dependencies]\nacme-core = { path = \"../core\", version = \"1.5.0\" }\nserde = \"1.0.210\"\n";
    let pyproject_before = "[project]\nname = \"acme-py\"\nversion = \"1.4.0\"\ndependencies = [\n    \"requests>=2.31.0\",\n]\n";
    let pyproject_after = "[project]\nname = \"acme-py\"\nversion = \"1.5.0\"\ndependencies = [\n    \"requests>=2.32.0\",\n]\n";

    let diff = DiffSet::new(
        "release-bump",
        None,
        vec![
            file_diff_from_versions("src/App/App.csproj", Some(csproj_before), csproj_after),
            file_diff_from_versions("Directory.Build.props", Some(props_before), props_after),
            file_diff_from_versions("web/package.json", Some(pkg_before), pkg_after),
            file_diff_from_versions("crates/cli/Cargo.toml", Some(cargo_before), cargo_after),
            file_diff_from_versions("py/pyproject.toml", Some(pyproject_before), pyproject_after),
        ],
    );

    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &Config::default());
    assert_eq!(report.files.len(), 5);
    assert_eq!(report.budget.mechanical_files, 5);
    assert_eq!(report.budget.flagged_files, 0);
    assert_eq!(report.budget.core_logic_files, 0);
    assert_eq!(report.budget.reviewable_hunks, 0);
    assert!((report.budget.mechanical_pct - 100.0).abs() < 1e-6);

    for file in &report.files {
        assert_eq!(
            file.lane,
            ReviewLane::Mechanical,
            "expected Mechanical for {}",
            file.path.display()
        );
        assert_eq!(file.mechanical_reason, Some(MechanicalReason::VersionBump));
        assert!(file.hunks.iter().all(|h| {
            h.lane == ReviewLane::Mechanical
                && h.mechanical_reason == Some(MechanicalReason::VersionBump)
        }));
    }
}

#[test]
fn substantive_manifest_edits_are_not_classified_as_version_bumps() {
    // Adding a brand-new dependency in Cargo.toml is NOT a version bump.
    let cargo_before =
        "[package]\nname = \"app\"\nversion = \"1.0.0\"\n\n[dependencies]\nserde = \"1.0.200\"\n";
    let cargo_after = "[package]\nname = \"app\"\nversion = \"1.0.0\"\n\n[dependencies]\nserde = \"1.0.200\"\ntokio = \"1.40.0\"\n";

    // Changing a build script in package.json is NOT a version bump.
    let pkg_before = "{\n  \"name\": \"web\",\n  \"version\": \"1.0.0\",\n  \"scripts\": {\n    \"build\": \"tsc\"\n  }\n}\n";
    let pkg_after = "{\n  \"name\": \"web\",\n  \"version\": \"1.0.0\",\n  \"scripts\": {\n    \"build\": \"vite build\"\n  }\n}\n";

    // Changing TargetFramework in .csproj is NOT a version bump.
    let csproj_before = "<Project>\n  <PropertyGroup>\n    <TargetFramework>net8.0</TargetFramework>\n  </PropertyGroup>\n</Project>\n";
    let csproj_after = "<Project>\n  <PropertyGroup>\n    <TargetFramework>net9.0</TargetFramework>\n  </PropertyGroup>\n</Project>\n";

    // Mixed Cargo.toml: hunk 1 bumps version, hunk 2 adds a new dependency -> file must be CoreLogic.
    let mut mixed_before = String::from("[package]\nname = \"mixed\"\nversion = \"1.0.0\"\n");
    for i in 0..10 {
        let _ = writeln!(mixed_before, "# filler line {i}");
    }
    mixed_before.push_str("[dependencies]\nserde = \"1.0.200\"\n");

    let mut mixed_after = String::from("[package]\nname = \"mixed\"\nversion = \"1.1.0\"\n");
    for i in 0..10 {
        let _ = writeln!(mixed_after, "# filler line {i}");
    }
    mixed_after.push_str("[dependencies]\nserde = \"1.0.200\"\nanyhow = \"1.0.86\"\n");

    let diff = DiffSet::new(
        "substantive-manifests",
        None,
        vec![
            file_diff_from_versions("Cargo.toml", Some(cargo_before), cargo_after),
            file_diff_from_versions("package.json", Some(pkg_before), pkg_after),
            file_diff_from_versions("App.csproj", Some(csproj_before), csproj_after),
            file_diff_from_versions("crates/mixed/Cargo.toml", Some(&mixed_before), &mixed_after),
        ],
    );

    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &Config::default());
    for path in ["Cargo.toml", "package.json", "App.csproj"] {
        let file = report.file_by_path(Path::new(path)).expect("file present");
        assert_eq!(file.lane, ReviewLane::CoreLogic, "{path} must be CoreLogic");
        assert_eq!(file.mechanical_reason, None);
    }

    let mixed = report
        .file_by_path(Path::new("crates/mixed/Cargo.toml"))
        .expect("mixed manifest");
    assert_eq!(mixed.lane, ReviewLane::CoreLogic);
    assert_eq!(mixed.hunks.len(), 2);
    assert_eq!(mixed.hunks[0].lane, ReviewLane::Mechanical);
    assert_eq!(
        mixed.hunks[0].mechanical_reason,
        Some(MechanicalReason::VersionBump)
    );
    assert_eq!(mixed.hunks[1].lane, ReviewLane::CoreLogic);
    assert_eq!(mixed.hunks[1].mechanical_reason, None);
}

// ===========================================================================
// 2. Paired vs. unpaired lockfiles & `collapse_paired_lockfiles` config
// ===========================================================================

#[test]
fn paired_lockfiles_collapse_when_enabled_and_respect_config_toggle() {
    let diff = DiffSet::new(
        "lockfiles",
        None,
        vec![
            file_diff_from_versions(
                "Cargo.toml",
                Some("[package]\nname = \"app\"\nversion = \"0.1.0\"\n"),
                "[package]\nname = \"app\"\nversion = \"0.2.0\"\n",
            ),
            file_diff_from_versions(
                "Cargo.lock",
                Some("version = \"0.1.0\"\n"),
                "version = \"0.2.0\"\n",
            ),
            // Unpaired lockfile (no `package.json` in `web/`).
            file_diff_from_versions(
                "web/package-lock.json",
                Some("{\"lockfileVersion\": 3, \"version\": \"1.0.0\"}\n"),
                "{\"lockfileVersion\": 3, \"version\": \"1.0.1\"}\n",
            ),
        ],
    );

    let engine = RuleEngine::with_all_defaults();
    let default_report = engine.analyze_report(&diff, &Config::default());

    let cargo_lock = default_report
        .file_by_path(Path::new("Cargo.lock"))
        .expect("Cargo.lock");
    assert_eq!(cargo_lock.lane, ReviewLane::Mechanical);
    assert_eq!(
        cargo_lock.mechanical_reason,
        Some(MechanicalReason::PairedLockfile)
    );

    let unpaired = default_report
        .file_by_path(Path::new("web/package-lock.json"))
        .expect("package-lock.json");
    assert_eq!(unpaired.lane, ReviewLane::Flagged);
    assert!(unpaired.flag_reasons.contains(&FlagReason::SmellFinding));
    assert_eq!(unpaired.mechanical_reason, None);

    // Disable paired lockfile collapsing via TOML config.
    let cfg = Config::from_toml_str(
        "[mechanical]\ncollapse_paired_lockfiles = false\n",
        Path::new(".diffvet.toml"),
    )
    .expect("valid config");
    let no_collapse_report = engine.analyze_report(&diff, &cfg);
    let cargo_lock_uncollapsed = no_collapse_report
        .file_by_path(Path::new("Cargo.lock"))
        .expect("Cargo.lock");
    assert_eq!(cargo_lock_uncollapsed.lane, ReviewLane::CoreLogic);
    assert_eq!(cargo_lock_uncollapsed.mechanical_reason, None);
}

// ===========================================================================
// 3. Formatting-only and import-only AST classifiers (per-file & per-hunk)
// ===========================================================================

#[test]
fn formatting_only_and_import_only_diffs_are_classified_as_mechanical() {
    let rs_fmt_before = "fn helper(a: i32, b: i32) -> i32 { compute(a, b) }\n";
    let rs_fmt_after = "fn helper(\n    a: i32,\n    b: i32,\n) -> i32 {\n    compute(\n        a,\n        b,\n    )\n}\n";

    let ts_import_before = "import { b } from './b';\nimport { a } from './a';\n\nfunction run() { return a() + b(); }\n";
    let ts_import_after = "import { a } from './a';\nimport { b } from './b';\nimport { c } from './c';\n\nfunction run() { return a() + b(); }\n";

    let py_dedent_before =
        "def check(flag):\n    if flag:\n        x = 1\n        return x\n    return 0\n";
    let py_dedent_after =
        "def check(flag):\n    if flag:\n        x = 1\n    return x\n    return 0\n";

    // Mixed file: import hunk + formatting hunk + logic hunk
    let mixed_before = "\
use std::io;

fn spacer_a() -> i32 { 1 }
fn spacer_b() -> i32 { 2 }
fn spacer_c() -> i32 { 3 }
fn spacer_d() -> i32 { 4 }

fn format_target(a: i32, b: i32) -> i32 {
    combine(a, b)
}

fn spacer_e() -> i32 { 5 }
fn spacer_f() -> i32 { 6 }
fn spacer_g() -> i32 { 7 }
fn spacer_h() -> i32 { 8 }

fn logic_target(x: i32) -> i32 {
    x + 1
}
";
    let mixed_after = "\
use std::fs;
use std::io;

fn spacer_a() -> i32 { 1 }
fn spacer_b() -> i32 { 2 }
fn spacer_c() -> i32 { 3 }
fn spacer_d() -> i32 { 4 }

fn format_target(a: i32, b: i32) -> i32 {
    combine(
        a,
        b,
    )
}

fn spacer_e() -> i32 { 5 }
fn spacer_f() -> i32 { 6 }
fn spacer_g() -> i32 { 7 }
fn spacer_h() -> i32 { 8 }

fn logic_target(x: i32) -> i32 {
    x + 2
}
";

    let diff = DiffSet::new(
        "ast-mechanical",
        None,
        vec![
            file_diff_from_versions("src/fmt_only.rs", Some(rs_fmt_before), rs_fmt_after),
            file_diff_from_versions("web/imports.ts", Some(ts_import_before), ts_import_after),
            file_diff_from_versions("py/dedent_bug.py", Some(py_dedent_before), py_dedent_after),
            file_diff_from_versions("src/mixed.rs", Some(mixed_before), mixed_after),
        ],
    );

    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &Config::default());

    let fmt_file = report
        .file_by_path(Path::new("src/fmt_only.rs"))
        .expect("fmt_only");
    assert_eq!(fmt_file.lane, ReviewLane::Mechanical);
    assert_eq!(
        fmt_file.mechanical_reason,
        Some(MechanicalReason::FormattingOnly)
    );

    let imp_file = report
        .file_by_path(Path::new("web/imports.ts"))
        .expect("imports");
    assert_eq!(imp_file.lane, ReviewLane::Mechanical);
    assert_eq!(
        imp_file.mechanical_reason,
        Some(MechanicalReason::ImportOnly)
    );

    // Python indentation dedent bug MUST NOT collapse to Mechanical!
    let py_file = report
        .file_by_path(Path::new("py/dedent_bug.py"))
        .expect("dedent_bug");
    assert_ne!(py_file.lane, ReviewLane::Mechanical);
    assert_eq!(py_file.mechanical_reason, None);

    // Mixed file has 3 hunks: ImportOnly, FormattingOnly, CoreLogic -> file lane is CoreLogic.
    let mixed = report
        .file_by_path(Path::new("src/mixed.rs"))
        .expect("mixed");
    assert_eq!(mixed.lane, ReviewLane::CoreLogic);
    assert_eq!(mixed.hunks.len(), 3);
    assert_eq!(mixed.hunks[0].lane, ReviewLane::Mechanical);
    assert_eq!(
        mixed.hunks[0].mechanical_reason,
        Some(MechanicalReason::ImportOnly)
    );
    assert_eq!(mixed.hunks[1].lane, ReviewLane::Mechanical);
    assert_eq!(
        mixed.hunks[1].mechanical_reason,
        Some(MechanicalReason::FormattingOnly)
    );
    assert_eq!(mixed.hunks[2].lane, ReviewLane::CoreLogic);
    assert_eq!(mixed.hunks[2].mechanical_reason, None);
}

// ===========================================================================
// 4. Generated files & promotion of mechanical files with active smell findings
// ===========================================================================

#[test]
fn generated_globs_collapse_unless_overridden_by_active_smell_finding() {
    let config = Config::from_toml_str(
        "[mechanical]\ngenerated_globs = [\"**/*.g.cs\", \"**/dist/**\", \"**/*.snap\"]\n",
        Path::new(".diffvet.toml"),
    )
    .expect("valid config");

    let diff = DiffSet::new(
        "generated-and-promotion",
        None,
        vec![
            file_diff_from_versions(
                "src/Models/User.g.cs",
                Some("public partial class User { public int Id { get; set; } }\n"),
                "public partial class User { public int Id { get; set; } public string Name { get; set; } }\n",
            ),
            file_diff_from_versions("tests/__snapshots__/home.snap", Some("old\n"), "new\n"),
            FileDiff::new(
                PathBuf::from("web/dist/app.wasm"),
                None,
                FileStatus::Binary,
                Vec::new(),
            ),
            file_diff_from_versions(
                "src/Generated/Secrets.g.cs",
                Some("public static class Secrets { public const string Key = \"\"; }\n"),
                "public static class Secrets { public const string Key = \"AKIAIOSFODNN7REALKEY\"; }\n",
            ),
            file_diff_from_versions(
                "web/package.json",
                Some("{\n  \"name\": \"web\",\n  \"version\": \"1.0.0\"\n}\n"),
                "{\n  \"name\": \"web\",\n  \"version\": \"1.0.1\"\n}\n",
            ),
            file_diff_from_versions(
                "web/package-lock.json",
                Some("{\"name\": \"web\", \"version\": \"1.0.0\"}\n"),
                "{\"name\": \"web\", \"token\": \"ghp_1234567890abcdef1234567890abcdef1234\"}\n",
            ),
        ],
    );

    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);

    for path in [
        "src/Models/User.g.cs",
        "tests/__snapshots__/home.snap",
        "web/dist/app.wasm",
    ] {
        let file = report.file_by_path(Path::new(path)).expect("file present");
        assert_eq!(
            file.lane,
            ReviewLane::Mechanical,
            "{path} must be Mechanical"
        );
        assert_eq!(
            file.mechanical_reason,
            Some(MechanicalReason::GeneratedFile)
        );
    }

    let promoted_gen = report
        .file_by_path(Path::new("src/Generated/Secrets.g.cs"))
        .expect("Secrets.g.cs");
    assert_eq!(promoted_gen.lane, ReviewLane::Flagged);
    assert_eq!(
        promoted_gen.mechanical_reason,
        Some(MechanicalReason::GeneratedFile)
    );
    assert!(
        promoted_gen
            .flag_reasons
            .contains(&FlagReason::SmellFinding)
    );
    assert!(
        promoted_gen
            .flag_reasons
            .contains(&FlagReason::SecurityTouch)
    );
    assert_eq!(promoted_gen.max_severity, Some(RuleSeverity::Error));
    assert!(
        report
            .findings_for_file(promoted_gen)
            .any(|f| f.rule_id == RuleId::SecEnvOrSecret)
    );

    let promoted_lock = report
        .file_by_path(Path::new("web/package-lock.json"))
        .expect("package-lock.json");
    assert_eq!(promoted_lock.lane, ReviewLane::Flagged);
    assert_eq!(
        promoted_lock.mechanical_reason,
        Some(MechanicalReason::PairedLockfile)
    );
    assert!(
        promoted_lock
            .flag_reasons
            .contains(&FlagReason::SmellFinding)
    );
    assert!(
        promoted_lock
            .flag_reasons
            .contains(&FlagReason::SecurityTouch)
    );
}

// ===========================================================================
// 5. Flagged triggers: Security, Tests, Public API vs. Body-only Core Logic
// ===========================================================================

#[test]
fn flags_security_tests_and_public_api_changes_while_keeping_body_edits_core_logic() {
    // 1. Body-only edit inside a `pub fn` -> CoreLogic (not a public API change!).
    let body_only_before =
        "pub fn compute(x: i32) -> i32 {\n    let step = x + 1;\n    step * 2\n}\n";
    let body_only_after =
        "pub fn compute(x: i32) -> i32 {\n    let step = x + 3;\n    step * 2\n}\n";

    // 2. Signature edit on a `pub fn` -> Flagged(PublicApiChange).
    let sig_change_before = "pub fn compute(x: i32) -> i32 {\n    x + 1\n}\n";
    let sig_change_after = "pub fn compute(x: i64, scale: i64) -> i64 {\n    x + scale\n}\n";

    // 3. Separate-statement TS `export { helper }` -> Flagged(PublicApiChange).
    let ts_export_before = "function helper(x: number): number {\n  return x + 1;\n}\n\nconst a = 1;\nconst b = 2;\nconst c = 3;\nconst d = 4;\nconst e = 5;\n";
    let ts_export_after = "function helper(x: number): number {\n  return x + 1;\n}\n\nconst a = 1;\nconst b = 2;\nconst c = 3;\nconst d = 4;\nconst e = 5;\nexport { helper };\n";

    // 4. Test file substantive edit -> CoreLogic lane / Tests group (not auto-flagged!).
    let test_before = "fn helper() {}\n#[test]\nfn checks_sum() {\n    assert_eq!(1 + 1, 2);\n}\n";
    let test_after = "fn helper() {}\n#[test]\nfn checks_sum() {\n    assert_eq!(1 + 1, 2);\n    assert_eq!(2 + 2, 4);\n}\n";

    // 5. Test file formatting-only edit -> stays Mechanical(FormattingOnly)!
    let test_fmt_before = "#[test]\nfn checks_fmt() { assert_eq!(1, 1); }\n";
    let test_fmt_after = "#[test]\nfn checks_fmt() {\n    assert_eq!(1, 1);\n}\n";

    // 6. Security key file (even with `sec.env-or-secret = "off"`) -> Flagged(SecurityTouch).
    let key_file = file_diff_from_versions("deploy/prod.pem", None, "placeholder-cert-data\n");

    let config = Config::from_toml_str(
        "[rules]\n\"sec.env-or-secret\" = \"off\"\n\"api.visibility-widened\" = \"off\"\n",
        Path::new(".diffvet.toml"),
    )
    .expect("valid config");

    let diff = DiffSet::new(
        "flagged-triggers",
        None,
        vec![
            file_diff_from_versions("src/body_only.rs", Some(body_only_before), body_only_after),
            file_diff_from_versions(
                "src/sig_change.rs",
                Some(sig_change_before),
                sig_change_after,
            ),
            file_diff_from_versions("web/reexport.ts", Some(ts_export_before), ts_export_after),
            file_diff_from_versions("tests/math_test.rs", Some(test_before), test_after),
            file_diff_from_versions("tests/fmt_test.rs", Some(test_fmt_before), test_fmt_after),
            key_file,
        ],
    );

    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);

    let body_only = report
        .file_by_path(Path::new("src/body_only.rs"))
        .expect("body_only");
    assert_eq!(body_only.lane, ReviewLane::CoreLogic);

    let sig_change = report
        .file_by_path(Path::new("src/sig_change.rs"))
        .expect("sig_change");
    assert_eq!(sig_change.lane, ReviewLane::Flagged);
    assert!(
        sig_change
            .flag_reasons
            .contains(&FlagReason::PublicApiChange)
    );

    let ts_export = report
        .file_by_path(Path::new("web/reexport.ts"))
        .expect("reexport.ts");
    assert_eq!(ts_export.lane, ReviewLane::Flagged);
    assert!(
        ts_export
            .flag_reasons
            .contains(&FlagReason::PublicApiChange)
    );

    let test_file = report
        .file_by_path(Path::new("tests/math_test.rs"))
        .expect("math_test");
    assert_eq!(test_file.lane, ReviewLane::CoreLogic);
    assert_eq!(
        report.file_group(test_file),
        diffvet_core::ReviewGroup::Tests
    );
    assert!(
        test_file
            .flag_reasons
            .contains(&FlagReason::TestModification)
    );

    let test_fmt = report
        .file_by_path(Path::new("tests/fmt_test.rs"))
        .expect("fmt_test");
    assert_eq!(test_fmt.lane, ReviewLane::Mechanical);
    assert_eq!(
        test_fmt.mechanical_reason,
        Some(MechanicalReason::FormattingOnly)
    );

    let pem = report
        .file_by_path(Path::new("deploy/prod.pem"))
        .expect("prod.pem");
    assert_eq!(pem.lane, ReviewLane::Flagged);
    assert!(pem.flag_reasons.contains(&FlagReason::SecurityTouch));
}

// ===========================================================================
// 6. Lane priority ordering, module proximity, ReviewBudget & Serialization
// ===========================================================================

#[test]
fn orders_lanes_and_core_logic_by_module_proximity_and_computes_accurate_budget() {
    let diff = DiffSet::new(
        "budget-and-ordering",
        None,
        vec![
            // Mechanical: generated file
            file_diff_from_versions("src/Model.g.cs", Some("a\n"), "a\nb\nc\n"),
            // Core Logic (deliberately scrambled order across modules)
            file_diff_from_versions(
                "src/billing/stripe.rs",
                Some("fn a() { 1 }\n"),
                "fn a() { 2 }\n",
            ),
            file_diff_from_versions(
                "src/auth/token.rs",
                Some("fn a() { 1 }\n"),
                "fn a() { 2 }\n",
            ),
            file_diff_from_versions("src/auth/mod.rs", Some("fn a() { 1 }\n"), "fn a() { 2 }\n"),
            file_diff_from_versions(
                "src/billing/invoice.rs",
                Some("fn a() { 1 }\n"),
                "fn a() { 2 }\n",
            ),
            file_diff_from_versions(
                "src/auth/login.rs",
                Some("fn a() { 1 }\n"),
                "fn a() { 2 }\n",
            ),
            // Flagged (Warn finding: suppression)
            file_diff_from_versions(
                "src/warn_file.rs",
                Some("fn w() {}\n"),
                "#[allow(dead_code)]\nfn w() {}\n",
            ),
            // Flagged (Error finding: .env file)
            file_diff_from_versions(".env", None, "APP_ENV=local\n"),
            // Mechanical: version bump
            file_diff_from_versions(
                "Cargo.toml",
                Some("[package]\nname = \"x\"\nversion = \"0.1.0\"\n"),
                "[package]\nname = \"x\"\nversion = \"0.2.0\"\n",
            ),
        ],
    );

    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &Config::default());

    let ordered_paths: Vec<&str> = report
        .files
        .iter()
        .map(|f| f.path.to_str().unwrap_or(""))
        .collect();

    assert_eq!(
        ordered_paths,
        vec![
            // Flagged: Error before Warn
            ".env",
            "src/warn_file.rs",
            // Core Logic: grouped by directory/module with `mod.rs` first
            "src/auth/mod.rs",
            "src/auth/login.rs",
            "src/auth/token.rs",
            "src/billing/invoice.rs",
            "src/billing/stripe.rs",
            // Mechanical: VersionBump before GeneratedFile
            "Cargo.toml",
            "src/Model.g.cs",
        ]
    );

    // Review queue orders all Flagged hunks -> CoreLogic hunks -> Mechanical hunks.
    let queue_lanes: Vec<ReviewLane> = report
        .review_queue()
        .into_iter()
        .map(|(_, hunk)| hunk.lane)
        .collect();
    assert!(queue_lanes.windows(2).all(|w| w[0] <= w[1]));

    // Verify ReviewBudget invariants.
    let b = &report.budget;
    assert_eq!(b.total_files, 9);
    assert_eq!(b.flagged_files, 2);
    assert_eq!(b.core_logic_files, 5);
    assert_eq!(b.mechanical_files, 2);
    assert_eq!(b.total_hunks, 9);
    assert_eq!(b.flagged_hunks, 2);
    assert_eq!(b.core_logic_hunks, 5);
    assert_eq!(b.mechanical_hunks, 2);
    assert_eq!(b.reviewable_hunks, 7);
    assert_eq!(b.total_loc_delta, b.lines_added + b.lines_removed);
    assert_eq!(
        b.flagged_loc + b.core_logic_loc + b.mechanical_loc,
        b.total_loc_delta
    );
    assert!((b.flagged_pct + b.core_logic_pct + b.mechanical_pct - 100.0).abs() < 1e-6);
    assert!((b.substantive_pct() + b.mechanical_pct - 100.0).abs() < 1e-6);
    assert_eq!(b.error_findings, 1);
    assert_eq!(b.warn_findings, 1);
    assert_eq!(b.total_findings, 2);

    // Ensure AnalysisReport serializes cleanly (for CLI JSON/structured output).
    let serialized = toml::Value::try_from(&report).expect("report should serialize via serde");
    assert!(serialized.get("budget").is_some());
    assert!(serialized.get("files").is_some());
    assert!(serialized.get("findings").is_some());
}

#[test]
fn empty_and_zero_loc_diffs_produce_clean_zero_nan_free_budget() {
    let engine = RuleEngine::with_all_defaults();
    let empty_diff = DiffSet::new("empty", None, Vec::new());
    let empty_report = engine.analyze_report(&empty_diff, &Config::default());
    assert_eq!(empty_report.budget.total_files, 0);
    assert_eq!(empty_report.budget.total_hunks, 0);
    assert_eq!(empty_report.budget.reviewable_hunks, 0);
    assert!((empty_report.budget.mechanical_pct - 0.0).abs() < f64::EPSILON);
    assert!((empty_report.budget.core_logic_pct - 0.0).abs() < f64::EPSILON);
    assert!((empty_report.budget.flagged_pct - 0.0).abs() < f64::EPSILON);

    let binary_diff = DiffSet::new(
        "binary-only",
        None,
        vec![
            FileDiff::new(
                PathBuf::from("web/dist/bundle.wasm"),
                None,
                FileStatus::Binary,
                Vec::new(),
            ),
            FileDiff::new(
                PathBuf::from("assets/logo.png"),
                None,
                FileStatus::Binary,
                Vec::new(),
            ),
        ],
    );
    let binary_report = engine.analyze_report(&binary_diff, &Config::default());
    assert_eq!(binary_report.budget.total_files, 2);
    assert_eq!(binary_report.budget.mechanical_files, 1);
    assert_eq!(binary_report.budget.core_logic_files, 1);
    assert!((binary_report.budget.mechanical_pct - 50.0).abs() < 1e-6);
    assert!((binary_report.budget.core_logic_pct - 50.0).abs() < 1e-6);
}

// ===========================================================================
// 7. Language extensibility: custom LanguageSupport unlocks AST mechanical classifiers
// ===========================================================================

#[test]
fn custom_language_pack_automatically_unlocks_ast_mechanical_and_public_api_lanes() {
    #[derive(Debug)]
    struct CustomDslPack;

    impl LanguageSupport for CustomDslPack {
        fn id(&self) -> &'static str {
            "custom-dsl"
        }

        fn display_name(&self) -> &'static str {
            "Custom DSL"
        }

        fn extensions(&self) -> &'static [&'static str] {
            &["cdsl"]
        }

        fn language(&self) -> Language {
            LanguageRegistry::shared_defaults()
                .expect("defaults")
                .get("rust")
                .expect("rust pack")
                .language()
        }

        fn queries(&self) -> QueryPack {
            LanguageRegistry::shared_defaults()
                .expect("defaults")
                .get("rust")
                .expect("rust pack")
                .queries()
        }
    }

    let mut registry = LanguageRegistry::new();
    registry
        .register(Box::new(CustomDslPack))
        .expect("custom pack registers");

    let diff = DiffSet::new(
        "custom-dsl-lanes",
        None,
        vec![
            file_diff_from_versions(
                "dsl/imports.cdsl",
                Some("use std::io;\nfn run() {}\n"),
                "use std::fs;\nuse std::io;\nfn run() {}\n",
            ),
            file_diff_from_versions(
                "dsl/fmt.cdsl",
                Some("fn run(a: i32, b: i32) { call(a, b); }\n"),
                "fn run(\n    a: i32,\n    b: i32,\n) {\n    call(\n        a,\n        b,\n    );\n}\n",
            ),
            file_diff_from_versions(
                "dsl/api.cdsl",
                Some("pub fn endpoint(x: i32) -> i32 {\n    x + 1\n}\n"),
                "pub fn endpoint(x: i64) -> i64 {\n    x + 1\n}\n",
            ),
        ],
    );

    let engine = RuleEngine::with_all_defaults().with_language_registry(registry);
    let report = engine.analyze_report(&diff, &Config::default());

    assert_eq!(
        report
            .file_by_path(Path::new("dsl/imports.cdsl"))
            .expect("imports")
            .mechanical_reason,
        Some(MechanicalReason::ImportOnly)
    );
    assert_eq!(
        report
            .file_by_path(Path::new("dsl/fmt.cdsl"))
            .expect("fmt")
            .mechanical_reason,
        Some(MechanicalReason::FormattingOnly)
    );
    let api = report.file_by_path(Path::new("dsl/api.cdsl")).expect("api");
    assert_eq!(api.lane, ReviewLane::Flagged);
    assert!(api.flag_reasons.contains(&FlagReason::PublicApiChange));
}

// ===========================================================================
// 8. Performance: full analyze_report on 20-file / ~1,000-LOC diff < 250ms
// ===========================================================================

#[test]
fn full_analyze_report_runs_under_250ms_on_20_file_1000_loc_fixture() {
    let mut files = Vec::with_capacity(20);

    // 4 manifest version bumps + 1 paired lockfile + 2 generated files + 13 polyglot source files
    for idx in 0..4 {
        let before = format!("[package]\nname = \"crate-{idx}\"\nversion = \"0.1.0\"\n");
        let after = format!("[package]\nname = \"crate-{idx}\"\nversion = \"0.2.0\"\n");
        files.push(file_diff_from_versions(
            &format!("crates/c{idx}/Cargo.toml"),
            Some(&before),
            &after,
        ));
    }
    files.push(file_diff_from_versions(
        "Cargo.lock",
        Some("version = \"0.1.0\"\n"),
        "version = \"0.2.0\"\n",
    ));
    for idx in 0..2 {
        let mut before = String::new();
        let mut after = String::new();
        for line in 0..40 {
            let _ = writeln!(before, "public const int Field{line} = {line};");
            let _ = writeln!(after, "public const int Field{line} = {};", line + 1);
        }
        files.push(file_diff_from_versions(
            &format!("src/Gen{idx}.g.cs"),
            Some(&before),
            &after,
        ));
    }
    for idx in 0..13 {
        let mut before = String::from("use std::io;\n\n");
        for f in 0..10 {
            let _ = writeln!(
                before,
                "fn compute_{f}(x: i32) -> i32 {{\n    let a = x + {f};\n    let b = a * 2;\n    b + 1\n}}\n"
            );
        }
        let mut after = before.clone();
        if idx % 3 == 0 {
            after = after.replacen("use std::io;\n", "use std::fs;\nuse std::io;\n", 1);
        } else {
            after = after.replacen("b + 1", "b + 2", 1);
        }
        files.push(file_diff_from_versions(
            &format!("src/mod_{idx}/service.rs"),
            Some(&before),
            &after,
        ));
    }

    let diff = DiffSet::new("perf-20-files", None, files);
    let engine = RuleEngine::with_all_defaults();
    let config = Config::default();

    // Warm lazily initialized registries (shared_defaults) once, matching steady-state runtime.
    let _ = engine.analyze_report(&diff, &config);

    let start = Instant::now();
    let report = engine.analyze_report(&diff, &config);
    let elapsed = start.elapsed();

    // Keep the strict 250ms PRD budget in release builds while allowing debug-build
    // headroom against parallel test and shared CI runner contention.
    let budget_ms: u128 = if cfg!(debug_assertions) { 1_000 } else { 250 };
    assert_eq!(report.budget.total_files, 20);
    assert!(report.budget.mechanical_files >= 7);
    assert!(
        elapsed.as_millis() < budget_ms,
        "expected analyze_report < {budget_ms}ms, got {}ms",
        elapsed.as_millis()
    );
}

// ===========================================================================
// 9. Review regressions: section scoping, unanchored findings, nested imports,
//    export-hunk precision, and C# struct/record body edits
// ===========================================================================

#[test]
fn review_regressions_manifest_sections_and_export_precision() {
    // 1. Non-dependency JSON/TOML keys with version-like / IPv4 / decimal values stay CoreLogic.
    let pkg_before = "{\n  \"name\": \"web\",\n  \"version\": \"1.0.0\",\n  \"config\": {\n    \"host\": \"10.0.0.1\",\n    \"rate\": \"0.05\"\n  }\n}\n";
    let pkg_after = "{\n  \"name\": \"web\",\n  \"version\": \"1.0.0\",\n  \"config\": {\n    \"host\": \"10.0.0.2\",\n    \"rate\": \"0.10\"\n  }\n}\n";
    let py_before = "[tool.coverage.report]\nfail_under = \"80.0\"\n";
    let py_after = "[tool.coverage.report]\nfail_under = \"10.0\"\n";

    // 2. Separate-statement TS `export { helper }` flags the export hunk even when `helper`'s body
    //    AND an unrelated caller hunk are edited in the same diff.
    let ts_before = "function helper(x: number): number {\n  return x + 1;\n}\nconst s1 = 1;\nconst s2 = 2;\nconst s3 = 3;\nconst s4 = 4;\nconst s5 = 5;\nconst s6 = 6;\nconst s7 = 7;\nfunction caller(): number {\n  return helper(1);\n}\nconst s8 = 8;\nconst s9 = 9;\nconst s10 = 10;\nconst s11 = 11;\nconst s12 = 12;\nconst s13 = 13;\nconst s14 = 14;\n";
    let ts_after = "function helper(x: number): number {\n  return x + 2;\n}\nconst s1 = 1;\nconst s2 = 2;\nconst s3 = 3;\nconst s4 = 4;\nconst s5 = 5;\nconst s6 = 6;\nconst s7 = 7;\nfunction caller(): number {\n  return helper(2);\n}\nconst s8 = 8;\nconst s9 = 9;\nconst s10 = 10;\nconst s11 = 11;\nconst s12 = 12;\nconst s13 = 13;\nconst s14 = 14;\nexport { helper };\n";

    // 3. C# `public record` method body edit stays CoreLogic (not PublicApiChange).
    let cs_before = "public record User(int Id)\n{\n    public int Score(int x)\n    {\n        return x + 1;\n    }\n}\n";
    let cs_after = "public record User(int Id)\n{\n    public int Score(int x)\n    {\n        return x + 2;\n    }\n}\n";

    let diff = DiffSet::new(
        "regressions",
        None,
        vec![
            file_diff_from_versions("package.json", Some(pkg_before), pkg_after),
            file_diff_from_versions("pyproject.toml", Some(py_before), py_after),
            file_diff_from_versions("web/reexport.ts", Some(ts_before), ts_after),
            file_diff_from_versions("src/User.cs", Some(cs_before), cs_after),
        ],
    );

    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &Config::default());
    for path in ["package.json", "pyproject.toml", "src/User.cs"] {
        assert_eq!(
            report.file_by_path(Path::new(path)).expect(path).lane,
            ReviewLane::CoreLogic
        );
    }

    let ts = report
        .file_by_path(Path::new("web/reexport.ts"))
        .expect("reexport.ts");
    assert_eq!(ts.lane, ReviewLane::Flagged);
    assert_eq!(ts.hunks.len(), 3);
    assert_eq!(ts.hunks[0].lane, ReviewLane::CoreLogic);
    assert_eq!(ts.hunks[1].lane, ReviewLane::CoreLogic);
    assert_eq!(ts.hunks[2].lane, ReviewLane::Flagged);
    assert!(
        ts.hunks[2]
            .flag_reasons
            .contains(&FlagReason::PublicApiChange)
    );
}

#[test]
fn review_regressions_unanchored_findings_promote_file_and_hunks() {
    let gen_diff = DiffSet::new(
        "unanchored-finding",
        None,
        vec![file_diff_from_versions(
            "src/Model.g.cs",
            Some("public class M { int a = 1; }\n"),
            "public class M { int a = 2; }\n",
        )],
    );
    let unanchored = vec![diffvet_core::Finding {
        rule_id: RuleId::CodeStubOrSleep.into(),
        severity: RuleSeverity::Warn,
        path: PathBuf::from("src/Model.g.cs"),
        line_start: 1,
        line_end: 1,
        title: "File-level finding".to_owned(),
        explanation: "Unanchored file-level finding".to_owned(),
        remediation_hint: "Fix it".to_owned(),
        hunk_id: None,
        analyzer: None,
        category: None,
    }];
    let unanchored_report = diffvet_core::build_analysis_report(
        &gen_diff,
        &Config::default(),
        unanchored,
        None,
        &diffvet_core::HeuristicRegistry::with_builtin_defaults(),
    );
    assert_eq!(unanchored_report.budget.flagged_files, 1);
    assert_eq!(unanchored_report.budget.flagged_hunks, 1);
    assert_eq!(unanchored_report.budget.reviewable_hunks, 1);
    assert_eq!(unanchored_report.budget.mechanical_hunks, 0);
    assert_eq!(unanchored_report.files[0].lane, ReviewLane::Flagged);
    assert_eq!(
        unanchored_report.files[0].hunks[0].lane,
        ReviewLane::Flagged
    );
    assert_eq!(
        unanchored_report.review_queue()[0].1.lane,
        ReviewLane::Flagged
    );
}

// ===========================================================================
// 9. Opt-in comment-only classification, safety invariants & key-order config
// ===========================================================================

#[test]
fn comment_only_hunks_stay_visible_by_default_and_collapse_when_opted_in() {
    let diff = DiffSet::new(
        "comment-only",
        None,
        vec![file_diff_from_versions(
            "src/calc.ts",
            Some("export function add(a: number, b: number) {\n  return a + b;\n}\n"),
            "// Adds two numbers cleanly.\nexport function add(a: number, b: number) {\n  return a + b;\n}\n",
        )],
    );

    let engine = RuleEngine::with_all_defaults();

    // Default (`collapse_comment_only = false`): visible in CoreLogic
    let default_report = engine.analyze_report(&diff, &Config::default());
    let default_file = default_report
        .file_by_path(Path::new("src/calc.ts"))
        .expect("calc.ts");
    assert_eq!(default_file.lane, ReviewLane::CoreLogic);
    assert_eq!(default_file.mechanical_reason, None);
    assert_eq!(default_file.hunks[0].lane, ReviewLane::CoreLogic);
    assert_eq!(default_file.hunks[0].mechanical_reason, None);

    // Opt-in (`collapse_comment_only = true`): collapsed into Mechanical(CommentOnly)
    let opt_in_cfg = Config::from_toml_str(
        "[mechanical]\ncollapse_comment_only = true\n",
        Path::new(".diffvet.toml"),
    )
    .expect("valid config");
    let opt_in_report = engine.analyze_report(&diff, &opt_in_cfg);
    let opt_in_file = opt_in_report
        .file_by_path(Path::new("src/calc.ts"))
        .expect("calc.ts");
    assert_eq!(opt_in_file.lane, ReviewLane::Mechanical);
    assert_eq!(
        opt_in_file.mechanical_reason,
        Some(MechanicalReason::CommentOnly)
    );
    assert_eq!(opt_in_file.hunks[0].lane, ReviewLane::Mechanical);
    assert_eq!(
        opt_in_file.hunks[0].mechanical_reason,
        Some(MechanicalReason::CommentOnly)
    );
    assert_eq!(MechanicalReason::CommentOnly.as_str(), "comments only");
}

fn assert_comment_only_smell_promoted(
    report: &diffvet_core::AnalysisReport,
    file: &diffvet_core::FileAnalysis,
    expected_rule: RuleId,
    expect_security_touch: bool,
) {
    assert_eq!(file.lane, ReviewLane::Flagged);
    assert!(file.flag_reasons.contains(&FlagReason::SmellFinding));
    if expect_security_touch {
        assert!(file.flag_reasons.contains(&FlagReason::SecurityTouch));
    }
    assert_eq!(
        file.hunks[0].mechanical_reason,
        Some(MechanicalReason::CommentOnly)
    );
    assert!(
        report
            .findings_for_file(file)
            .any(|f| f.rule_id == expected_rule),
        "expected {expected_rule} finding on comment-only hunk in {}",
        file.path.display()
    );
}

#[test]
fn comment_only_smell_safety_invariant_promotes_suppressions_todos_and_secrets_to_flagged() {
    let stub_comment = concat!(
        "// TO",
        "DO: enforce signature validation before release\nfn check() -> bool {\n    true\n}\n"
    );
    let secret_comment = concat!(
        "# AKIA",
        "9X4B7M2Q8W5Z3P1N\ndef connect():\n    return True\n"
    );
    let diff = DiffSet::new(
        "comment-smells",
        None,
        vec![
            file_diff_from_versions(
                "src/clean.ts",
                Some("export function ok() {\n  return 1;\n}\n"),
                "// Plain documentation note.\nexport function ok() {\n  return 1;\n}\n",
            ),
            file_diff_from_versions(
                "src/suppress.ts",
                Some("export function run(x: any) {\n  return x;\n}\n"),
                "// eslint-disable-next-line @typescript-eslint/no-explicit-any\nexport function run(x: any) {\n  return x;\n}\n",
            ),
            file_diff_from_versions(
                "src/todo.rs",
                Some("fn check() -> bool {\n    true\n}\n"),
                stub_comment,
            ),
            file_diff_from_versions(
                "src/secret.py",
                Some("def connect():\n    return True\n"),
                secret_comment,
            ),
        ],
    );

    let cfg = Config::from_toml_str(
        "[mechanical]\ncollapse_comment_only = true\n",
        Path::new(".diffvet.toml"),
    )
    .expect("valid config");
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &cfg);

    let clean = report
        .file_by_path(Path::new("src/clean.ts"))
        .expect("clean.ts");
    assert_eq!(clean.lane, ReviewLane::Mechanical);
    assert_eq!(clean.mechanical_reason, Some(MechanicalReason::CommentOnly));

    assert_comment_only_smell_promoted(
        &report,
        report
            .file_by_path(Path::new("src/suppress.ts"))
            .expect("suppress.ts"),
        RuleId::LintSuppressionAdded,
        false,
    );
    assert_comment_only_smell_promoted(
        &report,
        report
            .file_by_path(Path::new("src/todo.rs"))
            .expect("todo.rs"),
        RuleId::CodeStubOrSleep,
        false,
    );
    assert_comment_only_smell_promoted(
        &report,
        report
            .file_by_path(Path::new("src/secret.py"))
            .expect("secret.py"),
        RuleId::SecEnvOrSecret,
        true,
    );
}

#[test]
fn expanded_formatting_equivalence_and_opt_in_key_order_work_end_to_end() {
    let diff = DiffSet::new(
        "expanded-fmt",
        None,
        vec![
            // Combined TS formatter churn: optional braces + semicolons + quotes + redundant parens
            file_diff_from_versions(
                "web/format.ts",
                Some(
                    "export function run(ok: boolean, a: number, b: number) {\n  if (ok) return ((a * b) + 1);\n  return 'done';\n}\n",
                ),
                "export function run(ok: boolean, a: number, b: number) {\n  if (ok) {\n    return a * b + 1\n  }\n  return \"done\"\n}\n",
            ),
            // JSON key reordering
            file_diff_from_versions(
                "config/settings.json",
                Some("{\n  \"z\": 1,\n  \"a\": 2\n}\n"),
                "{\n  \"a\": 2,\n  \"z\": 1\n}\n",
            ),
            // JSON array reordering (always semantic!)
            file_diff_from_versions(
                "config/order.json",
                Some("{\n  \"steps\": [\"first\", \"second\"]\n}\n"),
                "{\n  \"steps\": [\"second\", \"first\"]\n}\n",
            ),
        ],
    );

    let engine = RuleEngine::with_all_defaults();

    // Default config: TS formatter churn is Mechanical, JSON key reorder is CoreLogic
    let default_report = engine.analyze_report(&diff, &Config::default());
    let ts = default_report
        .file_by_path(Path::new("web/format.ts"))
        .expect("format.ts");
    assert_eq!(ts.lane, ReviewLane::Mechanical);
    assert_eq!(ts.mechanical_reason, Some(MechanicalReason::FormattingOnly));

    let json_keys_default = default_report
        .file_by_path(Path::new("config/settings.json"))
        .expect("settings.json");
    assert_eq!(json_keys_default.lane, ReviewLane::CoreLogic);

    // Opt-in key order config: JSON key reorder becomes Mechanical(FormattingOnly),
    // while JSON array reorder stays CoreLogic!
    let key_order_cfg = Config::from_toml_str(
        "[mechanical]\nignore_structured_data_key_order = true\n",
        Path::new(".diffvet.toml"),
    )
    .expect("valid config");
    let key_order_report = engine.analyze_report(&diff, &key_order_cfg);

    let json_keys_opt_in = key_order_report
        .file_by_path(Path::new("config/settings.json"))
        .expect("settings.json");
    assert_eq!(json_keys_opt_in.lane, ReviewLane::Mechanical);
    assert_eq!(
        json_keys_opt_in.mechanical_reason,
        Some(MechanicalReason::FormattingOnly)
    );

    let json_arr_opt_in = key_order_report
        .file_by_path(Path::new("config/order.json"))
        .expect("order.json");
    assert_eq!(json_arr_opt_in.lane, ReviewLane::CoreLogic);
    assert_eq!(json_arr_opt_in.mechanical_reason, None);
}

// ===========================================================================
// 11. Dedicated Tests review group (Issue #103)
// ===========================================================================

fn build_tests_group_clean_test_files() -> Vec<FileDiff> {
    vec![
        file_diff_from_versions(
            "tests/math_test.rs",
            Some("#[test]\nfn adds() {\n    assert_eq!(1 + 1, 2);\n}\n"),
            "#[test]\nfn adds() {\n    assert_eq!(1 + 1, 2);\n    assert_eq!(2 + 3, 5);\n}\n",
        ),
        file_diff_from_versions(
            "src/OrderServiceTests.cs",
            Some(
                "public class OrderServiceTests {\n    [Fact]\n    public void Sums() { Assert.Equal(2, 1 + 1); }\n}\n",
            ),
            "public class OrderServiceTests {\n    [Fact]\n    public void Sums() { Assert.Equal(2, 1 + 1); Assert.Equal(4, 2 + 2); }\n}\n",
        ),
        file_diff_from_versions(
            "web/App.spec.tsx",
            Some("test('renders', () => {\n  expect(1).toBe(1);\n});\n"),
            "test('renders', () => {\n  expect(1).toBe(1);\n  expect(2).toBe(2);\n});\n",
        ),
        file_diff_from_versions(
            "pkg/handler_test.go",
            Some(
                "package pkg\nimport \"testing\"\nfunc TestAdd(t *testing.T) {\n\tif 1+1 != 2 { t.Fail() }\n}\n",
            ),
            "package pkg\nimport \"testing\"\nfunc TestAdd(t *testing.T) {\n\tif 1+1 != 2 { t.Fail() }\n\tif 2+2 != 4 { t.Fail() }\n}\n",
        ),
        file_diff_from_versions(
            "app/test_billing.py",
            Some("def test_bill():\n    assert 1 + 1 == 2\n"),
            "def test_bill():\n    assert 1 + 1 == 2\n    assert 2 + 2 == 4\n",
        ),
        FileDiff::new(
            PathBuf::from("tests/empty_new_test.rs"),
            None,
            FileStatus::Added,
            Vec::new(),
        ),
    ]
}

fn build_tests_group_inline_and_mixed_files() -> Vec<FileDiff> {
    let mut mech_plus_inline_before = String::from("use std::io;\n\n");
    let mut mech_plus_inline_after = String::from("use std::fmt;\nuse std::io;\n\n");
    let mut mixed_sep_before = String::from("fn calc(x: i32) -> i32 {\n    x + 1\n}\n");
    let mut mixed_sep_after = String::from("fn calc(x: i32) -> i32 {\n    x + 2\n}\n");
    for i in 0..10 {
        let _ = writeln!(mech_plus_inline_before, "fn pad_{i}() -> i32 {{ {i} }}");
        let _ = writeln!(mech_plus_inline_after, "fn pad_{i}() -> i32 {{ {i} }}");
        let _ = writeln!(mixed_sep_before, "fn spacer_{i}() -> i32 {{ {i} }}");
        let _ = writeln!(mixed_sep_after, "fn spacer_{i}() -> i32 {{ {i} }}");
    }
    mech_plus_inline_before.push_str(
        "\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn ok() { assert_eq!(1, 1); }\n}\n",
    );
    mech_plus_inline_after.push_str(
        "\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn ok() { assert_eq!(1, 1); assert_eq!(2, 2); }\n}\n",
    );
    mixed_sep_before.push_str(
        "\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { assert_eq!(super::calc(1), 2); }\n}\n",
    );
    mixed_sep_after.push_str(
        "\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { assert_eq!(super::calc(1), 3); }\n}\n",
    );

    vec![
        file_diff_from_versions(
            "src/inline_existing.rs",
            Some(
                "fn helper(x: i32) -> i32 {\n    x + 1\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn checks_helper() {\n        assert_eq!(super::helper(1), 2);\n    }\n}\n",
            ),
            "fn helper(x: i32) -> i32 {\n    x + 1\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn checks_helper() {\n        assert_eq!(super::helper(1), 2);\n        assert_eq!(super::helper(2), 3);\n    }\n}\n",
        ),
        file_diff_from_versions(
            "src/inline_new.rs",
            Some("fn double(x: i32) -> i32 {\n    x * 2\n}\n"),
            "fn double(x: i32) -> i32 {\n    x * 2\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn doubles() {\n        assert_eq!(super::double(3), 6);\n    }\n}\n",
        ),
        file_diff_from_versions(
            "src/mech_plus_inline.rs",
            Some(&mech_plus_inline_before),
            &mech_plus_inline_after,
        ),
        file_diff_from_versions(
            "src/math.zig",
            Some(
                "const std = @import(\"std\");\nfn add(a: i32, b: i32) i32 {\n    return a + b;\n}\n\ntest \"adds\" {\n    try std.testing.expectEqual(@as(i32, 3), add(1, 2));\n}\n",
            ),
            "const std = @import(\"std\");\nfn add(a: i32, b: i32) i32 {\n    return a + b;\n}\n\ntest \"adds\" {\n    try std.testing.expectEqual(@as(i32, 3), add(1, 2));\n    try std.testing.expectEqual(@as(i32, 7), add(3, 4));\n}\n",
        ),
        file_diff_from_versions(
            "src/mixed_sep.rs",
            Some(&mixed_sep_before),
            &mixed_sep_after,
        ),
        file_diff_from_versions(
            "src/mixed_same_hunk.rs",
            Some(
                "fn prod() -> i32 {\n    1\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { assert_eq!(super::prod(), 1); }\n}\n",
            ),
            "fn prod() -> i32 {\n    2\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { assert_eq!(super::prod(), 2); }\n}\n",
        ),
    ]
}

fn build_tests_group_flagged_and_mechanical_files() -> Vec<FileDiff> {
    let synthetic_skip = concat!(
        "#[test]\n#[",
        "ignore]\nfn runs() {\n    assert_eq!(1, 1);\n}\n"
    );
    let synthetic_aws_key = concat!(
        "#[test]\nfn t() {\n    let k = \"",
        "AKIA",
        "IOSFODNN7REALKEY\";\n    assert!(!k.is_empty());\n}\n"
    );
    vec![
        file_diff_from_versions("tests/__snapshots__/card.snap", Some("a\n"), "b\n"),
        file_diff_from_versions(
            "tests/fmt_only_test.rs",
            Some("#[test]\nfn fmt_only() { assert_eq!(1, 1); }\n"),
            "#[test]\nfn fmt_only() {\n    assert_eq!(1, 1);\n}\n",
        ),
        file_diff_from_versions(
            "tests/import_only_test.rs",
            Some("use std::io;\n#[test]\nfn imp() { assert_eq!(1, 1); }\n"),
            "use std::fs;\nuse std::io;\n#[test]\nfn imp() { assert_eq!(1, 1); }\n",
        ),
        file_diff_from_versions(
            "tests/dropped_test.rs",
            Some("#[test]\nfn verifies() {\n    assert_eq!(1, 1);\n    assert_eq!(2, 2);\n}\n"),
            "#[test]\nfn verifies() {\n    let _ = 1 + 1;\n}\n",
        ),
        file_diff_from_versions(
            "tests/skipped_test.rs",
            Some("#[test]\nfn runs() {\n    assert_eq!(1, 1);\n}\n"),
            synthetic_skip,
        ),
        file_diff_from_versions(
            "tests/secret_test.rs",
            Some("#[test]\nfn t() { assert_eq!(1, 1); }\n"),
            synthetic_aws_key,
        ),
        file_diff_from_versions("tests/fixture.pem", None, "placeholder-key\n"),
    ]
}

#[test]
fn routes_clean_test_files_and_inline_test_only_files_to_tests_group() {
    use diffvet_core::ReviewGroup;

    let mut files = build_tests_group_clean_test_files();
    files.extend(build_tests_group_inline_and_mixed_files());
    let diff = DiffSet::new("issue-103-tests-clean-and-inline", None, files);
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &Config::default());

    for path in [
        "tests/math_test.rs",
        "src/OrderServiceTests.cs",
        "web/App.spec.tsx",
        "pkg/handler_test.go",
        "app/test_billing.py",
        "src/inline_existing.rs",
        "src/inline_new.rs",
        "src/mech_plus_inline.rs",
        "src/math.zig",
        "tests/empty_new_test.rs",
    ] {
        let file = report.file_by_path(Path::new(path)).expect(path);
        assert_eq!(file.lane, ReviewLane::CoreLogic, "{path} 1.x SemVer lane");
        assert_eq!(report.file_group(file), ReviewGroup::Tests, "{path} group");
    }

    let mech_inline = report
        .file_by_path(Path::new("src/mech_plus_inline.rs"))
        .expect("mech_plus_inline.rs");
    assert_eq!(
        report.hunk_group(&mech_inline.hunks[0]),
        ReviewGroup::Mechanical
    );
    assert_eq!(report.hunk_group(&mech_inline.hunks[1]), ReviewGroup::Tests);

    let mixed_sep = report
        .file_by_path(Path::new("src/mixed_sep.rs"))
        .expect("mixed_sep.rs");
    assert_eq!(report.file_group(mixed_sep), ReviewGroup::CoreLogic);
    assert_eq!(
        report.hunk_group(&mixed_sep.hunks[0]),
        ReviewGroup::CoreLogic
    );
    assert_eq!(report.hunk_group(&mixed_sep.hunks[1]), ReviewGroup::Tests);

    let mixed_same = report
        .file_by_path(Path::new("src/mixed_same_hunk.rs"))
        .expect("mixed_same_hunk.rs");
    assert_eq!(report.file_group(mixed_same), ReviewGroup::CoreLogic);
    assert_eq!(
        report.hunk_group(&mixed_same.hunks[0]),
        ReviewGroup::CoreLogic
    );
}

#[test]
fn tests_group_preserves_flag_promotion_mechanical_stay_and_ordering_summary() {
    use diffvet_core::ReviewGroup;

    let config = Config::from_toml_str(
        "[mechanical]\ngenerated_globs = [\"**/*.snap\"]\n",
        Path::new(".diffvet.toml"),
    )
    .expect("valid config");
    let mut files = build_tests_group_flagged_and_mechanical_files();
    files.extend(build_tests_group_clean_test_files());
    files.extend(build_tests_group_inline_and_mixed_files());
    let diff = DiffSet::new("issue-103-tests-invariants", None, files);
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);

    for path in [
        "tests/dropped_test.rs",
        "tests/skipped_test.rs",
        "tests/secret_test.rs",
        "tests/fixture.pem",
    ] {
        let file = report.file_by_path(Path::new(path)).expect(path);
        assert_eq!(file.lane, ReviewLane::Flagged, "{path} must be Flagged");
        assert_eq!(report.file_group(file), ReviewGroup::Flagged);
    }
    for path in [
        "tests/fmt_only_test.rs",
        "tests/import_only_test.rs",
        "tests/__snapshots__/card.snap",
    ] {
        let file = report.file_by_path(Path::new(path)).expect(path);
        assert_eq!(
            file.lane,
            ReviewLane::Mechanical,
            "{path} must stay Mechanical"
        );
        assert_eq!(report.file_group(file), ReviewGroup::Mechanical);
    }

    let file_groups: Vec<ReviewGroup> = report.files.iter().map(|f| report.file_group(f)).collect();
    assert!(file_groups.windows(2).all(|w| w[0] <= w[1]));
    let queue_groups: Vec<ReviewGroup> = report
        .review_queue()
        .into_iter()
        .map(|(_, h)| report.hunk_group(h))
        .collect();
    assert!(queue_groups.windows(2).all(|w| w[0] <= w[1]));

    let summary = report.group_summary();
    assert_eq!(
        (
            summary.flagged.files,
            summary.core_logic.files,
            summary.tests.files,
            summary.mechanical.files
        ),
        (4, 2, 10, 3)
    );
    assert_eq!(report.files_in_group(ReviewGroup::Tests).count(), 10);
    assert_eq!(
        summary.core_logic.files + summary.tests.files,
        report.budget.core_logic_files
    );
    assert_eq!(
        summary.flagged.hunks
            + summary.core_logic.hunks
            + summary.tests.hunks
            + summary.mechanical.hunks,
        report.budget.total_hunks
    );
}
