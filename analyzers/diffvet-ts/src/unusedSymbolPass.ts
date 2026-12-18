/**
 * Semantic smell pass for `ts.unused-symbol`:
 * detects newly introduced dead imports, local variables, non-exported helpers, and
 * private class members left behind after an edit, using TypeChecker symbol resolution.
 */

import ts from "typescript";

import { getNodeLineSpan, hasModifier, resolveAliasedSymbol } from "./astUtils.js";
import type { HunkSpanIndex } from "./hunks.js";
import { formatRuleId, isDeclarationFile, type SidecarFinding } from "./protocol.js";

interface CandidateDecl {
  name: string;
  kindLabel: string;
  nameNode: ts.Node;
  symbol: ts.Symbol;
  lineStart: number;
  lineEnd: number;
}

function hasDecorators(node: ts.Node): boolean {
  if (!ts.canHaveDecorators(node)) {
    return false;
  }
  const decorators = ts.getDecorators(node);
  return decorators !== undefined && decorators.length > 0;
}

function isObjectBindingSiblingOfRest(binding: ts.BindingElement): boolean {
  const parent = binding.parent;
  if (!ts.isObjectBindingPattern(parent)) {
    return false;
  }
  return parent.elements.some((el) => el.dotDotDotToken !== undefined && el !== binding);
}

function isAmbientDeclaration(node: ts.Node): boolean {
  let cur: ts.Node | undefined = node;
  while (cur) {
    if (hasModifier(cur, ts.SyntaxKind.DeclareKeyword)) {
      return true;
    }
    cur = cur.parent;
  }
  return false;
}

/**
 * Checks whether an identifier / private-identifier node is the *declaration site*
 * of a symbol rather than a usage/reference site.
 */
function isDeclarationNameNode(node: ts.Node): boolean {
  const parent = node.parent;
  if (!parent) {
    return false;
  }
  if (
    (ts.isVariableDeclaration(parent) ||
      ts.isFunctionDeclaration(parent) ||
      ts.isClassDeclaration(parent) ||
      ts.isInterfaceDeclaration(parent) ||
      ts.isTypeAliasDeclaration(parent) ||
      ts.isEnumDeclaration(parent) ||
      ts.isParameter(parent) ||
      ts.isMethodDeclaration(parent) ||
      ts.isPropertyDeclaration(parent) ||
      ts.isGetAccessorDeclaration(parent) ||
      ts.isSetAccessorDeclaration(parent) ||
      ts.isBindingElement(parent) ||
      ts.isNamespaceImport(parent) ||
      ts.isImportSpecifier(parent) ||
      ts.isImportClause(parent)) &&
    parent.name === node
  ) {
    return true;
  }
  // In `import { orig as alias }`, `orig` is `propertyName`, not a usage of `alias`.
  if (ts.isImportSpecifier(parent) && parent.propertyName === node) {
    return true;
  }
  // In `const { prop: localVar } = obj`, `prop` is `propertyName`, not a usage of `localVar`.
  if (ts.isBindingElement(parent) && parent.propertyName === node) {
    return true;
  }
  // In `{ prop: value }`, `prop` is a property assignment key, not a variable reference.
  if (ts.isPropertyAssignment(parent) && parent.name === node) {
    return true;
  }
  return false;
}

function isInsideExportDeclaration(node: ts.Node): boolean {
  let cur: ts.Node | undefined = node;
  while (cur) {
    if (ts.isExportSpecifier(cur) || ts.isExportAssignment(cur)) {
      return true;
    }
    cur = cur.parent;
  }
  return false;
}

