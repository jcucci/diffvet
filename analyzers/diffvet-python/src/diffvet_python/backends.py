"""Pluggable fast Python semantic backend runner (`ty`, `basedpyright`, `pyright`, `mypy`, `ruff`).

Auto-detects installed type checkers on `PATH` (or honors `options.backend` and trusted CLI
overrides via `RuntimeConfig`), executes them against a non-mutating workspace overlay,
normalizes their outputs into canonical `python.<rule>` findings, filters strictly to changed
hunks, and degrades gracefully with a helpful `diagnostic` notice when unavailable.
"""

from __future__ import annotations

from dataclasses import dataclass, field
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
from typing import Any, Mapping, Sequence

from diffvet_python.hunks import HunkSpanIndex
from diffvet_python.overlay import PreparedWorkspace
from diffvet_python.protocol import (
    AnalyzerOptions,
    RuntimeConfig,
    SidecarDiagnostic,
    SidecarFinding,
    format_rule_id,
)

AUTO_BACKEND_ORDER = ("ty", "basedpyright", "pyright", "mypy")

# Curated high-signal semantic Ruff rules (no style/formatting noise).
CURATED_RUFF_RULES = "F401,F811,F821,F841,B012,B018,E722,S110,S112"

_MYPY_TEXT_RE = re.compile(
    r"^(?P<file>.+?):(?P<line>\d+)(?::\d+)?: (?P<sev>error|warning|note): (?P<msg>.+?)(?:  \[(?P<code>[^\]]+)\])?$"
)
_TY_TEXT_RE = re.compile(
    r"^(?P<file>.+?):(?P<line>\d+)(?::\d+)?: (?P<sev>error|warning)\[(?P<code>[^\]]+)\]\s*(?P<msg>.+)$"
)


@dataclass(frozen=True)
class ResolvedBackends:
    """Pre-resolved external backend commands before materializing any workspace overlay."""

    backend_name: str | None = None
    backend_cmd: tuple[str, ...] | None = None
    ruff_cmd: tuple[str, ...] | None = None
    diagnostics: tuple[SidecarDiagnostic, ...] = ()

    @property
    def has_any_tool(self) -> bool:
        return bool(self.backend_cmd or self.ruff_cmd)


@dataclass
class BackendRunResult:
    """Normalized output collected from external type-checker and optional Ruff passes."""

    backend_used: str | None = None
    ruff_used: bool = False
    findings: list[SidecarFinding] = field(default_factory=list)
    diagnostics: list[SidecarDiagnostic] = field(default_factory=list)


def find_executable(
    tool: str,
    repo_root: Path,
    *,
    allow_repo_venv: bool = False,
) -> str | None:
    """Locate `tool` on `PATH` (and optionally in `repo_root/.venv` when explicitly trusted)."""
    if allow_repo_venv:
        venv_candidates = [
            repo_root / ".venv" / "bin" / tool,
            repo_root / ".venv" / "Scripts" / f"{tool}.exe",
            repo_root / "venv" / "bin" / tool,
            repo_root / "venv" / "Scripts" / f"{tool}.exe",
        ]
        for candidate in venv_candidates:
            if candidate.is_file() and os.access(candidate, os.X_OK):
                return str(candidate)
    return shutil.which(tool)


