/**
 * Before/after TypeChecker-resolved exported API contract comparison (`ts.api-breaking-change`).
 *
 * Detects removed exports, narrowed visibility, added required parameters/properties,
 * incompatible parameter/return/property type changes, enum value shifts, and deleted files.
 */

import ts from "typescript";

import {
  getNodeLineSpan,
  hasModifier,
  normalizeTypeString,
  resolveAliasedSymbol,
  splitTopLevelUnion,
} from "./astUtils.js";
import type { HunkSpanIndex } from "./hunks.js";

export type Visibility = "public" | "protected" | "private";

export type ApiChangeKind =
  | "removed"
  | "kind_changed"
  | "visibility_narrowed"
  | "signature_changed"
  | "required_param_added"
  | "required_member_added"
  | "member_removed"
  | "member_type_changed"
  | "member_optionality_changed"
  | "class_made_abstract"
  | "enum_kind_changed"
  | "enum_value_changed"
  | "union_member_removed"
  | "union_member_added"
  | "type_changed";

export interface ApiBreakingChange {
  exportName: string;
  memberName?: string;
  /** When true, caller impact should also match references to the parent export (e.g., new required interface prop). */
  matchParentForCallers?: boolean;
  symbol: string;
  symbolKind: string;
  changeKind: ApiChangeKind;
  visibilityBefore: Visibility;
  visibilityAfter: Visibility;
  lineStart: number;
  lineEnd: number;
  hunkId?: string;
  title: string;
  explanation: string;
  remediationHint: string;
}

interface ParamSig {
  name: string;
  typeStr: string;
  optional: boolean;
  isRest: boolean;
}

interface CallSigModel {
  minRequiredTypeParams: number;
  totalTypeParams: number;
  params: ParamSig[];
  minRequiredParams: number;
  maxParams: number;
  returnTypeStr: string;
}

interface MemberModel {
  key: string;
  name: string;
  isStatic: boolean;
  visibility: Visibility;
  memberKind: "method" | "property" | "accessor";
  signatures: CallSigModel[];
  typeStr: string;
  optional: boolean;
  readonly: boolean;
  lineStart: number;
  lineEnd: number;
}

interface EnumMemberModel {
  name: string;
  value: string | number | undefined;
  lineStart: number;
  lineEnd: number;
}

interface ExportModel {
  exportName: string;
  kind: "function" | "class" | "interface" | "type" | "enum" | "value";
  /** True when the export is a re-export whose underlying declaration lives in another file. */
  isReExport: boolean;
  lineStart: number;
  lineEnd: number;
  minRequiredTypeParams: number;
  /** Function call signatures. */
  signatures: CallSigModel[];
  /** Class metadata. */
  isAbstract: boolean;
  constructorVisibility: Visibility;
  constructSignatures: CallSigModel[];
  /** Class, interface, or object type-alias members. */
  members: Map<string, MemberModel>;
  /** Enum metadata. */
  isConstEnum: boolean;
  enumMembers: Map<string, EnumMemberModel>;
  /** Type alias / value canonical resolved type string. */
  typeStr: string;
  isUnion: boolean;
  unionMembers: string[];
}

function getMemberVisibility(node: ts.Node): Visibility {
  if (
    ts.isClassElement(node) &&
    node.name &&
    ts.isPrivateIdentifier(node.name)
  ) {
    return "private";
  }
  if (hasModifier(node, ts.SyntaxKind.PrivateKeyword)) {
    return "private";
  }
  if (hasModifier(node, ts.SyntaxKind.ProtectedKeyword)) {
    return "protected";
  }
  return "public";
}

function visibilityRank(vis: Visibility): number {
  switch (vis) {
    case "public":
      return 2;
    case "protected":
      return 1;
    case "private":
      return 0;
  }
}

function formatType(checker: ts.TypeChecker, type: ts.Type, location?: ts.Node): string {
  const raw = checker.typeToString(
    type,
    location,
    ts.TypeFormatFlags.NoTruncation | ts.TypeFormatFlags.UseFullyQualifiedType,
  );
  return normalizeTypeString(raw);
}

function countRequiredTypeParams(
  typeParams: readonly ts.TypeParameterDeclaration[] | undefined,
): { minRequired: number; total: number } {
  if (!typeParams || typeParams.length === 0) {
    return { minRequired: 0, total: 0 };
  }
  let minRequired = 0;
  for (const tp of typeParams) {
    if (!tp.default) {
      minRequired++;
    }
  }
  return { minRequired, total: typeParams.length };
}

function extractCallSignature(
  checker: ts.TypeChecker,
  sig: ts.Signature,
  location?: ts.Node,
): CallSigModel {
  const decl = sig.getDeclaration();
  const typeParamDecls = decl && "typeParameters" in decl ? decl.typeParameters : undefined;
  const { minRequired: minRequiredTypeParams, total: totalTypeParams } =
    countRequiredTypeParams(typeParamDecls);

  const params: ParamSig[] = [];
  let minRequiredParams = 0;
  let hasRest = false;

  for (const paramSym of sig.getParameters()) {
    const paramDecl = paramSym.valueDeclaration ?? paramSym.declarations?.[0];
    const isRest =
      paramDecl !== undefined &&
      ts.isParameter(paramDecl) &&
      paramDecl.dotDotDotToken !== undefined;
    const isOptional =
      isRest ||
      (paramSym.flags & ts.SymbolFlags.Optional) !== 0 ||
      (paramDecl !== undefined &&
        ts.isParameter(paramDecl) &&
        (paramDecl.questionToken !== undefined || paramDecl.initializer !== undefined));

    const paramType = checker.getTypeOfSymbolAtLocation(paramSym, paramDecl ?? location ?? decl);
    const typeStr = formatType(checker, paramType, paramDecl ?? location);

    params.push({
      name: paramSym.getName(),
      typeStr,
      optional: isOptional,
      isRest,
    });

    if (isRest) {
      hasRest = true;
    } else if (!isOptional) {
      minRequiredParams++;
    }
  }

  const returnType = sig.getReturnType();
  const returnTypeStr = formatType(checker, returnType, location ?? decl);

  return {
    minRequiredTypeParams,
    totalTypeParams,
    params,
    minRequiredParams,
    maxParams: hasRest ? Number.POSITIVE_INFINITY : params.length,
    returnTypeStr,
  };
}

function getLocalDeclaration(
  symbol: ts.Symbol,
  sourceFile: ts.SourceFile,
): ts.Declaration | undefined {
  const decls = symbol.getDeclarations();
  if (!decls || decls.length === 0) {
    return undefined;
  }
  const inFile = decls.find((d) => d.getSourceFile() === sourceFile);
  return inFile ?? decls[0];
}

