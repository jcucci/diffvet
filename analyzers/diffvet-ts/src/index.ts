/**
 * Public library exports for `@diffvet/analyzer-ts` (`diffvet-ts`).
 */

export { analyzeRequest, type AnalysisResult } from "./analyzer.js";
export {
  detectBreakingApiChanges,
  isParamTypeCompatible,
  isReturnTypeCompatible,
  type ApiBreakingChange,
  type ApiChangeKind,
  type Visibility,
} from "./apiDiff.js";
export { findCallerImpact, type CallerImpact } from "./callerImpact.js";
export { runCli, runStdio } from "./cli.js";
export { runDiagnosticsPass, type DiagnosticsPassResult } from "./diagnosticsPass.js";
export { runFloatingPromisePass } from "./floatingPromisePass.js";
export { HunkSpanIndex } from "./hunks.js";
export {
  buildOverlays,
  loadWorkspaceProjects,
  normalizeFsPath,
  type LoadedProject,
  type VirtualOverlay,
  type WorkspaceProjects,
} from "./program.js";
export {
  ANALYZER_NAME,
  ANALYZER_VERSION,
  DEFAULT_ANALYZER_OPTIONS,
  PROTOCOL_VERSION,
  formatRuleId,
  helloMessage,
  isDeclarationFile,
  isSupportedScriptPath,
  normalizeRelPath,
  parseAnalyzerOptions,
  resolveRepoPath,
  sanitizeSafeRelPath,
  toRepoRelativePath,
  type AnalyzeFileRequest,
  type AnalyzeHunkRequest,
  type AnalyzeRequest,
  type AnalyzerOptions,
  type FileStatus,
  type RuleCategory,
  type RuleSeverity,
  type SidecarDiagnostic,
  type SidecarDiagnosticLevel,
  type SidecarDone,
  type SidecarFinding,
  type SidecarHello,
  type SidecarMessage,
  type SidecarMetadata,
} from "./protocol.js";
export { runUnsafeTypeEscapePass } from "./unsafeTypeEscapePass.js";
export { runUnusedSymbolPass } from "./unusedSymbolPass.js";
