//! TUI integration tests verifying `[languages.overrides]` and `#!` shebang detection
//! apply to syntax highlighting and `e` enclosing-symbol context expansion in `diffvet review`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use diffvet_core::{Config, DiffLine, DiffLineKind, FileDiff, FileStatus, Hunk, HunkId};
use diffvet_langs::HighlightKind;
use diffvet_tui::{
    ContextExpansionOutcome, build_file_highlights_with_languages,
    next_hunk_context_expansion_with_languages,
};

fn build_single_hunk_file(
    path: &str,
    full_source: Option<&str>,
    hunk_lines: &[(DiffLineKind, Option<u32>, Option<u32>, &str)],
) -> FileDiff {
    let lines: Vec<DiffLine> = hunk_lines
        .iter()
        .map(|&(kind, old_line_no, new_line_no, content)| DiffLine {
            kind,
            old_line_no,
            new_line_no,
            content: content.to_owned(),
        })
        .collect();
    let new_start = lines.iter().find_map(|l| l.new_line_no).unwrap_or(1);
    let new_count =
        u32::try_from(lines.iter().filter(|l| l.new_line_no.is_some()).count()).unwrap_or(u32::MAX);
    let old_start = lines.iter().find_map(|l| l.old_line_no).unwrap_or(0);
    let old_count =
        u32::try_from(lines.iter().filter(|l| l.old_line_no.is_some()).count()).unwrap_or(u32::MAX);

    let hunk = Hunk {
        id: HunkId::compute(
            Path::new(path),
            old_start,
            old_count,
            new_start,
            new_count,
            &lines,
        ),
        header: format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@"),
        section_header: None,
        old_start,
        old_count,
        new_start,
        new_count,
        lines,
    };

    FileDiff::new(PathBuf::from(path), None, FileStatus::Modified, vec![hunk]).with_contents(
        full_source.map(|s| s.as_bytes().to_vec()),
        full_source.map(|s| s.as_bytes().to_vec()),
    )
}

#[test]
fn language_overrides_enable_tui_highlighting_and_symbol_context_expansion() {
    let config = Config::from_toml_str(
        r#"
[languages.overrides]
"scripts/*.job" = "python"
"#,
        Path::new(".diffvet.toml"),
    )
    .unwrap();

    let source = "\
# Nightly batch job
class BatchJob:
    def run(self, count: int) -> int:
        base = 10
        total = count + base
        return total
";
    let file = build_single_hunk_file(
        "scripts/nightly.job",
        Some(source),
        &[(
            DiffLineKind::Added,
            None,
            Some(5),
            "        total = count + base",
        )],
    );

    let highlights =
        build_file_highlights_with_languages(&file, &HashMap::new(), &config.languages);
    assert!(
        highlights.is_active(),
        "overridden .job file should activate Python syntax highlighting"
    );
    let spans = highlights.for_diff_line(0, 0, DiffLineKind::Added, None, Some(5));
    assert!(
        spans.iter().any(|s| s.kind == HighlightKind::Operator),
        "expected operator highlight on `count + base`, got {spans:?}"
    );

    // Enclosing-symbol expansion (`e`) resolves `fn run` then `type BatchJob`.
    let step1 =
        next_hunk_context_expansion_with_languages(&file, 0, Some(5), None, &config.languages);
    let exp1 = match step1 {
        ContextExpansionOutcome::Expanded(exp) => exp,
        other => panic!("expected function-scope expansion, got {other:?}"),
    };
    assert!(
        exp1.label.contains("fn run"),
        "expected enclosing function `run`, got `{}`",
        exp1.label
    );

    let step2 = next_hunk_context_expansion_with_languages(
        &file,
        0,
        Some(5),
        Some(&exp1),
        &config.languages,
    );
    let exp2 = match step2 {
        ContextExpansionOutcome::Expanded(exp) => exp,
        other => panic!("expected class-scope expansion, got {other:?}"),
    };
    assert!(
        exp2.label.contains("type BatchJob"),
        "expected enclosing type `BatchJob`, got `{}`",
        exp2.label
    );
}

#[test]
fn extensionless_shebang_scripts_highlight_in_full_and_patch_only_modes_and_expand_symbols() {
    let config = Config::default();

    let source = "\
#!/usr/bin/env python3
def deploy(env: str) -> str:
    prefix = \"ok:\"
    return prefix + env
";
    let full_file = build_single_hunk_file(
        "bin/deploy",
        Some(source),
        &[(
            DiffLineKind::Added,
            None,
            Some(4),
            "    return prefix + env",
        )],
    );

    let highlights =
        build_file_highlights_with_languages(&full_file, &HashMap::new(), &config.languages);
    assert!(
        highlights.is_active(),
        "extensionless python shebang script should activate syntax highlighting"
    );
    let spans = highlights.for_diff_line(0, 0, DiffLineKind::Added, None, Some(4));
    assert!(
        spans.iter().any(|s| s.kind == HighlightKind::Keyword),
        "expected `return` keyword highlight on line 4, got {spans:?}"
    );

    let step =
        next_hunk_context_expansion_with_languages(&full_file, 0, Some(4), None, &config.languages);
    match step {
        ContextExpansionOutcome::Expanded(exp) => {
            assert!(
                exp.label.contains("fn deploy"),
                "expected enclosing function `deploy`, got `{}`",
                exp.label
            );
        }
        other => panic!("expected symbol expansion on shebang script, got {other:?}"),
    }

    // Patch-only diff (no full before/after buffers) starting at line 1 with `#!/usr/bin/env node`
    let patch_only = build_single_hunk_file(
        "bin/cli",
        None,
        &[
            (DiffLineKind::Added, None, Some(1), "#!/usr/bin/env node"),
            (
                DiffLineKind::Added,
                None,
                Some(2),
                "export function main() { return 42; }",
            ),
        ],
    );
    let patch_highlights =
        build_file_highlights_with_languages(&patch_only, &HashMap::new(), &config.languages);
    assert!(
        patch_highlights.is_active(),
        "patch-only extensionless node script should detect shebang and highlight"
    );
    let line2_spans = patch_highlights.for_diff_line(0, 1, DiffLineKind::Added, None, Some(2));
    assert!(
        line2_spans.iter().any(|s| s.kind == HighlightKind::Keyword),
        "expected keyword highlight in patch-only node script, got {line2_spans:?}"
    );
}