function isOwnedByFile(
  exportSymbol: ts.Symbol,
  resolvedSymbol: ts.Symbol,
  sourceFile: ts.SourceFile,
): boolean {
  const exportDecls = exportSymbol.getDeclarations() ?? [];
  if (exportDecls.some((d) => d.getSourceFile() === sourceFile)) {
    return true;
  }
  const resolvedDecls = resolvedSymbol.getDeclarations() ?? [];
  return resolvedDecls.some((d) => d.getSourceFile() === sourceFile);
}

function extractClassMembers(
  checker: ts.TypeChecker,
  classDecl: ts.ClassDeclaration,
  classSymbol: ts.Symbol,
  sourceFile: ts.SourceFile,
): {
  constructorVisibility: Visibility;
  members: Map<string, MemberModel>;
} {
  let constructorVisibility: Visibility = "public";
  const members = new Map<string, MemberModel>();
  const instanceType = checker.getDeclaredTypeOfSymbol(classSymbol);
  const staticType = checker.getTypeOfSymbolAtLocation(classSymbol, classDecl);

  for (const member of classDecl.members) {
    if (ts.isConstructorDeclaration(member)) {
      constructorVisibility = getMemberVisibility(member);
      // Extract constructor parameter properties (`constructor(public id: string)`).
      for (const param of member.parameters) {
        const isParamProp =
          hasModifier(param, ts.SyntaxKind.PublicKeyword) ||
          hasModifier(param, ts.SyntaxKind.ProtectedKeyword) ||
          hasModifier(param, ts.SyntaxKind.PrivateKeyword) ||
          hasModifier(param, ts.SyntaxKind.ReadonlyKeyword);
        if (!isParamProp || !ts.isIdentifier(param.name)) {
          continue;
        }
        const name = param.name.text;
        const vis = getMemberVisibility(param);
        const paramType = checker.getTypeAtLocation(param);
        const span = getNodeLineSpan(sourceFile, param);
        const key = `instance:${name}`;
        members.set(key, {
          key,
          name,
          isStatic: false,
          visibility: vis,
          memberKind: "property",
          signatures: [],
          typeStr: formatType(checker, paramType, param),
          optional: param.questionToken !== undefined,
          readonly: hasModifier(param, ts.SyntaxKind.ReadonlyKeyword),
          lineStart: span.lineStart,
          lineEnd: span.lineEnd,
        });
      }
      continue;
    }

    if (
      !ts.isMethodDeclaration(member) &&
      !ts.isPropertyDeclaration(member) &&
      !ts.isGetAccessorDeclaration(member) &&
      !ts.isSetAccessorDeclaration(member)
    ) {
      continue;
    }

    if (!member.name) {
      continue;
    }
    const name = ts.isIdentifier(member.name) || ts.isPrivateIdentifier(member.name)
      ? member.name.text
      : member.name.getText(sourceFile);
    const isStatic = hasModifier(member, ts.SyntaxKind.StaticKeyword);
    const visibility = getMemberVisibility(member);
    const key = `${isStatic ? "static" : "instance"}:${name}`;
    const span = getNodeLineSpan(sourceFile, member);

    if (ts.isMethodDeclaration(member)) {
      const existing = members.get(key);
      if (existing && existing.memberKind === "method") {
        // Subsequent overload or implementation signature: expand span to cover all overloads
        // without overwriting the public overload signatures collected from the symbol.
        existing.lineEnd = Math.max(existing.lineEnd, span.lineEnd);
        continue;
      }

      const ownerType = isStatic ? staticType : instanceType;
      const methodSym = ownerType.getProperty(name) ?? checker.getSymbolAtLocation(member.name);
      const methodType = methodSym
        ? checker.getTypeOfSymbolAtLocation(methodSym, classDecl)
        : checker.getTypeAtLocation(member);
      const sigs = methodType
        .getCallSignatures()
        .map((s) => extractCallSignature(checker, s, member));
      members.set(key, {
        key,
        name,
        isStatic,
        visibility,
        memberKind: "method",
        signatures: sigs,
        typeStr: formatType(checker, methodType, member),
        optional: member.questionToken !== undefined,
        readonly: false,
        lineStart: span.lineStart,
        lineEnd: span.lineEnd,
      });
    } else if (ts.isPropertyDeclaration(member)) {
      const memberType = checker.getTypeAtLocation(member);
      members.set(key, {
        key,
        name,
        isStatic,
        visibility,
        memberKind: "property",
        signatures: [],
        typeStr: formatType(checker, memberType, member),
        optional: member.questionToken !== undefined,
        readonly: hasModifier(member, ts.SyntaxKind.ReadonlyKeyword),
        lineStart: span.lineStart,
        lineEnd: span.lineEnd,
      });
    } else {
      // Getter / setter accessor
      const memberType = checker.getTypeAtLocation(member);
      const existing = members.get(key);
      const isSetter = ts.isSetAccessorDeclaration(member);
      if (existing && existing.memberKind === "accessor") {
        existing.lineEnd = Math.max(existing.lineEnd, span.lineEnd);
        if (isSetter) {
          existing.readonly = false;
        } else {
          existing.typeStr = formatType(checker, memberType, member);
        }
      } else {
        members.set(key, {
          key,
          name,
          isStatic,
          visibility,
          memberKind: "accessor",
          signatures: [],
          typeStr: formatType(checker, memberType, member),
          optional: false,
          readonly: !isSetter,
          lineStart: span.lineStart,
          lineEnd: span.lineEnd,
        });
      }
    }
  }

  return { constructorVisibility, members };
}

function extractObjectTypeMembers(
  checker: ts.TypeChecker,
  type: ts.Type,
  fallbackNode: ts.Node,
  sourceFile: ts.SourceFile,
): Map<string, MemberModel> {
  const members = new Map<string, MemberModel>();
  const props = type.getProperties();

  for (const prop of props) {
    const name = prop.getName();
    const decl = prop.valueDeclaration ?? prop.declarations?.[0];
    const span =
      decl && decl.getSourceFile() === sourceFile
        ? getNodeLineSpan(sourceFile, decl)
        : getNodeLineSpan(sourceFile, fallbackNode);

    const propType = checker.getTypeOfSymbolAtLocation(prop, decl ?? fallbackNode);
    const isOptional = (prop.flags & ts.SymbolFlags.Optional) !== 0;
    const isReadonly =
      decl !== undefined && hasModifier(decl, ts.SyntaxKind.ReadonlyKeyword);
    const isMethod =
      (prop.flags & ts.SymbolFlags.Method) !== 0 ||
      (decl !== undefined && ts.isMethodSignature(decl));

    const sigs = isMethod
      ? propType.getCallSignatures().map((s) => extractCallSignature(checker, s, decl ?? fallbackNode))
      : [];

    const key = `instance:${name}`;
    members.set(key, {
      key,
      name,
      isStatic: false,
      visibility: "public",
      memberKind: isMethod ? "method" : "property",
      signatures: sigs,
      typeStr: formatType(checker, propType, decl ?? fallbackNode),
      optional: isOptional,
      readonly: isReadonly,
      lineStart: span.lineStart,
      lineEnd: span.lineEnd,
    });
  }

  return members;
}

