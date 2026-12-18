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
    after_help = "Running `diffvet` with no subcommand defaults to `diffvet review`.",
    propagate_version = true
)]
pub struct Cli {
    /// Subcommand to execute (defaults to `review` when omitted).
    #[command(subcommand)]
    pub command: Option<Command>,
}

impl Cli {
    /// Resolves the parsed subcommand, defaulting to [`Command::Review`] when omitted.
    #[must_use]
    pub fn into_command(self) -> Command {
        self.command
            .unwrap_or_else(|| Command::Review(ReviewArgs::default()))
    }
}

/// Top-level `diffvet` subcommands.
#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum Command {
    /// Launch interactive Ratatui review TUI (default when no subcommand is given).
    Review(ReviewArgs),
    /// Run deterministic smell analysis headlessly (CI / agent self-check).
    Check(CheckArgs),
    /// Print or copy the last compiled gate prompt.
    Prompt(PromptArgs),
    /// Manage saved local review checkpoints.
    Checkpoint(CheckpointArgs),
    /// Generate a starter `.diffvet.toml` in the current repository.
    Init(InitArgs),
    /// List compiled Tree-sitter language packs, glob overrides, and configured deep analyzers.
    Languages(LanguagesArgs),
    /// Inspect and verify configured out-of-process Deep Analyzer sidecars.
    Analyzer(AnalyzerArgs),
}

/// Arguments for `diffvet review`.
#[expect(
    clippy::struct_excessive_bools,
    reason = "Clap CLI argument struct exposes independent boolean command-line flags"
)]
#[derive(Debug, Args, PartialEq, Eq, Default)]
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
    /// Allow executing `[[analyzers]]` commands declared in repository `.diffvet.toml` files.
    #[arg(long)]
    pub trust_analyzers: bool,
    /// Classify comment-only hunks as mechanical noise (smell rules still promote violations to Flagged).
    #[arg(long)]
    pub ignore_comments: bool,
    /// Launch interactive review in opt-in structural tree-diff mode (Difftastic-style AST diff).
    #[arg(long)]
    pub structural: bool,
}

/// Arguments for `diffvet check`.
#[expect(
    clippy::struct_excessive_bools,
    reason = "Clap CLI argument struct exposes independent boolean command-line flags"
)]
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
    /// Allow executing `[[analyzers]]` commands declared in repository `.diffvet.toml` files.
    #[arg(long)]
    pub trust_analyzers: bool,
    /// Classify comment-only hunks as mechanical noise (smell rules still promote violations to Flagged).
    #[arg(long)]
    pub ignore_comments: bool,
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
#[derive(Debug, Args, PartialEq, Eq, Default)]
pub struct InitArgs {
    /// Overwrite an existing `.diffvet.toml` file.
    #[arg(long)]
    pub force: bool,
    /// Include curated review-focused `[[analyzers]]` starter preset(s).
    #[arg(long = "analyzer", value_enum, value_name = "PRESET")]
    pub analyzers: Vec<AnalyzerPresetArg>,
}

/// Curated starter presets accepted by `diffvet init --analyzer <PRESET>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AnalyzerPresetArg {
    /// `.NET` / C# Roslyn sidecar (`diffvet-roslyn`).
    Roslyn,
    /// TypeScript / JavaScript sidecar (`diffvet-ts`).
    Ts,
    /// Rust semantic / Clippy sidecar (`diffvet-rust`).
    Rust,
    /// Python static type sidecar (`diffvet-python`).
    Python,
    /// Go static analyzer sidecar (`diffvet-go`).
    Go,
    /// Generic Language Server Protocol bridge (`diffvet-lsp`).
    Lsp,
}

impl AnalyzerPresetArg {
    /// Converts this CLI enum value into the corresponding [`diffvet_core::AnalyzerPreset`].
    #[must_use]
    pub const fn to_core_preset(self) -> diffvet_core::AnalyzerPreset {
        match self {
            Self::Roslyn => diffvet_core::AnalyzerPreset::Roslyn,
            Self::Ts => diffvet_core::AnalyzerPreset::Ts,
            Self::Rust => diffvet_core::AnalyzerPreset::Rust,
            Self::Python => diffvet_core::AnalyzerPreset::Python,
            Self::Go => diffvet_core::AnalyzerPreset::Go,
            Self::Lsp => diffvet_core::AnalyzerPreset::Lsp,
        }
    }
}

