"""Deep Analyzer Sidecar Protocol (v1) wire types, option parsing, and path helpers."""

from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath
import re
from typing import Any

from diffvet_python import ANALYZER_NAME, ANALYZER_VERSION, PROTOCOL_VERSION

VALID_FILE_STATUSES = frozenset({"added", "modified", "deleted", "renamed", "binary"})
VALID_SEVERITIES = frozenset({"info", "warn", "error"})
VALID_CATEGORIES = frozenset(
    {
        "security",
        "scope",
        "observability",
        "noise",
        "escape_hatch",
        "shortcut",
        "tests",
        "reliability",
        "contract",
        "maintainability",
        "duplication",
    }
)
VALID_BACKENDS = frozenset({"auto", "ty", "basedpyright", "pyright", "mypy", "none"})

_WINDOWS_DRIVE_RE = re.compile(r"^[A-Za-z]:")
_SEVERITY_RANK = {"info": 0, "warn": 1, "error": 2}


def severity_rank(severity: str) -> int:
    """Return numeric ordering rank for a finding severity."""
    return _SEVERITY_RANK.get(severity, 0)


@dataclass(frozen=True)
class AnalyzeHunkRequest:
    """Diff hunk coordinates and changed line numbers from diffvet."""

    hunk_id: str
    old_start: int
    old_count: int
    new_start: int
    new_count: int
    added_lines: tuple[int, ...] = ()
    removed_lines: tuple[int, ...] = ()

    @classmethod
    def from_dict(cls, raw: dict[str, Any]) -> AnalyzeHunkRequest:
        return cls(
            hunk_id=str(raw.get("hunk_id", "")),
            old_start=_as_non_neg_int(raw.get("old_start"), 0),
            old_count=_as_non_neg_int(raw.get("old_count"), 0),
            new_start=_as_non_neg_int(raw.get("new_start"), 0),
            new_count=_as_non_neg_int(raw.get("new_count"), 0),
            added_lines=tuple(
                n for n in _as_int_list(raw.get("added_lines")) if n > 0
            ),
            removed_lines=tuple(
                n for n in _as_int_list(raw.get("removed_lines")) if n > 0
            ),
        )


@dataclass(frozen=True)
class AnalyzeFileRequest:
    """One changed file entry in an AnalyzeRequest."""

    path: str
    status: str
    old_path: str | None = None
    hunks: tuple[AnalyzeHunkRequest, ...] = ()
    before_content: str | None = None
    after_content: str | None = None

    @classmethod
    def from_dict(cls, raw: dict[str, Any]) -> AnalyzeFileRequest:
        status = str(raw.get("status", "modified")).lower()
        if status not in VALID_FILE_STATUSES:
            status = "modified"

        old_path_raw = raw.get("old_path")
        old_path = str(old_path_raw) if isinstance(old_path_raw, str) and old_path_raw else None

        hunks_raw = raw.get("hunks")
        hunks = tuple(
            AnalyzeHunkRequest.from_dict(item)
            for item in (hunks_raw if isinstance(hunks_raw, list) else ())
            if isinstance(item, dict)
        )

        before_raw = raw.get("before_content")
        after_raw = raw.get("after_content")

        return cls(
            path=str(raw.get("path", "")),
            status=status,
            old_path=old_path,
            hunks=hunks,
            before_content=before_raw if isinstance(before_raw, str) else None,
            after_content=after_raw if isinstance(after_raw, str) else None,
        )


@dataclass(frozen=True)
class AnalyzeRequest:
    """Protocol v1 request sent over stdin by diffvet."""

    protocol_version: int
    repo_root: str
    analyzer: str = "python"
    source_label: str = ""
    options: dict[str, Any] = field(default_factory=dict)
    files: tuple[AnalyzeFileRequest, ...] = ()

    @classmethod
    def from_dict(cls, raw: dict[str, Any]) -> AnalyzeRequest:
        proto = raw.get("protocol_version")
        protocol_version = proto if isinstance(proto, int) and not isinstance(proto, bool) else -1

        analyzer_raw = raw.get("analyzer")
        analyzer = (
            analyzer_raw.strip()
            if isinstance(analyzer_raw, str) and analyzer_raw.strip()
            else "python"
        )

        repo_root = str(raw.get("repo_root", "."))
        source_label = str(raw.get("source_label", ""))

        opts_raw = raw.get("options")
        options = dict(opts_raw) if isinstance(opts_raw, dict) else {}

        files_raw = raw.get("files")
        files = tuple(
            AnalyzeFileRequest.from_dict(item)
            for item in (files_raw if isinstance(files_raw, list) else ())
            if isinstance(item, dict)
        )

        return cls(
            protocol_version=protocol_version,
            repo_root=repo_root,
            analyzer=analyzer,
            source_label=source_label,
            options=options,
            files=files,
        )