function isPlainObjectType(type: ts.Type): boolean {
  if ((type.flags & ts.TypeFlags.Object) === 0) {
    return false;
  }
  if (type.getCallSignatures().length > 0 || type.getConstructSignatures().length > 0) {
    return false;
  }
  const symName = type.getSymbol()?.getName();
  if (
    symName === "Array" ||
    symName === "ReadonlyArray" ||
    symName === "Promise" ||
    symName === "Map" ||
    symName === "Set" ||
    symName === "Date" ||
    symName === "RegExp"
  ) {
    return false;
  }
  return type.getProperties().length > 0;
}

function extractExports(
  program: ts.Program,
  sourceFile: ts.SourceFile,
): Map<string, ExportModel> {
  const checker = program.getTypeChecker();
  const exports = new Map<string, ExportModel>();

  const moduleSymbol = checker.getSymbolAtLocation(sourceFile);
  if (!moduleSymbol) {
    return exports;
  }

  const exportedSymbols = checker.getExportsOfModule(moduleSymbol);

  for (const exportSym of exportedSymbols) {
    const exportName = exportSym.getName();
    const resolved = resolveAliasedSymbol(checker, exportSym) ?? exportSym;

    // Only track exports declared or explicitly re-exported in this file.
    if (!isOwnedByFile(exportSym, resolved, sourceFile)) {
      continue;
    }

    const localExportDecl = getLocalDeclaration(exportSym, sourceFile);
    const resolvedDecl = getLocalDeclaration(resolved, sourceFile) ?? localExportDecl;
    if (!resolvedDecl) {
      continue;
    }

    const anchorDecl =
      localExportDecl && localExportDecl.getSourceFile() === sourceFile
        ? localExportDecl
        : resolvedDecl;
    const isReExport = resolvedDecl.getSourceFile() !== sourceFile;
    const span = getNodeLineSpan(sourceFile, anchorDecl);

    // For explicit re-exports whose target declaration lives in another file, only track
    // export presence & declaration kind on this file (avoiding foreign line spans / duplicate member diffs).
    if (isReExport) {
      let reExportKind: ExportModel["kind"] = "value";
      if (ts.isClassDeclaration(resolvedDecl)) {
        reExportKind = "class";
      } else if (ts.isInterfaceDeclaration(resolvedDecl)) {
        reExportKind = "interface";
      } else if (ts.isTypeAliasDeclaration(resolvedDecl)) {
        reExportKind = "type";
      } else if (ts.isEnumDeclaration(resolvedDecl)) {
        reExportKind = "enum";
      } else {
        const valueType = checker.getTypeOfSymbolAtLocation(resolved, resolvedDecl);
        const callSigs = valueType.getCallSignatures();
        if (
          ts.isFunctionDeclaration(resolvedDecl) ||
          (callSigs.length > 0 && valueType.getConstructSignatures().length === 0)
        ) {
          reExportKind = "function";
        }
      }

      exports.set(exportName, {
        exportName,
        kind: reExportKind,
        isReExport: true,
        lineStart: span.lineStart,
        lineEnd: span.lineEnd,
        minRequiredTypeParams: 0,
        signatures: [],
        isAbstract: false,
        constructorVisibility: "public",
        constructSignatures: [],
        members: new Map(),
        isConstEnum: false,
        enumMembers: new Map(),
        typeStr: exportName,
        isUnion: false,
        unionMembers: [],
      });
      continue;
    }

    // 1. Class declaration
    if (ts.isClassDeclaration(resolvedDecl)) {
      const classType = checker.getTypeOfSymbolAtLocation(resolved, resolvedDecl);
      const { minRequired } = countRequiredTypeParams(resolvedDecl.typeParameters);
      const { constructorVisibility, members } = extractClassMembers(
        checker,
        resolvedDecl,
        resolved,
        sourceFile,
      );
      const constructSignatures = classType
        .getConstructSignatures()
        .map((s) => extractCallSignature(checker, s, resolvedDecl));

      exports.set(exportName, {
        exportName,
        kind: "class",
        isReExport: false,
        lineStart: span.lineStart,
        lineEnd: span.lineEnd,
        minRequiredTypeParams: minRequired,
        signatures: [],
        isAbstract: hasModifier(resolvedDecl, ts.SyntaxKind.AbstractKeyword),
        constructorVisibility,
        constructSignatures,
        members,
        isConstEnum: false,
        enumMembers: new Map(),
        typeStr: exportName,
        isUnion: false,
        unionMembers: [],
      });
      continue;
    }

    // 2. Interface declaration
    if (ts.isInterfaceDeclaration(resolvedDecl)) {
      const ifaceType = checker.getDeclaredTypeOfSymbol(resolved);
      const { minRequired } = countRequiredTypeParams(resolvedDecl.typeParameters);
      const members = extractObjectTypeMembers(
        checker,
        ifaceType,
        resolvedDecl,
        sourceFile,
      );

      exports.set(exportName, {
        exportName,
        kind: "interface",
        isReExport: false,
        lineStart: span.lineStart,
        lineEnd: span.lineEnd,
        minRequiredTypeParams: minRequired,
        signatures: [],
        isAbstract: false,
        constructorVisibility: "public",
        constructSignatures: [],
        members,
        isConstEnum: false,
        enumMembers: new Map(),
        typeStr: exportName,
        isUnion: false,
        unionMembers: [],
      });
      continue;
    }

    // 3. Type alias declaration
    if (ts.isTypeAliasDeclaration(resolvedDecl)) {
      const aliasType = checker.getDeclaredTypeOfSymbol(resolved);
      const { minRequired } = countRequiredTypeParams(resolvedDecl.typeParameters);
      const typeStr = formatType(checker, aliasType, resolvedDecl);
      const isUnion = aliasType.isUnion();
      const unionMembers = isUnion
        ? aliasType.types.map((t) => formatType(checker, t, resolvedDecl)).sort()
        : [];
      const members =
        !isUnion && isPlainObjectType(aliasType)
          ? extractObjectTypeMembers(
              checker,
              aliasType,
              resolvedDecl,
              sourceFile,
            )
          : new Map<string, MemberModel>();

      exports.set(exportName, {
        exportName,
        kind: "type",
        isReExport: false,
        lineStart: span.lineStart,
        lineEnd: span.lineEnd,
        minRequiredTypeParams: minRequired,
        signatures: [],
        isAbstract: false,
        constructorVisibility: "public",
        constructSignatures: [],
        members,
        isConstEnum: false,
        enumMembers: new Map(),
        typeStr,
        isUnion,
        unionMembers,
      });
      continue;
    }

    // 4. Enum declaration
    if (ts.isEnumDeclaration(resolvedDecl)) {
      const enumMembers = new Map<string, EnumMemberModel>();
      for (const m of resolvedDecl.members) {
        const name = ts.isIdentifier(m.name)
          ? m.name.text
          : ts.isStringLiteral(m.name)
            ? m.name.text
            : m.name.getText(sourceFile);
        const mSpan = getNodeLineSpan(sourceFile, m);
        const value = checker.getConstantValue(m);
        enumMembers.set(name, {
          name,
          value,
          lineStart: mSpan.lineStart,
          lineEnd: mSpan.lineEnd,
        });
      }

      exports.set(exportName, {
        exportName,
        kind: "enum",
        isReExport: false,
        lineStart: span.lineStart,
        lineEnd: span.lineEnd,
        minRequiredTypeParams: 0,
        signatures: [],
        isAbstract: false,
        constructorVisibility: "public",
        constructSignatures: [],
        members: new Map(),
        isConstEnum: hasModifier(resolvedDecl, ts.SyntaxKind.ConstKeyword),
        enumMembers,
        typeStr: exportName,
        isUnion: false,
        unionMembers: [],
      });
      continue;
    }

    // 5. Function declaration or callable exported variable (e.g. `export const fn = (...) => ...`)
    const valueType = checker.getTypeOfSymbolAtLocation(resolved, resolvedDecl);
    const callSigs = valueType.getCallSignatures();
    const isFunctionLike =
      ts.isFunctionDeclaration(resolvedDecl) ||
      (callSigs.length > 0 && valueType.getConstructSignatures().length === 0);

    if (isFunctionLike && callSigs.length > 0) {
      const signatures = callSigs.map((s) => extractCallSignature(checker, s, resolvedDecl));
      exports.set(exportName, {
        exportName,
        kind: "function",
        isReExport: false,
        lineStart: span.lineStart,
        lineEnd: span.lineEnd,
        minRequiredTypeParams: signatures[0]?.minRequiredTypeParams ?? 0,
        signatures,
        isAbstract: false,
        constructorVisibility: "public",
        constructSignatures: [],
        members: new Map(),
        isConstEnum: false,
        enumMembers: new Map(),
        typeStr: formatType(checker, valueType, resolvedDecl),
        isUnion: false,
        unionMembers: [],
      });
      continue;
    }

    // 6. Exported constant / variable value
    const typeStr = formatType(checker, valueType, resolvedDecl);
    exports.set(exportName, {
      exportName,
      kind: "value",
      isReExport: false,
      lineStart: span.lineStart,
      lineEnd: span.lineEnd,
      minRequiredTypeParams: 0,
      signatures: [],
      isAbstract: false,
      constructorVisibility: "public",
      constructSignatures: [],
      members: new Map(),
      isConstEnum: false,
      enumMembers: new Map(),
      typeStr,
      isUnion: false,
      unionMembers: [],
    });
  }

  return exports;
}

