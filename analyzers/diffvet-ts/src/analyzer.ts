/**
 * End-to-end TypeScript/JavaScript deep analysis orchestrator combining:
 * - Breaking exported API contract detection (`ts.api-breaking-change` + `public_api_impact`)
 * - Hunk-scoped TypeScript semantic & nullability diagnostics (`ts.<TSxxxx>`)
 * - Agent-specific semantic smells (`ts.unsafe-type-escape`, `ts.floating-promise`, `ts.unused-symbol`)
 */

import path from "node:path";

import { detectBreakingApiChanges, type ApiBreakingChange } from "./apiDiff.js";
import { findCallerImpact, type CallerImpact } from "./callerImpact.js";
import { runDiagnosticsPass } from "./diagnosticsPass.js";
import { runFloatingPromisePass } from "./floatingPromisePass.js";
import { HunkSpanIndex } from "./hunks.js";
import { loadWorkspaceProjects, normalizeFsPath } from "./program.js";
import {
  formatRuleId,
  isSupportedScriptPath,
  normalizeRelPath,
  parseAnalyzerOptions,
  resolveRepoPath,
  severityRank,
  type AnalyzeFileRequest,
  type AnalyzeRequest,
  type SidecarDiagnostic,
  type SidecarFinding,
  type SidecarMetadata,
} from "./protocol.js";
import { runUnsafeTypeEscapePass } from "./unsafeTypeEscapePass.js";
import { runUnusedSymbolPass } from "./unusedSymbolPass.js";

export interface AnalysisResult {
  findings: SidecarFinding[];
  metadata: SidecarMetadata[];
  diagnostics: SidecarDiagnostic[];
  filesAnalyzed: number;
  durationMs: number;
}

function formatCallerSummary(impact: CallerImpact): string {
  const noun = impact.callerCount === 1 ? "workspace caller" : "workspace callers";
  if (impact.affectedPackages.length === 0) {
    return `${impact.callerCount} ${noun} impacted`;
  }
  const pkgs = impact.affectedPackages.map((p) => `\`${p}\``).join(", ");
  return `${impact.callerCount} ${noun} impacted across ${pkgs}`;
}

function buildApiBreakingRecords(
  relPath: string,
  change: ApiBreakingChange,
  impact: CallerImpact,
  packageName: string | undefined,
  rulePrefix: string,
): { finding: SidecarFinding; metadata: SidecarMetadata } {
  const callerNote = formatCallerSummary(impact);
  const explanation =
    impact.callerCount > 0 ? `${change.explanation} (${callerNote}.)` : change.explanation;

  const finding: SidecarFinding = {
    type: "finding",
    rule_id: formatRuleId(rulePrefix, "api-breaking-change"),
    severity: "error",
    path: relPath,
    line_start: change.lineStart,
    line_end: change.lineEnd,
    title: change.title,
    explanation,
    remediation_hint: change.remediationHint,
    hunk_id: change.hunkId,
    category: "contract",
    symbol: change.symbol,
  };

  const attributes: Record<string, unknown> = {
    change_kind: change.changeKind,
    symbol_kind: change.symbolKind,
    visibility_before: change.visibilityBefore,
    visibility_after: change.visibilityAfter,
  };
  if (packageName) {
    attributes["package"] = packageName;
  }
  if (impact.affectedPackages.length > 0) {
    attributes["affected_packages"] = impact.affectedPackages;
  }

  const summary =
    impact.callerCount > 0
      ? `${change.title} (${callerNote})`
      : `${change.title} (no workspace callers detected)`;

  const metadata: SidecarMetadata = {
    type: "metadata",
    kind: "public_api_impact",
    path: relPath,
    line_start: change.lineStart,
    line_end: change.lineEnd,
    hunk_id: change.hunkId,
    symbol: change.symbol,
    summary,
    caller_count: impact.callerCount,
    callers: impact.callers.length > 0 ? impact.callers : undefined,
    breaking: true,
    attributes,
  };

  return { finding, metadata };
}

function dedupAndSortFindings(findings: SidecarFinding[]): SidecarFinding[] {
  const bestByKey = new Map<string, SidecarFinding>();
  for (const finding of findings) {
    const key = `${finding.path}::${finding.line_start}::${finding.rule_id}::${finding.symbol ?? ""}::${finding.title}`;
    const existing = bestByKey.get(key);
    if (!existing || severityRank(finding.severity) > severityRank(existing.severity)) {
      bestByKey.set(key, finding);
    }
  }

  return [...bestByKey.values()].sort((a, b) => {
    if (a.path !== b.path) return a.path.localeCompare(b.path);
    if (a.line_start !== b.line_start) return a.line_start - b.line_start;
    const aEnd = a.line_end ?? a.line_start;
    const bEnd = b.line_end ?? b.line_start;
    if (aEnd !== bEnd) return aEnd - bEnd;
    if (a.rule_id !== b.rule_id) return a.rule_id.localeCompare(b.rule_id);
    return a.title.localeCompare(b.title);
  });
}

