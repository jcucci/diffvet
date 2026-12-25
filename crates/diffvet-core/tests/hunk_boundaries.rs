//! Data-driven regression and tracked-issue test suite for hunk boundary alignment.
//!
//! Automatically executes every fixture under `tests/fixtures/hunk_boundaries/<case>/` through
//! real `git diff` + `RuleEngine::with_all_defaults()` + `apply_slider_shifts`:
//! - `status = "fixed"` cases are hard regression assertions.
//! - `status = "known_bad"` cases verify tracked failure reproduction and fail with a promotion
//!   prompt as soon as a fix resolves them.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use diffvet_core::{
    Config, DiffAlgorithm, DiffLineKind, DiffSet, FileStatus, HunkAnalysis, RuleEngine,
    apply_slider_shifts, parse_unified_diff,
};
use serde::Deserialize;

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Deserialize)]
struct FixtureMeta {
    #[serde(default)]
    description: String,
    #[serde(default = "default_status")]
    status: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    algorithm: Option<String>,
    #[serde(default)]
    file_name: Option<String>,
    #[serde(default)]
    expected_first_changed_contains: Option<String>,
}

fn default_status() -> String {
    "fixed".to_owned()
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Result<Self, String> {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "diffvet-hunk-boundary-{prefix}-{}-{id}",
            std::process::id()
        ));
        if path.exists() {
            fs::remove_dir_all(&path)
                .map_err(|e| format!("cleanup stale temp dir `{}`: {e}", path.display()))?;
        }
        fs::create_dir_all(&path)
            .map_err(|e| format!("create temp dir `{}`: {e}", path.display()))?;
        Ok(Self { path })
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn parse_algorithm(raw: Option<&str>) -> Result<DiffAlgorithm, String> {
    match raw.unwrap_or("histogram") {
        "histogram" => Ok(DiffAlgorithm::Histogram),
        "patience" => Ok(DiffAlgorithm::Patience),
        "myers" => Ok(DiffAlgorithm::Myers),
        other => Err(format!(
            "unsupported algorithm `{other}` in hunk boundary fixture"
        )),
    }
}