/**
 * Checks if parameter type `before` is backwards-compatible with `after` (contravariant:
 * `after` must accept all values callers previously passed as `before`).
 */
export function isParamTypeCompatible(before: string, after: string): boolean {
  const b = normalizeTypeString(before);
  const a = normalizeTypeString(after);
  if (b === a) {
    return true;
  }
  if (a === "any" || a === "unknown") {
    return true;
  }
  const bMembers = splitTopLevelUnion(b);
  const aMembers = new Set(splitTopLevelUnion(a));
  return bMembers.length > 0 && bMembers.every((m) => aMembers.has(m));
}

/**
 * Checks if return type `after` is backwards-compatible with `before` (covariant:
 * callers expecting `before` must safely accept all values returned by `after`).
 */
export function isReturnTypeCompatible(before: string, after: string): boolean {
  const b = normalizeTypeString(before);
  const a = normalizeTypeString(after);
  if (b === a) {
    return true;
  }
  if (b === "any" || b === "unknown") {
    return true;
  }
  if (b === "void" && !a.startsWith("Promise<") && a !== "never") {
    return true;
  }
  const bMembers = new Set(splitTopLevelUnion(b));
  const aMembers = splitTopLevelUnion(a);
  return aMembers.length > 0 && aMembers.every((m) => bMembers.has(m));
}

interface SignatureBreakDetail {
  changeKind: ApiChangeKind;
  reason: string;
}

function checkSignatureBreak(
  before: CallSigModel,
  after: CallSigModel,
): SignatureBreakDetail | undefined {
  if (after.minRequiredTypeParams > before.minRequiredTypeParams) {
    return {
      changeKind: "signature_changed",
      reason: `Required type parameters increased from ${before.minRequiredTypeParams} to ${after.minRequiredTypeParams}.`,
    };
  }

  if (after.minRequiredParams > before.minRequiredParams) {
    const beforeReqNames = new Set(
      before.params.filter((p) => !p.optional).map((p) => p.name),
    );
    const afterReqParams = after.params.filter((p) => !p.optional);
    const added =
      afterReqParams.find((p) => !beforeReqNames.has(p.name)) ??
      afterReqParams[before.minRequiredParams];
    const paramLabel = added ? `\`${added.name}: ${added.typeStr}\`` : "a new required parameter";
    return {
      changeKind: "required_param_added",
      reason: `Required parameter count increased from ${before.minRequiredParams} to ${after.minRequiredParams} (added ${paramLabel}).`,
    };
  }

  if (after.maxParams < before.maxParams) {
    return {
      changeKind: "signature_changed",
      reason: `Accepted parameter count decreased from ${before.maxParams} to ${after.maxParams}.`,
    };
  }

  const compareCount = Math.min(before.params.length, after.params.length);
  for (let i = 0; i < compareCount; i++) {
    const bp = before.params[i]!;
    const ap = after.params[i]!;
    if (bp.optional && !ap.optional) {
      return {
        changeKind: "required_param_added",
        reason: `Parameter \`${bp.name}\` changed from optional to required.`,
      };
    }
    if (!isParamTypeCompatible(bp.typeStr, ap.typeStr)) {
      return {
        changeKind: "signature_changed",
        reason: `Parameter \`${bp.name}\` type changed incompatibly from \`${bp.typeStr}\` to \`${ap.typeStr}\`.`,
      };
    }
  }

  if (!isReturnTypeCompatible(before.returnTypeStr, after.returnTypeStr)) {
    return {
      changeKind: "signature_changed",
      reason: `Return type changed incompatibly from \`${before.returnTypeStr}\` to \`${after.returnTypeStr}\`.`,
    };
  }

  return undefined;
}

function findBreakingSignatureDelta(
  beforeSigs: readonly CallSigModel[],
  afterSigs: readonly CallSigModel[],
): SignatureBreakDetail | undefined {
  if (beforeSigs.length === 0) {
    return undefined;
  }
  if (afterSigs.length === 0) {
    return {
      changeKind: "signature_changed",
      reason: "Callable signature was removed.",
    };
  }

  for (const bSig of beforeSigs) {
    let firstReason: SignatureBreakDetail | undefined;
    let compatible = false;
    for (const aSig of afterSigs) {
      const detail = checkSignatureBreak(bSig, aSig);
      if (!detail) {
        compatible = true;
        break;
      }
      if (!firstReason) {
        firstReason = detail;
      }
    }
    if (!compatible && firstReason) {
      return firstReason;
    }
  }

  return undefined;
}

