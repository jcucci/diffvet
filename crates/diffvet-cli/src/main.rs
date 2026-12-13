//! Binary entrypoint for `diffvet`.

mod cli;

use std::process::ExitCode;

use clap::Parser;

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
    match command {
        Command::Review(_) => diffvet_tui::run_review_placeholder(),
        Command::Check(_) => {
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
        Command::Init => Err(diffvet_core::Error::NotImplemented("diffvet init")),
    }
}

#[cfg(test)]
mod tests {
    use super::dispatch;
    use crate::cli::{CheckArgs, Command, OutputFormat, ReviewArgs};

    #[test]
    fn dispatches_stub_commands_through_workspace_crates() {
        let review_err = dispatch(&Command::Review(ReviewArgs {
            range: None,
            staged: false,
            since_last: false,
            output: None,
        }))
        .unwrap_err();
        assert!(matches!(
            review_err,
            diffvet_core::Error::NotImplemented("interactive review TUI")
        ));

        let check_err = dispatch(&Command::Check(CheckArgs {
            range: None,
            staged: false,
            format: OutputFormat::Human,
            fail_on: None,
        }))
        .unwrap_err();
        assert!(matches!(
            check_err,
            diffvet_core::Error::NotImplemented("diffvet check")
        ));
    }
}