fn diff_before_after(
    file_name: &str,
    before: &str,
    after: &str,
    algorithm: DiffAlgorithm,
) -> Result<DiffSet, String> {
    let temp = TempDir::new("fixture")?;
    let before_path = temp.path.join("before.tmp");
    let after_path = temp.path.join("after.tmp");
    fs::write(&before_path, before).map_err(|e| format!("write before: {e}"))?;
    fs::write(&after_path, after).map_err(|e| format!("write after: {e}"))?;

    let output = Command::new("git")
        .args([
            "-c",
            "color.ui=never",
            "diff",
            "--no-index",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--indent-heuristic",
            algorithm.as_git_flag(),
            "--",
        ])
        .arg(&before_path)
        .arg(&after_path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("invoke git diff --no-index: {e}"))?;

    let code = output.status.code().unwrap_or(2);
    if code > 1 {
        return Err(format!(
            "git diff --no-index failed (exit {code}): {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    let mut files =
        parse_unified_diff(&output.stdout).map_err(|e| format!("parse unified diff: {e}"))?;
    if files.len() != 1 {
        return Err(format!(
            "fixture `{file_name}` produced {} file diffs (expected 1)",
            files.len()
        ));
    }
    let file = &mut files[0];
    file.path = PathBuf::from(file_name);
    file.old_path = None;
    file.status = FileStatus::Modified;
    file.set_contents(
        Some(before.as_bytes().to_vec()),
        Some(after.as_bytes().to_vec()),
    );
    Ok(DiffSet::new("fixture", None, files))
}

fn find_before_after(case_dir: &Path) -> Result<(PathBuf, PathBuf, String), String> {
    let mut before = None;
    let mut after = None;
    for entry in fs::read_dir(case_dir)
        .map_err(|e| format!("read fixture case dir `{}`: {e}", case_dir.display()))?
    {
        let path = entry.map_err(|e| format!("dir entry: {e}"))?.path();
        if !path.is_file() {
            continue;
        }
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("txt")
            .to_owned();
        if stem == "before" {
            before = Some((path, ext));
        } else if stem == "after" {
            after = Some(path);
        }
    }
    match (before, after) {
        (Some((before_path, ext)), Some(after_path)) => Ok((before_path, after_path, ext)),
        _ => Err(format!(
            "fixture `{}` must contain before.<ext> and after.<ext>",
            case_dir.display()
        )),
    }
}

fn starts_with_closing_delimiter(line: &str) -> bool {
    matches!(line.trim().bytes().next(), Some(b'}' | b')' | b']'))
}

enum FixtureStatusKind {
    Fixed,
    KnownBad,
}

fn verify_fixture_case(
    case_dir: &Path,
    engine: &RuleEngine,
    config: &Config,
) -> Result<FixtureStatusKind, String> {
    let name = case_dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("non-UTF8 fixture dir `{}`", case_dir.display()))?;
    let meta_path = case_dir.join("case.toml");
    let meta_text = fs::read_to_string(&meta_path)
        .map_err(|e| format!("read `{}`: {e}", meta_path.display()))?;
    let meta: FixtureMeta =
        toml::from_str(&meta_text).map_err(|e| format!("parse `{}`: {e}", meta_path.display()))?;

    let (before_path, after_path, ext) = find_before_after(case_dir)?;
    let before = fs::read_to_string(&before_path)
        .map_err(|e| format!("read `{}`: {e}", before_path.display()))?;
    let after = fs::read_to_string(&after_path)
        .map_err(|e| format!("read `{}`: {e}", after_path.display()))?;
    let file_name = meta
        .file_name
        .clone()
        .unwrap_or_else(|| format!("sample.{ext}"));
    let algorithm = parse_algorithm(meta.algorithm.as_deref())?;

    let diff = diff_before_after(&file_name, &before, &after, algorithm)?;
    let report = engine.analyze_report(&diff, config);
    let file = &diff.files[0];
    let file_analysis = report
        .files
        .iter()
        .find(|f| f.path == file.path)
        .ok_or_else(|| format!("missing file analysis for `{name}`"))?;

    if file.hunks.is_empty() {
        return Err(format!("fixture `{name}` produced zero diff hunks"));
    }

    let mut ungrouped_closing_starts = Vec::new();
    let mut first_hunk_first_changed: Option<String> = None;

    for (hunk_idx, hunk) in file.hunks.iter().enumerate() {
        let ha: Option<&HunkAnalysis> = file_analysis
            .hunks
            .iter()
            .find(|h| h.hunk_index == hunk_idx)
            .or_else(|| file_analysis.hunks.get(hunk_idx));
        let shifts = ha.map_or(&[][..], |h| h.slider_shifts.as_slice());
        let grouped = ha.and_then(|h| h.grouped_with_hunk_index);
        let refined = apply_slider_shifts(hunk, shifts);

        let first_changed = refined
            .iter()
            .find(|l| l.kind != DiffLineKind::Context && !l.content.trim().is_empty())
            .map(|l| l.content.clone());

        if hunk_idx == 0 {
            first_hunk_first_changed.clone_from(&first_changed);
        }

        if grouped.is_none() {
            if let Some(line) = first_changed {
                if starts_with_closing_delimiter(&line) {
                    ungrouped_closing_starts.push((hunk_idx, line));
                }
            }
        }
    }

    let mut clean = ungrouped_closing_starts.is_empty();
    if let Some(expected) = &meta.expected_first_changed_contains {
        if !first_hunk_first_changed
            .as_deref()
            .is_some_and(|l| l.contains(expected.as_str()))
        {
            clean = false;
        }
    }

    match meta.status.as_str() {
        "fixed" => {
            if !clean {
                return Err(format!(
                    "REGRESSION in fixed fixture `{name}` (category={}, description={}): \
                     ungrouped_closing_starts={ungrouped_closing_starts:?}, \
                     first_hunk_first_changed={first_hunk_first_changed:?}, \
                     expected_first_changed_contains={:?}",
                    meta.category, meta.description, meta.expected_first_changed_contains
                ));
            }
            Ok(FixtureStatusKind::Fixed)
        }
        "known_bad" => {
            if clean {
                return Err(format!(
                    "Fixture `{name}` is now fixed! Promote `status = \"fixed\"` in {} to lock in the regression test.",
                    meta_path.display()
                ));
            }
            Ok(FixtureStatusKind::KnownBad)
        }
        other => Err(format!(
            "invalid status `{other}` in {} (expected `fixed` or `known_bad`)",
            meta_path.display()
        )),
    }
}

#[test]
fn hunk_boundary_fixtures_match_expected_status() -> Result<(), String> {
    let fixtures_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("hunk_boundaries");

    let mut case_dirs: Vec<PathBuf> = fs::read_dir(&fixtures_root)
        .map_err(|e| format!("read fixtures root `{}`: {e}", fixtures_root.display()))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("read fixture entry: {e}"))?
        .into_iter()
        .filter(|p| p.is_dir() && p.join("case.toml").exists())
        .collect();
    case_dirs.sort();
    if case_dirs.is_empty() {
        return Err(format!(
            "expected at least one fixture under {}",
            fixtures_root.display()
        ));
    }

    let engine = RuleEngine::with_all_defaults();
    let config = Config::default();
    let mut fixed_count = 0usize;
    let mut known_bad_count = 0usize;

    for case_dir in case_dirs {
        match verify_fixture_case(&case_dir, &engine, &config)? {
            FixtureStatusKind::Fixed => fixed_count += 1,
            FixtureStatusKind::KnownBad => known_bad_count += 1,
        }
    }

    assert!(
        fixed_count >= 2,
        "expected regression-locked fixed fixtures"
    );
    assert!(known_bad_count >= 1, "expected tracked known_bad fixtures");
    Ok(())
}
