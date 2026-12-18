"""End-to-end Python deep analysis orchestration.

Coordinates:
1. Request normalization, non-mutating workspace overlays, and AST parsing
2. Pluggable external backends (`ty`, `basedpyright`, `pyright`, `mypy`, optional `ruff`)
   with graceful degradation notices when unavailable
3. Before/after public API contract drift (`python.api-breaking-change`) paired with
   cross-module caller blast-radius (`public_api_impact` metadata)
4. Built-in hunk-scoped semantic smells (`python.union-attr`, `python.arg-type`,
   `python.return-value`, `python.type-hazard`, `python.swallowed-exception`,
   `python.unused-symbol`)
"""

from __future__ import annotations

import ast
from dataclasses import dataclass, field
from pathlib import Path
import time

from diffvet_python.api_diff import ApiBreakingChange, detect_breaking_changes
from diffvet_python.backends import resolve_backends, run_external_backends
from diffvet_python.caller_impact import CallerImpact, CallerImpactScanner
from diffvet_python.hunks import HunkSpanIndex
from diffvet_python.overlay import prepare_workspace
from diffvet_python.protocol import (
    AnalyzeFileRequest,
    AnalyzeRequest,
    AnalyzerOptions,
    RuntimeConfig,
    SidecarDiagnostic,
    SidecarFinding,
    SidecarMetadata,
    format_rule_id,
    is_python_path,
    is_test_path,
    normalize_rel_path,
    resolve_repo_path,
    severity_rank,
)
from diffvet_python.semantic_smells import detect_semantic_smells
from diffvet_python.workspace_index import WorkspaceIndex, candidate_module_names


@dataclass
class AnalysisResult:
    """Complete output of analyzing one `AnalyzeRequest`."""

    findings: list[SidecarFinding] = field(default_factory=list)
    metadata: list[SidecarMetadata] = field(default_factory=list)
    diagnostics: list[SidecarDiagnostic] = field(default_factory=list)
    files_analyzed: int = 0
    duration_ms: int = 0


@dataclass
class _PreparedFile:
    req: AnalyzeFileRequest
    rel_path: str
    hunks: HunkSpanIndex
    before_tree: ast.Module | None
    after_tree: ast.Module | None
    after_source: str | None