def resolve_backends(
    options: AnalyzerOptions,
    repo_root: Path,
    runtime: RuntimeConfig | None = None,
) -> ResolvedBackends:
    """Resolve type-checker and optional Ruff commands before deciding whether an overlay is needed."""
    rt = runtime or RuntimeConfig()
    diags: list[SidecarDiagnostic] = []

    if options.ignored_untrusted_commands:
        keys = ", ".join(f"`options.{k}`" for k in options.ignored_untrusted_commands)
        diags.append(
            SidecarDiagnostic(
                level="warn",
                message=(
                    f"Ignoring untrusted command option(s) {keys}; pass custom executables via "
                    "trusted CLI flags (`--backend-cmd` / `--ruff-cmd`) instead."
                ),
            )
        )

    backend_name: str | None = None
    backend_cmd: tuple[str, ...] | None = None

    if options.backend != "none":
        if rt.backend_command:
            backend_name = (
                options.backend
                if options.backend != "auto"
                else _infer_backend_name(rt.backend_command[0])
            )
            backend_cmd = rt.backend_command
        elif options.backend != "auto":
            exe = find_executable(
                options.backend, repo_root, allow_repo_venv=rt.allow_repo_venv
            )
            if exe is not None:
                backend_name = options.backend
                backend_cmd = (exe,)
            else:
                diags.append(
                    SidecarDiagnostic(
                        level="warn",
                        message=(
                            f"Configured Python backend `{options.backend}` was not found on PATH; "
                            "running built-in AST signature, caller-impact, and semantic smell "
                            "checks instead."
                        ),
                    )
                )
        else:
            for candidate in AUTO_BACKEND_ORDER:
                exe = find_executable(
                    candidate, repo_root, allow_repo_venv=rt.allow_repo_venv
                )
                if exe is not None:
                    backend_name = candidate
                    backend_cmd = (exe,)
                    break
            if backend_cmd is None:
                diags.append(
                    SidecarDiagnostic(
                        level="warn",
                        message=(
                            "No external Python type checker (`ty`, `basedpyright`, `pyright`, or `mypy`) "
                            "found on PATH; running built-in AST signature, caller-impact, and semantic "
                            "smell checks. Install `ty`, `basedpyright`, `pyright`, or `mypy` for full "
                            "external type-checker diagnostics."
                        ),
                    )
                )

    ruff_cmd: tuple[str, ...] | None = None
    if options.ruff:
        if rt.ruff_command:
            ruff_cmd = rt.ruff_command
        else:
            ruff_exe = find_executable(
                "ruff", repo_root, allow_repo_venv=rt.allow_repo_venv
            )
            if ruff_exe:
                ruff_cmd = (ruff_exe,)

    return ResolvedBackends(
        backend_name=backend_name,
        backend_cmd=backend_cmd,
        ruff_cmd=ruff_cmd,
        diagnostics=tuple(diags),
    )


def _infer_backend_name(program: str) -> str:
    stem = Path(program).stem.lower()
    for name in AUTO_BACKEND_ORDER:
        if name in stem:
            return name
    return "mypy"


def _safe_cli_target_args(workspace: PreparedWorkspace, target_paths: list[Path]) -> list[str]:
    """Format relative target paths, prefixing `./` on leading-dash names to prevent flag injection."""
    args: list[str] = []
    for path in target_paths:
        rel = path.relative_to(workspace.exec_root).as_posix()
        if rel.startswith("-"):
            rel = f"./{rel}"
        args.append(rel)
    return args


def run_external_backends(
    workspace: PreparedWorkspace,
    target_rel_paths: Sequence[str],
    hunks_by_path: Mapping[str, HunkSpanIndex],
    options: AnalyzerOptions,
    rule_prefix: str,
    *,
    resolved: ResolvedBackends | None = None,
    runtime: RuntimeConfig | None = None,
) -> BackendRunResult:
    """Run the resolved type checker (and optional curated Ruff pass) on changed Python files."""
    plan = resolved or resolve_backends(options, workspace.repo_root, runtime=runtime)
    result = BackendRunResult(diagnostics=list(plan.diagnostics))
    if not plan.has_any_tool:
        return result

    target_paths = workspace.resolve_target_paths(target_rel_paths)
    if not target_paths:
        return result

    timeout_secs = max(1.0, options.backend_timeout_ms / 1000.0)

    if plan.backend_name and plan.backend_cmd:
        result.backend_used = plan.backend_name
        findings, diag = _run_type_checker(
            backend_name=plan.backend_name,
            base_cmd=list(plan.backend_cmd),
            workspace=workspace,
            target_paths=target_paths,
            hunks_by_path=hunks_by_path,
            options=options,
            rule_prefix=rule_prefix,
            timeout_secs=timeout_secs,
        )
        result.findings.extend(findings)
        if diag is not None:
            result.diagnostics.append(diag)

    if plan.ruff_cmd:
        result.ruff_used = True
        ruff_findings, ruff_diag = _run_ruff(
            base_cmd=list(plan.ruff_cmd),
            workspace=workspace,
            target_paths=target_paths,
            hunks_by_path=hunks_by_path,
            options=options,
            rule_prefix=rule_prefix,
            timeout_secs=timeout_secs,
        )
        result.findings.extend(ruff_findings)
        if ruff_diag is not None:
            result.diagnostics.append(ruff_diag)

    return result


