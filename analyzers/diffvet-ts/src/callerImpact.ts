/**
 * Cross-file & multi-package workspace caller impact scanner (`public_api_impact` metadata).
 *
 * Uses TypeScript's TypeChecker across the owning project and sibling workspace projects
 * to resolve real references (including re-exports via barrel `index.ts` files).
 */

import path from "node:path";
import ts from "typescript";

import type { ApiBreakingChange } from "./apiDiff.js";
import { resolveAliasedSymbol } from "./astUtils.js";
import {
  normalizeFsPath,
  readPackageName,
  type LoadedProject,
  type WorkspaceProjects,
} from "./program.js";
import { isDeclarationFile, toRepoRelativePath } from "./protocol.js";

export interface CallerImpact {
  callerCount: number;
  callers: string[];
  affectedPackages: string[];
}

function resolveTargetSymbolsInProgram(
  program: ts.Program,
  declFileKey: string,
  change: ApiBreakingChange,
): Set<ts.Symbol> {
  const targets = new Set<ts.Symbol>();
  const checker = program.getTypeChecker();

  const sourceFile = program
    .getSourceFiles()
    .find((sf) => normalizeFsPath(sf.fileName) === declFileKey);
  if (!sourceFile) {
    return targets;
  }

  const moduleSymbol = checker.getSymbolAtLocation(sourceFile);
  if (!moduleSymbol) {
    return targets;
  }

  const exportSym = checker
    .getExportsOfModule(moduleSymbol)
    .find((sym) => sym.getName() === change.exportName);
  if (!exportSym) {
    return targets;
  }

  const resolvedExport = resolveAliasedSymbol(checker, exportSym) ?? exportSym;

  if (!change.memberName) {
    targets.add(resolvedExport);
    return targets;
  }

  if (change.matchParentForCallers) {
    targets.add(resolvedExport);
  }

  // Locate the specific member symbol on the class, interface, type alias, or enum.
  const memberFromExports = resolvedExport.exports?.get(ts.escapeLeadingUnderscores(change.memberName));
  if (memberFromExports) {
    targets.add(memberFromExports);
  }
  const memberFromMembers = resolvedExport.members?.get(ts.escapeLeadingUnderscores(change.memberName));
  if (memberFromMembers) {
    targets.add(memberFromMembers);
  }

  const decl = resolvedExport.valueDeclaration ?? resolvedExport.declarations?.[0];
  if (decl) {
    const declaredType = checker.getDeclaredTypeOfSymbol(resolvedExport);
    const prop = declaredType.getProperty(change.memberName);
    if (prop) {
      targets.add(prop);
    }
    const staticType = checker.getTypeOfSymbolAtLocation(resolvedExport, decl);
    const staticProp = staticType.getProperty(change.memberName);
    if (staticProp) {
      targets.add(staticProp);
    }
  }

  return targets;
}

function isImportOrExportClauseIdentifier(node: ts.Node): boolean {
  let cur: ts.Node | undefined = node.parent;
  while (cur) {
    if (
      ts.isImportSpecifier(cur) ||
      ts.isImportClause(cur) ||
      ts.isNamespaceImport(cur) ||
      ts.isExportSpecifier(cur)
    ) {
      return true;
    }
    if (ts.isStatement(cur) || ts.isBlock(cur)) {
      return false;
    }
    cur = cur.parent;
  }
  return false;
}

function isDeclarationOfTarget(node: ts.Node, targets: ReadonlySet<ts.Symbol>): boolean {
  const parent = node.parent;
  if (!parent) {
    return false;
  }
  for (const sym of targets) {
    const decls = sym.getDeclarations();
    if (!decls) continue;
    for (const d of decls) {
      if (d === parent || d === node) {
        return true;
      }
    }
  }
  return false;
}

