//! Binary entrypoint for `diffvet`.

mod analyzer_cli;
mod cli;
mod languages;
mod report;

use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use clap::Parser;
use diffvet_core::{
    Checkpoint, CheckpointDelta, CheckpointStore, CliOverrides, CommitRange, Config,
    ConfigLoadOptions, DeliveryOptions, DiffAlgorithm, DiffSet, DiffSource, OutputTarget,
    PromptStore, RuleEngine, Staged, WorkingTree, deliver_prompt,
    evaluate_checkpoint_resolution_with_delta_findings,
};

use crate::cli::{CheckArgs, CheckpointAction, Cli, Command, PromptArgs, ReviewArgs};
use crate::report::{exceeds_threshold, format_check_report, format_markdown, format_sarif};

/// Exit code when `diffvet check` findings meet or exceed `--fail-on` per PRD section 4.5.
pub(crate) const EXIT_THRESHOLD_EXCEEDED: u8 = 1;

/// Exit code for configuration, git, or runtime errors per PRD section 4.5.
const EXIT_RUNTIME_ERROR: u8 = 2;

fn main() -> ExitCode {
    let command = Cli::parse().into_command();

    match dispatch(&command) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("diffvet: {err}");
            ExitCode::from(EXIT_RUNTIME_ERROR)
        }
    }
}

fn dispatch(command: &Command) -> diffvet_core::Result<ExitCode> {
    let cwd = std::env::current_dir()?;
    dispatch_in(command, &cwd, false)
}

fn dispatch_in(
    command: &Command,
    start_dir: &Path,
    skip_user_config: bool,
) -> diffvet_core::Result<ExitCode> {
    match command {
        Command::Review(args) => run_review(args, start_dir, skip_user_config),
        Command::Check(args) => run_check(args, start_dir, skip_user_config),
        Command::Prompt(args) => run_prompt(args, start_dir, skip_user_config),
        Command::Checkpoint(args) => run_checkpoint(&args.action, start_dir),
        Command::Init(args) => analyzer_cli::run_init(args, start_dir),
        Command::Languages(args) => languages::run_languages(args, start_dir, skip_user_config),
        Command::Analyzer(args) => analyzer_cli::run_analyzer(args, start_dir, skip_user_config),
    }
}