def _run_subprocess(
    cmd: list[str],
    cwd: Path,
    timeout_secs: float,
) -> tuple[subprocess.CompletedProcess[str] | None, str | None]:
    try:
        proc = subprocess.run(
            cmd,
            cwd=str(cwd),
            capture_output=True,
            text=True,
            timeout=timeout_secs,
            check=False,
        )
        return proc, None
    except subprocess.TimeoutExpired:
        return None, f"timed out after {int(timeout_secs * 1000)}ms"
    except OSError as exc:
        return None, f"failed to execute `{cmd[0]}`: {exc}"


def _run_type_checker(
    *,
    backend_name: str,
    base_cmd: list[str],
    workspace: PreparedWorkspace,
    target_paths: list[Path],
    hunks_by_path: Mapping[str, HunkSpanIndex],
    options: AnalyzerOptions,
    rule_prefix: str,
    timeout_secs: float,
) -> tuple[list[SidecarFinding], SidecarDiagnostic | None]:
    rel_targets = _safe_cli_target_args(workspace, target_paths)

    if backend_name == "ty":
        cmd = [*base_cmd, "check", "--output-format", "gitlab", *rel_targets]
        proc, err = _run_subprocess(cmd, workspace.exec_root, timeout_secs)
        if err:
            return [], SidecarDiagnostic(
                level="warn",
                message=f"Backend `ty` {err}; falling back to built-in AST checks.",
            )
        assert proc is not None
        raw_items = parse_ty_output(proc.stdout)
        if not raw_items and proc.returncode not in (0, 1) and proc.stderr.strip():
            return [], SidecarDiagnostic(
                level="warn",
                message=f"Backend `ty` exited with code {proc.returncode}: {_excerpt(proc.stderr)}",
            )
        return (
            _filter_and_build_findings(
                raw_items, workspace, hunks_by_path, options, rule_prefix
            ),
            None,
        )

    if backend_name in ("basedpyright", "pyright"):
        cmd = [*base_cmd, "--outputjson", *rel_targets]
        proc, err = _run_subprocess(cmd, workspace.exec_root, timeout_secs)
        if err:
            return [], SidecarDiagnostic(
                level="warn",
                message=f"Backend `{backend_name}` {err}; falling back to built-in AST checks.",
            )
        assert proc is not None
        raw_items = parse_pyright_output(proc.stdout)
        if not raw_items and proc.returncode not in (0, 1) and proc.stderr.strip():
            return [], SidecarDiagnostic(
                level="warn",
                message=f"Backend `{backend_name}` exited with code {proc.returncode}: {_excerpt(proc.stderr)}",
            )
        return (
            _filter_and_build_findings(
                raw_items, workspace, hunks_by_path, options, rule_prefix
            ),
            None,
        )

    # Default: mypy
    strict_opt_flag = (
        "--strict-optional" if options.strict_optional else "--no-strict-optional"
    )
    cmd = [
        *base_cmd,
        "--output=json",
        "--show-error-codes",
        "--no-error-summary",
        strict_opt_flag,
        *rel_targets,
    ]
    proc, err = _run_subprocess(cmd, workspace.exec_root, timeout_secs)
    if err:
        return [], SidecarDiagnostic(
            level="warn",
            message=f"Backend `mypy` {err}; falling back to built-in AST checks.",
        )
    assert proc is not None
    raw_items = parse_mypy_output(proc.stdout)
    if not raw_items and proc.returncode not in (0, 1) and proc.stderr.strip():
        return [], SidecarDiagnostic(
            level="warn",
            message=f"Backend `mypy` exited with code {proc.returncode}: {_excerpt(proc.stderr)}",
        )
    return (
        _filter_and_build_findings(
            raw_items, workspace, hunks_by_path, options, rule_prefix
        ),
        None,
    )