function shouldReportForHunks(
  hunks: HunkSpanIndex,
  isDeleted: boolean,
  beforeSpan: { lineStart: number; lineEnd: number } | undefined,
  afterSpan: { lineStart: number; lineEnd: number } | undefined,
): boolean {
  if (isDeleted || hunks.isEmpty()) {
    return true;
  }
  if (afterSpan && hunks.overlapsNewHunk(afterSpan.lineStart, afterSpan.lineEnd)) {
    return true;
  }
  if (beforeSpan && hunks.overlapsOldHunk(beforeSpan.lineStart, beforeSpan.lineEnd)) {
    return true;
  }
  return false;
}

/**
 * Compares before/after exported symbols for a single changed TypeScript/JavaScript file
 * and returns all breaking API contract changes overlapping the diff hunks.
 */
export function detectBreakingApiChanges(
  beforeProgram: ts.Program | undefined,
  beforeSourceFile: ts.SourceFile | undefined,
  afterProgram: ts.Program | undefined,
  afterSourceFile: ts.SourceFile | undefined,
  hunks: HunkSpanIndex,
  isDeleted: boolean,
): ApiBreakingChange[] {
  if (!beforeProgram || !beforeSourceFile) {
    return [];
  }

  const beforeExports = extractExports(beforeProgram, beforeSourceFile);
  if (beforeExports.size === 0) {
    return [];
  }

  const afterExports =
    !isDeleted && afterProgram && afterSourceFile
      ? extractExports(afterProgram, afterSourceFile)
      : new Map<string, ExportModel>();

  const changes: ApiBreakingChange[] = [];

  for (const [exportName, before] of beforeExports) {
    const after = afterExports.get(exportName);

    // 1. Export removed (or file deleted)
    if (!after) {
      if (!shouldReportForHunks(hunks, isDeleted, before, undefined)) {
        continue;
      }
      const anchorLine = isDeleted
        ? 1
        : hunks.anchorNewLineForOldSpan(before.lineStart, before.lineEnd);
      const hunkId = hunks.findHunkIdForOldSpan(before.lineStart, before.lineEnd);
      changes.push({
        exportName,
        symbol: exportName,
        symbolKind: before.kind,
        changeKind: "removed",
        visibilityBefore: "public",
        visibilityAfter: "private",
        lineStart: anchorLine,
        lineEnd: anchorLine,
        hunkId,
        title: `Removed exported ${before.kind} \`${exportName}\``,
        explanation: isDeleted
          ? `Deleted file previously exported ${before.kind} \`${exportName}\`, breaking downstream importers.`
          : `Exported ${before.kind} \`${exportName}\` was removed or unexported, breaking downstream callers.`,
        remediationHint: `Restore the \`${exportName}\` export (or provide a deprecated re-export/alias) or update all callers across the workspace.`,
      });
      continue;
    }

    // 2. Kind changed incompatibly
    if (before.kind !== after.kind) {
      if (!shouldReportForHunks(hunks, false, before, after)) {
        continue;
      }
      changes.push({
        exportName,
        symbol: exportName,
        symbolKind: after.kind,
        changeKind: "kind_changed",
        visibilityBefore: "public",
        visibilityAfter: "public",
        lineStart: after.lineStart,
        lineEnd: after.lineStart,
        hunkId: hunks.findHunkIdForNewSpan(after.lineStart, after.lineEnd),
        title: `Exported \`${exportName}\` changed from ${before.kind} to ${after.kind}`,
        explanation: `Exported symbol \`${exportName}\` changed declaration kind from \`${before.kind}\` to \`${after.kind}\`, breaking callers expecting the original contract.`,
        remediationHint: `Preserve the original \`${before.kind}\` export contract or migrate all callers in lockstep.`,
      });
      continue;
    }

    // Re-exports whose underlying declaration lives in another file are deep-checked in that file.
    if (before.isReExport || after.isReExport) {
      continue;
    }

    // 3. Function signature comparison
    if (before.kind === "function") {
      const sigBreak = findBreakingSignatureDelta(before.signatures, after.signatures);
      if (sigBreak && shouldReportForHunks(hunks, false, before, after)) {
        changes.push({
          exportName,
          symbol: exportName,
          symbolKind: "function",
          changeKind: sigBreak.changeKind,
          visibilityBefore: "public",
          visibilityAfter: "public",
          lineStart: after.lineStart,
          lineEnd: after.lineStart,
          hunkId: hunks.findHunkIdForNewSpan(after.lineStart, after.lineEnd),
          title: `Breaking signature change on exported function \`${exportName}\``,
          explanation: `Exported function \`${exportName}\` has an incompatible signature change: ${sigBreak.reason}`,
          remediationHint:
            "Keep new parameters optional with defaults, preserve backwards-compatible overloads, or update every workspace caller.",
        });
      }
      continue;
    }

    // 4. Class contract comparison
    if (before.kind === "class") {
      if (!before.isAbstract && after.isAbstract && shouldReportForHunks(hunks, false, before, after)) {
        changes.push({
          exportName,
          symbol: exportName,
          symbolKind: "class",
          changeKind: "class_made_abstract",
          visibilityBefore: "public",
          visibilityAfter: "public",
          lineStart: after.lineStart,
          lineEnd: after.lineStart,
          hunkId: hunks.findHunkIdForNewSpan(after.lineStart, after.lineEnd),
          title: `Exported class \`${exportName}\` became \`abstract\``,
          explanation: `Class \`${exportName}\` is now \`abstract\`, preventing callers from instantiating it with \`new ${exportName}(...)\`.`,
          remediationHint: `Keep \`${exportName}\` concrete or update all callers to instantiate a concrete subclass.`,
        });
      }

      if (
        visibilityRank(after.constructorVisibility) < visibilityRank(before.constructorVisibility) &&
        shouldReportForHunks(hunks, false, before, after)
      ) {
        changes.push({
          exportName,
          symbol: `${exportName}.constructor`,
          symbolKind: "constructor",
          changeKind: "visibility_narrowed",
          visibilityBefore: before.constructorVisibility,
          visibilityAfter: after.constructorVisibility,
          lineStart: after.lineStart,
          lineEnd: after.lineStart,
          hunkId: hunks.findHunkIdForNewSpan(after.lineStart, after.lineEnd),
          title: `Narrowed constructor visibility on \`${exportName}\` (${before.constructorVisibility} -> ${after.constructorVisibility})`,
          explanation: `Constructor visibility on exported class \`${exportName}\` was narrowed from \`${before.constructorVisibility}\` to \`${after.constructorVisibility}\`.`,
          remediationHint: "Keep the constructor accessible or introduce a backwards-compatible factory method and migrate callers.",
        });
      } else if (before.constructorVisibility !== "private") {
        const ctorBreak = findBreakingSignatureDelta(
          before.constructSignatures,
          after.constructSignatures,
        );
        if (ctorBreak && shouldReportForHunks(hunks, false, before, after)) {
          changes.push({
            exportName,
            symbol: `${exportName}.constructor`,
            symbolKind: "constructor",
            changeKind: ctorBreak.changeKind,
            visibilityBefore: before.constructorVisibility,
            visibilityAfter: after.constructorVisibility,
            lineStart: after.lineStart,
            lineEnd: after.lineStart,
            hunkId: hunks.findHunkIdForNewSpan(after.lineStart, after.lineEnd),
            title: `Breaking constructor change on exported class \`${exportName}\``,
            explanation: `Constructor of exported class \`${exportName}\` changed incompatibly: ${ctorBreak.reason}`,
            remediationHint: "Make new constructor parameters optional/defaulted or update all instantiation sites.",
          });
        }
      }

      for (const [key, bMember] of before.members) {
        if (bMember.visibility === "private") {
          continue;
        }
        const aMember = after.members.get(key);
        const qualified = `${exportName}.${bMember.name}`;

        if (!aMember) {
          if (!shouldReportForHunks(hunks, false, bMember, after)) {
            continue;
          }
          const anchorLine = hunks.anchorNewLineForOldSpan(bMember.lineStart, bMember.lineEnd);
          changes.push({
            exportName,
            memberName: bMember.name,
            symbol: qualified,
            symbolKind: bMember.memberKind,
            changeKind: "member_removed",
            visibilityBefore: bMember.visibility,
            visibilityAfter: "private",
            lineStart: anchorLine,
            lineEnd: anchorLine,
            hunkId: hunks.findHunkIdForOldSpan(bMember.lineStart, bMember.lineEnd),
            title: `Removed ${bMember.visibility} ${bMember.memberKind} \`${qualified}\``,
            explanation: `Previously ${bMember.visibility} ${bMember.memberKind} \`${qualified}\` was removed from exported class \`${exportName}\`.`,
            remediationHint: `Restore \`${qualified}\` (marking it \`@deprecated\` if retiring it) or update all callers.`,
          });
          continue;
        }

        if (visibilityRank(aMember.visibility) < visibilityRank(bMember.visibility)) {
          if (!shouldReportForHunks(hunks, false, bMember, aMember)) {
            continue;
          }
          changes.push({
            exportName,
            memberName: bMember.name,
            symbol: qualified,
            symbolKind: aMember.memberKind,
            changeKind: "visibility_narrowed",
            visibilityBefore: bMember.visibility,
            visibilityAfter: aMember.visibility,
            lineStart: aMember.lineStart,
            lineEnd: aMember.lineStart,
            hunkId: hunks.findHunkIdForNewSpan(aMember.lineStart, aMember.lineEnd),
            title: `Narrowed visibility of \`${qualified}\` (${bMember.visibility} -> ${aMember.visibility})`,
            explanation: `Member \`${qualified}\` visibility narrowed from \`${bMember.visibility}\` to \`${aMember.visibility}\`, breaking external callers/subclasses.`,
            remediationHint: `Restore \`${bMember.visibility}\` visibility on \`${qualified}\` or migrate all external callers.`,
          });
          continue;
        }

        if (bMember.memberKind === "method" && aMember.memberKind === "method") {
          const sigBreak = findBreakingSignatureDelta(bMember.signatures, aMember.signatures);
          if (sigBreak && shouldReportForHunks(hunks, false, bMember, aMember)) {
            changes.push({
              exportName,
              memberName: bMember.name,
              symbol: qualified,
              symbolKind: "method",
              changeKind: sigBreak.changeKind,
              visibilityBefore: bMember.visibility,
              visibilityAfter: aMember.visibility,
              lineStart: aMember.lineStart,
              lineEnd: aMember.lineStart,
              hunkId: hunks.findHunkIdForNewSpan(aMember.lineStart, aMember.lineEnd),
              title: `Breaking signature change on method \`${qualified}\``,
              explanation: `Exported class method \`${qualified}\` changed incompatibly: ${sigBreak.reason}`,
              remediationHint:
                "Preserve backwards-compatible overloads or optional parameters, or update all callers.",
            });
          }
        } else if (
          (!isReturnTypeCompatible(bMember.typeStr, aMember.typeStr) ||
            (!bMember.readonly && aMember.readonly) ||
            (!bMember.optional && aMember.optional)) &&
          shouldReportForHunks(hunks, false, bMember, aMember)
        ) {
          const detail =
            !bMember.readonly && aMember.readonly
              ? `Property \`${qualified}\` became \`readonly\`, breaking mutating callers.`
              : !bMember.optional && aMember.optional
                ? `Property \`${qualified}\` changed from required to optional, risking undefined dereferences in callers.`
                : `Property \`${qualified}\` type changed incompatibly from \`${bMember.typeStr}\` to \`${aMember.typeStr}\`.`;
          changes.push({
            exportName,
            memberName: bMember.name,
            symbol: qualified,
            symbolKind: aMember.memberKind,
            changeKind: "member_type_changed",
            visibilityBefore: bMember.visibility,
            visibilityAfter: aMember.visibility,
            lineStart: aMember.lineStart,
            lineEnd: aMember.lineStart,
            hunkId: hunks.findHunkIdForNewSpan(aMember.lineStart, aMember.lineEnd),
            title: `Breaking change on member \`${qualified}\``,
            explanation: detail,
            remediationHint: `Preserve the prior contract for \`${qualified}\` or update all callers across the workspace.`,
          });
        }
      }
      continue;
    }

    // 5. Interface contract comparison
    if (before.kind === "interface") {
      compareObjectContract(exportName, "interface", before, after, hunks, changes);
      continue;
    }

    // 6. Type alias comparison
    if (before.kind === "type") {
      if (
        after.minRequiredTypeParams > before.minRequiredTypeParams &&
        shouldReportForHunks(hunks, false, before, after)
      ) {
        changes.push({
          exportName,
          symbol: exportName,
          symbolKind: "type",
          changeKind: "signature_changed",
          visibilityBefore: "public",
          visibilityAfter: "public",
          lineStart: after.lineStart,
          lineEnd: after.lineStart,
          hunkId: hunks.findHunkIdForNewSpan(after.lineStart, after.lineEnd),
          title: `Required type parameters increased on exported type \`${exportName}\``,
          explanation: `Exported type alias \`${exportName}\` now requires ${after.minRequiredTypeParams} type argument(s) (previously ${before.minRequiredTypeParams}).`,
          remediationHint: "Add default type parameters so existing usages remain valid, or update all references.",
        });
        continue;
      }

      if (before.members.size > 0 && after.members.size > 0) {
        compareObjectContract(exportName, "type", before, after, hunks, changes);
        continue;
      }

      if (before.isUnion && after.isUnion) {
        const beforeSet = new Set(before.unionMembers);
        const afterSet = new Set(after.unionMembers);
        const removed = before.unionMembers.filter((m) => !afterSet.has(m));
        const added = after.unionMembers.filter((m) => !beforeSet.has(m));

        if (removed.length > 0 && shouldReportForHunks(hunks, false, before, after)) {
          changes.push({
            exportName,
            symbol: exportName,
            symbolKind: "type",
            changeKind: "union_member_removed",
            visibilityBefore: "public",
            visibilityAfter: "public",
            lineStart: after.lineStart,
            lineEnd: after.lineStart,
            hunkId: hunks.findHunkIdForNewSpan(after.lineStart, after.lineEnd),
            title: `Removed union member(s) from exported type \`${exportName}\``,
            explanation: `Exported union type \`${exportName}\` removed variant(s): ${removed.map((r) => `\`${r}\``).join(", ")}.`,
            remediationHint: `Keep deprecated union variants during migration or update all callers using \`${exportName}\`.`,
          });
        } else if (added.length > 0 && shouldReportForHunks(hunks, false, before, after)) {
          changes.push({
            exportName,
            symbol: exportName,
            symbolKind: "type",
            changeKind: "union_member_added",
            visibilityBefore: "public",
            visibilityAfter: "public",
            lineStart: after.lineStart,
            lineEnd: after.lineStart,
            hunkId: hunks.findHunkIdForNewSpan(after.lineStart, after.lineEnd),
            title: `Added union member(s) to exported type \`${exportName}\``,
            explanation: `Exported union type \`${exportName}\` added variant(s): ${added.map((a) => `\`${a}\``).join(", ")}, which can break exhaustive switch/consumer checks.`,
            remediationHint: `Verify all downstream switches and handlers consuming \`${exportName}\` handle the new variant(s).`,
          });
        }
        continue;
      }

      if (before.typeStr !== after.typeStr && shouldReportForHunks(hunks, false, before, after)) {
        changes.push({
          exportName,
          symbol: exportName,
          symbolKind: "type",
          changeKind: "type_changed",
          visibilityBefore: "public",
          visibilityAfter: "public",
          lineStart: after.lineStart,
          lineEnd: after.lineStart,
          hunkId: hunks.findHunkIdForNewSpan(after.lineStart, after.lineEnd),
          title: `Breaking change on exported type \`${exportName}\``,
          explanation: `Exported type alias \`${exportName}\` changed from \`${before.typeStr}\` to \`${after.typeStr}\`.`,
          remediationHint: `Preserve backwards compatibility for \`${exportName}\` or update all workspace references.`,
        });
      }
      continue;
    }

    // 7. Enum comparison
    if (before.kind === "enum") {
      if (before.isConstEnum !== after.isConstEnum && shouldReportForHunks(hunks, false, before, after)) {
        changes.push({
          exportName,
          symbol: exportName,
          symbolKind: "enum",
          changeKind: "enum_kind_changed",
          visibilityBefore: "public",
          visibilityAfter: "public",
          lineStart: after.lineStart,
          lineEnd: after.lineStart,
          hunkId: hunks.findHunkIdForNewSpan(after.lineStart, after.lineEnd),
          title: `Exported enum \`${exportName}\` changed \`const\` modifier`,
          explanation: `Exported enum \`${exportName}\` changed from ${before.isConstEnum ? "`const enum`" : "`enum`"} to ${after.isConstEnum ? "`const enum`" : "`enum`"}, breaking runtime/isolatedModules consumers.`,
          remediationHint: "Avoid toggling `const enum` on exported enums; keep the original enum kind.",
        });
      }

      for (const [mName, bMember] of before.enumMembers) {
        const aMember = after.enumMembers.get(mName);
        const qualified = `${exportName}.${mName}`;

        if (!aMember) {
          if (!shouldReportForHunks(hunks, false, bMember, after)) {
            continue;
          }
          const anchorLine = hunks.anchorNewLineForOldSpan(bMember.lineStart, bMember.lineEnd);
          changes.push({
            exportName,
            memberName: mName,
            symbol: qualified,
            symbolKind: "enum member",
            changeKind: "member_removed",
            visibilityBefore: "public",
            visibilityAfter: "private",
            lineStart: anchorLine,
            lineEnd: anchorLine,
            hunkId: hunks.findHunkIdForOldSpan(bMember.lineStart, bMember.lineEnd),
            title: `Removed enum member \`${qualified}\``,
            explanation: `Enum member \`${qualified}\` was removed from exported enum \`${exportName}\`.`,
            remediationHint: `Restore \`${qualified}\` or update every caller referencing it.`,
          });
        } else if (
          bMember.value !== undefined &&
          aMember.value !== undefined &&
          bMember.value !== aMember.value &&
          shouldReportForHunks(hunks, false, bMember, aMember)
        ) {
          changes.push({
            exportName,
            memberName: mName,
            symbol: qualified,
            symbolKind: "enum member",
            changeKind: "enum_value_changed",
            visibilityBefore: "public",
            visibilityAfter: "public",
            lineStart: aMember.lineStart,
            lineEnd: aMember.lineStart,
            hunkId: hunks.findHunkIdForNewSpan(aMember.lineStart, aMember.lineEnd),
            title: `Enum member \`${qualified}\` value changed (${JSON.stringify(bMember.value)} -> ${JSON.stringify(aMember.value)})`,
            explanation: `Exported enum member \`${qualified}\` changed underlying value from ${JSON.stringify(bMember.value)} to ${JSON.stringify(aMember.value)}, breaking serialized data or wire contracts.`,
            remediationHint: `Preserve the original enum value ${JSON.stringify(bMember.value)} for \`${qualified}\` or coordinate a versioned migration.`,
          });
        }
      }
      continue;
    }

    // 8. Exported constant / variable value
    if (
      before.kind === "value" &&
      !isReturnTypeCompatible(before.typeStr, after.typeStr) &&
      shouldReportForHunks(hunks, false, before, after)
    ) {
      changes.push({
        exportName,
        symbol: exportName,
        symbolKind: "value",
        changeKind: "type_changed",
        visibilityBefore: "public",
        visibilityAfter: "public",
        lineStart: after.lineStart,
        lineEnd: after.lineStart,
        hunkId: hunks.findHunkIdForNewSpan(after.lineStart, after.lineEnd),
        title: `Breaking type change on exported value \`${exportName}\``,
        explanation: `Exported value \`${exportName}\` changed type incompatibly from \`${before.typeStr}\` to \`${after.typeStr}\`.`,
        remediationHint: `Preserve the exported type of \`${exportName}\` or update all workspace consumers.`,
      });
    }
  }

  return changes;
}