def analyze_request(
    request: AnalyzeRequest,
    *,
    runtime: RuntimeConfig | None = None,
) -> AnalysisResult:
    """Execute all Python deep analysis passes for `request`."""
    started = time.monotonic()
    result = AnalysisResult()

    py_files = [
        f
        for f in request.files
        if is_python_path(f.path) and f.status != "binary"
    ]
    if not py_files:
        result.duration_ms = _elapsed_ms(started)
        return result

    options = AnalyzerOptions.from_dict(request.options)
    rule_prefix = request.analyzer or "python"
    repo_root = Path(request.repo_root).resolve()

    prepared, overlay_contents, deleted_paths = _prepare_files(py_files, repo_root)
    result.files_analyzed = len(prepared)

    # Build overlay-aware workspace index (purely in-memory, never touches disk).
    workspace_index = WorkspaceIndex.build(
        repo_root=repo_root,
        overlay_contents=overlay_contents,
        deleted_paths=frozenset(deleted_paths),
    )

    hunks_by_path = {pf.rel_path: pf.hunks for pf in prepared}
    active_rel_paths = [
        pf.rel_path for pf in prepared if pf.req.status != "deleted"
    ]

    # 1. External type checker (+ optional ruff) pass against a non-mutating overlay.
    #    Resolve available tools FIRST so we never materialize a shadow overlay if no
    #    external backend will run.
    if active_rel_paths:
        backend_plan = resolve_backends(options, repo_root, runtime=runtime)
        if not backend_plan.has_any_tool:
            result.diagnostics.extend(backend_plan.diagnostics)
        else:
            try:
                with prepare_workspace(repo_root, py_files) as prepared_ws:
                    backend_out = run_external_backends(
                        workspace=prepared_ws,
                        target_rel_paths=active_rel_paths,
                        hunks_by_path=hunks_by_path,
                        options=options,
                        rule_prefix=rule_prefix,
                        resolved=backend_plan,
                        runtime=runtime,
                    )
                    result.diagnostics.extend(backend_out.diagnostics)
                    result.findings.extend(backend_out.findings)
            except OSError as exc:
                result.diagnostics.extend(backend_plan.diagnostics)
                result.diagnostics.append(
                    SidecarDiagnostic(
                        level="warn",
                        message=(
                            f"Failed preparing temporary workspace overlay ({exc}); "
                            "continuing with built-in AST analysis."
                        ),
                    )
                )

    # 2. Public API contract drift + cross-module caller impact metadata.
    caller_scanner = CallerImpactScanner(
        workspace_index, max_callers=options.max_callers
    )
    for pf in prepared:
        is_deleted = pf.req.status == "deleted"
        if not options.check_tests and is_test_path(pf.rel_path):
            pass
        else:
            mod_names = candidate_module_names(pf.rel_path)
            module_prefix = mod_names[0] if mod_names else None
            api_changes = detect_breaking_changes(
                before_tree=pf.before_tree,
                after_tree=pf.after_tree,
                module_prefix=module_prefix,
                hunks=pf.hunks,
                is_deleted=is_deleted,
            )
            for change in api_changes:
                impact = (
                    caller_scanner.find_impact(change, pf.rel_path)
                    if options.caller_impact
                    else CallerImpact()
                )
                finding, meta = _build_api_breaking_records(
                    rel_path=pf.rel_path,
                    change=change,
                    impact=impact,
                    rule_prefix=rule_prefix,
                )
                result.findings.append(finding)
                result.metadata.append(meta)

        # 3. Built-in hunk-scoped semantic smells (type/Optional hazards,
        #    swallowed exception aliases/subclasses, dead/unused symbols).
        if pf.after_tree is not None and not is_deleted:
            smell_findings = detect_semantic_smells(
                rel_path=pf.rel_path,
                tree=pf.after_tree,
                hunks=pf.hunks,
                index=workspace_index,
                options=options,
                rule_prefix=rule_prefix,
            )
            result.findings.extend(smell_findings)

    result.findings = _dedup_and_sort_findings(result.findings)
    result.metadata = _sort_metadata(result.metadata)
    result.duration_ms = _elapsed_ms(started)
    return result


def _prepare_files(
    py_files: list[AnalyzeFileRequest],
    repo_root: Path,
) -> tuple[list[_PreparedFile], dict[str, str], set[str]]:
    prepared: list[_PreparedFile] = []
    overlay_contents: dict[str, str] = {}
    deleted_paths: set[str] = set()

    for file_req in py_files:
        rel_path = normalize_rel_path(file_req.path)
        hunks = HunkSpanIndex.from_hunks(file_req.hunks)

        before_tree = _safe_parse(file_req.before_content, rel_path)

        if file_req.status == "deleted":
            after_source = None
            deleted_paths.add(rel_path)
        elif file_req.after_content is not None:
            after_source = file_req.after_content
        else:
            disk_path = resolve_repo_path(repo_root, file_req.path)
            if disk_path is not None and disk_path.is_file():
                try:
                    after_source = disk_path.read_text(encoding="utf-8")
                except OSError:
                    after_source = None
            else:
                after_source = None

        if after_source is not None:
            overlay_contents[rel_path] = after_source

        if file_req.status == "renamed" and file_req.old_path:
            old_norm = normalize_rel_path(file_req.old_path)
            if old_norm != rel_path:
                deleted_paths.add(old_norm)

        after_tree = _safe_parse(after_source, rel_path)
        prepared.append(
            _PreparedFile(
                req=file_req,
                rel_path=rel_path,
                hunks=hunks,
                before_tree=before_tree,
                after_tree=after_tree,
                after_source=after_source,
            )
        )

    return prepared, overlay_contents, deleted_paths