def _run_ruff(
    *,
    base_cmd: list[str],
    workspace: PreparedWorkspace,
    target_paths: list[Path],
    hunks_by_path: Mapping[str, HunkSpanIndex],
    options: AnalyzerOptions,
    rule_prefix: str,
    timeout_secs: float,
) -> tuple[list[SidecarFinding], SidecarDiagnostic | None]:
    rel_targets = _safe_cli_target_args(workspace, target_paths)
    cmd = [
        *base_cmd,
        "check",
        "--output-format=json",
        "--no-fix",
        f"--select={CURATED_RUFF_RULES}",
        *rel_targets,
    ]
    proc, err = _run_subprocess(cmd, workspace.exec_root, timeout_secs)
    if err:
        return [], SidecarDiagnostic(
            level="warn",
            message=f"Optional `ruff` semantic pass {err}; continuing without ruff.",
        )
    assert proc is not None
    raw_items = parse_ruff_output(proc.stdout)
    if not raw_items and proc.returncode not in (0, 1) and proc.stderr.strip():
        return [], SidecarDiagnostic(
            level="warn",
            message=f"Optional `ruff` exited with code {proc.returncode}: {_excerpt(proc.stderr)}",
        )
    return (
        _filter_and_build_findings(
            raw_items, workspace, hunks_by_path, options, rule_prefix
        ),
        None,
    )


@dataclass(frozen=True)
class RawBackendIssue:
    """Backend-agnostic normalized diagnostic before hunk filtering."""

    path: str
    line_start: int
    line_end: int
    rule_suffix: str
    severity: str
    category: str
    title: str
    explanation: str
    remediation_hint: str
    require_added_line: bool = False


def _is_strict_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _as_pos_line(value: Any, default: int = 1) -> int:
    return value if _is_strict_int(value) and value > 0 else default


def _as_non_neg_line(value: Any) -> int | None:
    return value if _is_strict_int(value) and value >= 0 else None


def parse_ty_output(stdout: str) -> list[RawBackendIssue]:
    """Parse `ty check --output-format gitlab` JSON (with concise text fallback)."""
    text = stdout.strip()
    if not text:
        return []

    issues: list[RawBackendIssue] = []
    if text.startswith("["):
        try:
            records = json.loads(text)
        except json.JSONDecodeError:
            records = None
        if isinstance(records, list):
            for rec in records:
                if not isinstance(rec, dict):
                    continue
                loc = rec.get("location")
                if not isinstance(loc, dict):
                    continue
                file_path = str(loc.get("path", ""))
                lines_obj = loc.get("lines")
                begin = (
                    lines_obj.get("begin", 1)
                    if isinstance(lines_obj, dict)
                    else 1
                )
                line_no = _as_pos_line(begin, 1)
                code = str(rec.get("check_name", "") or "type-hazard")
                msg = str(rec.get("description", "")).strip()
                sev_raw = str(rec.get("severity", "major")).lower()
                if not file_path or not msg:
                    continue
                issues.append(_map_ty_issue(file_path, line_no, code, msg, sev_raw))
            return issues

    for line in text.splitlines():
        m = _TY_TEXT_RE.match(line.strip())
        if not m:
            continue
        issues.append(
            _map_ty_issue(
                m.group("file"),
                int(m.group("line")),
                m.group("code"),
                m.group("msg").strip(),
                m.group("sev"),
            )
        )
    return issues