function collectReferencedSymbols(
  checker: ts.TypeChecker,
  sourceFile: ts.SourceFile,
  declNameNodes: Set<ts.Node>,
): Set<ts.Symbol> {
  const referenced = new Set<ts.Symbol>();

  const recordSymbol = (sym: ts.Symbol | undefined): void => {
    if (!sym) {
      return;
    }
    referenced.add(sym);
  };

  function visit(node: ts.Node): void {
    // Shorthand object literal `{ foo }` references local symbol `foo`.
    if (ts.isShorthandPropertyAssignment(node)) {
      recordSymbol(checker.getShorthandAssignmentValueSymbol(node));
    }

    if (
      (ts.isIdentifier(node) || ts.isPrivateIdentifier(node)) &&
      !declNameNodes.has(node) &&
      !isDeclarationNameNode(node)
    ) {
      // Property access `obj.foo` should only count as a reference to `foo`'s symbol (e.g. private member),
      // which `getSymbolAtLocation(node)` already resolves accurately!
      const sym = checker.getSymbolAtLocation(node);
      recordSymbol(sym);

      // In `export { foo }`, TypeScript creates an alias symbol for the ExportSpecifier;
      // mark its local target symbol as referenced so `import { foo }; export { foo };` isn't flagged!
      if (isInsideExportDeclaration(node) && sym) {
        recordSymbol(resolveAliasedSymbol(checker, sym));
      }
    }

    // Export specifiers like `export { helper }` reference `helper` directly.
    if (ts.isExportSpecifier(node)) {
      const target = checker.getExportSpecifierLocalTargetSymbol(node);
      recordSymbol(target);
    }

    // JSX elements `<MyComponent />` reference `MyComponent` (and implicit `React` for classic JSX).
    if (ts.isJsxOpeningLikeElement(node) || ts.isJsxOpeningFragment(node)) {
      const sym = checker.getSymbolAtLocation(node);
      recordSymbol(sym);
    }

    ts.forEachChild(node, visit);
  }

  visit(sourceFile);
  return referenced;
}

function hasJsxNodes(sourceFile: ts.SourceFile): boolean {
  let found = false;
  function visit(node: ts.Node): void {
    if (found) return;
    if (
      ts.isJsxElement(node) ||
      ts.isJsxSelfClosingElement(node) ||
      ts.isJsxFragment(node)
    ) {
      found = true;
      return;
    }
    ts.forEachChild(node, visit);
  }
  visit(sourceFile);
  return found;
}

