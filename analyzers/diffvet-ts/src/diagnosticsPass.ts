/**
 * Hunk-scoped TypeScript compiler semantic & nullability diagnostics pass (`ts.<TSxxxx>`).
 */

import ts from "typescript";

import { getDiagnosticLineSpan } from "./astUtils.js";
import type { HunkSpanIndex } from "./hunks.js";
import {
  formatRuleId,
  type RuleCategory,
  type RuleSeverity,
  type SidecarFinding,
} from "./protocol.js";

/** TypeScript diagnostic codes corresponding to unused declarations/imports. */
const UNUSED_DIAGNOSTIC_CODES = new Set<number>([
  6133, // declared but its value is never read
  6138, // property declared but its value is never read
  6192, // all imports in import declaration are unused
  6196, // declared but never used
  6198, // all destructured elements are unused
  6199, // all variables are unused
]);

/** TypeScript strict nullability / undefined dereference codes. */
const NULLABILITY_CODES = new Set<number>([
  2531, // Object is possibly 'null'
  2532, // Object is possibly 'undefined'
  2533, // Object is possibly 'null' or 'undefined'
  18047, // 'x' is possibly 'null'
  18048, // 'x' is possibly 'undefined'
  18049, // 'x' is possibly 'null' or 'undefined'
]);

/** TypeScript exhaustiveness / missing return codes. */
const EXHAUSTIVENESS_CODES = new Set<number>([
  2366, // Function lacks ending return statement and return type does not include 'undefined'
  7030, // Not all code paths return a value
]);

export interface DiagnosticsPassResult {
  findings: SidecarFinding[];
  coveredUnusedLines: Set<number>;
}

function mapSeverity(category: ts.DiagnosticCategory): RuleSeverity | undefined {
  switch (category) {
    case ts.DiagnosticCategory.Error:
      return "error";
    case ts.DiagnosticCategory.Warning:
      return "warn";
    default:
      return undefined;
  }
}

function mapCategory(code: number, severity: RuleSeverity): RuleCategory {
  if (UNUSED_DIAGNOSTIC_CODES.has(code)) {
    return "maintainability";
  }
  if (NULLABILITY_CODES.has(code) || EXHAUSTIVENESS_CODES.has(code) || severity === "error") {
    return "reliability";
  }
  return "maintainability";
}

function buildRemediationHint(code: number, severity: RuleSeverity): string {
  if (NULLABILITY_CODES.has(code)) {
    return `Add an explicit null/undefined guard, optional chaining (\`?.\`), or nullish coalescing (\`??\`) to resolve TS${code}.`;
  }
  if (code === 2322 || code === 2345) {
    return `Align the expression or parameter type with the expected contract instead of casting around TS${code}.`;
  }
  if (EXHAUSTIVENESS_CODES.has(code)) {
    return `Handle every branch/union variant (or add a \`never\` exhaustiveness check) to resolve TS${code}.`;
  }
  if (code === 7006) {
    return `Add an explicit parameter type annotation to resolve implicit \`any\` (TS7006).`;
  }
  if (UNUSED_DIAGNOSTIC_CODES.has(code)) {
    return `Remove the unused symbol/import or wire it into the intended code path to resolve TS${code}.`;
  }
  return severity === "error"
    ? `Fix TypeScript compiler error TS${code} so the modified code type-checks cleanly.`
    : `Address TypeScript compiler warning TS${code} in the modified hunk.`;
}

function diagnosticSignature(code: number, message: string): string {
  return `${code}::${message}`;
}

/**
 * Surfaces TypeScript semantic diagnostics overlapping changed hunks without spamming
 * pre-existing repo errors.
 */
export function runDiagnosticsPass(
  afterProgram: ts.Program,
  afterSourceFile: ts.SourceFile,
  beforeProgram: ts.Program | undefined,
  beforeSourceFile: ts.SourceFile | undefined,
  relativePath: string,
  hunks: HunkSpanIndex,
  hunkScoped: boolean,
  rulePrefix: string,
): DiagnosticsPassResult {
  const findings: SidecarFinding[] = [];
  const coveredUnusedLines = new Set<number>();

  // Lazily build a signature multiset of pre-existing diagnostics in beforeSourceFile
  // only if an after-diagnostic lands on a non-added context line inside a changed hunk.
  let preExistingSignatures: Map<string, number> | undefined;
  const getPreExistingSignatures = (): Map<string, number> => {
    if (preExistingSignatures) {
      return preExistingSignatures;
    }
    preExistingSignatures = new Map<string, number>();
    if (beforeProgram && beforeSourceFile) {
      for (const diag of beforeProgram.getSemanticDiagnostics(beforeSourceFile)) {
        if (diag.file !== beforeSourceFile) {
          continue;
        }
        const msg = ts.flattenDiagnosticMessageText(diag.messageText, " ");
        const sig = diagnosticSignature(diag.code, msg);
        preExistingSignatures.set(sig, (preExistingSignatures.get(sig) ?? 0) + 1);
      }
    }
    return preExistingSignatures;
  };

  const semanticDiags = afterProgram.getSemanticDiagnostics(afterSourceFile);

  for (const diag of semanticDiags) {
    if (diag.file !== afterSourceFile) {
      continue;
    }

    const severity = mapSeverity(diag.category);
    if (!severity) {
      continue;
    }

    const { lineStart, lineEnd } = getDiagnosticLineSpan(afterSourceFile, diag);
    const message = ts.flattenDiagnosticMessageText(diag.messageText, " ");

    if (hunkScoped) {
      const overlapsAdded = hunks.overlapsStrictlyAddedLines(lineStart, lineEnd);
      const overlapsNewHunk = hunks.overlapsNewHunk(lineStart, lineEnd);

      if (!overlapsAdded) {
        // Allow diagnostics on context lines inside a changed hunk ONLY when newly introduced
        // (e.g., removing a null guard inside the hunk causes a strict-null error on the next line).
        if (!overlapsNewHunk) {
          continue;
        }
        const existingMap = getPreExistingSignatures();
        const sig = diagnosticSignature(diag.code, message);
        const existingCount = existingMap.get(sig) ?? 0;
        if (existingCount > 0) {
          existingMap.set(sig, existingCount - 1);
          continue;
        }
      }
    }

    if (UNUSED_DIAGNOSTIC_CODES.has(diag.code)) {
      for (let line = lineStart; line <= lineEnd; line++) {
        coveredUnusedLines.add(line);
      }
    }

    const tsCode = `TS${diag.code}`;
    const hunkId = hunks.findHunkIdForNewSpan(lineStart, lineEnd);

    findings.push({
      type: "finding",
      rule_id: formatRuleId(rulePrefix, tsCode),
      severity,
      path: relativePath,
      line_start: lineStart,
      line_end: lineEnd,
      title: `${message} (${tsCode})`,
      explanation: `TypeScript semantic diagnostic ${tsCode}: ${message}`,
      remediation_hint: buildRemediationHint(diag.code, severity),
      hunk_id: hunkId,
      category: mapCategory(diag.code, severity),
    });
  }

  return { findings, coveredUnusedLines };
}