function scanProgramForCallers(
  program: ts.Program,
  repoRoot: string,
  declFileKey: string,
  change: ApiBreakingChange,
  pkgNameCache: Map<string, string | undefined>,
  callerLocations: Set<string>,
  affectedPackages: Set<string>,
): void {
  const targets = resolveTargetSymbolsInProgram(program, declFileKey, change);
  if (targets.size === 0) {
    return;
  }

  const checker = program.getTypeChecker();

  const resolveFilePackage = (fileName: string): string | undefined => {
    const dir = path.dirname(path.resolve(fileName));
    if (!pkgNameCache.has(dir)) {
      pkgNameCache.set(dir, readPackageName(dir, repoRoot));
    }
    return pkgNameCache.get(dir);
  };

  for (const sf of program.getSourceFiles()) {
    if (sf.isDeclarationFile || isDeclarationFile(sf.fileName)) {
      continue;
    }
    const sfKey = normalizeFsPath(sf.fileName);
    if (sfKey.includes("/node_modules/")) {
      continue;
    }

    const relPath = toRepoRelativePath(repoRoot, sf.fileName);
    if (!relPath) {
      continue;
    }

    const recordMatch = (node: ts.Node): void => {
      const line = sf.getLineAndCharacterOfPosition(node.getStart(sf, false)).line + 1;
      callerLocations.add(`${relPath}:L${line}`);
      if (sfKey !== declFileKey) {
        const callerPkg = resolveFilePackage(sf.fileName);
        if (callerPkg) {
          affectedPackages.add(callerPkg);
        }
      }
    };

    const matchesTarget = (sym: ts.Symbol | undefined): boolean => {
      if (!sym) {
        return false;
      }
      if (targets.has(sym)) {
        return true;
      }
      const resolved = resolveAliasedSymbol(checker, sym);
      return resolved !== undefined && targets.has(resolved);
    };

    const visit = (node: ts.Node): void => {
      if (ts.isShorthandPropertyAssignment(node)) {
        const valueSym = checker.getShorthandAssignmentValueSymbol(node);
        if (matchesTarget(valueSym)) {
          recordMatch(node.name);
        }
        // Visit initializer (if any) without double-counting node.name as a regular identifier
        if (node.objectAssignmentInitializer) {
          visit(node.objectAssignmentInitializer);
        }
        return;
      }

      if (ts.isIdentifier(node)) {
        if (!isImportOrExportClauseIdentifier(node) && !isDeclarationOfTarget(node, targets)) {
          if (matchesTarget(checker.getSymbolAtLocation(node))) {
            recordMatch(node);
          }
        }
      }
      ts.forEachChild(node, visit);
    };

    visit(sf);
  }
}

/**
 * Finds all workspace callers impacted by a breaking exported API change across all
 * loaded TypeScript projects (before + after programs).
 */
export function findCallerImpact(
  workspace: WorkspaceProjects,
  change: ApiBreakingChange,
  beforeFileAbsPath: string,
  afterFileAbsPath: string | undefined,
  maxCallers: number,
): CallerImpact {
  const projects: LoadedProject[] = workspace.getAllProjects();
  const callerLocations = new Set<string>();
  const affectedPackages = new Set<string>();
  const pkgNameCache = new Map<string, string | undefined>();

  const beforeKey = normalizeFsPath(beforeFileAbsPath);
  const afterKey = afterFileAbsPath ? normalizeFsPath(afterFileAbsPath) : undefined;

  for (const project of projects) {
    // Scan beforeProgram first: existing callers resolve cleanly even when exports were removed/renamed.
    scanProgramForCallers(
      project.beforeProgram,
      workspace.repoRoot,
      beforeKey,
      change,
      pkgNameCache,
      callerLocations,
      affectedPackages,
    );

    // Scan afterProgram only when the project has overlaid changes (avoids compiling unchanged sibling packages twice).
    if (
      afterKey &&
      project.hasAfterOverlayChanges &&
      change.changeKind !== "removed" &&
      change.changeKind !== "member_removed"
    ) {
      scanProgramForCallers(
        project.afterProgram,
        workspace.repoRoot,
        afterKey,
        change,
        pkgNameCache,
        callerLocations,
        affectedPackages,
      );
    }
  }

  const sortedCallers = [...callerLocations].sort();
  const sortedPackages = [...affectedPackages].sort();

  return {
    callerCount: sortedCallers.length,
    callers: sortedCallers.slice(0, maxCallers),
    affectedPackages: sortedPackages,
  };
}