/// Arguments for `diffvet analyzer`.
#[derive(Debug, Args, PartialEq, Eq)]
pub struct AnalyzerArgs {
    /// Analyzer management operation to run.
    #[command(subcommand)]
    pub action: AnalyzerAction,
}

/// Subcommands under `diffvet analyzer`.
#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum AnalyzerAction {
    /// List configured `[[analyzers]]` from user and repository config layers.
    List(AnalyzerListArgs),
    /// Verify analyzer binaries on `PATH` and run a synthetic `v1` protocol handshake.
    Doctor(AnalyzerDoctorArgs),
}

/// Supported output formats for `diffvet analyzer` subcommands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum AnalyzerOutputFormat {
    /// Human-readable terminal output.
    #[default]
    Human,
    /// Machine-readable JSON output.
    Json,
}

/// Arguments for `diffvet analyzer list`.
#[derive(Debug, Args, PartialEq, Eq, Default)]
pub struct AnalyzerListArgs {
    /// Output format (`human` or `json`).
    #[arg(long, value_enum, default_value_t = AnalyzerOutputFormat::Human)]
    pub format: AnalyzerOutputFormat,
    /// Preview trust status as if `--trust-analyzers` were enabled for repository commands.
    #[arg(long)]
    pub trust_analyzers: bool,
}

/// Arguments for `diffvet analyzer doctor`.
#[derive(Debug, Args, PartialEq, Eq, Default)]
pub struct AnalyzerDoctorArgs {
    /// Optional configured analyzer name to diagnose (defaults to all configured analyzers).
    pub name: Option<String>,
    /// Output format (`human` or `json`).
    #[arg(long, value_enum, default_value_t = AnalyzerOutputFormat::Human)]
    pub format: AnalyzerOutputFormat,
    /// Allow executing `[[analyzers]]` commands declared in repository `.diffvet.toml` files.
    #[arg(long)]
    pub trust_analyzers: bool,
}

/// Arguments for `diffvet languages`.
#[derive(Debug, Args, PartialEq, Eq)]
pub struct LanguagesArgs {
    /// Output format for the language inventory (`human` or `json`).
    #[arg(long, value_enum, default_value_t = LanguagesFormat::Human)]
    pub format: LanguagesFormat,
}

