"""Protocol v1, CLI contract, doctor probe, and path/overlay security tests."""

from __future__ import annotations

import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from diffvet_python import ANALYZER_NAME, ANALYZER_VERSION, PROTOCOL_VERSION
from diffvet_python.cli import run_cli
from diffvet_python.overlay import needs_overlay, prepare_workspace
from diffvet_python.protocol import (
    AnalyzeFileRequest,
    resolve_repo_path,
    sanitize_safe_rel_path,
)

FIXTURE_ROOT = Path(__file__).resolve().parent.parent / "fixtures" / "sample_project"


def _invoke_cli(
    argv: list[str],
    payload: dict | str | None = None,
) -> tuple[int, list[dict], str, str]:
    stdin_text = (
        payload
        if isinstance(payload, str)
        else (json.dumps(payload) + "\n" if payload is not None else "")
    )
    out = io.StringIO()
    err = io.StringIO()
    code = run_cli(argv, input_stream=io.StringIO(stdin_text), output_stream=out, error_stream=err)
    raw_out = out.getvalue()
    records: list[dict] = []
    for line in raw_out.splitlines():
        stripped = line.strip()
        if stripped.startswith("{") and stripped.endswith("}"):
            records.append(json.loads(stripped))
    return code, records, raw_out, err.getvalue()


