"""CLI entry point for `diffvet-python` (Deep Analyzer Sidecar Protocol v1 over stdio)."""

from __future__ import annotations

import json
import shlex
import sys
import time
from typing import Any, Sequence, TextIO

from diffvet_python import ANALYZER_NAME, ANALYZER_VERSION, PROTOCOL_VERSION
from diffvet_python.protocol import (
    AnalyzeRequest,
    RuntimeConfig,
    SidecarDiagnostic,
    done_message,
    hello_message,
)

USAGE = f"""Usage: {ANALYZER_NAME} [--stdio] [--backend-cmd <CMD>] [--ruff-cmd <CMD>] [--use-repo-venv] [--version] [--help]

First-party Python Deep Analyzer sidecar for diffvet (Protocol v1).
Reads one JSON AnalyzeRequest from stdin and streams NDJSON records to stdout.

Options:
      --stdio                 Run in JSON-over-stdio mode (default)
      --backend-cmd <CMD>     Trusted command override for the type-checker backend
      --backend-arg <ARG>     Additional argument passed to `--backend-cmd` (repeatable)
      --ruff-cmd <CMD>        Trusted command override for optional `ruff` semantic pass
      --ruff-arg <ARG>        Additional argument passed to `--ruff-cmd` (repeatable)
      --use-repo-venv         Allow resolving backends from `<repo_root>/.venv` or `venv`
  -V, --version               Print version and exit
  -h, --help                  Print this help message and exit
"""


def _write_json(output: TextIO, payload: dict[str, Any]) -> None:
    output.write(json.dumps(payload, separators=(",", ":"), ensure_ascii=False) + "\n")
    output.flush()


def _elapsed_ms(started: float) -> int:
    return max(0, int((time.monotonic() - started) * 1000))


def _finish_with_warning(output: TextIO, message: str, started: float) -> int:
    _write_json(output, SidecarDiagnostic(level="warn", message=message).to_dict())
    _write_json(output, done_message(files_analyzed=0, duration_ms=_elapsed_ms(started)))
    return 0


def run_stdio(
    input_stream: TextIO,
    output_stream: TextIO,
    error_stream: TextIO,
    *,
    runtime: RuntimeConfig | None = None,
) -> int:
    """Execute one Protocol v1 JSON-over-stdio analysis request."""
    started = time.monotonic()
    _write_json(output_stream, hello_message())

    raw_request = input_stream.read().strip()
    if not raw_request:
        return _finish_with_warning(
            output_stream,
            "Empty analysis request received on stdin.",
            started,
        )

    try:
        parsed = json.loads(raw_request)
    except json.JSONDecodeError as exc:
        error_stream.write(f"{ANALYZER_NAME}: invalid request JSON: {exc}\n")
        error_stream.flush()
        return 2

    if not isinstance(parsed, dict):
        error_stream.write(f"{ANALYZER_NAME}: request payload must be a JSON object\n")
        error_stream.flush()
        return 2

    request = AnalyzeRequest.from_dict(parsed)
    if request.protocol_version != PROTOCOL_VERSION:
        return _finish_with_warning(
            output_stream,
            f"Unsupported protocol_version {parsed.get('protocol_version')!r}; "
            f"expected {PROTOCOL_VERSION}.",
            started,
        )

    # Fast empty-file doctor probe: emit hello + done immediately without scanning the repo
    # or invoking external type-checker backends.
    if not request.files:
        _write_json(
            output_stream,
            done_message(files_analyzed=0, duration_ms=_elapsed_ms(started)),
        )
        return 0

    from diffvet_python.analyzer import analyze_request

    result = analyze_request(request, runtime=runtime)
    for diag in result.diagnostics:
        _write_json(output_stream, diag.to_dict())
    for finding in result.findings:
        _write_json(output_stream, finding.to_dict())
    for meta in result.metadata:
        _write_json(output_stream, meta.to_dict())

    _write_json(
        output_stream,
        done_message(
            files_analyzed=result.files_analyzed,
            duration_ms=result.duration_ms,
        ),
    )
    return 0


def run_cli(
    argv: Sequence[str],
    input_stream: TextIO | None = None,
    output_stream: TextIO | None = None,
    error_stream: TextIO | None = None,
) -> int:
    """Parse CLI arguments and run `diffvet-python`."""
    in_io = input_stream if input_stream is not None else sys.stdin
    out_io = output_stream if output_stream is not None else sys.stdout
    err_io = error_stream if error_stream is not None else sys.stderr

    backend_parts: list[str] = []
    backend_extra_args: list[str] = []
    ruff_parts: list[str] = []
    ruff_extra_args: list[str] = []
    allow_repo_venv = False

    idx = 0
    args = list(argv)
    while idx < len(args):
        arg = args[idx]
        if arg in ("--version", "-V"):
            out_io.write(f"{ANALYZER_NAME} {ANALYZER_VERSION}\n")
            out_io.flush()
            return 0
        if arg in ("--help", "-h"):
            out_io.write(USAGE)
            out_io.flush()
            return 0
        if arg == "--stdio":
            idx += 1
            continue
        if arg == "--use-repo-venv":
            allow_repo_venv = True
            idx += 1
            continue
        if arg in ("--backend-cmd", "--backend-arg", "--ruff-cmd", "--ruff-arg"):
            if idx + 1 >= len(args):
                err_io.write(f"{ANALYZER_NAME}: `{arg}` requires a value\n")
                err_io.flush()
                return 2
            val = args[idx + 1]
            idx += 2
            if arg == "--backend-cmd":
                backend_parts = _split_cmd(val)
            elif arg == "--backend-arg":
                backend_extra_args.append(val)
            elif arg == "--ruff-cmd":
                ruff_parts = _split_cmd(val)
            else:
                ruff_extra_args.append(val)
            continue
        err_io.write(
            f"{ANALYZER_NAME}: unrecognized argument `{arg}` (run with `--help` for usage)\n"
        )
        err_io.flush()
        return 2

    backend_cmd = tuple(backend_parts + backend_extra_args) if backend_parts else None
    ruff_cmd = tuple(ruff_parts + ruff_extra_args) if ruff_parts else None
    runtime = RuntimeConfig(
        backend_command=backend_cmd,
        ruff_command=ruff_cmd,
        allow_repo_venv=allow_repo_venv,
    )

    try:
        return run_stdio(in_io, out_io, err_io, runtime=runtime)
    except Exception as exc:  # pragma: no cover - defensive top-level guard
        err_io.write(f"{ANALYZER_NAME}: fatal error: {exc}\n")
        err_io.flush()
        return 1


def _split_cmd(raw: str) -> list[str]:
    try:
        return [p for p in shlex.split(raw) if p]
    except ValueError:
        return [p for p in raw.split() if p]


def main(argv: Sequence[str] | None = None) -> int:
    """Console script entry point registered in pyproject.toml."""
    args = list(sys.argv[1:] if argv is None else argv)
    return run_cli(args)
