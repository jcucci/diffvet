/**
 * Semantic smell pass for `ts.floating-promise`:
 * detects newly added calls returning a Promise / PromiseLike (resolved via TypeChecker)
 * that are neither awaited, returned, assigned, void-marked, nor `.catch()`-handled.
 */

import ts from "typescript";

import { conciseNodeText, getNodeLineSpan, unwrapParens } from "./astUtils.js";
import type { HunkSpanIndex } from "./hunks.js";
import { formatRuleId, isDeclarationFile, type SidecarFinding } from "./protocol.js";

function isPromiseLikeType(
  checker: ts.TypeChecker,
  type: ts.Type,
  node: ts.Node,
  seen = new Set<ts.Type>(),
): boolean {
  if (seen.has(type)) {
    return false;
  }
  seen.add(type);

  if (
    (type.flags &
      (ts.TypeFlags.Any |
        ts.TypeFlags.Unknown |
        ts.TypeFlags.Never |
        ts.TypeFlags.Void |
        ts.TypeFlags.Null |
        ts.TypeFlags.Undefined |
        ts.TypeFlags.StringLike |
        ts.TypeFlags.NumberLike |
        ts.TypeFlags.BooleanLike)) !== 0
  ) {
    return false;
  }

  if (type.isUnion()) {
    return type.types.some((member) => isPromiseLikeType(checker, member, node, seen));
  }

  if (type.isIntersection()) {
    return type.types.some((member) => isPromiseLikeType(checker, member, node, seen));
  }

  const symbol = type.getSymbol() ?? type.aliasSymbol;
  if (symbol) {
    const name = symbol.getName();
    if (name === "Promise" || name === "PromiseLike") {
      return true;
    }
  }

  // Structural Thenable check: has a callable `then` accepting callbacks (e.g. custom Promise subclasses).
  const thenProp = type.getProperty("then");
  if (thenProp) {
    const thenType = checker.getTypeOfSymbolAtLocation(thenProp, node);
    const callSigs = thenType.getCallSignatures();
    for (const sig of callSigs) {
      if (sig.parameters.length >= 2) {
        return true;
      }
      const firstParam = sig.parameters[0];
      if (firstParam) {
        const firstParamType = checker.getTypeOfSymbolAtLocation(firstParam, node);
        if (hasCallableMember(firstParamType)) {
          return true;
        }
      }
    }
  }

  return false;
}

function hasCallableMember(type: ts.Type): boolean {
  if (type.getCallSignatures().length > 0) {
    return true;
  }
  if (type.isUnion()) {
    return type.types.some((t) => t.getCallSignatures().length > 0);
  }
  return false;
}

function isUndefinedOrNullLiteral(expr: ts.Expression): boolean {
  const inner = unwrapParens(expr);
  if (inner.kind === ts.SyntaxKind.NullKeyword) {
    return true;
  }
  return ts.isIdentifier(inner) && inner.text === "undefined";
}

/**
 * Checks if a Promise expression chain has a rejection handler (`.catch(handler)` or
 * `.then(onFulfilled, onRejected)`).
 */
function hasRejectionHandler(expr: ts.Expression): boolean {
  const inner = unwrapParens(expr);
  if (!ts.isCallExpression(inner)) {
    return false;
  }
  const callee = unwrapParens(inner.expression);
  if (!ts.isPropertyAccessExpression(callee)) {
    return false;
  }

  const method = callee.name.text;
  if (method === "catch") {
    return inner.arguments.length >= 1 && !isUndefinedOrNullLiteral(inner.arguments[0]!);
  }
  if (method === "then") {
    return inner.arguments.length >= 2 && !isUndefinedOrNullLiteral(inner.arguments[1]!);
  }
  if (method === "finally") {
    return hasRejectionHandler(callee.expression);
  }
  return false;
}

