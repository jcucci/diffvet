"""Non-mutating temporary workspace overlay for staged, commit-range, and synthetic diffs.

When every changed file already matches its `after_content` on disk (typical working-tree
review), backends run directly against `repo_root`. Otherwise, a temporary shadow copy of
the repository is materialized with `after_content`, deletions, and renames applied so
working-tree files are never mutated.
"""

from __future__ import annotations

from dataclasses import dataclass
import os
from pathlib import Path
import shutil
import tempfile
from typing import Sequence

from diffvet_python.protocol import (
    AnalyzeFileRequest,
    normalize_rel_path,
    sanitize_safe_rel_path,
    to_repo_relative_path,
)

SKIP_DIR_NAMES = frozenset(
    {
        ".git",
        ".hg",
        ".svn",
        ".venv",
        "venv",
        "env",
        "node_modules",
        "__pycache__",
        ".mypy_cache",
        ".ruff_cache",
        ".pytest_cache",
        ".tox",
        ".nox",
        "dist",
        "build",
        "target",
    }
)

# Files needed by Python type checkers (`ty`, `basedpyright`, `pyright`, `mypy`) and `ruff`.
OVERLAY_CONFIG_FILENAMES = frozenset(
    {
        "pyproject.toml",
        "pyrightconfig.json",
        "mypy.ini",
        ".mypy.ini",
        "setup.cfg",
        "ruff.toml",
        ".ruff.toml",
        "ty.toml",
        "py.typed",
    }
)


def _should_copy_into_overlay(filename: str) -> bool:
    lower = filename.lower()
    return (
        lower.endswith(".py")
        or lower.endswith(".pyi")
        or lower in OVERLAY_CONFIG_FILENAMES
    )


def needs_overlay(repo_root: Path, files: Sequence[AnalyzeFileRequest]) -> bool:
    """Return True if the request snapshot diverges from files currently on disk."""
    resolved_root = repo_root.resolve()
    for file_req in files:
        safe_rel = sanitize_safe_rel_path(file_req.path)
        if not safe_rel:
            continue
        disk_path = resolved_root / safe_rel

        if file_req.status == "deleted":
            if disk_path.exists():
                return True
            continue

        if file_req.status == "renamed" and file_req.old_path:
            safe_old = sanitize_safe_rel_path(file_req.old_path)
            if safe_old and safe_old != safe_rel and (resolved_root / safe_old).exists():
                return True

        if file_req.after_content is not None:
            try:
                on_disk = disk_path.read_text(encoding="utf-8")
            except OSError:
                return True
            if on_disk != file_req.after_content:
                return True

    return False


@dataclass
class PreparedWorkspace:
    """Prepared directory for invoking external type-checkers / linters."""

    exec_root: Path
    repo_root: Path
    is_overlay: bool
    _temp_dir: tempfile.TemporaryDirectory[str] | None = None

    def close(self) -> None:
        if self._temp_dir is not None:
            self._temp_dir.cleanup()
            self._temp_dir = None

    def __enter__(self) -> PreparedWorkspace:
        return self

    def __exit__(self, exc_type: object, exc: object, tb: object) -> None:
        self.close()

    def resolve_target_paths(self, rel_paths: Sequence[str]) -> list[Path]:
        """Return existing target paths inside `exec_root` for the given repo-relative paths."""
        resolved: list[Path] = []
        for rel in rel_paths:
            safe = sanitize_safe_rel_path(rel)
            if not safe:
                continue
            candidate = (self.exec_root / safe).resolve()
            try:
                candidate.relative_to(self.exec_root)
            except ValueError:
                continue
            if candidate.is_file():
                resolved.append(candidate)
        return resolved

    def to_repo_rel_path(self, reported_path: str) -> str | None:
        """Map a path reported by a backend (relative or absolute) to a repo-relative path."""
        if not reported_path:
            return None
        raw = Path(reported_path)
        if raw.is_absolute():
            rel = to_repo_relative_path(self.exec_root, raw)
            if rel is not None:
                return rel
            return to_repo_relative_path(self.repo_root, raw)
        safe = sanitize_safe_rel_path(reported_path)
        if safe is not None:
            return normalize_rel_path(safe)
        return to_repo_relative_path(self.exec_root, self.exec_root / reported_path)


def prepare_workspace(
    repo_root: Path,
    files: Sequence[AnalyzeFileRequest],
) -> PreparedWorkspace:
    """Prepare either an in-place handle or an isolated temporary shadow overlay."""
    resolved_root = repo_root.resolve()
    if not resolved_root.is_dir() or not needs_overlay(resolved_root, files):
        return PreparedWorkspace(
            exec_root=resolved_root,
            repo_root=resolved_root,
            is_overlay=False,
            _temp_dir=None,
        )

    temp_dir = tempfile.TemporaryDirectory(prefix="diffvet-python-overlay-")
    overlay_root = Path(temp_dir.name).resolve()
    try:
        _copy_workspace_tree(resolved_root, overlay_root)
        for file_req in files:
            _apply_overlay_file(file_req, overlay_root)
    except Exception:
        temp_dir.cleanup()
        raise

    return PreparedWorkspace(
        exec_root=overlay_root,
        repo_root=resolved_root,
        is_overlay=True,
        _temp_dir=temp_dir,
    )


def _copy_workspace_tree(src_root: Path, dst_root: Path) -> None:
    for root, dirs, filenames in os.walk(src_root, topdown=True, followlinks=False):
        root_path = Path(root)
        dirs[:] = [
            d
            for d in dirs
            if d not in SKIP_DIR_NAMES and not (root_path / d).is_symlink()
        ]
        rel_dir = root_path.relative_to(src_root)
        target_dir = dst_root / rel_dir
        created_dir = False
        for filename in filenames:
            if not _should_copy_into_overlay(filename):
                continue
            src_file = root_path / filename
            if src_file.is_symlink() or not src_file.is_file():
                continue
            if not created_dir:
                target_dir.mkdir(parents=True, exist_ok=True)
                created_dir = True
            dst_file = target_dir / filename
            shutil.copy2(src_file, dst_file)


def _is_within_root(path: Path, root: Path) -> bool:
    try:
        path.relative_to(root)
        return True
    except ValueError:
        return False


def _apply_overlay_file(file_req: AnalyzeFileRequest, overlay_root: Path) -> None:
    safe_rel = sanitize_safe_rel_path(file_req.path)
    if not safe_rel:
        return
    target = (overlay_root / safe_rel).resolve()
    if not _is_within_root(target, overlay_root):
        return

    if file_req.status == "deleted":
        if target.is_file():
            target.unlink()
        return

    if file_req.status == "renamed" and file_req.old_path:
        safe_old = sanitize_safe_rel_path(file_req.old_path)
        if safe_old:
            old_target = (overlay_root / safe_old).resolve()
            if (
                _is_within_root(old_target, overlay_root)
                and old_target != target
                and old_target.is_file()
            ):
                old_target.unlink()

    if file_req.after_content is not None:
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(file_req.after_content, encoding="utf-8")