class TestProtocolAndCli(unittest.TestCase):
    def test_version_and_help_flags(self) -> None:
        for flag in ("--version", "-V"):
            code, _, raw_out, err = _invoke_cli([flag])
            self.assertEqual(code, 0)
            self.assertEqual(raw_out.strip(), f"{ANALYZER_NAME} {ANALYZER_VERSION}")
            self.assertEqual(err, "")

        for flag in ("--help", "-h"):
            code, _, raw_out, err = _invoke_cli([flag])
            self.assertEqual(code, 0)
            self.assertIn("--stdio", raw_out)
            self.assertIn("--version", raw_out)
            self.assertEqual(err, "")

    def test_unknown_argument_exits_2_on_stderr(self) -> None:
        code, _, raw_out, err = _invoke_cli(["--unknown-flag"])
        self.assertEqual(code, 2)
        self.assertEqual(raw_out, "")
        self.assertIn("unrecognized argument", err)

    def test_empty_file_doctor_probe_is_fast_and_silent_on_backends(self) -> None:
        code, records, raw_out, err = _invoke_cli(
            ["--stdio"],
            {
                "protocol_version": PROTOCOL_VERSION,
                "analyzer": "python",
                "repo_root": str(FIXTURE_ROOT),
                "source_label": "doctor",
                "options": {"backend": "mypy"},
                "files": [],
            },
        )
        self.assertEqual(code, 0)
        self.assertEqual(err, "")
        self.assertEqual(len(records), 2, f"Expected hello + done only, got: {raw_out}")
        self.assertEqual(records[0]["type"], "hello")
        self.assertEqual(records[0]["protocol_version"], PROTOCOL_VERSION)
        self.assertEqual(records[0]["analyzer"], ANALYZER_NAME)
        self.assertEqual(records[0]["version"], ANALYZER_VERSION)
        self.assertEqual(records[1]["type"], "done")
        self.assertEqual(records[1]["files_analyzed"], 0)
        self.assertIsInstance(records[1]["duration_ms"], int)

    def test_default_stdio_mode_without_flag(self) -> None:
        code, records, _, err = _invoke_cli(
            [],
            {
                "protocol_version": PROTOCOL_VERSION,
                "analyzer": "python",
                "repo_root": str(FIXTURE_ROOT),
                "source_label": "working tree",
                "files": [],
            },
        )
        self.assertEqual(code, 0)
        self.assertEqual(err, "")
        self.assertEqual([r["type"] for r in records], ["hello", "done"])

    def test_empty_stdin_emits_warning_and_exits_zero(self) -> None:
        code, records, _, err = _invoke_cli(["--stdio"], "")
        self.assertEqual(code, 0)
        self.assertEqual(err, "")
        self.assertEqual([r["type"] for r in records], ["hello", "diagnostic", "done"])
        self.assertEqual(records[1]["level"], "warn")

    def test_unsupported_protocol_version_emits_diagnostic(self) -> None:
        code, records, _, err = _invoke_cli(
            ["--stdio"],
            {
                "protocol_version": 99,
                "analyzer": "python",
                "repo_root": str(FIXTURE_ROOT),
                "files": [],
            },
        )
        self.assertEqual(code, 0)
        self.assertEqual(err, "")
        self.assertEqual([r["type"] for r in records], ["hello", "diagnostic", "done"])
        self.assertIn("99", records[1]["message"])

    def test_invalid_json_logs_to_stderr_only_and_exits_2(self) -> None:
        code, records, raw_out, err = _invoke_cli(["--stdio"], "{not valid json")
        self.assertEqual(code, 2)
        self.assertIn("invalid request JSON", err)
        # Only valid hello JSON line may appear on stdout; no error text on stdout.
        lines = [ln for ln in raw_out.splitlines() if ln.strip()]
        self.assertEqual(len(lines), 1)
        self.assertEqual(records[0]["type"], "hello")

    def test_custom_analyzer_prefix_used_in_rule_ids(self) -> None:
        before = (FIXTURE_ROOT / "src/shop/orders.py").read_text(encoding="utf-8")
        after = before.replace(
            'def format_receipt(order_id: str) -> str:',
            'def format_receipt(order_id: str, include_tax: bool) -> str:',
        )
        code, records, _, err = _invoke_cli(
            ["--stdio"],
            {
                "protocol_version": PROTOCOL_VERSION,
                "analyzer": "pydeep",
                "repo_root": str(FIXTURE_ROOT),
                "source_label": "staged",
                "options": {"backend": "none", "ruff": False},
                "files": [
                    {
                        "path": "src/shop/orders.py",
                        "status": "modified",
                        "hunks": [
                            {
                                "hunk_id": "h1",
                                "old_start": 12,
                                "old_count": 2,
                                "new_start": 12,
                                "new_count": 2,
                                "added_lines": [12],
                                "removed_lines": [12],
                            }
                        ],
                        "before_content": before,
                        "after_content": after,
                    }
                ],
            },
        )
        self.assertEqual(code, 0)
        self.assertEqual(err, "")
        findings = [r for r in records if r["type"] == "finding"]
        self.assertTrue(
            any(f["rule_id"] == "pydeep.api-breaking-change" for f in findings),
            f"Expected pydeep prefix in findings: {findings}",
        )

    def test_path_sanitization_and_overlay_confinement(self) -> None:
        self.assertIsNone(sanitize_safe_rel_path("../secret.py"))
        self.assertIsNone(sanitize_safe_rel_path("/etc/passwd"))
        self.assertIsNone(sanitize_safe_rel_path("C:\\Windows\\foo.py"))
        self.assertIsNone(sanitize_safe_rel_path("src/\x00evil.py"))
        self.assertEqual(sanitize_safe_rel_path("./src\\app\\mod.py"), "src/app/mod.py")

        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            repo = base / "repo"
            (repo / "pkg").mkdir(parents=True)
            disk_file = repo / "pkg" / "mod.py"
            disk_file.write_text("x = 1\n", encoding="utf-8")
            (repo / "pyproject.toml").write_text("[project]\nname='demo'\n", encoding="utf-8")
            (repo / "large.bin").write_bytes(b"\x00\x01\x02")

            outside = base / "outside.py"
            outside.write_text("original\n", encoding="utf-8")

            self.assertIsNone(resolve_repo_path(repo, "../outside.py"))
            self.assertIsNotNone(resolve_repo_path(repo, "pkg/mod.py"))

            files = [
                AnalyzeFileRequest(
                    path="pkg/mod.py",
                    status="modified",
                    after_content="x = 2\n",
                ),
                AnalyzeFileRequest(
                    path="../outside.py",
                    status="modified",
                    after_content="pwned\n",
                ),
                AnalyzeFileRequest(
                    path=str(outside),
                    status="deleted",
                ),
            ]
            self.assertTrue(needs_overlay(repo, files))
            with prepare_workspace(repo, files) as ws:
                self.assertTrue(ws.is_overlay)
                self.assertEqual(
                    (ws.exec_root / "pkg" / "mod.py").read_text(encoding="utf-8"),
                    "x = 2\n",
                )
                # Python config is copied, while non-Python binary assets are skipped.
                self.assertTrue((ws.exec_root / "pyproject.toml").is_file())
                self.assertFalse((ws.exec_root / "large.bin").exists())
                # Original repo and outside file are completely untouched.
                self.assertEqual(disk_file.read_text(encoding="utf-8"), "x = 1\n")
                self.assertEqual(outside.read_text(encoding="utf-8"), "original\n")

    def test_subprocess_module_invocation_streams_valid_ndjson(self) -> None:
        src_dir = str(Path(__file__).resolve().parent.parent / "src")
        env = dict(os.environ)
        env["PYTHONPATH"] = src_dir

        before = (FIXTURE_ROOT / "src/shop/orders.py").read_text(encoding="utf-8")
        after = before.replace(
            'def create_order(customer_id: str, amount_cents: int, currency: str = "USD") -> str:',
            "def create_order(customer_id: str, amount_cents: int) -> str:",
        )
        payload = json.dumps(
            {
                "protocol_version": PROTOCOL_VERSION,
                "analyzer": "python",
                "repo_root": str(FIXTURE_ROOT),
                "source_label": "working tree",
                "options": {"backend": "none", "ruff": False},
                "files": [
                    {
                        "path": "src/shop/orders.py",
                        "status": "modified",
                        "hunks": [
                            {
                                "hunk_id": "h-sub-1",
                                "old_start": 8,
                                "old_count": 2,
                                "new_start": 8,
                                "new_count": 2,
                                "added_lines": [8],
                                "removed_lines": [8],
                            }
                        ],
                        "before_content": before,
                        "after_content": after,
                    }
                ],
            }
        )
        proc = subprocess.run(
            [sys.executable, "-m", "diffvet_python", "--stdio"],
            input=payload + "\n",
            capture_output=True,
            text=True,
            env=env,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(proc.stderr, "")
        lines = [json.loads(line) for line in proc.stdout.splitlines() if line.strip()]
        types = [rec["type"] for rec in lines]
        self.assertEqual(types[0], "hello")
        self.assertEqual(types[-1], "done")
        self.assertIn("finding", types)
        self.assertIn("metadata", types)


if __name__ == "__main__":
    unittest.main()
