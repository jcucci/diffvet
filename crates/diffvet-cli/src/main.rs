//! Binary entrypoint for `diffvet`.

mod cli;
mod report;

use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use clap::Parser;
use diffvet_core::{
    CliOverrides, CommitRange, Config, ConfigLoadOptions, DeliveryOptions, DiffSet, DiffSource,
    OutputTarget, PromptStore, RuleEngine, Staged, WorkingTree, deliver_prompt,
};

use crate::cli::{CheckArgs, CheckpointAction, Cli, Command, OutputFormat, PromptArgs};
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
        Command::Review(args) => {
            let mut options = ConfigLoadOptions::for_dir(start_dir);
            options.skip_user_config = skip_user_config;
            options.cli_overrides = CliOverrides {
                output_target: args.output.clone(),
                ..CliOverrides::default()
            };
            let _loaded = Config::load_with_options(&options)?;
            diffvet_tui::run_review_placeholder()?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Check(args) => run_check(args, start_dir, skip_user_config),
        Command::Prompt(args) => run_prompt(args, start_dir, skip_user_config),
        Command::Checkpoint(args) => match args.action {
            CheckpointAction::List => Err(diffvet_core::Error::NotImplemented(
                "diffvet checkpoint list",
            )),
            CheckpointAction::Clear => Err(diffvet_core::Error::NotImplemented(
                "diffvet checkpoint clear",
            )),
        },
        Command::Init(args) => {
            let path = diffvet_core::write_starter_config(start_dir, args.force)?;
            println!("Created {}", path.display());
            Ok(ExitCode::SUCCESS)
        }
    }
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

    let diff = load_check_diff(args, start_dir)?;
    let engine = RuleEngine::with_all_defaults();
    let analysis = engine.analyze_report(&diff, &loaded.config);

    let fail_on = args
        .fail_on
        .map(crate::cli::SeverityThreshold::to_rule_severity);
    let rendered = format_check_report(&analysis, args.format, fail_on)?;

    write_stdout_ignoring_broken_pipe(rendered.as_bytes())?;

    if exceeds_threshold(&analysis, fail_on) {
        Ok(ExitCode::from(EXIT_THRESHOLD_EXCEEDED))
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

fn load_check_diff(args: &CheckArgs, start_dir: &Path) -> diffvet_core::Result<DiffSet> {
    if args.staged {
        Staged::new(start_dir).load()
    } else if let Some(range) = &args.range {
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
    fn dispatches_review_placeholder_and_rejects_sarif_check_format() {
        let cwd = Path::new(".");
        let review_err = dispatch_in(
            &Command::Review(ReviewArgs {
                range: None,
                staged: false,
                since_last: false,
                output: None,
            }),
            cwd,
            true,
        )
        .unwrap_err();
        assert!(matches!(
            review_err,
            diffvet_core::Error::NotImplemented("interactive review TUI")
        ));

        let sarif_err = dispatch_in(
            &Command::Check(CheckArgs {
                range: None,
                staged: false,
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
