/**
 * Shared TypeScript AST and TypeChecker helpers.
 */

import ts from "typescript";

export interface LineSpan {
  lineStart: number;
  lineEnd: number;
}

export function getNodeLineSpan(sourceFile: ts.SourceFile, node: ts.Node): LineSpan {
  const startPos = node.getStart(sourceFile, false);
  const endPos = Math.max(startPos, node.getEnd() - 1);
  const start = sourceFile.getLineAndCharacterOfPosition(startPos);
  const end = sourceFile.getLineAndCharacterOfPosition(endPos);
  const lineStart = start.line + 1;
  const lineEnd = Math.max(lineStart, end.line + 1);
  return { lineStart, lineEnd };
}

export function getDiagnosticLineSpan(
  sourceFile: ts.SourceFile,
  diagnostic: ts.Diagnostic,
): LineSpan {
  const startPos = diagnostic.start ?? 0;
  const length = diagnostic.length ?? 0;
  const endPos = length > 0 ? startPos + length - 1 : startPos;
  const start = sourceFile.getLineAndCharacterOfPosition(Math.min(startPos, sourceFile.text.length));
  const end = sourceFile.getLineAndCharacterOfPosition(
    Math.min(Math.max(startPos, endPos), sourceFile.text.length),
  );
  const lineStart = start.line + 1;
  const lineEnd = Math.max(lineStart, end.line + 1);
  return { lineStart, lineEnd };
}

export function unwrapParens(expr: ts.Expression): ts.Expression {
  let cur = expr;
  while (ts.isParenthesizedExpression(cur)) {
    cur = cur.expression;
  }
  return cur;
}

export function hasModifier(node: ts.Node, kind: ts.SyntaxKind): boolean {
  if (!ts.canHaveModifiers(node)) {
    return false;
  }
  const mods = ts.getModifiers(node);
  return mods !== undefined && mods.some((m) => m.kind === kind);
}

/**
 * Checks whether a resolved TypeScript type includes `null`, `undefined`, or `void`.
 * Intentionally returns false for `any`/`unknown` to avoid noisy false positives.
 */
export function isNullableType(checker: ts.TypeChecker, type: ts.Type): boolean {
  if ((type.flags & (ts.TypeFlags.Any | ts.TypeFlags.Unknown | ts.TypeFlags.Never)) !== 0) {
    return false;
  }
  if ((type.flags & (ts.TypeFlags.Null | ts.TypeFlags.Undefined | ts.TypeFlags.Void)) !== 0) {
    return true;
  }
  if (type.isUnion()) {
    return type.types.some((member) => isNullableType(checker, member));
  }
  if ((type.flags & ts.TypeFlags.TypeParameter) !== 0) {
    const constraint = checker.getBaseConstraintOfType(type);
    if (constraint && constraint !== type) {
      return isNullableType(checker, constraint);
    }
  }
  return false;
}

/**
 * Splits a canonical TypeScript union string at top-level `|` boundaries,
 * respecting nested `<>`, `()`, `[]`, `{}`, and quoted string literals.
 */
export function splitTopLevelUnion(typeStr: string): string[] {
  const trimmed = typeStr.trim();
  if (trimmed.length === 0) {
    return [];
  }

  const parts: string[] = [];
  let depthParen = 0;
  let depthAngle = 0;
  let depthBracket = 0;
  let depthBrace = 0;
  let quote: string | undefined;
  let start = 0;

  for (let i = 0; i < trimmed.length; i++) {
    const ch = trimmed[i]!;
    if (quote) {
      if (ch === "\\" && i + 1 < trimmed.length) {
        i++;
        continue;
      }
      if (ch === quote) {
        quote = undefined;
      }
      continue;
    }

    if (ch === '"' || ch === "'" || ch === "`") {
      quote = ch;
      continue;
    }

    if (ch === "(") depthParen++;
    else if (ch === ")" && depthParen > 0) depthParen--;
    else if (ch === "<") depthAngle++;
    else if (ch === ">" && depthAngle > 0) depthAngle--;
    else if (ch === "[") depthBracket++;
    else if (ch === "]" && depthBracket > 0) depthBracket--;
    else if (ch === "{") depthBrace++;
    else if (ch === "}" && depthBrace > 0) depthBrace--;
    else if (
      ch === "|" &&
      depthParen === 0 &&
      depthAngle === 0 &&
      depthBracket === 0 &&
      depthBrace === 0
    ) {
      const segment = trimmed.slice(start, i).trim();
      if (segment.length > 0) {
        parts.push(segment);
      }
      start = i + 1;
    }
  }

  const tail = trimmed.slice(start).trim();
  if (tail.length > 0) {
    parts.push(tail);
  }

  return parts;
}

/**
 * Normalizes whitespace in a type string for deterministic comparison.
 */
export function normalizeTypeString(typeStr: string): string {
  return typeStr.replace(/\s+/g, " ").trim();
}

/**
 * Resolves a symbol following import/export aliases safely.
 */
export function resolveAliasedSymbol(
  checker: ts.TypeChecker,
  symbol: ts.Symbol | undefined,
): ts.Symbol | undefined {
  if (!symbol) {
    return undefined;
  }
  if ((symbol.flags & ts.SymbolFlags.Alias) !== 0) {
    try {
      return checker.getAliasedSymbol(symbol);
    } catch {
      return symbol;
    }
  }
  return symbol;
}

/**
 * Returns a concise single-line snippet of an AST node for diagnostic titles.
 */
export function conciseNodeText(sourceFile: ts.SourceFile, node: ts.Node, maxLen = 60): string {
  const collapsed = node.getText(sourceFile).replace(/\s+/g, " ").trim();
  if (collapsed.length <= maxLen) {
    return collapsed;
  }
  return `${collapsed.slice(0, maxLen - 1)}…`;
}
