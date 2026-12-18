//! First-party Rust Deep Analyzer sidecar (`diffvet-rust`) implementing the `diffvet`
//! Deep Analyzer Sidecar Protocol (`v1`, JSON over stdio).
//!
//! Combines Cargo workspace metadata, non-mutating snapshot overlays, hunk-scoped `cargo clippy` /
//! `rustc` diagnostics, `pub` / `pub(crate)` API breaking-change detection, cross-crate caller
//! impact scanning, and `#[cfg(test)]`-aware production hazard checks.

pub mod analyzer;
pub mod api_diff;
pub mod ast_hazards;
pub mod caller_impact;
pub mod cargo_runner;
pub mod hunks;
pub mod overlay;
pub mod protocol;
pub mod test_regions;
pub mod workspace;

use std::io::{BufRead, Write};

use protocol::{
    AnalyzeRequest, PROTOCOL_VERSION, SidecarDiagnostic, SidecarDiagnosticLevel, SidecarDone,
    SidecarMessage, hello_message, write_message,
};

/// Runs the Protocol `v1` stdio loop reading one JSON [`AnalyzeRequest`] from `input` and
/// streaming NDJSON [`SidecarMessage`] records to `output`.
///
/// Returns the process exit code (`0` on normal completion, `2` on malformed input JSON).
///
/// # Errors
/// Returns an [`std::io::Error`] if reading from `input` or writing to `output` / `err_out` fails.
pub fn run_stdio<R: BufRead, W: Write, E: Write>(
    mut input: R,
    output: &mut W,
    err_out: &mut E,
) -> std::io::Result<i32> {
    write_message(output, &hello_message())?;

    let mut raw_request = String::new();
    input.read_to_string(&mut raw_request)?;

    if raw_request.trim().is_empty() {
        write_message(
            output,
            &SidecarMessage::Diagnostic(SidecarDiagnostic {
                level: SidecarDiagnosticLevel::Warn,
                message: "Empty analysis request received on stdin.".to_owned(),
            }),
        )?;
        write_message(
            output,
            &SidecarMessage::Done(SidecarDone {
                files_analyzed: Some(0),
                duration_ms: Some(0),
            }),
        )?;
        return Ok(0);
    }

    let request: AnalyzeRequest = match serde_json::from_str(&raw_request) {
        Ok(req) => req,
        Err(err) => {
            writeln!(err_out, "diffvet-rust: invalid request JSON: {err}")?;
            return Ok(2);
        }
    };

    if request.protocol_version != PROTOCOL_VERSION {
        write_message(
            output,
            &SidecarMessage::Diagnostic(SidecarDiagnostic {
                level: SidecarDiagnosticLevel::Warn,
                message: format!(
                    "Unsupported protocol_version {}; expected {PROTOCOL_VERSION}.",
                    request.protocol_version
                ),
            }),
        )?;
        write_message(
            output,
            &SidecarMessage::Done(SidecarDone {
                files_analyzed: Some(0),
                duration_ms: Some(0),
            }),
        )?;
        return Ok(0);
    }

    // Fast empty-file `doctor` probe: immediately emit `done` without touching Cargo.
    if request.files.is_empty() {
        write_message(
            output,
            &SidecarMessage::Done(SidecarDone {
                files_analyzed: Some(0),
                duration_ms: Some(0),
            }),
        )?;
        return Ok(0);
    }

    let result = analyzer::analyze_request(&request);

    for diag in result.diagnostics {
        write_message(output, &SidecarMessage::Diagnostic(diag))?;
    }
    for finding in result.findings {
        write_message(output, &SidecarMessage::Finding(finding))?;
    }
    for meta in result.metadata {
        write_message(output, &SidecarMessage::Metadata(meta))?;
    }

    write_message(
        output,
        &SidecarMessage::Done(SidecarDone {
            files_analyzed: Some(result.files_analyzed),
            duration_ms: Some(result.duration_ms),
        }),
    )?;

    Ok(0)
}
