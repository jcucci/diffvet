/**
 * Deep Analyzer Sidecar Protocol (v1) wire types, option parsing, and path helpers.
 */

import path from "node:path";

export const PROTOCOL_VERSION = 1;
export const ANALYZER_NAME = "diffvet-ts";
export const ANALYZER_VERSION = "0.1.0";

export type FileStatus = "added" | "modified" | "deleted" | "renamed" | "binary";

export type RuleSeverity = "info" | "warn" | "error";

export type RuleCategory =
  | "security"
  | "scope"
  | "observability"
  | "noise"
  | "escape_hatch"
  | "shortcut"
  | "tests"
  | "reliability"
  | "contract"
  | "maintainability"
  | "duplication";

export type SidecarDiagnosticLevel = "info" | "warn";

export interface AnalyzeHunkRequest {
  hunk_id: string;
  old_start: number;
  old_count: number;
  new_start: number;
  new_count: number;
  added_lines?: number[];
  removed_lines?: number[];
}

export interface AnalyzeFileRequest {
  path: string;
  old_path?: string | null;
  status: FileStatus;
  hunks?: AnalyzeHunkRequest[];
  before_content?: string | null;
  after_content?: string | null;
}

export interface AnalyzeRequest {
  protocol_version: number;
  analyzer?: string;
  repo_root: string;
  source_label?: string;
  options?: Record<string, unknown>;
  files?: AnalyzeFileRequest[];
}

export interface SidecarHello {
  type: "hello";
  protocol_version: number;
  analyzer?: string;
  version?: string;
}

export interface SidecarFinding {
  type: "finding";
  rule_id: string;
  severity: RuleSeverity;
  path: string;
  line_start: number;
  line_end?: number;
  title: string;
  explanation: string;
  remediation_hint: string;
  hunk_id?: string;
  category?: RuleCategory;
  symbol?: string;
}

export interface SidecarMetadata {
  type: "metadata";
  kind: string;
  path: string;
  line_start?: number;
  line_end?: number;
  hunk_id?: string;
  symbol?: string;
  summary: string;
  caller_count?: number;
  callers?: string[];
  breaking: boolean;
  attributes?: Record<string, unknown>;
}

export interface SidecarDiagnostic {
  type: "diagnostic";
  level: SidecarDiagnosticLevel;
  message: string;
}

export interface SidecarDone {
  type: "done";
  files_analyzed?: number;
  duration_ms?: number;
}

export type SidecarMessage =
  | SidecarHello
  | SidecarFinding
  | SidecarMetadata
  | SidecarDiagnostic
  | SidecarDone;

export interface AnalyzerOptions {
  hunk_scoped: boolean;
  caller_impact: boolean;
  strict_null_checks: boolean;
  tsconfig?: string;
  allow_js: boolean;
  check_js: boolean;
  max_callers: number;
}

export const DEFAULT_ANALYZER_OPTIONS: AnalyzerOptions = {
  hunk_scoped: true,
  caller_impact: true,
  strict_null_checks: true,
  allow_js: true,
  check_js: false,
  max_callers: 25,
};

export function parseAnalyzerOptions(raw?: Record<string, unknown>): AnalyzerOptions {
  const opts: AnalyzerOptions = { ...DEFAULT_ANALYZER_OPTIONS };
  if (!raw || typeof raw !== "object") {
    return opts;
  }

  if (typeof raw["hunk_scoped"] === "boolean") {
    opts.hunk_scoped = raw["hunk_scoped"];
  }
  if (typeof raw["caller_impact"] === "boolean") {
    opts.caller_impact = raw["caller_impact"];
  }
  if (typeof raw["strict_null_checks"] === "boolean") {
    opts.strict_null_checks = raw["strict_null_checks"];
  }
  if (typeof raw["allow_js"] === "boolean") {
    opts.allow_js = raw["allow_js"];
  }
  if (typeof raw["check_js"] === "boolean") {
    opts.check_js = raw["check_js"];
  }
  if (typeof raw["tsconfig"] === "string") {
    const trimmed = raw["tsconfig"].trim();
    if (trimmed.length > 0) {
      opts.tsconfig = trimmed;
    }
  }
  if (
    typeof raw["max_callers"] === "number" &&
    Number.isFinite(raw["max_callers"]) &&
    raw["max_callers"] > 0
  ) {
    opts.max_callers = Math.floor(raw["max_callers"]);
  }

  return opts;
}

