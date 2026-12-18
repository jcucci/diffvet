/**
 * Semantic smell pass for `ts.unsafe-type-escape`:
 * flags newly introduced `as any`, `as unknown as T`, and non-null `!` assertions
 * where TypeScript's TypeChecker knows the expression is nullable/incompatible.
 */

import ts from "typescript";

import {
  conciseNodeText,
  getNodeLineSpan,
  isNullableType,
  unwrapParens,
} from "./astUtils.js";
import type { HunkSpanIndex } from "./hunks.js";
import { formatRuleId, isDeclarationFile, type SidecarFinding } from "./protocol.js";

function isAnyKeywordNode(typeNode: ts.TypeNode): boolean {
  return typeNode.kind === ts.SyntaxKind.AnyKeyword;
}

function isUnknownKeywordNode(typeNode: ts.TypeNode): boolean {
  return typeNode.kind === ts.SyntaxKind.UnknownKeyword;
}

function isConstAssertion(typeNode: ts.TypeNode): boolean {
  return (
    ts.isTypeReferenceNode(typeNode) &&
    ts.isIdentifier(typeNode.typeName) &&
    typeNode.typeName.text === "const"
  );
}

function unwrapAssertion(
  node: ts.Expression,
): { kind: "as" | "angle"; expression: ts.Expression; type: ts.TypeNode } | undefined {
  const inner = unwrapParens(node);
  if (ts.isAsExpression(inner)) {
    return { kind: "as", expression: inner.expression, type: inner.type };
  }
  if (ts.isTypeAssertionExpression(inner)) {
    return { kind: "angle", expression: inner.expression, type: inner.type };
  }
  return undefined;
}

export function runUnsafeTypeEscapePass(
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
  const ruleId = formatRuleId(rulePrefix, "unsafe-type-escape");

  const inScope = (node: ts.Node): { lineStart: number; lineEnd: number } | undefined => {
    const span = getNodeLineSpan(sourceFile, node);
    if (hunkScoped && !hunks.overlapsStrictlyAddedLines(span.lineStart, span.lineEnd)) {
      return undefined;
    }
    return span;
  };

  function visit(node: ts.Node): void {
    // 1. `expr as any` / `<any>expr` and double cast `expr as unknown as T`
    if (ts.isAsExpression(node) || ts.isTypeAssertionExpression(node)) {
      if (!isConstAssertion(node.type)) {
        if (isAnyKeywordNode(node.type)) {
          const span = inScope(node);
          if (span) {
            const exprType = checker.getTypeAtLocation(node.expression);
            const exprTypeStr = checker.typeToString(exprType);
            const snippet = conciseNodeText(sourceFile, node);
            findings.push({
              type: "finding",
              rule_id: ruleId,
              severity: "warn",
              path: relativePath,
              line_start: span.lineStart,
              line_end: span.lineEnd,
              title: `Unsafe \`as any\` type escape on \`${snippet}\``,
              explanation: `Casting an expression of type \`${exprTypeStr}\` to \`any\` disables TypeScript's type and nullability checking downstream.`,
              remediation_hint:
                "Replace `as any` with a proper type annotation, narrowing type guard, or `unknown` with runtime validation.",
              hunk_id: hunks.findHunkIdForNewSpan(span.lineStart, span.lineEnd),
              category: "escape_hatch",
            });
          }
          // Visit the inner expression itself too so nested escapes (e.g. `user! as any`) are caught.
          visit(node.expression);
          return;
        }

        // Check for double cast: `(expr as unknown) as T` (where T is neither unknown nor any)
        if (!isUnknownKeywordNode(node.type)) {
          const innerAssertion = unwrapAssertion(node.expression);
          if (innerAssertion && isUnknownKeywordNode(innerAssertion.type)) {
            const span = inScope(node);
            if (span) {
              const originalType = checker.getTypeAtLocation(innerAssertion.expression);
              const targetType = checker.getTypeFromTypeNode(node.type);
              const fromStr = checker.typeToString(originalType);
              const toStr = checker.typeToString(targetType);
              const snippet = conciseNodeText(sourceFile, node);
              findings.push({
                type: "finding",
                rule_id: ruleId,
                severity: "warn",
                path: relativePath,
                line_start: span.lineStart,
                line_end: span.lineEnd,
                title: `Unsafe double cast \`as unknown as ${toStr}\` on \`${snippet}\``,
                explanation: `Double-casting \`${fromStr}\` through \`unknown\` to \`${toStr}\` bypasses TypeScript's overlap check between incompatible types.`,
                remediation_hint:
                  "Remove the `as unknown as T` double cast and introduce an explicit converter, runtime validator, or narrower type contract.",
                hunk_id: hunks.findHunkIdForNewSpan(span.lineStart, span.lineEnd),
                category: "escape_hatch",
              });
            }
            visit(innerAssertion.expression);
            return;
          }
        }
      }
    }

    // 2. Non-null assertion `expr!` where TypeChecker knows `expr` is nullable
    if (ts.isNonNullExpression(node)) {
      const span = inScope(node);
      if (span) {
        const exprType = checker.getTypeAtLocation(node.expression);
        if (isNullableType(checker, exprType)) {
          const typeStr = checker.typeToString(exprType);
          const snippet = conciseNodeText(sourceFile, node);
          findings.push({
            type: "finding",
            rule_id: ruleId,
            severity: "warn",
            path: relativePath,
            line_start: span.lineStart,
            line_end: span.lineEnd,
            title: `Non-null assertion \`!\` on nullable expression \`${snippet}\``,
            explanation: `The TypeScript compiler resolves \`${conciseNodeText(sourceFile, node.expression, 40)}\` as \`${typeStr}\`; asserting \`!\` hides a potential runtime null/undefined dereference.`,
            remediation_hint:
              "Replace the non-null `!` assertion with an explicit null/undefined check, optional chaining (`?.`), or a narrowing guard that throws a descriptive error.",
            hunk_id: hunks.findHunkIdForNewSpan(span.lineStart, span.lineEnd),
            category: "escape_hatch",
          });
        }
      }
    }

    ts.forEachChild(node, visit);
  }

  visit(sourceFile);
  return findings;
}