@dataclass(frozen=True)
class AnalyzerOptions:
    """Parsed analyzer options from ``[[analyzers]].options``."""

    hunk_scoped: bool = True
    caller_impact: bool = True
    strict_optional: bool = True
    backend: str = "auto"
    ruff: bool = True
    max_callers: int = 25
    backend_timeout_ms: int = 10_000
    check_tests: bool = False
    ignored_untrusted_commands: tuple[str, ...] = ()

    @classmethod
    def from_dict(cls, raw: dict[str, Any] | None) -> AnalyzerOptions:
        if not isinstance(raw, dict):
            return cls()

        hunk_scoped = _as_bool(raw.get("hunk_scoped"), True)
        caller_impact = _as_bool(raw.get("caller_impact"), True)
        strict_optional = _as_bool(raw.get("strict_optional"), True)
        ruff = _as_bool(raw.get("ruff"), True)
        check_tests = _as_bool(raw.get("check_tests"), False)

        backend_raw = raw.get("backend")
        backend = "auto"
        if isinstance(backend_raw, str):
            candidate = backend_raw.strip().lower()
            if candidate in VALID_BACKENDS:
                backend = candidate

        ignored_cmds = tuple(
            key
            for key in ("backend_command", "ruff_command")
            if raw.get(key) is not None
        )

        max_callers = _as_pos_int(raw.get("max_callers"), 25)
        backend_timeout_ms = _as_pos_int(raw.get("backend_timeout_ms"), 10_000)

        return cls(
            hunk_scoped=hunk_scoped,
            caller_impact=caller_impact,
            strict_optional=strict_optional,
            backend=backend,
            ruff=ruff,
            max_callers=max_callers,
            backend_timeout_ms=backend_timeout_ms,
            check_tests=check_tests,
            ignored_untrusted_commands=ignored_cmds,
        )


@dataclass(frozen=True)
class RuntimeConfig:
    """Trusted runtime configuration derived strictly from CLI flags (never from repo options)."""

    backend_command: tuple[str, ...] | None = None
    ruff_command: tuple[str, ...] | None = None
    allow_repo_venv: bool = False


@dataclass(frozen=True)
class SidecarFinding:
    """Normalized finding record (`type = "finding"`)."""

    rule_id: str
    severity: str
    path: str
    line_start: int
    title: str
    explanation: str = ""
    remediation_hint: str = ""
    line_end: int | None = None
    hunk_id: str | None = None
    category: str | None = None
    symbol: str | None = None

    def to_dict(self) -> dict[str, Any]:
        line_start = max(1, self.line_start)
        line_end = max(line_start, self.line_end) if self.line_end else line_start
        payload: dict[str, Any] = {
            "type": "finding",
            "rule_id": self.rule_id,
            "severity": self.severity if self.severity in VALID_SEVERITIES else "warn",
            "path": self.path,
            "line_start": line_start,
            "line_end": line_end,
            "title": self.title,
            "explanation": self.explanation,
            "remediation_hint": self.remediation_hint,
        }
        if self.hunk_id:
            payload["hunk_id"] = self.hunk_id
        if self.category and self.category in VALID_CATEGORIES:
            payload["category"] = self.category
        if self.symbol:
            payload["symbol"] = self.symbol
        return payload


@dataclass(frozen=True)
class SidecarMetadata:
    """Symbol or public API impact metadata record (`type = "metadata"`)."""

    kind: str
    path: str
    summary: str
    line_start: int | None = None
    line_end: int | None = None
    hunk_id: str | None = None
    symbol: str | None = None
    caller_count: int | None = None
    callers: tuple[str, ...] = ()
    breaking: bool = False
    attributes: dict[str, Any] = field(default_factory=dict)

    def to_dict(self) -> dict[str, Any]:
        payload: dict[str, Any] = {
            "type": "metadata",
            "kind": self.kind,
            "path": self.path,
            "summary": self.summary,
            "breaking": bool(self.breaking),
        }
        if self.line_start is not None:
            start = max(1, self.line_start)
            payload["line_start"] = start
            end = max(start, self.line_end) if self.line_end is not None else start
            payload["line_end"] = end
        if self.hunk_id:
            payload["hunk_id"] = self.hunk_id
        if self.symbol:
            payload["symbol"] = self.symbol
        if self.caller_count is not None:
            payload["caller_count"] = max(0, self.caller_count)
        if self.callers:
            payload["callers"] = list(self.callers)
        if self.attributes:
            payload["attributes"] = dict(self.attributes)
        return payload


