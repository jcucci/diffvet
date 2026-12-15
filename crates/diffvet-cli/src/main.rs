//! Binary entrypoint for `diffvet`.

mod cli;
mod report;

use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use clap::Parser;
use diffvet_core::{
    Checkpoint, CheckpointDelta, CheckpointStore, CliOverrides, CommitRange, Config,
    ConfigLoadOptions, DeliveryOptions, DiffSet, DiffSource, OutputTarget, PromptStore, RuleEngine,
    Staged, WorkingTree, deliver_prompt, evaluate_checkpoint_resolution_with_delta_findings,
};

use crate::cli::{CheckArgs, CheckpointAction, Cli, Command, OutputFormat, PromptArgs, ReviewArgs};
use crate::report::{exceeds_threshold, format_check_report};

/// Exit code when `diffvet check` findings meet or exceed `--fail-on` per PRD section 4.5.
const EXIT_THRESHOLD_EXCEEDED: u8 = 1;

/// Exit code for configuration, git, or runtime errors per PRD section 4.5.
const EXIT_RUNTIME_ERROR: u8 = 2;

fn main() -> ExitCode {
    let parsed = Cli::parse();

    match dispatch(&parsed.command) {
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
        Command::Init(args) => {
            let path = diffvet_core::write_starter_config(start_dir, args.force)?;
            println!("Created {}", path.display());
            Ok(ExitCode::SUCCESS)
        }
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
        ..CliOverrides::default()
    };
    let loaded = Config::load_with_options(&options)?;

    let engine = RuleEngine::with_all_defaults();
    let (diff, report, checkpoint_resolution) = if args.since_last {
        let (checkpoint, delta_diff) = CheckpointDelta::latest(start_dir).load_with_checkpoint()?;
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
        let diff = load_diff_source(args.staged, args.range.as_deref(), start_dir)?;
        let report = engine.analyze_report(&diff, &loaded.config);
        (diff, report, None)
    };

    let mut session = diffvet_tui::ReviewSessionInput::new(diff, report, loaded.config);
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
    let loaded = Config::load_with_options(&options)?;

    if matches!(args.format, OutputFormat::Sarif) {
        return Err(diffvet_core::Error::NotImplemented(
            "SARIF output format (planned for v0.2.0)",
        ));
    }

    let engine = RuleEngine::with_all_defaults();
    let (analysis, resolution) = if args.since_last {
        let (checkpoint, delta_diff) = CheckpointDelta::latest(start_dir).load_with_checkpoint()?;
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
        let diff = load_diff_source(args.staged, args.range.as_deref(), start_dir)?;
        (engine.analyze_report(&diff, &loaded.config), None)
    };

    let fail_on = args
        .fail_on
        .map(crate::cli::SeverityThreshold::to_rule_severity);
    let rendered = format_check_report(&analysis, args.format, fail_on, resolution.as_ref())?;

    write_stdout_ignoring_broken_pipe(rendered.as_bytes())?;

    if exceeds_threshold(&analysis, fail_on) {
        Ok(ExitCode::from(EXIT_THRESHOLD_EXCEEDED))
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

fn load_diff_source(
    staged: bool,
    range: Option<&str>,
    start_dir: &Path,
) -> diffvet_core::Result<DiffSet> {
    if staged {
        Staged::new(start_dir).load()
    } else if let Some(range) = range {
        CommitRange::new(start_dir, range).load()
    } else {
        WorkingTree::new(start_dir).load()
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
        OutputTarget::Stdout | OutputTarget::None => {}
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

fn write_stdout_ignoring_broken_pipe(bytes: &[u8]) -> io::Result<()> {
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
    fn rejects_sarif_check_format_and_invalid_review_range() {
        let cwd = Path::new(".");
        let sarif_err = dispatch_in(
            &Command::Check(CheckArgs {
                range: None,
                staged: false,
                since_last: false,
                format: OutputFormat::Sarif,
                fail_on: None,
            }),
            cwd,
            true,
        )
        .unwrap_err();
        assert!(matches!(
            sarif_err,
            diffvet_core::Error::NotImplemented("SARIF output format (planned for v0.2.0)")
        ));

        let temp_non_git =
            std::env::temp_dir().join(format!("diffvet-unit-non-git-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&temp_non_git);
        let review_err = dispatch_in(
            &Command::Review(ReviewArgs {
                range: None,
                staged: false,
                since_last: false,
                output: None,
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
}