function sortMetadata(metadata: SidecarMetadata[]): SidecarMetadata[] {
  return [...metadata].sort((a, b) => {
    if (a.path !== b.path) return a.path.localeCompare(b.path);
    const aLine = a.line_start ?? 0;
    const bLine = b.line_start ?? 0;
    if (aLine !== bLine) return aLine - bLine;
    return (a.symbol ?? "").localeCompare(b.symbol ?? "");
  });
}

export function analyzeRequest(request: AnalyzeRequest): AnalysisResult {
  const startedMs = Date.now();
  const options = parseAnalyzerOptions(request.options);
  const rulePrefix = request.analyzer ?? "ts";

  const candidateFiles: AnalyzeFileRequest[] = (request.files ?? []).filter(
    (f) => f.status !== "binary" && isSupportedScriptPath(f.path, options.allow_js),
  );

  if (candidateFiles.length === 0) {
    return {
      findings: [],
      metadata: [],
      diagnostics: [],
      filesAnalyzed: 0,
      durationMs: Math.max(0, Date.now() - startedMs),
    };
  }

  const repoRoot = path.resolve(request.repo_root);
  const workspace = loadWorkspaceProjects(repoRoot, candidateFiles, options);

  const findings: SidecarFinding[] = [];
  const metadata: SidecarMetadata[] = [];
  let filesAnalyzed = 0;

  for (const file of candidateFiles) {
    const relPath = normalizeRelPath(file.path);
    const absPath = resolveRepoPath(repoRoot, file.path);
    if (!absPath) {
      continue;
    }

    const fileKey = normalizeFsPath(absPath);
    const project = workspace.fileToProject.get(fileKey);
    if (!project) {
      continue;
    }

    filesAnalyzed++;
    const hunks = HunkSpanIndex.fromHunks(file.hunks);
    const isDeleted = file.status === "deleted";

    const beforeAbsPath = file.old_path
      ? resolveRepoPath(repoRoot, file.old_path) ?? absPath
      : absPath;
    const beforeKey = normalizeFsPath(beforeAbsPath);

    const beforeSourceFile = project.beforeProgram
      .getSourceFiles()
      .find((sf) => normalizeFsPath(sf.fileName) === beforeKey);
    const afterSourceFile = !isDeleted
      ? project.afterProgram
          .getSourceFiles()
          .find((sf) => normalizeFsPath(sf.fileName) === fileKey)
      : undefined;

    // 1. Breaking exported API contract comparison + caller blast-radius metadata
    const apiChanges = detectBreakingApiChanges(
      project.beforeProgram,
      beforeSourceFile,
      project.afterProgram,
      afterSourceFile,
      hunks,
      isDeleted,
    );

    for (const change of apiChanges) {
      const impact: CallerImpact = options.caller_impact
        ? findCallerImpact(
            workspace,
            change,
            beforeAbsPath,
            isDeleted ? undefined : absPath,
            options.max_callers,
          )
        : { callerCount: 0, callers: [], affectedPackages: [] };

      const records = buildApiBreakingRecords(
        relPath,
        change,
        impact,
        project.packageName,
        rulePrefix,
      );
      findings.push(records.finding);
      metadata.push(records.metadata);
    }

    if (isDeleted || !afterSourceFile) {
      continue;
    }

    // 2. Hunk-scoped TypeScript semantic & nullability diagnostics (`ts.<TSxxxx>`)
    const diagResult = runDiagnosticsPass(
      project.afterProgram,
      afterSourceFile,
      project.beforeProgram,
      beforeSourceFile,
      relPath,
      hunks,
      options.hunk_scoped,
      rulePrefix,
    );
    findings.push(...diagResult.findings);

    // 3. Agent-specific semantic smells
    findings.push(
      ...runUnsafeTypeEscapePass(
        project.afterProgram,
        afterSourceFile,
        relPath,
        hunks,
        options.hunk_scoped,
        rulePrefix,
      ),
    );

    findings.push(
      ...runFloatingPromisePass(
        project.afterProgram,
        afterSourceFile,
        relPath,
        hunks,
        options.hunk_scoped,
        rulePrefix,
      ),
    );

    findings.push(
      ...runUnusedSymbolPass(
        project.afterProgram,
        afterSourceFile,
        relPath,
        hunks,
        diagResult.coveredUnusedLines,
        options.hunk_scoped,
        rulePrefix,
      ),
    );
  }

  return {
    findings: dedupAndSortFindings(findings),
    metadata: sortMetadata(metadata),
    diagnostics: workspace.diagnostics,
    filesAnalyzed,
    durationMs: Math.max(0, Date.now() - startedMs),
  };
}