def _map_ty_issue(
    file_path: str,
    line_no: int,
    code: str,
    msg: str,
    sev_raw: str,
) -> RawBackendIssue:
    norm_code = code.strip().lower()
    if norm_code in (
        "invalid-argument-type",
        "missing-argument",
        "too-many-positional-arguments",
        "unknown-argument",
        "no-matching-overload",
    ):
        suffix, sev, cat = "arg-type", "error", "reliability"
        hint = "Pass arguments matching the callee's declared parameter types and arity."
    elif norm_code == "invalid-return-type":
        suffix, sev, cat = "return-value", "warn", "reliability"
        hint = "Return a value compatible with the declared return type or update the annotation."
    elif norm_code in ("possibly-missing-attribute", "possibly-unbound-attribute") or (
        norm_code == "unresolved-attribute" and "None" in msg
    ):
        suffix, sev, cat = "union-attr", "error", "reliability"
        hint = "Guard against `None` (e.g. `if value is not None:`) before accessing this attribute."
    elif norm_code == "unresolved-attribute":
        suffix, sev, cat = "attr-defined", "error", "reliability"
        hint = "Verify the attribute exists on the target type."
    elif norm_code == "unresolved-import":
        suffix, sev, cat = "import-untyped", "info", "maintainability"
        hint = "Verify the module path or install type stubs for this dependency."
    else:
        suffix = "type-hazard"
        sev = "warn" if sev_raw in ("minor", "info", "warning") else "error"
        cat = "reliability"
        hint = "Resolve the static type error reported by `ty`."

    return RawBackendIssue(
        path=file_path,
        line_start=line_no,
        line_end=line_no,
        rule_suffix=suffix,
        severity=sev,
        category=cat,
        title=msg,
        explanation=f"ty ({code}): {msg}",
        remediation_hint=hint,
    )


def parse_pyright_output(stdout: str) -> list[RawBackendIssue]:
    """Parse `pyright --outputjson` / `basedpyright --outputjson` output."""
    text = stdout.strip()
    if not text:
        return []
    try:
        data = json.loads(text)
    except json.JSONDecodeError:
        return []
    if not isinstance(data, dict):
        return []

    diags = data.get("generalDiagnostics")
    if not isinstance(diags, list):
        return []

    issues: list[RawBackendIssue] = []
    for item in diags:
        if not isinstance(item, dict):
            continue
        file_path = str(item.get("file", ""))
        msg = str(item.get("message", "")).strip()
        if not file_path or not msg:
            continue
        sev_raw = str(item.get("severity", "error")).lower()
        if sev_raw == "information":
            continue
        rule = str(item.get("rule", "") or "type-hazard")
        rng = item.get("range")
        start_line = 1
        end_line = 1
        if isinstance(rng, dict):
            start_obj = rng.get("start")
            end_obj = rng.get("end")
            if isinstance(start_obj, dict):
                s_val = _as_non_neg_line(start_obj.get("line"))
                if s_val is not None:
                    start_line = s_val + 1
            if isinstance(end_obj, dict):
                e_val = _as_non_neg_line(end_obj.get("line"))
                end_line = max(start_line, e_val + 1) if e_val is not None else start_line
            else:
                end_line = start_line
        issues.append(_map_pyright_issue(file_path, start_line, end_line, rule, msg, sev_raw))

    return issues