function isAssignmentOperator(kind: ts.SyntaxKind): boolean {
  return (
    kind === ts.SyntaxKind.EqualsToken ||
    kind === ts.SyntaxKind.PlusEqualsToken ||
    kind === ts.SyntaxKind.MinusEqualsToken ||
    kind === ts.SyntaxKind.BarBarEqualsToken ||
    kind === ts.SyntaxKind.AmpersandAmpersandEqualsToken ||
    kind === ts.SyntaxKind.QuestionQuestionEqualsToken
  );
}

/**
 * Collects top-level discarded sub-expressions inside an `ExpressionStatement`
 * (handling logical `&&`/`||`/`??`, ternary `?:`, and comma `,` expressions).
 */
function collectDiscardedExpressions(expr: ts.Expression): ts.Expression[] {
  const inner = unwrapParens(expr);

  if (ts.isAwaitExpression(inner) || ts.isVoidExpression(inner)) {
    return [];
  }

  if (ts.isBinaryExpression(inner)) {
    const op = inner.operatorToken.kind;
    if (isAssignmentOperator(op)) {
      return [];
    }
    if (op === ts.SyntaxKind.CommaToken) {
      return [
        ...collectDiscardedExpressions(inner.left),
        ...collectDiscardedExpressions(inner.right),
      ];
    }
    if (
      op === ts.SyntaxKind.AmpersandAmpersandToken ||
      op === ts.SyntaxKind.BarBarToken ||
      op === ts.SyntaxKind.QuestionQuestionToken
    ) {
      return [
        ...collectDiscardedExpressions(inner.left),
        ...collectDiscardedExpressions(inner.right),
      ];
    }
  }

  if (ts.isConditionalExpression(inner)) {
    return [
      ...collectDiscardedExpressions(inner.whenTrue),
      ...collectDiscardedExpressions(inner.whenFalse),
    ];
  }

  return [inner];
}

function isCallLikePromiseProducer(expr: ts.Expression): boolean {
  return (
    ts.isCallExpression(expr) ||
    ts.isNewExpression(expr) ||
    ts.isTaggedTemplateExpression(expr)
  );
}

export function runFloatingPromisePass(
  program: ts.Program,
  sourceFile: ts.SourceFile,
  relativePath: string,
  hunks: HunkSpanIndex,
  hunkScoped: boolean,
  rulePrefix: string,
): SidecarFinding[] {
  if (isDeclarationFile(relativePath)) {
    return [];
  }

  const checker = program.getTypeChecker();
  const findings: SidecarFinding[] = [];
  const ruleId = formatRuleId(rulePrefix, "floating-promise");

  function visit(node: ts.Node): void {
    if (ts.isExpressionStatement(node)) {
      const candidates = collectDiscardedExpressions(node.expression);
      for (const candidate of candidates) {
        if (!isCallLikePromiseProducer(candidate)) {
          continue;
        }
        if (hasRejectionHandler(candidate)) {
          continue;
        }

        const span = getNodeLineSpan(sourceFile, candidate);
        if (hunkScoped && !hunks.overlapsStrictlyAddedLines(span.lineStart, span.lineEnd)) {
          continue;
        }

        const exprType = checker.getTypeAtLocation(candidate);
        if (!isPromiseLikeType(checker, exprType, candidate)) {
          continue;
        }

        const typeStr = checker.typeToString(exprType);
        const callLabel = conciseNodeText(sourceFile, candidate);
        findings.push({
          type: "finding",
          rule_id: ruleId,
          severity: "warn",
          path: relativePath,
          line_start: span.lineStart,
          line_end: span.lineEnd,
          title: `Floating Promise from \`${callLabel}\` is not awaited or handled`,
          explanation: `\`${callLabel}\` returns \`${typeStr}\`, which is neither awaited, returned, assigned, nor handled with \`.catch()\`, risking silent failures or unhandled promise rejections.`,
          remediation_hint:
            "Await the returned Promise, return it to the caller, attach a `.catch(...)` rejection handler, or explicitly prefix with `void` only if fire-and-forget is intentional.",
          hunk_id: hunks.findHunkIdForNewSpan(span.lineStart, span.lineEnd),
          category: "reliability",
        });
      }
    }

    ts.forEachChild(node, visit);
  }

  visit(sourceFile);
  return findings;
}
