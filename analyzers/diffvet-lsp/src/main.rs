//! `diffvet-lsp` CLI entrypoint implementing the `diffvet` Deep Analyzer sidecar contract
//! (`--stdio`, `--version`/`-V`, `--help`/`-h`, `--server`, and Protocol `v2` warm IPC sessions).

use std::io::{self, BufReader};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use diffvet_lsp::analysis::split_command_string;
use diffvet_lsp::protocol::{
    ENV_SESSION_ENDPOINT, ENV_SESSION_IDLE_TTL_SECS, SIDECAR_NAME, SIDECAR_VERSION,
};
use diffvet_lsp::session::{DEFAULT_IDLE_TTL_SECS, run_oneshot_stdio, run_warm_unix_server};

const USAGE: &str = "\
diffvet-lsp — Generic LSP Deep Analyzer bridge for diffvet (Protocol v1 stdio & v2 warm IPC)

USAGE:
    diffvet-lsp [OPTIONS] [-- <SERVER_CMD> [SERVER_ARGS...]]

OPTIONS:
    --stdio                    Run one-shot Protocol v1 JSON-over-stdio mode (default)
    --server <CMD>             Target LSP server executable (or quoted command string)
    --server-arg <ARG>         Additional argument appended to --server (repeatable)
    --listen <PATH>            Run Protocol v2 warm IPC server listening on <PATH>
    --warm-endpoint <PATH>     Alias for --listen <PATH>
    --idle-ttl-secs <SECS>     Idle auto-shutdown TTL for warm mode (default: 300)
    -V, --version              Print version and exit
    -h, --help                 Print help and exit

ENVIRONMENT (Protocol v2 warm mode):
    DIFFVET_SESSION_ENDPOINT        Local IPC endpoint path (enables warm mode)
    DIFFVET_SESSION_IDLE_TTL_SECS   Idle auto-shutdown TTL in seconds

TARGET LSP SERVER PRECEDENCE:
    CLI `--server` / trailing `-- <cmd>` takes precedence over `options.server_command`
    so a user-trusted command cannot be overridden by repository `.diffvet.toml` options.
";

#[derive(Debug, Default)]
struct CliArgs {
    show_help: bool,
    show_version: bool,
    server: Vec<String>,
    warm_endpoint: Option<PathBuf>,
    idle_ttl_secs: Option<u64>,
}

fn parse_args(raw_args: &[String]) -> Result<CliArgs, String> {
    let mut parsed = CliArgs::default();
    let mut idx = 0;

    while idx < raw_args.len() {
        let arg = raw_args[idx].as_str();
        match arg {
            "-h" | "--help" => {
                parsed.show_help = true;
                return Ok(parsed);
            }
            "-V" | "--version" => {
                parsed.show_version = true;
                return Ok(parsed);
            }
            "--stdio" => {}
            "--server" => {
                idx += 1;
                let Some(val) = raw_args.get(idx) else {
                    return Err("`--server` requires a command argument".to_owned());
                };
                let Some(tokens) = split_command_string(val) else {
                    return Err("`--server` command cannot be empty".to_owned());
                };
                parsed.server.extend(tokens);
            }
            "--server-arg" => {
                idx += 1;
                let Some(val) = raw_args.get(idx) else {
                    return Err("`--server-arg` requires an argument".to_owned());
                };
                parsed.server.push(val.clone());
            }
            "--listen" | "--warm-endpoint" => {
                idx += 1;
                let Some(val) = raw_args.get(idx) else {
                    return Err(format!("`{arg}` requires a socket/pipe path"));
                };
                if val.trim().is_empty() {
                    return Err(format!("`{arg}` path cannot be empty"));
                }
                parsed.warm_endpoint = Some(PathBuf::from(val));
            }
            "--idle-ttl-secs" => {
                idx += 1;
                let Some(val) = raw_args.get(idx) else {
                    return Err("`--idle-ttl-secs` requires a positive integer".to_owned());
                };
                let secs = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid `--idle-ttl-secs` value `{val}`"))?;
                if secs == 0 {
                    return Err("`--idle-ttl-secs` must be greater than 0".to_owned());
                }
                parsed.idle_ttl_secs = Some(secs);
            }
            "--" => {
                parsed.server.extend_from_slice(&raw_args[idx + 1..]);
                break;
            }
            other => {
                return Err(format!(
                    "unrecognized argument `{other}` (run `diffvet-lsp --help` for usage)"
                ));
            }
        }
        idx += 1;
    }

    Ok(parsed)
}

fn main() -> ExitCode {
    match run_cli() {
        Ok(code) => code,
        Err((code, msg)) => {
            eprintln!("diffvet-lsp: {msg}");
            code
        }
    }
}

fn run_cli() -> Result<ExitCode, (ExitCode, String)> {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let cli = parse_args(&raw_args).map_err(|msg| (ExitCode::from(2), msg))?;

    if cli.show_help {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    }
    if cli.show_version {
        println!("{SIDECAR_NAME} {SIDECAR_VERSION}");
        return Ok(ExitCode::SUCCESS);
    }

    let cli_server = (!cli.server.is_empty()).then_some(cli.server.as_slice());

    let warm_endpoint = cli.warm_endpoint.or_else(|| {
        std::env::var_os(ENV_SESSION_ENDPOINT)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    });

    if let Some(endpoint) = warm_endpoint {
        let idle_ttl_secs = cli
            .idle_ttl_secs
            .or_else(|| {
                std::env::var(ENV_SESSION_IDLE_TTL_SECS)
                    .ok()
                    .and_then(|v| v.parse::<u64>().ok())
                    .filter(|&secs| secs > 0)
            })
            .unwrap_or(DEFAULT_IDLE_TTL_SECS);

        run_warm_unix_server(&endpoint, Duration::from_secs(idle_ttl_secs), cli_server)
            .map_err(|err| (ExitCode::FAILURE, format!("warm session error: {err}")))?;
        return Ok(ExitCode::SUCCESS);
    }

    let stdin = io::stdin();
    let stdout = io::stdout();
    let reader = BufReader::new(stdin.lock());
    let writer = stdout.lock();

    run_oneshot_stdio(reader, writer, cli_server)
        .map_err(|err| (ExitCode::FAILURE, err.to_string()))?;
    Ok(ExitCode::SUCCESS)
}
