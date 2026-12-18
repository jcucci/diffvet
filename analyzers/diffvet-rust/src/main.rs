//! CLI entry point for `diffvet-rust`, the first-party Rust Deep Analyzer sidecar for `diffvet`.

use std::io::{self, Write};
use std::process::ExitCode;

use diffvet_rust::protocol::{ANALYZER_NAME, ANALYZER_VERSION};
use diffvet_rust::run_stdio;

const USAGE: &str = "\
Usage: diffvet-rust [--stdio] [--version] [--help]

First-party Rust Deep Analyzer sidecar for diffvet (Protocol v1).
Reads one JSON AnalyzeRequest from stdin and streams NDJSON records to stdout.

Options:
      --stdio    Run in JSON-over-stdio mode (default)
  -V, --version  Print version and exit
  -h, --help     Print this help message and exit
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    for arg in &args {
        match arg.as_str() {
            "--version" | "-V" => {
                let mut stdout = io::stdout().lock();
                let _ = writeln!(stdout, "{ANALYZER_NAME} {ANALYZER_VERSION}");
                return ExitCode::SUCCESS;
            }
            "--help" | "-h" => {
                let mut stdout = io::stdout().lock();
                let _ = write!(stdout, "{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--stdio" => {}
            other => {
                let mut stderr = io::stderr().lock();
                let _ = writeln!(
                    stderr,
                    "{ANALYZER_NAME}: unrecognized argument `{other}` (run with `--help` for usage)"
                );
                return ExitCode::from(2);
            }
        }
    }

    let stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();

    match run_stdio(stdin, &mut stdout, &mut stderr) {
        Ok(0) => ExitCode::SUCCESS,
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(err) => {
            let _ = writeln!(stderr, "{ANALYZER_NAME}: I/O error: {err}");
            ExitCode::from(1)
        }
    }
}