/// Supported output formats for `diffvet languages`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LanguagesFormat {
    /// Human-readable terminal summary.
    Human,
    /// Machine-readable JSON output.
    Json,
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use clap::{CommandFactory, Parser, error::ErrorKind};

    use super::{
        AnalyzerAction, AnalyzerArgs, AnalyzerDoctorArgs, AnalyzerListArgs, AnalyzerOutputFormat,
        AnalyzerPresetArg, CheckArgs, CheckpointAction, CheckpointArgs, Cli, Command, InitArgs,
        LanguagesArgs, LanguagesFormat, OutputFormat, PromptArgs, ReviewArgs, SeverityThreshold,
    };

    #[test]
    fn clap_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn defaults_bare_invocation_to_review() {
        let cli = Cli::try_parse_from(["diffvet"]).unwrap();
        assert_eq!(cli.command, None);
        assert_eq!(cli.into_command(), Command::Review(ReviewArgs::default()));
        assert_eq!(
            ReviewArgs::default(),
            ReviewArgs {
                range: None,
                staged: false,
                since_last: false,
                output: None,
                trust_analyzers: false,
                ignore_comments: false,
                structural: false,
            }
        );
    }

    #[test]
    fn preserves_help_version_and_rejects_unknown_flags() {
        for flag in ["--help", "-h"] {
            let err = Cli::try_parse_from(["diffvet", flag]).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::DisplayHelp);
            let rendered = err.to_string();
            assert!(
                rendered.contains("defaults to `diffvet review`"),
                "expected help text for `{flag}` to mention default review behavior, got:\n{rendered}"
            );
        }

        for flag in ["--version", "-V"] {
            let err = Cli::try_parse_from(["diffvet", flag]).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::DisplayVersion);
        }

        let unknown_flag = Cli::try_parse_from(["diffvet", "--unknown-flag"]).unwrap_err();
        assert_eq!(unknown_flag.kind(), ErrorKind::UnknownArgument);

        let unknown_subcommand = Cli::try_parse_from(["diffvet", "not-a-command"]).unwrap_err();
        assert_eq!(unknown_subcommand.kind(), ErrorKind::InvalidSubcommand);
    }

    #[test]
    fn parses_review_subcommand() {
        let bare_review = Cli::try_parse_from(["diffvet", "review"]).unwrap();
        assert_eq!(
            bare_review.command,
            Some(Command::Review(ReviewArgs::default()))
        );
        assert_eq!(
            bare_review.into_command(),
            Command::Review(ReviewArgs::default())
        );

        let range_cli = Cli::try_parse_from([
            "diffvet",
            "review",
            "main..HEAD",
            "--output",
            "stdout",
            "--ignore-comments",
            "--structural",
        ])
        .unwrap();

        assert_eq!(
            range_cli.command,
            Some(Command::Review(ReviewArgs {
                range: Some("main..HEAD".to_owned()),
                staged: false,
                since_last: false,
                output: Some("stdout".to_owned()),
                trust_analyzers: false,
                ignore_comments: true,
                structural: true,
            }))
        );

        let staged_cli = Cli::try_parse_from(["diffvet", "review", "--staged"]).unwrap();
        assert_eq!(
            staged_cli.command,
            Some(Command::Review(ReviewArgs {
                range: None,
                staged: true,
                since_last: false,
                output: None,
                trust_analyzers: false,
                ignore_comments: false,
                structural: false,
            }))
        );

        let since_last_cli = Cli::try_parse_from(["diffvet", "review", "--since-last"]).unwrap();
        assert_eq!(
            since_last_cli.command,
            Some(Command::Review(ReviewArgs {
                range: None,
                staged: false,
                since_last: true,
                output: None,
                trust_analyzers: false,
                ignore_comments: false,
                structural: false,
            }))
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
            Some(Command::Check(CheckArgs {
                range: None,
                staged: true,
                since_last: false,
                format: OutputFormat::Json,
                sarif_out: None,
                markdown_out: None,
                fail_on: Some(SeverityThreshold::Error),
                trust_analyzers: false,
                ignore_comments: false,
            }))
        );

        let since_last = Cli::try_parse_from(["diffvet", "check", "--since-last"]).unwrap();
        assert_eq!(
            since_last.command,
            Some(Command::Check(CheckArgs {
                range: None,
                staged: false,
                since_last: true,
                format: OutputFormat::Human,
                sarif_out: None,
                markdown_out: None,
                fail_on: None,
                trust_analyzers: false,
                ignore_comments: false,
            }))
        );

        let sarif = Cli::try_parse_from(["diffvet", "check", "--format", "sarif"]).unwrap();
        assert_eq!(
            sarif.command,
            Some(Command::Check(CheckArgs {
                range: None,
                staged: false,
                since_last: false,
                format: OutputFormat::Sarif,
                sarif_out: None,
                markdown_out: None,
                fail_on: None,
                trust_analyzers: false,
                ignore_comments: false,
            }))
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
            "--trust-analyzers",
            "--ignore-comments",
        ])
        .unwrap();
        assert_eq!(
            github.command,
            Some(Command::Check(CheckArgs {
                range: Some("origin/main...HEAD".to_owned()),
                staged: false,
                since_last: false,
                format: OutputFormat::Github,
                sarif_out: Some(PathBuf::from("out/diffvet.sarif")),
                markdown_out: Some(PathBuf::from("out/summary.md")),
                fail_on: Some(SeverityThreshold::Warn),
                trust_analyzers: true,
                ignore_comments: true,
            }))
        );
    }

    #[test]
    fn parses_prompt_checkpoint_and_init_subcommands() {
        let prompt = Cli::try_parse_from(["diffvet", "prompt"]).unwrap();
        assert_eq!(prompt.command, Some(Command::Prompt(PromptArgs::default())));

        let prompt_copy = Cli::try_parse_from(["diffvet", "prompt", "--copy"]).unwrap();
        assert_eq!(
            prompt_copy.command,
            Some(Command::Prompt(PromptArgs {
                copy: true,
                output: None,
                run_hook: false,
            }))
        );

        let prompt_file =
            Cli::try_parse_from(["diffvet", "prompt", "--output", "file:out.md", "--run-hook"])
                .unwrap();
        assert_eq!(
            prompt_file.command,
            Some(Command::Prompt(PromptArgs {
                copy: false,
                output: Some("file:out.md".to_owned()),
                run_hook: true,
            }))
        );

        assert!(
            Cli::try_parse_from(["diffvet", "prompt", "--copy", "--output", "stdout"]).is_err()
        );

        let list = Cli::try_parse_from(["diffvet", "checkpoint", "list"]).unwrap();
        assert_eq!(
            list.command,
            Some(Command::Checkpoint(CheckpointArgs {
                action: CheckpointAction::List,
            }))
        );

        let clear = Cli::try_parse_from(["diffvet", "checkpoint", "clear"]).unwrap();
        assert_eq!(
            clear.command,
            Some(Command::Checkpoint(CheckpointArgs {
                action: CheckpointAction::Clear,
            }))
        );

        let init = Cli::try_parse_from(["diffvet", "init"]).unwrap();
        assert_eq!(
            init.command,
            Some(Command::Init(InitArgs {
                force: false,
                analyzers: Vec::new(),
            }))
        );

        let init_force = Cli::try_parse_from([
            "diffvet",
            "init",
            "--force",
            "--analyzer",
            "roslyn",
            "--analyzer",
            "ts",
        ])
        .unwrap();
        assert_eq!(
            init_force.command,
            Some(Command::Init(InitArgs {
                force: true,
                analyzers: vec![AnalyzerPresetArg::Roslyn, AnalyzerPresetArg::Ts],
            }))
        );

        assert!(Cli::try_parse_from(["diffvet", "init", "--analyzer", "unknown"]).is_err());

        let langs_default = Cli::try_parse_from(["diffvet", "languages"]).unwrap();
        assert_eq!(
            langs_default.command,
            Some(Command::Languages(LanguagesArgs {
                format: LanguagesFormat::Human,
            }))
        );

        let langs_json = Cli::try_parse_from(["diffvet", "languages", "--format", "json"]).unwrap();
        assert_eq!(
            langs_json.command,
            Some(Command::Languages(LanguagesArgs {
                format: LanguagesFormat::Json,
            }))
        );

        assert!(Cli::try_parse_from(["diffvet", "languages", "--format", "sarif"]).is_err());
    }

    #[test]
    fn parses_analyzer_subcommand() {
        let analyzer_list =
            Cli::try_parse_from(["diffvet", "analyzer", "list", "--format", "json"]).unwrap();
        assert_eq!(
            analyzer_list.command,
            Some(Command::Analyzer(AnalyzerArgs {
                action: AnalyzerAction::List(AnalyzerListArgs {
                    format: AnalyzerOutputFormat::Json,
                    trust_analyzers: false,
                }),
            }))
        );

        let analyzer_doctor = Cli::try_parse_from([
            "diffvet",
            "analyzer",
            "doctor",
            "roslyn",
            "--format",
            "json",
            "--trust-analyzers",
        ])
        .unwrap();
        assert_eq!(
            analyzer_doctor.command,
            Some(Command::Analyzer(AnalyzerArgs {
                action: AnalyzerAction::Doctor(AnalyzerDoctorArgs {
                    name: Some("roslyn".to_owned()),
                    format: AnalyzerOutputFormat::Json,
                    trust_analyzers: true,
                }),
            }))
        );
    }
}