export function runUnusedSymbolPass(
  program: ts.Program,
  sourceFile: ts.SourceFile,
  relativePath: string,
  hunks: HunkSpanIndex,
  coveredUnusedLines: ReadonlySet<number>,
  hunkScoped: boolean,
  rulePrefix: string,
): SidecarFinding[] {
  if (isDeclarationFile(relativePath)) {
    return [];
  }

  const checker = program.getTypeChecker();
  const candidates: CandidateDecl[] = [];
  const declNameNodes = new Set<ts.Node>();
  const fileUsesJsx = hasJsxNodes(sourceFile);

  const tryAddCandidate = (
    nameNode: ts.Node,
    name: string,
    kindLabel: string,
    symbolNode: ts.Node = nameNode,
  ): void => {
    if (!name || name.startsWith("_")) {
      return;
    }
    // Preserve classic JSX `import React from "react"` when JSX is present.
    if (fileUsesJsx && (name === "React" || name === "h") && kindLabel === "import") {
      return;
    }

    const { lineStart, lineEnd } = getNodeLineSpan(sourceFile, nameNode);
    if (coveredUnusedLines.has(lineStart)) {
      return;
    }
    if (hunkScoped && !hunks.overlapsStrictlyAddedLines(lineStart, lineEnd)) {
      return;
    }

    const sym = checker.getSymbolAtLocation(symbolNode);
    if (!sym) {
      return;
    }

    declNameNodes.add(nameNode);
    candidates.push({
      name,
      kindLabel,
      nameNode,
      symbol: sym,
      lineStart,
      lineEnd,
    });
  };

  function collectBindingNames(name: ts.BindingName, kindLabel: string): void {
    if (ts.isIdentifier(name)) {
      tryAddCandidate(name, name.text, kindLabel);
      return;
    }
    if (ts.isObjectBindingPattern(name) || ts.isArrayBindingPattern(name)) {
      for (const el of name.elements) {
        if (ts.isBindingElement(el)) {
          if (isObjectBindingSiblingOfRest(el)) {
            continue;
          }
          collectBindingNames(el.name, kindLabel);
        }
      }
    }
  }

  function visit(node: ts.Node): void {
    if (isAmbientDeclaration(node)) {
      return;
    }

    // 1. Unused imports
    if (ts.isImportDeclaration(node) && node.importClause) {
      const clause = node.importClause;
      if (clause.name) {
        tryAddCandidate(clause.name, clause.name.text, "import");
      }
      if (clause.namedBindings) {
        if (ts.isNamespaceImport(clause.namedBindings)) {
          tryAddCandidate(clause.namedBindings.name, clause.namedBindings.name.text, "import");
        } else if (ts.isNamedImports(clause.namedBindings)) {
          for (const spec of clause.namedBindings.elements) {
            tryAddCandidate(spec.name, spec.name.text, "import");
          }
        }
      }
      return;
    }

    // 2. Unused variable declarations (skip exported top-level declarations, for-in/of headers, and `using`/`await using`)
    if (ts.isVariableStatement(node)) {
      // Note: NodeFlags.AwaitUsing is (Const | Using), so mask strictly with NodeFlags.Using.
      const isUsingDecl = (node.declarationList.flags & ts.NodeFlags.Using) !== 0;
      const isExported = hasModifier(node, ts.SyntaxKind.ExportKeyword);
      const isTopLevel = node.parent === sourceFile;
      if (!isExported && !isUsingDecl) {
        const label = isTopLevel ? "module variable" : "local variable";
        for (const decl of node.declarationList.declarations) {
          collectBindingNames(decl.name, label);
        }
      }
    }

    // 3. Unused non-exported helper functions / classes / type aliases / interfaces / enums
    if (ts.isFunctionDeclaration(node) && node.name && node.body) {
      const isExported = hasModifier(node, ts.SyntaxKind.ExportKeyword);
      if (!isExported) {
        tryAddCandidate(node.name, node.name.text, "helper function");
      }
    }

    if (ts.isClassDeclaration(node) && node.name) {
      const isExported = hasModifier(node, ts.SyntaxKind.ExportKeyword);
      if (!isExported && !hasDecorators(node)) {
        tryAddCandidate(node.name, node.name.text, "internal class");
      }
    }

    if (ts.isTypeAliasDeclaration(node) && !hasModifier(node, ts.SyntaxKind.ExportKeyword)) {
      tryAddCandidate(node.name, node.name.text, "type alias");
    }

    if (ts.isInterfaceDeclaration(node) && !hasModifier(node, ts.SyntaxKind.ExportKeyword)) {
      tryAddCandidate(node.name, node.name.text, "interface");
    }

    if (ts.isEnumDeclaration(node) && !hasModifier(node, ts.SyntaxKind.ExportKeyword)) {
      tryAddCandidate(node.name, node.name.text, "enum");
    }

    // 4. Unused private class methods / fields / accessors (both `private` and `#private`)
    if (
      (ts.isMethodDeclaration(node) ||
        ts.isPropertyDeclaration(node) ||
        ts.isGetAccessorDeclaration(node)) &&
      !hasDecorators(node)
    ) {
      const isPrivate =
        hasModifier(node, ts.SyntaxKind.PrivateKeyword) ||
        ts.isPrivateIdentifier(node.name);
      if (isPrivate && (ts.isIdentifier(node.name) || ts.isPrivateIdentifier(node.name))) {
        const label = ts.isMethodDeclaration(node)
          ? "private method"
          : ts.isGetAccessorDeclaration(node)
            ? "private getter"
            : "private field";
        tryAddCandidate(node.name, node.name.text, label);
      }
    }

    ts.forEachChild(node, visit);
  }

  visit(sourceFile);

  if (candidates.length === 0) {
    return [];
  }

  const referenced = collectReferencedSymbols(checker, sourceFile, declNameNodes);
  const ruleId = formatRuleId(rulePrefix, "unused-symbol");
  const findings: SidecarFinding[] = [];

  for (const cand of candidates) {
    if (referenced.has(cand.symbol)) {
      continue;
    }

    findings.push({
      type: "finding",
      rule_id: ruleId,
      severity: "warn",
      path: relativePath,
      line_start: cand.lineStart,
      line_end: cand.lineEnd,
      title: `Unused ${cand.kindLabel} \`${cand.name}\``,
      explanation: `Newly introduced ${cand.kindLabel} \`${cand.name}\` has zero references in \`${relativePath}\`.`,
      remediation_hint: `Remove the dead ${cand.kindLabel} \`${cand.name}\` or wire it into the intended code path.`,
      hunk_id: hunks.findHunkIdForNewSpan(cand.lineStart, cand.lineEnd),
      category: "maintainability",
      symbol: cand.name,
    });
  }

  return findings;
}