@dataclass(frozen=True)
class SidecarDiagnostic:
    """Non-fatal sidecar operational notice (`type = "diagnostic"`)."""

    message: str
    level: str = "warn"

    def to_dict(self) -> dict[str, Any]:
        lvl = self.level if self.level in {"info", "warn"} else "warn"
        return {
            "type": "diagnostic",
            "level": lvl,
            "message": self.message,
        }


def hello_message() -> dict[str, Any]:
    """Return the Protocol v1 `hello` handshake record."""
    return {
        "type": "hello",
        "protocol_version": PROTOCOL_VERSION,
        "analyzer": ANALYZER_NAME,
        "version": ANALYZER_VERSION,
    }


def done_message(files_analyzed: int, duration_ms: int) -> dict[str, Any]:
    """Return the Protocol v1 `done` completion record."""
    return {
        "type": "done",
        "files_analyzed": max(0, files_analyzed),
        "duration_ms": max(0, duration_ms),
    }


def format_rule_id(prefix: str, suffix: str) -> str:
    """Format a rule ID as `<analyzer>.<suffix>` (defaulting to `python`)."""
    base = prefix.strip() if prefix else ""
    if not base:
        base = "python"
    return f"{base}.{suffix}"


def normalize_rel_path(file_path: str) -> str:
    """Normalize path separators to forward slashes and drop leading `./`."""
    normalized = file_path.replace("\\", "/")
    while normalized.startswith("./"):
        normalized = normalized[2:]
    return normalized


def sanitize_safe_rel_path(rel_path: str) -> str | None:
    """Validate that `rel_path` stays strictly repository-relative.

    Rejects empty paths, null bytes, leading slashes, Windows drive prefixes,
    and parent-directory (`..`) segments.
    """
    if not rel_path or "\0" in rel_path:
        return None
    normalized = normalize_rel_path(rel_path)
    if not normalized or normalized.startswith("/") or _WINDOWS_DRIVE_RE.match(normalized):
        return None

    clean: list[str] = []
    for part in normalized.split("/"):
        if part in ("", "."):
            continue
        if part == "..":
            return None
        clean.append(part)

    return "/".join(clean) if clean else None


def resolve_repo_path(repo_root: Path, rel_path: str) -> Path | None:
    """Resolve a validated relative path inside `repo_root`, returning None if it escapes."""
    safe = sanitize_safe_rel_path(rel_path)
    if not safe:
        return None
    resolved_root = repo_root.resolve()
    candidate = (resolved_root / safe).resolve()
    try:
        candidate.relative_to(resolved_root)
    except ValueError:
        return None
    return candidate


def to_repo_relative_path(repo_root: Path, target: Path | str) -> str | None:
    """Convert an absolute or relative path inside `repo_root` to a `/`-separated relative path."""
    resolved_root = repo_root.resolve()
    raw = Path(target)
    resolved_target = raw.resolve() if raw.is_absolute() else (resolved_root / raw).resolve()
    try:
        rel = resolved_target.relative_to(resolved_root)
    except ValueError:
        return None
    posix = rel.as_posix()
    return posix if posix and posix != "." else None


def is_python_path(file_path: str) -> bool:
    """Return True for Python source (`.py`) and type stub (`.pyi`) files."""
    lower = file_path.lower()
    return lower.endswith(".py") or lower.endswith(".pyi")


def is_test_path(rel_path: str) -> bool:
    """Heuristic check for Python test files."""
    norm = normalize_rel_path(rel_path).lower()
    parts = PurePosixPath(norm).parts
    if not parts:
        return False
    filename = parts[-1]
    if filename == "conftest.py" or filename.startswith("test_") or filename.endswith("_test.py"):
        return True
    return any(part in ("tests", "test", "testing") for part in parts[:-1])


def _as_bool(value: Any, default: bool) -> bool:
    return value if isinstance(value, bool) else default


def _as_non_neg_int(value: Any, default: int) -> int:
    if isinstance(value, int) and not isinstance(value, bool) and value >= 0:
        return value
    return default


def _as_pos_int(value: Any, default: int) -> int:
    if isinstance(value, int) and not isinstance(value, bool) and value > 0:
        return value
    return default


def _as_int_list(value: Any) -> list[int]:
    if not isinstance(value, list):
        return []
    out: list[int] = []
    for item in value:
        if isinstance(item, int) and not isinstance(item, bool):
            out.append(item)
    return out