fn run_review(
    args: &ReviewArgs,
    start_dir: &Path,
    skip_user_config: bool,
) -> diffvet_core::Result<ExitCode> {
    let session = prepare_review_session(args, start_dir, skip_user_config)?;
    let config = session.config.clone();
    match diffvet_tui::run_review(session)? {
        diffvet_tui::ReviewOutcome::Quit => Ok(ExitCode::SUCCESS),
        diffvet_tui::ReviewOutcome::Submitted(submission) => {
            let result = diffvet_tui::finalize_verdict(&submission, &config, start_dir)?;
            print_verdict_confirmation(&submission, &result);
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn print_verdict_confirmation(
    submission: &diffvet_tui::VerdictSubmission,
    result: &diffvet_tui::VerdictDispatchResult,
) {
    let mut parts = vec![format!("Gate verdict: {}", submission.verdict)];

    match &result.delivery.target {
        OutputTarget::Clipboard => parts.push("copied to clipboard".to_owned()),
        OutputTarget::Stdout => parts.push("emitted to stdout".to_owned()),
        OutputTarget::File(_) => {
            if let Some(path) = &result.delivery.written_file {
                parts.push(format!("wrote {}", path.display()));
            }
        }
        OutputTarget::None => parts.push("saved locally (output=none)".to_owned()),
        _ => parts.push(format!("delivered ({})", result.delivery.target)),
    }

    if result.delivery.hook_executed {
        parts.push("command_hook executed".to_owned());
    }

    if let Some(cp) = &result.saved_checkpoint {
        parts.push(format!("checkpoint saved ({})", cp.id));
    }

    eprintln!("{}", parts.join(" · "));
}

fn prepare_review_session(
    args: &ReviewArgs,
    start_dir: &Path,
    skip_user_config: bool,
) -> diffvet_core::Result<diffvet_tui::ReviewSessionInput> {
    let mut options = ConfigLoadOptions::for_dir(start_dir);
    options.skip_user_config = skip_user_config;
    options.cli_overrides = CliOverrides {
        output_target: args.output.clone(),
        collapse_comment_only: args.ignore_comments.then_some(true),
        trust_repo_analyzers: args.trust_analyzers,
        ..CliOverrides::default()
    };
    let loaded = Config::load_with_options(&options)?;

    let engine = RuleEngine::with_all_defaults();
    let algorithm = loaded.config.diff.algorithm;
    let (diff, report, checkpoint_resolution) = if args.since_last {
        let (checkpoint, delta_diff) = CheckpointDelta::latest(start_dir)
            .with_algorithm(algorithm)
            .load_with_checkpoint()?;
        let report = engine.analyze_report(&delta_diff, &loaded.config);
        let repo_root = delta_diff.repo_root.as_deref().unwrap_or(start_dir);
        let resolution = evaluate_checkpoint_resolution_with_delta_findings(
            repo_root,
            &checkpoint,
            &delta_diff,
            &loaded.config,
            &engine,
            Some(&report.findings),
        )?;
        (delta_diff, report, Some(resolution))
    } else {
        let diff = load_diff_source(args.staged, args.range.as_deref(), start_dir, algorithm)?;
        let report = engine.analyze_report(&diff, &loaded.config);
        (diff, report, None)
    };

    let mut session = diffvet_tui::ReviewSessionInput::new(diff, report, loaded.config)
        .with_structural_mode(args.structural);
    if let Some(resolution) = checkpoint_resolution {
        session = session.with_checkpoint_resolution(resolution);
    }

    Ok(session)
}

fn run_check(
    args: &CheckArgs,
    start_dir: &Path,
    skip_user_config: bool,
) -> diffvet_core::Result<ExitCode> {
    let mut options = ConfigLoadOptions::for_dir(start_dir);
    options.skip_user_config = skip_user_config;
    options.cli_overrides.trust_repo_analyzers = args.trust_analyzers;
    options.cli_overrides.collapse_comment_only = args.ignore_comments.then_some(true);
    let loaded = Config::load_with_options(&options)?;

    let engine = RuleEngine::with_all_defaults();
    let algorithm = loaded.config.diff.algorithm;
    let (analysis, resolution) = if args.since_last {
        let (checkpoint, delta_diff) = CheckpointDelta::latest(start_dir)
            .with_algorithm(algorithm)
            .load_with_checkpoint()?;
        let analysis = engine.analyze_report(&delta_diff, &loaded.config);
        let repo_root = delta_diff.repo_root.as_deref().unwrap_or(start_dir);
        let res = evaluate_checkpoint_resolution_with_delta_findings(
            repo_root,
            &checkpoint,
            &delta_diff,
            &loaded.config,
            &engine,
            Some(&analysis.findings),
        )?;
        (analysis, Some(res))
    } else {
        let diff = load_diff_source(args.staged, args.range.as_deref(), start_dir, algorithm)?;
        (engine.analyze_report(&diff, &loaded.config), None)
    };

    let fail_on = args
        .fail_on
        .map(crate::cli::SeverityThreshold::to_rule_severity);
    let rendered = format_check_report(&analysis, args.format, fail_on, resolution.as_ref())?;

    if let Some(sarif_path) = &args.sarif_out {
        let sarif_payload = format_sarif(&analysis, resolution.as_ref())?;
        write_report_file(start_dir, sarif_path, sarif_payload.as_bytes())?;
    }

    if let Some(markdown_path) = &args.markdown_out {
        let markdown_payload = format_markdown(&analysis, resolution.as_ref());
        write_report_file(start_dir, markdown_path, markdown_payload.as_bytes())?;
    }

    write_stdout_ignoring_broken_pipe(rendered.as_bytes())?;

    if exceeds_threshold(&analysis, fail_on) {
        Ok(ExitCode::from(EXIT_THRESHOLD_EXCEEDED))
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

fn write_report_file(start_dir: &Path, target: &Path, bytes: &[u8]) -> diffvet_core::Result<()> {
    let resolved = if target.is_absolute() {
        target.to_path_buf()
    } else {
        start_dir.join(target)
    };
    if let Some(parent) = resolved.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(&resolved, bytes)?;
    Ok(())
}

fn load_diff_source(
    staged: bool,
    range: Option<&str>,
    start_dir: &Path,
    algorithm: DiffAlgorithm,
) -> diffvet_core::Result<DiffSet> {
    if staged {
        Staged::new(start_dir).with_algorithm(algorithm).load()
    } else if let Some(range) = range {
        CommitRange::new(start_dir, range)
            .with_algorithm(algorithm)
            .load()
    } else {
        WorkingTree::new(start_dir).with_algorithm(algorithm).load()
    }
}

fn run_prompt(
    args: &PromptArgs,
    start_dir: &Path,
    skip_user_config: bool,
) -> diffvet_core::Result<ExitCode> {
    let mut options = ConfigLoadOptions::for_dir(start_dir);
    options.skip_user_config = skip_user_config;
    if let Some(target) = &args.output {
        options.cli_overrides.output_target = Some(target.clone());
    }
    let loaded = Config::load_with_options(&options)?;

    let target = if args.copy {
        OutputTarget::Clipboard
    } else if args.output.is_some() {
        loaded.config.output.default_target.clone()
    } else {
        OutputTarget::Stdout
    };

    if args.run_hook && loaded.config.aidlc.command_hook.is_none() {
        return Err(diffvet_core::Error::CommandHookFailed {
            command: String::new(),
            exit_code: None,
            stderr: "no `[aidlc].command_hook` is configured in user config (`~/.config/diffvet/config.toml`)".to_owned(),
        });
    }

    let store = PromptStore::resolve(start_dir);
    let prompt = store.load()?;
    let delivery_options = DeliveryOptions {
        base_dir: start_dir.to_path_buf(),
        run_hook: args.run_hook,
    };
    let report = deliver_prompt(
        &prompt,
        &target,
        loaded.config.aidlc.command_hook.as_deref(),
        &delivery_options,
    )?;

    match &report.target {
        OutputTarget::Clipboard => {
            eprintln!("Copied last prompt ({}) to clipboard.", prompt.verdict);
        }
        OutputTarget::File(_) => {
            if let Some(path) = &report.written_file {
                eprintln!(
                    "Wrote last prompt ({}) to {}.",
                    prompt.verdict,
                    path.display()
                );
            }
        }
        OutputTarget::Stdout | OutputTarget::None | _ => {}
    }

    Ok(ExitCode::SUCCESS)
}

fn run_checkpoint(action: &CheckpointAction, start_dir: &Path) -> diffvet_core::Result<ExitCode> {
    let store = CheckpointStore::resolve(start_dir)?;
    match action {
        CheckpointAction::List => {
            let checkpoints = store.list()?;
            let rendered = format_checkpoint_list(&checkpoints);
            write_stdout_ignoring_broken_pipe(rendered.as_bytes())?;
            Ok(ExitCode::SUCCESS)
        }
        CheckpointAction::Clear => {
            let removed = store.clear()?;
            let message = match removed {
                0 => "No saved checkpoints to clear.\n".to_owned(),
                1 => "Cleared 1 saved checkpoint.\n".to_owned(),
                count => format!("Cleared {count} saved checkpoints.\n"),
            };
            write_stdout_ignoring_broken_pipe(message.as_bytes())?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn format_checkpoint_list(checkpoints: &[Checkpoint]) -> String {
    if checkpoints.is_empty() {
        return "No saved checkpoints.\n".to_owned();
    }

    let mut out = String::new();
    let _ = writeln!(out, "Saved checkpoints ({}):", checkpoints.len());
    for (idx, cp) in checkpoints.iter().enumerate() {
        let marker = if idx == 0 { "[latest]" } else { "        " };
        let branch = cp.branch.as_deref().unwrap_or("detached");
        let finding_word = if cp.kept_findings.len() == 1 {
            "finding"
        } else {
            "findings"
        };
        let comment_word = if cp.comments.len() == 1 {
            "comment"
        } else {
            "comments"
        };
        let _ = writeln!(
            out,
            "  {}  {marker}  {}  branch={branch}  tree={}  {} {finding_word}, {} {comment_word}",
            cp.id,
            cp.created_at,
            cp.short_tree_sha(),
            cp.kept_findings.len(),
            cp.comments.len()
        );
    }
    out
}

pub(crate) fn write_stdout_ignoring_broken_pipe(bytes: &[u8]) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    match stdout.write_all(bytes).and_then(|()| stdout.flush()) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::dispatch_in;
    use crate::cli::{CheckArgs, Command, OutputFormat, PromptArgs, ReviewArgs};

    #[test]
    fn rejects_non_git_directory_for_check_and_review() {
        let temp_non_git =
            std::env::temp_dir().join(format!("diffvet-unit-non-git-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&temp_non_git);

        let sarif_err = dispatch_in(
            &Command::Check(CheckArgs {
                range: None,
                staged: false,
                since_last: false,
                format: OutputFormat::Sarif,
                sarif_out: None,
                markdown_out: None,
                fail_on: None,
                trust_analyzers: false,
                ignore_comments: false,
            }),
            &temp_non_git,
            true,
        )
        .unwrap_err();
        assert!(matches!(
            sarif_err,
            diffvet_core::Error::NotAGitRepository { .. }
        ));

        let github_err = dispatch_in(
            &Command::Check(CheckArgs {
                range: None,
                staged: false,
                since_last: false,
                format: OutputFormat::Github,
                sarif_out: None,
                markdown_out: None,
                fail_on: None,
                trust_analyzers: false,
                ignore_comments: false,
            }),
            &temp_non_git,
            true,
        )
        .unwrap_err();
        assert!(matches!(
            github_err,
            diffvet_core::Error::NotAGitRepository { .. }
        ));

        let review_err = dispatch_in(
            &Command::Review(ReviewArgs {
                range: None,
                staged: false,
                since_last: false,
                output: None,
                trust_analyzers: false,
                ignore_comments: false,
                structural: false,
            }),
            &temp_non_git,
            true,
        )
        .unwrap_err();
        let _ = std::fs::remove_dir_all(&temp_non_git);
        assert!(matches!(
            review_err,
            diffvet_core::Error::NotAGitRepository { .. }
        ));
    }

    #[test]
    fn rejects_invalid_cli_output_override_before_launching_review_or_prompt() {
        let err = dispatch_in(
            &Command::Review(ReviewArgs {
                range: None,
                staged: false,
                since_last: false,
                output: Some("bogus".to_owned()),
                trust_analyzers: false,
                ignore_comments: false,
                structural: false,
            }),
            Path::new("."),
            true,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            diffvet_core::Error::Config(diffvet_core::ConfigError::InvalidValue { .. })
        ));
        assert!(err.to_string().contains("output.default_target"));

        let prompt_err = dispatch_in(
            &Command::Prompt(PromptArgs {
                copy: false,
                output: Some("bogus".to_owned()),
                run_hook: false,
            }),
            Path::new("."),
            true,
        )
        .unwrap_err();
        assert!(matches!(
            prompt_err,
            diffvet_core::Error::Config(diffvet_core::ConfigError::InvalidValue { .. })
        ));
        assert!(prompt_err.to_string().contains("output.default_target"));
    }

    #[test]
    fn prepare_review_session_honors_diff_algorithm_from_repo_config() {
        let repo =
            std::env::temp_dir().join(format!("diffvet-cli-diff-alg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();

        let run_git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run_git(&["init", "-b", "main"]);
        run_git(&["config", "user.name", "Test"]);
        run_git(&["config", "user.email", "test@diffvet.local"]);
        run_git(&["config", "commit.gpgsign", "false"]);

        std::fs::write(
            repo.join("dispatch.rs"),
            "fn a() {\n    if x {\n        if y {\n            if z {\n                ok();\n            }\n        }\n    }\n    err();\n}\n\nfn keep() {\n    stay();\n}\n",
        )
        .unwrap();
        run_git(&["add", "-A"]);
        run_git(&["commit", "-m", "init"]);

        std::fs::write(
            repo.join("dispatch.rs"),
            "fn keep() {\n    stay();\n}\n\nfn b() {\n    if p {\n        if q {\n            if r {\n                done();\n            }\n        }\n    }\n    fail();\n}\n",
        )
        .unwrap();

        let args = ReviewArgs {
            range: None,
            staged: false,
            since_last: false,
            output: None,
            trust_analyzers: false,
            ignore_comments: false,
            structural: false,
        };

        let hist_session = super::prepare_review_session(&args, &repo, true).unwrap();
        assert_eq!(
            hist_session.config.diff.algorithm,
            diffvet_core::DiffAlgorithm::Histogram
        );

        std::fs::write(
            repo.join(".diffvet.toml"),
            "[diff]\nalgorithm = \"myers\"\n",
        )
        .unwrap();
        let myers_session = super::prepare_review_session(&args, &repo, true).unwrap();
        assert_eq!(
            myers_session.config.diff.algorithm,
            diffvet_core::DiffAlgorithm::Myers
        );

        let hist_hunk = &hist_session
            .diff
            .find_file(Path::new("dispatch.rs"))
            .unwrap()
            .hunks[0];
        let myers_hunk = &myers_session
            .diff
            .find_file(Path::new("dispatch.rs"))
            .unwrap()
            .hunks[0];
        assert_ne!(hist_hunk.id, myers_hunk.id);

        let _ = std::fs::remove_dir_all(&repo);
    }

    fn init_comment_repo(label: &str, before: &str, after: &str) -> std::path::PathBuf {
        let repo = std::env::temp_dir().join(format!("diffvet-cli-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();
        let exec = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        for cmd in [
            &["init", "-b", "main"][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "test@diffvet.local"],
            &["config", "commit.gpgsign", "false"],
        ] {
            exec(cmd);
        }
        std::fs::write(repo.join("calc.rs"), before).unwrap();
        exec(&["add", "-A"]);
        exec(&["commit", "-m", "init"]);
        std::fs::write(repo.join("calc.rs"), after).unwrap();
        repo
    }

    #[test]
    fn prepare_review_session_honors_ignore_comments_flag() {
        let repo = init_comment_repo(
            "ignore-comments",
            "fn add(a: i32, b: i32) -> i32 { a + b }\n",
            "// Explains addition.\nfn add(a: i32, b: i32) -> i32 { a + b }\n",
        );

        let default_session =
            super::prepare_review_session(&ReviewArgs::default(), &repo, true).unwrap();
        assert!(!default_session.config.mechanical.collapse_comment_only);
        assert_eq!(
            default_session
                .report
                .file_by_path(Path::new("calc.rs"))
                .unwrap()
                .lane,
            diffvet_core::ReviewLane::CoreLogic
        );

        let ignore_args = ReviewArgs {
            ignore_comments: true,
            ..ReviewArgs::default()
        };
        let ignore_session = super::prepare_review_session(&ignore_args, &repo, true).unwrap();
        assert!(ignore_session.config.mechanical.collapse_comment_only);
        let file = ignore_session
            .report
            .file_by_path(Path::new("calc.rs"))
            .unwrap();
        assert_eq!(file.lane, diffvet_core::ReviewLane::Mechanical);
        assert_eq!(
            file.mechanical_reason,
            Some(diffvet_core::MechanicalReason::CommentOnly)
        );

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn prepare_review_session_honors_structural_flag_and_diff_limits() {
        let repo = init_comment_repo(
            "structural-flag",
            "fn add(a: i32, b: i32) -> i32 { a + b }\n",
            "fn add(\n    a: i32,\n    b: i32,\n) -> i32 {\n    a + b\n}\n",
        );
        std::fs::write(
            repo.join(".diffvet.toml"),
            "[diff]\nstructural_graph_limit = 75000\nstructural_parse_error_limit = 2\nstructural_max_file_bytes = 262144\n",
        )
        .unwrap();

        let default_session =
            super::prepare_review_session(&ReviewArgs::default(), &repo, true).unwrap();
        assert!(!default_session.structural_mode);
        assert_eq!(default_session.config.diff.structural_graph_limit, 75_000);
        assert_eq!(default_session.config.diff.structural_parse_error_limit, 2);
        assert_eq!(
            default_session.config.diff.structural_max_file_bytes,
            262_144
        );

        let structural_args = ReviewArgs {
            structural: true,
            ..ReviewArgs::default()
        };
        let structural_session =
            super::prepare_review_session(&structural_args, &repo, true).unwrap();
        assert!(structural_session.structural_mode);

        let _ = std::fs::remove_dir_all(&repo);
    }
}