function compareObjectContract(
  exportName: string,
  containerKind: "interface" | "type",
  before: ExportModel,
  after: ExportModel,
  hunks: HunkSpanIndex,
  changes: ApiBreakingChange[],
): void {
  if (
    after.minRequiredTypeParams > before.minRequiredTypeParams &&
    shouldReportForHunks(hunks, false, before, after)
  ) {
    changes.push({
      exportName,
      symbol: exportName,
      symbolKind: containerKind,
      changeKind: "signature_changed",
      visibilityBefore: "public",
      visibilityAfter: "public",
      lineStart: after.lineStart,
      lineEnd: after.lineStart,
      hunkId: hunks.findHunkIdForNewSpan(after.lineStart, after.lineEnd),
      title: `Required type parameters increased on exported ${containerKind} \`${exportName}\``,
      explanation: `Exported ${containerKind} \`${exportName}\` now requires ${after.minRequiredTypeParams} type argument(s) (previously ${before.minRequiredTypeParams}).`,
      remediationHint: "Provide default type arguments or update every reference across the workspace.",
    });
  }

  // Check removed / modified members
  for (const [key, bMember] of before.members) {
    const aMember = after.members.get(key);
    const qualified = `${exportName}.${bMember.name}`;

    if (!aMember) {
      if (!shouldReportForHunks(hunks, false, bMember, after)) {
        continue;
      }
      const anchorLine = hunks.anchorNewLineForOldSpan(bMember.lineStart, bMember.lineEnd);
      changes.push({
        exportName,
        memberName: bMember.name,
        matchParentForCallers: true,
        symbol: qualified,
        symbolKind: bMember.memberKind,
        changeKind: "member_removed",
        visibilityBefore: "public",
        visibilityAfter: "private",
        lineStart: anchorLine,
        lineEnd: anchorLine,
        hunkId: hunks.findHunkIdForOldSpan(bMember.lineStart, bMember.lineEnd),
        title: `Removed ${bMember.memberKind} \`${qualified}\` from exported ${containerKind}`,
        explanation: `Member \`${qualified}\` was removed from exported ${containerKind} \`${exportName}\`, breaking consumers that access it.`,
        remediationHint: `Restore \`${qualified}\` (optionally marked \`@deprecated\`) or update all consumers.`,
      });
      continue;
    }

    if (bMember.optional !== aMember.optional && shouldReportForHunks(hunks, false, bMember, aMember)) {
      const detail = aMember.optional
        ? `Property \`${qualified}\` changed from required to optional, breaking strict-null readers.`
        : `Property \`${qualified}\` changed from optional to required, breaking callers/implementers constructing \`${exportName}\`.`;
      changes.push({
        exportName,
        memberName: bMember.name,
        matchParentForCallers: true,
        symbol: qualified,
        symbolKind: aMember.memberKind,
        changeKind: "member_optionality_changed",
        visibilityBefore: "public",
        visibilityAfter: "public",
        lineStart: aMember.lineStart,
        lineEnd: aMember.lineStart,
        hunkId: hunks.findHunkIdForNewSpan(aMember.lineStart, aMember.lineEnd),
        title: `Changed optionality of \`${qualified}\` on exported ${containerKind}`,
        explanation: detail,
        remediationHint: `Keep \`${qualified}\` ${bMember.optional ? "optional" : "required"} or update all callers and implementers.`,
      });
      continue;
    }

    if (bMember.memberKind === "method" && aMember.memberKind === "method") {
      const sigBreak = findBreakingSignatureDelta(bMember.signatures, aMember.signatures);
      if (sigBreak && shouldReportForHunks(hunks, false, bMember, aMember)) {
        changes.push({
          exportName,
          memberName: bMember.name,
          matchParentForCallers: true,
          symbol: qualified,
          symbolKind: "method",
          changeKind: sigBreak.changeKind,
          visibilityBefore: "public",
          visibilityAfter: "public",
          lineStart: aMember.lineStart,
          lineEnd: aMember.lineStart,
          hunkId: hunks.findHunkIdForNewSpan(aMember.lineStart, aMember.lineEnd),
          title: `Breaking method signature change on \`${qualified}\``,
          explanation: `Method \`${qualified}\` on exported ${containerKind} \`${exportName}\` changed incompatibly: ${sigBreak.reason}`,
          remediationHint: "Preserve the method signature or update all implementations and callers.",
        });
      }
      continue;
    }

    if (
      (bMember.typeStr !== aMember.typeStr || (!bMember.readonly && aMember.readonly)) &&
      shouldReportForHunks(hunks, false, bMember, aMember)
    ) {
      const detail =
        !bMember.readonly && aMember.readonly
          ? `Property \`${qualified}\` became \`readonly\`, breaking mutating callers.`
          : `Property \`${qualified}\` type changed from \`${bMember.typeStr}\` to \`${aMember.typeStr}\`.`;
      changes.push({
        exportName,
        memberName: bMember.name,
        matchParentForCallers: true,
        symbol: qualified,
        symbolKind: aMember.memberKind,
        changeKind: "member_type_changed",
        visibilityBefore: "public",
        visibilityAfter: "public",
        lineStart: aMember.lineStart,
        lineEnd: aMember.lineStart,
        hunkId: hunks.findHunkIdForNewSpan(aMember.lineStart, aMember.lineEnd),
        title: `Breaking type change on \`${qualified}\``,
        explanation: detail,
        remediationHint: `Preserve the original property type for \`${qualified}\` or update all callers and implementers.`,
      });
    }
  }

  // Check newly added REQUIRED members (breaking for implementers & object literal creators)
  for (const [key, aMember] of after.members) {
    if (before.members.has(key) || aMember.optional) {
      continue;
    }
    if (!shouldReportForHunks(hunks, false, undefined, aMember)) {
      continue;
    }
    const qualified = `${exportName}.${aMember.name}`;
    changes.push({
      exportName,
      memberName: aMember.name,
      matchParentForCallers: true,
      symbol: qualified,
      symbolKind: aMember.memberKind,
      changeKind: "required_member_added",
      visibilityBefore: "public",
      visibilityAfter: "public",
      lineStart: aMember.lineStart,
      lineEnd: aMember.lineStart,
      hunkId: hunks.findHunkIdForNewSpan(aMember.lineStart, aMember.lineEnd),
      title: `Added required ${aMember.memberKind} \`${qualified}\` to exported ${containerKind}`,
      explanation: `Adding required ${aMember.memberKind} \`${aMember.name}: ${aMember.typeStr}\` to exported ${containerKind} \`${exportName}\` breaks existing implementers and object literal callers.`,
      remediationHint: `Make \`${aMember.name}\` optional (\`${aMember.name}?\`) with a safe default, or update all callers constructing/implementing \`${exportName}\`.`,
    });
  }
}