def _safe_parse(source: str | None, filename: str) -> ast.Module | None:
    if source is None:
        return None
    try:
        return ast.parse(source, filename=filename)
    except SyntaxError:
        return None


def _build_api_breaking_records(
    *,
    rel_path: str,
    change: ApiBreakingChange,
    impact: CallerImpact,
    rule_prefix: str,
) -> tuple[SidecarFinding, SidecarMetadata]:
    caller_note = _format_caller_summary(impact)
    explanation = (
        f"{change.explanation} ({caller_note}.)"
        if impact.caller_count > 0
        else change.explanation
    )

    finding = SidecarFinding(
        rule_id=format_rule_id(rule_prefix, "api-breaking-change"),
        severity="error",
        path=rel_path,
        line_start=change.line_start,
        line_end=change.line_end,
        title=change.title,
        explanation=explanation,
        remediation_hint=change.remediation_hint,
        hunk_id=change.hunk_id,
        category="contract",
        symbol=change.symbol,
    )

    attributes: dict[str, object] = {
        "change_kind": change.change_kind,
        "item_kind": change.item_kind,
    }
    if impact.affected_modules:
        attributes["affected_modules"] = list(impact.affected_modules)

    summary = (
        f"{change.title} ({caller_note})"
        if impact.caller_count > 0
        else f"{change.title} (no repository callers detected)"
    )

    metadata = SidecarMetadata(
        kind="public_api_impact",
        path=rel_path,
        line_start=change.line_start,
        line_end=change.line_end,
        hunk_id=change.hunk_id,
        symbol=change.symbol,
        summary=summary,
        caller_count=impact.caller_count,
        callers=impact.callers,
        breaking=True,
        attributes=attributes,
    )
    return finding, metadata


def _format_caller_summary(impact: CallerImpact) -> str:
    noun = "repository caller" if impact.caller_count == 1 else "repository callers"
    if impact.affected_modules:
        mods = ", ".join(f"`{m}`" for m in impact.affected_modules[:5])
        suffix = f" (+{len(impact.affected_modules) - 5} more)" if len(impact.affected_modules) > 5 else ""
        return f"{impact.caller_count} {noun} impacted across {mods}{suffix}"
    return f"{impact.caller_count} {noun} impacted"


def _dedup_and_sort_findings(findings: list[SidecarFinding]) -> list[SidecarFinding]:
    # Track `(path, line_start, rule_id)` lines already covered by an external backend
    # (which typically emits findings with `symbol=None`) so built-in AST smells don't
    # double-report the exact same rule on the same line.
    external_covered: set[tuple[str, int, str]] = {
        (f.path, f.line_start, f.rule_id)
        for f in findings
        if f.symbol is None and f.category != "contract"
    }

    best: dict[tuple[str, int, str, str], SidecarFinding] = {}
    for finding in findings:
        line_rule = (finding.path, finding.line_start, finding.rule_id)
        if (
            finding.symbol is not None
            and finding.category != "contract"
            and line_rule in external_covered
        ):
            # Collapse into the external backend's finding unless this one is strictly higher severity.
            key = (finding.path, finding.line_start, finding.rule_id, "")
        else:
            sym_key = (
                finding.symbol or ""
                if finding.category == "contract" or finding.rule_id.endswith(".unused-symbol")
                else ""
            )
            key = (finding.path, finding.line_start, finding.rule_id, sym_key)

        existing = best.get(key)
        if existing is None or severity_rank(finding.severity) > severity_rank(
            existing.severity
        ):
            best[key] = finding

    return sorted(
        best.values(),
        key=lambda f: (
            f.path,
            f.line_start,
            f.line_end or f.line_start,
            f.rule_id,
            f.symbol or "",
            f.title,
        ),
    )


def _sort_metadata(metadata: list[SidecarMetadata]) -> list[SidecarMetadata]:
    return sorted(
        metadata,
        key=lambda m: (
            m.path,
            m.line_start or 0,
            m.symbol or "",
            m.kind,
        ),
    )


def _elapsed_ms(started: float) -> int:
    return max(0, int((time.monotonic() - started) * 1000))
