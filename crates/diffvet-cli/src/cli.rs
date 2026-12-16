//! Command-line argument definitions for the `diffvet` binary.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

/// Fast, flow-first terminal code reviewer and deterministic agent-smell linter.
#[derive(Debug, Parser)]
#[command(
    name = "diffvet",
    version,
    about = "Flow-first terminal code reviewer and deterministic agent-smell linter",
    long_about = None,
    propagate_version = true
)]
pub struct Cli {
    /// Subcommand to execute.
    #[command(subcommand)]
    pub command: Command,
}

/// Top-level `diffvet` subcommands.
#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum Command {
    /// Launch interactive Ratatui review TUI.
    Review(ReviewArgs),
    /// Run deterministic smell analysis headlessly (CI / agent self-check).
    Check(CheckArgs),
    /// Print or copy the last compiled gate prompt.
    Prompt(PromptArgs),
    /// Manage saved local review checkpoints.
    Checkpoint(CheckpointArgs),
    /// Generate a starter `.diffvet.toml` in the current repository.
    Init(InitArgs),
}

/// Arguments for `diffvet review`.
#[derive(Debug, Args, PartialEq, Eq)]
pub struct ReviewArgs {
    /// Optional git revision range to review (e.g. `origin/main...HEAD`).
    pub range: Option<String>,
    /// Review staged changes only.
    #[arg(long, conflicts_with_all = ["range", "since_last"])]
    pub staged: bool,
    /// Review delta since the last saved checkpoint.
    #[arg(long, conflicts_with_all = ["range", "staged"])]
    pub since_last: bool,
    /// Gate prompt delivery target (`clipboard`, `stdout`, `file:<path>`, or `none`).
    #[arg(long, value_name = "TARGET")]
    pub output: Option<String>,
}

/// Arguments for `diffvet check`.
#[derive(Debug, Args, PartialEq, Eq)]
pub struct CheckArgs {
    /// Optional git revision range to check (e.g. `origin/main...HEAD`).
    pub range: Option<String>,
    /// Check staged changes only.
    #[arg(long, conflicts_with_all = ["range", "since_last"])]
    pub staged: bool,
    /// Check delta since the last saved checkpoint.
    #[arg(long, conflicts_with_all = ["range", "staged"])]
    pub since_last: bool,
    /// Output format for findings printed to stdout.
    #[arg(long, value_enum, default_value_t = OutputFormat::Human)]
    pub format: OutputFormat,
    /// Also write a SARIF 2.1.0 report to this file path in the same analysis pass.
    #[arg(long, value_name = "PATH")]
    pub sarif_out: Option<PathBuf>,
    /// Also write a Markdown report to this file path in the same analysis pass.
    #[arg(long, value_name = "PATH")]
    pub markdown_out: Option<PathBuf>,
    /// Exit with a non-zero status when findings meet or exceed this severity.
    #[arg(long, value_enum)]
    pub fail_on: Option<SeverityThreshold>,
}

/// Supported output formats for `diffvet check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    /// Human-readable terminal output.
    Human,
    /// Machine-readable JSON output.
    Json,
    /// Markdown report output.
    Markdown,
    /// SARIF 2.1.0 output for GitHub Code Scanning and CI tools.
    Sarif,
    /// GitHub Actions workflow annotation commands (`::error`, `::warning`, `::notice`).
    Github,
}

/// Severity thresholds for `diffvet check --fail-on`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SeverityThreshold {
    /// Fail on info, warning, or error findings.
    Info,
    /// Fail on warning or error findings.
    Warn,
    /// Fail only on error findings.
    Error,
}

impl SeverityThreshold {
    /// Converts this CLI threshold into the corresponding [`diffvet_core::RuleSeverity`].
    #[must_use]
    pub const fn to_rule_severity(self) -> diffvet_core::RuleSeverity {
        match self {
            Self::Info => diffvet_core::RuleSeverity::Info,
            Self::Warn => diffvet_core::RuleSeverity::Warn,
            Self::Error => diffvet_core::RuleSeverity::Error,
        }
    }
}

/// Arguments for `diffvet prompt`.
#[derive(Debug, Args, PartialEq, Eq, Default)]
pub struct PromptArgs {
    /// Copy the last compiled gate prompt to the system clipboard instead of printing to stdout.
    #[arg(long, conflicts_with = "output")]
    pub copy: bool,
    /// Deliver the last compiled gate prompt to an explicit target (`clipboard`, `stdout`, `file:<path>`, or `none`).
    #[arg(long, value_name = "TARGET", conflicts_with = "copy")]
    pub output: Option<String>,
    /// Also execute the configured user `[aidlc].command_hook` after delivering the prompt.
    #[arg(long)]
    pub run_hook: bool,
}

/// Arguments for `diffvet checkpoint`.
#[derive(Debug, Args, PartialEq, Eq)]
pub struct CheckpointArgs {
    /// Checkpoint operation to run.
    #[command(subcommand)]
    pub action: CheckpointAction,
}

/// Subcommands under `diffvet checkpoint`.
#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum CheckpointAction {
    /// List saved local review checkpoints.
    List,
    /// Clear saved local review checkpoints.
    Clear,
}

/// Arguments for `diffvet init`.
#[derive(Debug, Args, PartialEq, Eq)]
pub struct InitArgs {
    /// Overwrite an existing `.diffvet.toml` file.
    #[arg(long)]
    pub force: bool,
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use clap::{CommandFactory, Parser};

    use super::{
        CheckArgs, CheckpointAction, CheckpointArgs, Cli, Command, InitArgs, OutputFormat,
        PromptArgs, ReviewArgs, SeverityThreshold,
    };