export function helloMessage(): SidecarHello {
  return {
    type: "hello",
    protocol_version: PROTOCOL_VERSION,
    analyzer: ANALYZER_NAME,
    version: ANALYZER_VERSION,
  };
}

export function formatRuleId(prefix: string, suffix: string): string {
  const trimmed = prefix.trim();
  const base = trimmed.length > 0 ? trimmed : "ts";
  return `${base}.${suffix}`;
}

export function normalizeRelPath(filePath: string): string {
  const forward = filePath.replace(/\\/g, "/");
  return forward.startsWith("./") ? forward.slice(2) : forward;
}

/**
 * Validates that `relPath` is strictly repository-relative with no parent-directory traversal,
 * leading root slash, null byte, or Windows drive prefix.
 */
export function sanitizeSafeRelPath(relPath: string): string | undefined {
  if (!relPath || relPath.includes("\0")) {
    return undefined;
  }
  const normalized = normalizeRelPath(relPath);
  if (
    normalized.length === 0 ||
    normalized.startsWith("/") ||
    /^[A-Za-z]:/.test(normalized)
  ) {
    return undefined;
  }

  const parts = normalized.split("/");
  const clean: string[] = [];
  for (const part of parts) {
    if (part === "" || part === ".") {
      continue;
    }
    if (part === "..") {
      return undefined;
    }
    clean.push(part);
  }

  return clean.length > 0 ? clean.join("/") : undefined;
}

/**
 * Resolves a validated relative path inside `repoRoot`, returning `undefined` if it escapes.
 */
export function resolveRepoPath(repoRoot: string, relPath: string): string | undefined {
  const safe = sanitizeSafeRelPath(relPath);
  if (!safe) {
    return undefined;
  }
  const resolvedRoot = path.resolve(repoRoot);
  const candidate = path.resolve(resolvedRoot, safe);
  const rel = path.relative(resolvedRoot, candidate);
  if (rel.startsWith("..") || path.isAbsolute(rel)) {
    return undefined;
  }
  return candidate;
}

/**
 * Converts an absolute path inside `repoRoot` back into a forward-slash repo-relative path.
 */
export function toRepoRelativePath(repoRoot: string, absPath: string): string | undefined {
  const resolvedRoot = path.resolve(repoRoot);
  const resolvedTarget = path.resolve(absPath);
  const rel = path.relative(resolvedRoot, resolvedTarget);
  if (!rel || rel.startsWith("..") || path.isAbsolute(rel)) {
    return undefined;
  }
  return normalizeRelPath(rel);
}

const SUPPORTED_EXTENSIONS = new Set([
  ".ts",
  ".tsx",
  ".mts",
  ".cts",
  ".js",
  ".jsx",
  ".mjs",
  ".cjs",
]);

export function isSupportedScriptPath(filePath: string, allowJs = true): boolean {
  const lower = filePath.toLowerCase();
  const ext = path.extname(lower);
  if (!SUPPORTED_EXTENSIONS.has(ext)) {
    return false;
  }
  if (!allowJs && (ext === ".js" || ext === ".jsx" || ext === ".mjs" || ext === ".cjs")) {
    return false;
  }
  return true;
}

export function isDeclarationFile(filePath: string): boolean {
  const lower = filePath.toLowerCase();
  return lower.endsWith(".d.ts") || lower.endsWith(".d.mts") || lower.endsWith(".d.cts");
}

export function severityRank(severity: RuleSeverity): number {
  switch (severity) {
    case "info":
      return 0;
    case "warn":
      return 1;
    case "error":
      return 2;
  }
}