def _map_pyright_issue(
    file_path: str,
    line_start: int,
    line_end: int,
    rule: str,
    msg: str,
    sev_raw: str,
) -> RawBackendIssue:
    if rule in (
        "reportOptionalMemberAccess",
        "reportOptionalSubscript",
        "reportOptionalCall",
        "reportOptionalIterable",
        "reportOptionalOperand",
        "reportOptionalContextManager",
    ):
        suffix, sev, cat = "union-attr", "error", "reliability"
        hint = "Narrow out `None` before dereferencing or calling this optional value."
        require_added = False
    elif rule in ("reportArgumentType", "reportCallIssue"):
        suffix, sev, cat = "arg-type", "error", "reliability"
        hint = "Pass arguments matching the callee's expected parameter types and signature."
        require_added = False
    elif rule == "reportReturnType":
        suffix, sev, cat = "return-value", "warn", "reliability"
        hint = "Return a value matching the function's return type annotation."
        require_added = False
    elif rule == "reportAttributeAccessIssue":
        suffix, sev, cat = "attr-defined", "error", "reliability"
        hint = "Fix the attribute name or narrow the receiver type."
        require_added = False
    elif rule == "reportMissingTypeStubs":
        suffix, sev, cat = "import-untyped", "info", "maintainability"
        hint = "Install type stubs for this library or disable `python.import-untyped`."
        require_added = False
    elif rule in (
        "reportUnusedVariable",
        "reportUnusedFunction",
        "reportUnusedClass",
        "reportUnusedImport",
        "reportUnreachable",
    ):
        suffix, sev, cat = "unused-symbol", "warn", "maintainability"
        hint = "Remove dead code/unused symbols left behind by the edit."
        require_added = True
    else:
        suffix = "type-hazard"
        sev = "error" if sev_raw == "error" else "warn"
        cat = "reliability"
        hint = "Resolve the static type error reported by pyright."
        require_added = False

    first_line_msg = msg.splitlines()[0]
    return RawBackendIssue(
        path=file_path,
        line_start=line_start,
        line_end=line_end,
        rule_suffix=suffix,
        severity=sev,
        category=cat,
        title=first_line_msg,
        explanation=f"pyright ({rule}): {msg}",
        remediation_hint=hint,
        require_added_line=require_added,
    )


def parse_mypy_output(stdout: str) -> list[RawBackendIssue]:
    """Parse `mypy --output=json` NDJSON lines (with classic text fallback)."""
    issues: list[RawBackendIssue] = []
    for raw_line in stdout.splitlines():
        line = raw_line.strip()
        if not line:
            continue
        if line.startswith("{"):
            try:
                obj = json.loads(line)
            except json.JSONDecodeError:
                continue
            if not isinstance(obj, dict):
                continue
            sev_raw = str(obj.get("severity", "error")).lower()
            if sev_raw == "note":
                continue
            file_path = str(obj.get("file", ""))
            line_int = _as_pos_line(obj.get("line"), 1)
            msg = str(obj.get("message", "")).strip()
            code = str(obj.get("code", "") or "type-hazard")
            if file_path and msg:
                issues.append(_map_mypy_issue(file_path, line_int, code, msg, sev_raw))
        else:
            m = _MYPY_TEXT_RE.match(line)
            if not m or m.group("sev") == "note":
                continue
            issues.append(
                _map_mypy_issue(
                    m.group("file"),
                    int(m.group("line")),
                    m.group("code") or "type-hazard",
                    m.group("msg").strip(),
                    m.group("sev"),
                )
            )
    return issues


def _map_mypy_issue(
    file_path: str,
    line_no: int,
    code: str,
    msg: str,
    sev_raw: str,
) -> RawBackendIssue:
    if code == "union-attr":
        suffix, sev, cat = "union-attr", "error", "reliability"
        hint = "Guard against `None` / narrow the union before accessing this attribute."
        require_added = False
    elif code in ("arg-type", "call-arg", "call-overload"):
        suffix, sev, cat = "arg-type", "error", "reliability"
        hint = "Pass arguments matching the callee's parameter types and signature."
        require_added = False
    elif code in ("return-value", "return"):
        suffix, sev, cat = "return-value", "warn", "reliability"
        hint = "Return a value compatible with the declared return type."
        require_added = False
    elif code == "attr-defined":
        suffix, sev, cat = "attr-defined", "error", "reliability"
        hint = "Verify the attribute exists on the receiver type."
        require_added = False
    elif code == "import-untyped":
        suffix, sev, cat = "import-untyped", "info", "maintainability"
        hint = "Install stubs for this library or disable `python.import-untyped`."
        require_added = False
    elif code == "unreachable":
        suffix, sev, cat = "unused-symbol", "warn", "maintainability"
        hint = "Remove unreachable code or fix the condition causing dead control flow."
        require_added = True
    else:
        suffix = "type-hazard"
        sev = "error" if sev_raw == "error" else "warn"
        cat = "reliability"
        hint = "Fix the static type error reported by mypy."
        require_added = False

    return RawBackendIssue(
        path=file_path,
        line_start=line_no,
        line_end=line_no,
        rule_suffix=suffix,
        severity=sev,
        category=cat,
        title=msg,
        explanation=f"mypy ({code}): {msg}",
        remediation_hint=hint,
        require_added_line=require_added,
    )