    #[test]
    fn clap_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_review_subcommand() {
        let range_cli =
            Cli::try_parse_from(["diffvet", "review", "main..HEAD", "--output", "stdout"]).unwrap();

        assert_eq!(
            range_cli.command,
            Command::Review(ReviewArgs {
                range: Some("main..HEAD".to_owned()),
                staged: false,
                since_last: false,
                output: Some("stdout".to_owned()),
            })
        );

        let staged_cli = Cli::try_parse_from(["diffvet", "review", "--staged"]).unwrap();
        assert_eq!(
            staged_cli.command,
            Command::Review(ReviewArgs {
                range: None,
                staged: true,
                since_last: false,
                output: None,
            })
        );

        let since_last_cli = Cli::try_parse_from(["diffvet", "review", "--since-last"]).unwrap();
        assert_eq!(
            since_last_cli.command,
            Command::Review(ReviewArgs {
                range: None,
                staged: false,
                since_last: true,
                output: None,
            })
        );
    }

    #[test]
    fn rejects_conflicting_diff_sources() {
        assert!(Cli::try_parse_from(["diffvet", "review", "main..HEAD", "--staged"]).is_err());
        assert!(Cli::try_parse_from(["diffvet", "review", "main..HEAD", "--since-last"]).is_err());
        assert!(Cli::try_parse_from(["diffvet", "review", "--staged", "--since-last"]).is_err());
        assert!(Cli::try_parse_from(["diffvet", "check", "main..HEAD", "--staged"]).is_err());
        assert!(Cli::try_parse_from(["diffvet", "check", "main..HEAD", "--since-last"]).is_err());
        assert!(Cli::try_parse_from(["diffvet", "check", "--staged", "--since-last"]).is_err());
    }

    #[test]
    fn parses_check_subcommand() {
        let cli = Cli::try_parse_from([
            "diffvet",
            "check",
            "--staged",
            "--format",
            "json",
            "--fail-on",
            "error",
        ])
        .unwrap();

        assert_eq!(
            cli.command,
            Command::Check(CheckArgs {
                range: None,
                staged: true,
                since_last: false,
                format: OutputFormat::Json,
                sarif_out: None,
                markdown_out: None,
                fail_on: Some(SeverityThreshold::Error),
            })
        );

        let since_last = Cli::try_parse_from(["diffvet", "check", "--since-last"]).unwrap();
        assert_eq!(
            since_last.command,
            Command::Check(CheckArgs {
                range: None,
                staged: false,
                since_last: true,
                format: OutputFormat::Human,
                sarif_out: None,
                markdown_out: None,
                fail_on: None,
            })
        );

        let sarif = Cli::try_parse_from(["diffvet", "check", "--format", "sarif"]).unwrap();
        assert_eq!(
            sarif.command,
            Command::Check(CheckArgs {
                range: None,
                staged: false,
                since_last: false,
                format: OutputFormat::Sarif,
                sarif_out: None,
                markdown_out: None,
                fail_on: None,
            })
        );

        let github = Cli::try_parse_from([
            "diffvet",
            "check",
            "origin/main...HEAD",
            "--format",
            "github",
            "--sarif-out",
            "out/diffvet.sarif",
            "--markdown-out",
            "out/summary.md",
            "--fail-on",
            "warn",
        ])
        .unwrap();
        assert_eq!(
            github.command,
            Command::Check(CheckArgs {
                range: Some("origin/main...HEAD".to_owned()),
                staged: false,
                since_last: false,
                format: OutputFormat::Github,
                sarif_out: Some(PathBuf::from("out/diffvet.sarif")),
                markdown_out: Some(PathBuf::from("out/summary.md")),
                fail_on: Some(SeverityThreshold::Warn),
            })
        );
    }

    #[test]
    fn parses_prompt_checkpoint_and_init_subcommands() {
        let prompt = Cli::try_parse_from(["diffvet", "prompt"]).unwrap();
        assert_eq!(prompt.command, Command::Prompt(PromptArgs::default()));

        let prompt_copy = Cli::try_parse_from(["diffvet", "prompt", "--copy"]).unwrap();
        assert_eq!(
            prompt_copy.command,
            Command::Prompt(PromptArgs {
                copy: true,
                output: None,
                run_hook: false,
            })
        );

        let prompt_file =
            Cli::try_parse_from(["diffvet", "prompt", "--output", "file:out.md", "--run-hook"])
                .unwrap();
        assert_eq!(
            prompt_file.command,
            Command::Prompt(PromptArgs {
                copy: false,
                output: Some("file:out.md".to_owned()),
                run_hook: true,
            })
        );

        assert!(
            Cli::try_parse_from(["diffvet", "prompt", "--copy", "--output", "stdout"]).is_err()
        );

        let list = Cli::try_parse_from(["diffvet", "checkpoint", "list"]).unwrap();
        assert_eq!(
            list.command,
            Command::Checkpoint(CheckpointArgs {
                action: CheckpointAction::List,
            })
        );

        let clear = Cli::try_parse_from(["diffvet", "checkpoint", "clear"]).unwrap();
        assert_eq!(
            clear.command,
            Command::Checkpoint(CheckpointArgs {
                action: CheckpointAction::Clear,
            })
        );

        let init = Cli::try_parse_from(["diffvet", "init"]).unwrap();
        assert_eq!(init.command, Command::Init(InitArgs { force: false }));

        let init_force = Cli::try_parse_from(["diffvet", "init", "--force"]).unwrap();
        assert_eq!(init_force.command, Command::Init(InitArgs { force: true }));
    }
}
