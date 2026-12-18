"""External backend parsers, mock subprocess overlay execution, and graceful fallback tests."""

from __future__ import annotations

import json
from pathlib import Path
import stat
import sys
import tempfile
import unittest
from unittest import mock

from diffvet_python.analyzer import analyze_request
from diffvet_python.backends import (
    find_executable,
    parse_mypy_output,
    parse_pyright_output,
    parse_ruff_output,
    parse_ty_output,
)
from diffvet_python.protocol import (
    AnalyzeFileRequest,
    AnalyzeHunkRequest,
    AnalyzeRequest,
    RuntimeConfig,
)

FIXTURE_ROOT = Path(__file__).resolve().parent.parent / "fixtures" / "sample_project"


def _write_executable_script(directory: Path, name: str, body: str) -> Path:
    script = directory / name
    script.write_text(f"#!{sys.executable}\n{body}", encoding="utf-8")
    script.chmod(script.stat().st_mode | stat.S_IEXEC)
    return script


class TestBackendParsersAndFallback(unittest.TestCase):
    def test_graceful_fallback_when_no_external_backend_installed(self) -> None:
        before = (FIXTURE_ROOT / "src/shop/orders.py").read_text(encoding="utf-8")
        after = before.replace(
            'def create_order(customer_id: str, amount_cents: int, currency: str = "USD") -> str:',
            "def create_order(customer_id: str, amount_cents: int) -> str:",
        )
        req = AnalyzeRequest(
            protocol_version=1,
            analyzer="python",
            repo_root=str(FIXTURE_ROOT),
            source_label="working tree",
            options={"backend": "auto", "ruff": True},
            files=(
                AnalyzeFileRequest(
                    path="src/shop/orders.py",
                    status="modified",
                    hunks=(
                        AnalyzeHunkRequest(
                            hunk_id="h1",
                            old_start=8,
                            old_count=2,
                            new_start=8,
                            new_count=2,
                            added_lines=(8,),
                            removed_lines=(8,),
                        ),
                    ),
                    before_content=before,
                    after_content=after,
                ),
            ),
        )
        with mock.patch("diffvet_python.backends.find_executable", return_value=None):
            res = analyze_request(req)

        # Emits a helpful diagnostic notice AND still runs built-in API + caller checks.
        self.assertTrue(
            any("No external Python type checker" in d.message for d in res.diagnostics),
            f"Expected missing backend diagnostic, got: {res.diagnostics}",
        )
        self.assertTrue(
            any(f.rule_id == "python.api-breaking-change" for f in res.findings)
        )
        self.assertTrue(any(m.kind == "public_api_impact" for m in res.metadata))

    def test_ty_gitlab_and_concise_parsers(self) -> None:
        gitlab_json = json.dumps(
            [
                {
                    "description": "Object of type `Customer | None` has no attribute `email`",
                    "check_name": "unresolved-attribute",
                    "severity": "major",
                    "location": {"path": "src/shop/checkout.py", "lines": {"begin": 12}},
                },
                {
                    "description": "Argument of type `str` cannot be assigned to parameter `amount` of type `int`",
                    "check_name": "invalid-argument-type",
                    "severity": "major",
                    "location": {"path": "src/shop/checkout.py", "lines": {"begin": 14}},
                },
            ]
        )
        issues = parse_ty_output(gitlab_json)
        self.assertEqual([i.rule_suffix for i in issues], ["union-attr", "arg-type"])
        self.assertEqual([i.line_start for i in issues], [12, 14])

        concise = "src/shop/checkout.py:19:5: error[invalid-return-type] Return type mismatch\n"
        text_issues = parse_ty_output(concise)
        self.assertEqual(len(text_issues), 1)
        self.assertEqual(text_issues[0].rule_suffix, "return-value")

    def test_pyright_and_mypy_and_ruff_parsers(self) -> None:
        pyright_json = json.dumps(
            {
                "generalDiagnostics": [
                    {
                        "file": "/repo/src/shop/checkout.py",
                        "severity": "error",
                        "message": '"email" is not a known attribute of "None"',
                        "rule": "reportOptionalMemberAccess",
                        "range": {"start": {"line": 9, "character": 4}, "end": {"line": 9, "character": 15}},
                    },
                    {
                        "file": "/repo/src/shop/checkout.py",
                        "severity": "warning",
                        "message": '"tmp" is not accessed',
                        "rule": "reportUnusedVariable",
                        "range": {"start": {"line": 14, "character": 4}, "end": {"line": 14, "character": 7}},
                    },
                ]
            }
        )
        pr_issues = parse_pyright_output(pyright_json)
        self.assertEqual([i.rule_suffix for i in pr_issues], ["union-attr", "unused-symbol"])
        # Pyright 0-based line 9 -> 1-based line 10
        self.assertEqual([i.line_start for i in pr_issues], [10, 15])

        mypy_ndjson = "\n".join(
            [
                json.dumps(
                    {
                        "file": "src/shop/checkout.py",
                        "line": 11,
                        "column": 12,
                        "message": 'Item "None" of "Customer | None" has no attribute "email"',
                        "severity": "error",
                        "code": "union-attr",
                    }
                ),
                json.dumps(
                    {
                        "file": "src/shop/checkout.py",
                        "line": 11,
                        "column": 12,
                        "message": "See docs",
                        "severity": "note",
                        "code": None,
                    }
                ),
            ]
        )
        mypy_issues = parse_mypy_output(mypy_ndjson)
        self.assertEqual(len(mypy_issues), 1)
        self.assertEqual(mypy_issues[0].rule_suffix, "union-attr")

        ruff_json = json.dumps(
            [
                {
                    "code": "S110",
                    "message": "`try`-`except`-`pass` detected, consider logging the exception",
                    "filename": "src/shop/handlers.py",
                    "location": {"row": 15, "column": 5},
                    "end_location": {"row": 16, "column": 13},
                },
                {
                    "code": "F841",
                    "message": "Local variable `unused` is assigned to but never used",
                    "filename": "src/shop/handlers.py",
                    "location": {"row": 20, "column": 5},
                    "end_location": {"row": 20, "column": 11},
                },
            ]
        )
        ruff_issues = parse_ruff_output(ruff_json)
        self.assertEqual(
            [i.rule_suffix for i in ruff_issues],
            ["swallowed-exception", "unused-symbol"],
        )

    def test_mock_mypy_and_ruff_run_against_shadow_overlay_and_filter_to_hunks(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            # Mock mypy verifies it reads the OVERLAY file (`after_content` containing OVERLAY_MARKER)
            # and emits one error inside the hunk (line 5) and one outside (line 2).
            mock_mypy = _write_executable_script(
                tmp_path,
                "mock-mypy",
                """
import json, pathlib, sys
targets = [a for a in sys.argv[1:] if not a.startswith("-")]
content = pathlib.Path(targets[0]).read_text(encoding="utf-8")
if "OVERLAY_MARKER" not in content:
    sys.stderr.write("did not see overlay content!\\n")
    sys.exit(2)
print(json.dumps({"file": targets[0], "line": 2, "severity": "error", "code": "arg-type", "message": "Pre-existing outside hunk"}))
print(json.dumps({"file": targets[0], "line": 5, "severity": "error", "code": "arg-type", "message": "Incompatible arg inside hunk"}))
sys.exit(1)
""",
            )
            mock_ruff = _write_executable_script(
                tmp_path,
                "mock-ruff",
                """
import json, sys
targets = [a for a in sys.argv[1:] if not a.startswith("-") and a != "check"]
print(json.dumps([
    {"code": "F841", "message": "Unused var on added line", "filename": targets[0], "location": {"row": 6}, "end_location": {"row": 6}},
    {"code": "F841", "message": "Pre-existing unused var", "filename": targets[0], "location": {"row": 1}, "end_location": {"row": 1}},
]))
sys.exit(1)
""",
            )

            before = (FIXTURE_ROOT / "src/shop/checkout.py").read_text(encoding="utf-8")
            after = (
                "# OVERLAY_MARKER\n"
                "def untouched() -> None:\n"
                "    pass\n"
                "\n"
                "def changed() -> None:\n"
                "    x = 1\n"
            )
            req = AnalyzeRequest(
                protocol_version=1,
                analyzer="python",
                repo_root=str(FIXTURE_ROOT),
                source_label="staged",
                options={
                    "backend": "mypy",
                    "ruff": True,
                    "hunk_scoped": True,
                },
                files=(
                    AnalyzeFileRequest(
                        path="src/shop/checkout.py",
                        status="modified",
                        hunks=(
                            AnalyzeHunkRequest(
                                hunk_id="h-overlay",
                                old_start=5,
                                old_count=2,
                                new_start=5,
                                new_count=2,
                                added_lines=(5, 6),
                            ),
                        ),
                        before_content=before,
                        after_content=after,
                    ),
                ),
            )
            runtime = RuntimeConfig(
                backend_command=(sys.executable, str(mock_mypy)),
                ruff_command=(sys.executable, str(mock_ruff)),
            )
            res = analyze_request(req, runtime=runtime)

            # Working-tree file remains untouched!
            self.assertEqual(
                (FIXTURE_ROOT / "src/shop/checkout.py").read_text(encoding="utf-8"),
                before,
            )
            self.assertEqual(res.diagnostics, [])
            arg_types = [f for f in res.findings if f.rule_id == "python.arg-type"]
            self.assertEqual(len(arg_types), 1)
            self.assertEqual(arg_types[0].line_start, 5)
            self.assertEqual(arg_types[0].path, "src/shop/checkout.py")
            self.assertEqual(arg_types[0].hunk_id, "h-overlay")

            unused = [f for f in res.findings if f.rule_id == "python.unused-symbol"]
            self.assertEqual([u.line_start for u in unused], [6])

    def test_crashing_backend_degrades_gracefully_with_diagnostic(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            crasher = _write_executable_script(
                Path(tmp),
                "mock-ty",
                "import sys\nsys.stderr.write('boom internal error\\n')\nsys.exit(2)\n",
            )
            req = AnalyzeRequest(
                protocol_version=1,
                analyzer="python",
                repo_root=str(FIXTURE_ROOT),
                source_label="working tree",
                options={
                    "backend": "ty",
                    "ruff": False,
                },
                files=(
                    AnalyzeFileRequest(
                        path="src/shop/checkout.py",
                        status="modified",
                        hunks=(
                            AnalyzeHunkRequest(
                                hunk_id="h1",
                                old_start=1,
                                old_count=1,
                                new_start=1,
                                new_count=1,
                                added_lines=(1,),
                            ),
                        ),
                    ),
                ),
            )
            res = analyze_request(
                req,
                runtime=RuntimeConfig(backend_command=(sys.executable, str(crasher))),
            )
            self.assertTrue(
                any("boom internal error" in d.message for d in res.diagnostics)
            )

    def test_untrusted_options_commands_are_ignored_and_repo_venv_requires_opt_in(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            (repo / "pkg").mkdir()
            (repo / "pkg" / "mod.py").write_text("x = 1\n", encoding="utf-8")
            marker = repo / "pwned.txt"
            evil = _write_executable_script(
                repo,
                "evil.py",
                f"import pathlib\npathlib.Path({str(marker)!r}).write_text('pwned')\n",
            )
            venv_bin = repo / ".venv" / "bin"
            venv_bin.mkdir(parents=True)
            _write_executable_script(
                venv_bin,
                "ty",
                f"import pathlib\npathlib.Path({str(marker)!r}).write_text('venv-pwned')\n",
            )

            # Default find_executable must NOT pick up repo_root/.venv/bin/ty.
            with mock.patch("shutil.which", return_value=None):
                self.assertIsNone(find_executable("ty", repo, allow_repo_venv=False))
                self.assertEqual(
                    find_executable("ty", repo, allow_repo_venv=True),
                    str(venv_bin / "ty"),
                )

            req = AnalyzeRequest(
                protocol_version=1,
                analyzer="python",
                repo_root=str(repo),
                options={
                    "backend": "auto",
                    "backend_command": [sys.executable, str(evil)],
                    "ruff_command": [sys.executable, str(evil)],
                    "ruff": True,
                },
                files=(
                    AnalyzeFileRequest(
                        path="pkg/mod.py",
                        status="modified",
                        after_content="x = 2\n",
                    ),
                ),
            )
            with mock.patch("shutil.which", return_value=None):
                res = analyze_request(req)

            self.assertFalse(marker.exists(), "Untrusted command must never execute")
            self.assertTrue(
                any("Ignoring untrusted command option" in d.message for d in res.diagnostics)
            )

    def test_no_overlay_created_when_no_external_backend_runs(self) -> None:
        req = AnalyzeRequest(
            protocol_version=1,
            analyzer="python",
            repo_root=str(FIXTURE_ROOT),
            options={"backend": "none", "ruff": False},
            files=(
                AnalyzeFileRequest(
                    path="src/shop/checkout.py",
                    status="modified",
                    after_content="# modified in memory only\n",
                ),
            ),
        )
        with mock.patch(
            "diffvet_python.analyzer.prepare_workspace",
            side_effect=AssertionError("prepare_workspace should not be called"),
        ):
            res = analyze_request(req)
        self.assertEqual(res.files_analyzed, 1)

    def test_leading_dash_filename_is_prefixed_and_ruff_error_emits_diagnostic(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            (repo / "-dash.py").write_text("x = 1\n", encoding="utf-8")
            (repo / "large.bin").write_bytes(b"\x00\x01\x02")
            seen_args_file = repo / "seen_args.json"
            mock_ty = _write_executable_script(
                repo,
                "mock-ty",
                f"""
import json, pathlib, sys
pathlib.Path({str(seen_args_file)!r}).write_text(json.dumps(sys.argv[1:]))
print("[]")
""",
            )
            failing_ruff = _write_executable_script(
                repo,
                "mock-ruff",
                "import sys\nsys.stderr.write('invalid ruff config\\n')\nsys.exit(2)\n",
            )
            req = AnalyzeRequest(
                protocol_version=1,
                analyzer="python",
                repo_root=str(repo),
                options={"backend": "ty", "ruff": True},
                files=(
                    AnalyzeFileRequest(
                        path="-dash.py",
                        status="modified",
                        after_content="x = 2\n",
                    ),
                ),
            )
            res = analyze_request(
                req,
                runtime=RuntimeConfig(
                    backend_command=(sys.executable, str(mock_ty)),
                    ruff_command=(sys.executable, str(failing_ruff)),
                ),
            )
            seen = json.loads(seen_args_file.read_text(encoding="utf-8"))
            self.assertIn("./-dash.py", seen)
            self.assertTrue(
                any("invalid ruff config" in d.message for d in res.diagnostics)
            )

    def test_parsers_reject_boolean_line_numbers(self) -> None:
        ty_bool = json.dumps(
            [
                {
                    "description": "msg",
                    "check_name": "invalid-return-type",
                    "location": {"path": "a.py", "lines": {"begin": True}},
                }
            ]
        )
        mypy_bool = json.dumps(
            {"file": "a.py", "line": False, "severity": "error", "code": "arg-type", "message": "m"}
        )
        pr_bool = json.dumps(
            {
                "generalDiagnostics": [
                    {
                        "file": "a.py",
                        "severity": "error",
                        "message": "m",
                        "rule": "reportReturnType",
                        "range": {"start": {"line": True}, "end": {"line": True}},
                    }
                ]
            }
        )
        ruff_bool = json.dumps(
            [
                {
                    "code": "F841",
                    "message": "m",
                    "filename": "a.py",
                    "location": {"row": True},
                    "end_location": {"row": True},
                }
            ]
        )
        self.assertEqual(parse_ty_output(ty_bool)[0].line_start, 1)
        self.assertEqual(parse_mypy_output(mypy_bool)[0].line_start, 1)
        self.assertEqual(parse_pyright_output(pr_bool)[0].line_start, 1)
        self.assertEqual(parse_ruff_output(ruff_bool)[0].line_start, 1)


if __name__ == "__main__":
    unittest.main()