def parse_ruff_output(stdout: str) -> list[RawBackendIssue]:
    """Parse `ruff check --output-format=json` into normalized semantic findings."""
    text = stdout.strip()
    if not text:
        return []
    try:
        records = json.loads(text)
    except json.JSONDecodeError:
        return []
    if not isinstance(records, list):
        return []

    issues: list[RawBackendIssue] = []
    for item in records:
        if not isinstance(item, dict):
            continue
        code = str(item.get("code", ""))
        msg = str(item.get("message", "")).strip()
        file_path = str(item.get("filename", ""))
        loc = item.get("location")
        end_loc = item.get("end_location")
        if not code or not msg or not file_path or not isinstance(loc, dict):
            continue
        start_line = _as_pos_line(loc.get("row"), 1)
        end_line = start_line
        if isinstance(end_loc, dict):
            end_row = _as_pos_line(end_loc.get("row"), start_line)
            end_line = max(start_line, end_row)

        if code in ("F401", "F811", "F841"):
            suffix, sev, cat = "unused-symbol", "warn", "maintainability"
            hint = "Remove the unused import or variable left behind by this edit."
            require_added = True
        elif code in ("E722", "S110", "S112", "B012"):
            suffix, sev, cat = "swallowed-exception", "warn", "reliability"
            hint = "Log, re-raise, or narrow the caught exception instead of silently swallowing it."
            require_added = False
        else:
            suffix = "type-hazard"
            sev = "error" if code == "F821" else "warn"
            cat = "reliability"
            hint = "Resolve the semantic defect flagged by ruff."
            require_added = False

        issues.append(
            RawBackendIssue(
                path=file_path,
                line_start=start_line,
                line_end=end_line,
                rule_suffix=suffix,
                severity=sev,
                category=cat,
                title=msg,
                explanation=f"ruff ({code}): {msg}",
                remediation_hint=hint,
                require_added_line=require_added,
            )
        )
    return issues


def _filter_and_build_findings(
    raw_issues: Sequence[RawBackendIssue],
    workspace: PreparedWorkspace,
    hunks_by_path: Mapping[str, HunkSpanIndex],
    options: AnalyzerOptions,
    rule_prefix: str,
) -> list[SidecarFinding]:
    findings: list[SidecarFinding] = []
    for issue in raw_issues:
        rel = workspace.to_repo_rel_path(issue.path)
        if rel is None or rel not in hunks_by_path:
            continue
        hunks = hunks_by_path[rel]
        if options.hunk_scoped and not hunks.is_empty():
            if issue.require_added_line:
                if not hunks.overlaps_strictly_added_lines(issue.line_start, issue.line_end):
                    continue
            else:
                if not hunks.overlaps_added_lines(issue.line_start, issue.line_end):
                    continue

        hunk_id = hunks.find_hunk_id_for_new_span(issue.line_start, issue.line_end)
        findings.append(
            SidecarFinding(
                rule_id=format_rule_id(rule_prefix, issue.rule_suffix),
                severity=issue.severity,
                path=rel,
                line_start=issue.line_start,
                line_end=issue.line_end,
                title=issue.title,
                explanation=issue.explanation,
                remediation_hint=issue.remediation_hint,
                hunk_id=hunk_id,
                category=issue.category,
            )
        )
    return findings


def _excerpt(text: str, limit: int = 240) -> str:
    collapsed = " ".join(text.strip().split())
    if len(collapsed) <= limit:
        return collapsed
    return collapsed[: limit - 3] + "..."
