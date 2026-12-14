//! Binary entrypoint for `diffvet`.

mod cli;

use std::path::Path;
use std::process::ExitCode;

use clap::Parser;
use diffvet_core::{CliOverrides, Config, ConfigLoadOptions};

use crate::cli::{CheckpointAction, Cli, Command};

/// Exit code for configuration, git, or runtime errors per PRD section 4.5.
const EXIT_RUNTIME_ERROR: u8 = 2;

fn main() -> ExitCode {
    let parsed = Cli::parse();

    match dispatch(&parsed.command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("diffvet: {err}");
            ExitCode::from(EXIT_RUNTIME_ERROR)
        }
    }
}

fn dispatch(command: &Command) -> diffvet_core::Result<()> {
    let cwd = std::env::current_dir()?;
    dispatch_in(command, &cwd, false)
}

fn dispatch_in(
    command: &Command,
    start_dir: &Path,
    skip_user_config: bool,
) -> diffvet_core::Result<()> {
    match command {
        Command::Review(args) => {
            let mut options = ConfigLoadOptions::for_dir(start_dir);
            options.skip_user_config = skip_user_config;
            options.cli_overrides = CliOverrides {
                output_target: args.output.clone(),
                ..CliOverrides::default()
            };
            let _loaded = Config::load_with_options(&options)?;
            diffvet_tui::run_review_placeholder()
        }
        Command::Check(_) => {
            let mut options = ConfigLoadOptions::for_dir(start_dir);
            options.skip_user_config = skip_user_config;
            let _loaded = Config::load_with_options(&options)?;
            let _pack_count = diffvet_langs::registered_pack_count()?;
            Err(diffvet_core::Error::NotImplemented("diffvet check"))
        }
        Command::Prompt => Err(diffvet_core::Error::NotImplemented("diffvet prompt")),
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
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::dispatch_in;
    use crate::cli::{CheckArgs, Command, OutputFormat, ReviewArgs};

    #[test]
    fn dispatches_stub_commands_through_workspace_crates() {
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

        let check_err = dispatch_in(
            &Command::Check(CheckArgs {
                range: None,
                staged: false,
                format: OutputFormat::Human,
                fail_on: None,
            }),
            cwd,
            true,
        )
        .unwrap_err();
        assert!(matches!(
            check_err,
            diffvet_core::Error::NotImplemented("diffvet check")
        ));
    }

    #[test]
    fn rejects_invalid_cli_output_override_before_launching_review() {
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
    }
}
