/**
 * In-memory TypeScript CompilerHost overlay and multi-package tsconfig workspace loader.
 *
 * Never mutates working-tree files on disk; overlays `before_content` and `after_content`
 * so `--staged`, commit ranges, and `--since-last` deltas analyze accurately.
 */

import fs from "node:fs";
import path from "node:path";
import ts from "typescript";

import {
  resolveRepoPath,
  sanitizeSafeRelPath,
  type AnalyzeFileRequest,
  type AnalyzerOptions,
  type SidecarDiagnostic,
} from "./protocol.js";

const IGNORED_DIRS = new Set([
  "node_modules",
  ".git",
  "dist",
  "dist-test",
  "build",
  "out",
  "target",
  ".next",
  ".nuxt",
  ".turbo",
  "coverage",
]);

export interface VirtualOverlay {
  contents: Map<string, string>;
  deleted: Set<string>;
}

export interface LoadedProject {
  /** Path to the tsconfig.json, or undefined for standalone fallback. */
  tsconfigPath: string | undefined;
  /** Directory of the tsconfig.json (or repoRoot for standalone). */
  projectDir: string;
  /** Optional package name from nearest package.json. */
  packageName: string | undefined;
  compilerOptions: ts.CompilerOptions;
  rootNames: string[];
  beforeProgram: ts.Program;
  readonly afterProgram: ts.Program;
  /** Whether any root file in this project was overlaid/modified in `afterOverlay`. */
  hasAfterOverlayChanges: boolean;
  /** Normalized absolute paths of changed files owned by this project. */
  ownedFileKeys: Set<string>;
}

export interface WorkspaceProjects {
  repoRoot: string;
  beforeOverlay: VirtualOverlay;
  afterOverlay: VirtualOverlay;
  /** Projects that own at least one changed file. */
  targetProjects: LoadedProject[];
  /** Lookup from normalized abs path -> owning LoadedProject. */
  fileToProject: Map<string, LoadedProject>;
  /** Lazily loads sibling workspace tsconfig projects for cross-package caller scanning. */
  getAllProjects: () => LoadedProject[];
  diagnostics: SidecarDiagnostic[];
}

export function isPathInside(rootDir: string, candidatePath: string): boolean {
  const rel = path.relative(path.resolve(rootDir), path.resolve(candidatePath));
  return rel === "" || (!rel.startsWith("..") && !path.isAbsolute(rel));
}

export function normalizeFsPath(filePath: string): string {
  const resolved = path.resolve(filePath).replace(/\\/g, "/");
  return ts.sys.useCaseSensitiveFileNames ? resolved : resolved.toLowerCase();
}

export function buildOverlays(
  repoRoot: string,
  files: readonly AnalyzeFileRequest[],
): { beforeOverlay: VirtualOverlay; afterOverlay: VirtualOverlay } {
  const beforeOverlay: VirtualOverlay = {
    contents: new Map(),
    deleted: new Set(),
  };
  const afterOverlay: VirtualOverlay = {
    contents: new Map(),
    deleted: new Set(),
  };

  const occupiedAfter = new Set<string>();
  const occupiedBefore = new Set<string>();

  for (const file of files) {
    const absPath = resolveRepoPath(repoRoot, file.path);
    const absOldPath = file.old_path ? resolveRepoPath(repoRoot, file.old_path) : undefined;

    if (absPath && file.status !== "deleted") {
      const key = normalizeFsPath(absPath);
      occupiedAfter.add(key);
      if (typeof file.after_content === "string") {
        afterOverlay.contents.set(key, file.after_content);
      }
    }

    const beforeTarget = absOldPath ?? absPath;
    if (beforeTarget && file.status !== "added") {
      const key = normalizeFsPath(beforeTarget);
      occupiedBefore.add(key);
      if (typeof file.before_content === "string") {
        beforeOverlay.contents.set(key, file.before_content);
      }
    }
  }

  for (const file of files) {
    const absPath = resolveRepoPath(repoRoot, file.path);
    const absOldPath = file.old_path ? resolveRepoPath(repoRoot, file.old_path) : undefined;

    if (file.status === "deleted" && absPath) {
      const key = normalizeFsPath(absPath);
      if (!occupiedAfter.has(key)) {
        afterOverlay.deleted.add(key);
      }
    }

    if (file.status === "renamed" && absOldPath) {
      const oldKey = normalizeFsPath(absOldPath);
      if (!occupiedAfter.has(oldKey)) {
        afterOverlay.deleted.add(oldKey);
      }
      if (absPath) {
        const newKey = normalizeFsPath(absPath);
        if (!occupiedBefore.has(newKey)) {
          beforeOverlay.deleted.add(newKey);
        }
      }
    }

    if (file.status === "added" && absPath) {
      const key = normalizeFsPath(absPath);
      if (!occupiedBefore.has(key)) {
        beforeOverlay.deleted.add(key);
      }
    }
  }

  return { beforeOverlay, afterOverlay };
}

function isCacheableLibraryPath(normalizedPath: string): boolean {
  return (
    normalizedPath.includes("/node_modules/") ||
    normalizedPath.includes("/typescript/lib/")
  );
}

interface WorkspacePackageEntry {
  name: string;
  dir: string;
  entryFile: string;
}

function formatErrorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

function readDirectoryEntries(dir: string): fs.Dirent[] {
  try {
    return fs.readdirSync(dir, { withFileTypes: true });
  } catch (err) {
    const code = (err as NodeJS.ErrnoException).code;
    if (code !== "ENOENT") {
      process.stderr.write(`diffvet-ts: unable to read directory '${dir}': ${formatErrorMessage(err)}\n`);
    }
    return [];
  }
}

function discoverWorkspacePackages(
  repoRoot: string,
  diagnostics: SidecarDiagnostic[],
): Map<string, WorkspacePackageEntry> {
  const packages = new Map<string, WorkspacePackageEntry>();
  const resolvedRoot = path.resolve(repoRoot);

  function walk(dir: string, depth: number): void {
    if (depth > 4) {
      return;
    }
    const entries = readDirectoryEntries(dir);

    for (const entry of entries) {
      if (entry.isFile() && entry.name === "package.json") {
        const pkgPath = path.join(dir, "package.json");
        try {
          const raw = JSON.parse(fs.readFileSync(pkgPath, "utf8")) as { name?: unknown };
          if (typeof raw.name === "string" && raw.name.trim().length > 0) {
            const candidateEntries = [
              path.join(dir, "src", "index.ts"),
              path.join(dir, "src", "index.tsx"),
              path.join(dir, "src", "index.mts"),
              path.join(dir, "src", "index.js"),
              path.join(dir, "index.ts"),
              path.join(dir, "index.js"),
            ];
            const foundEntry = candidateEntries.find((c) => fs.existsSync(c));
            if (foundEntry) {
              packages.set(raw.name, {
                name: raw.name,
                dir,
                entryFile: foundEntry,
              });
            }
          }
        } catch (err) {
          diagnostics.push({
            type: "diagnostic",
            level: "warn",
            message: `Failed to parse '${pkgPath}': ${formatErrorMessage(err)}`,
          });
        }
      } else if (entry.isDirectory() && !IGNORED_DIRS.has(entry.name) && !entry.name.startsWith(".")) {
        walk(path.join(dir, entry.name), depth + 1);
      }
    }
  }

  walk(resolvedRoot, 0);
  return packages;
}

function createOverlayCompilerHost(
  compilerOptions: ts.CompilerOptions,
  overlay: VirtualOverlay,
  sharedLibCache: Map<string, ts.SourceFile>,
  workspacePackages: Map<string, WorkspacePackageEntry>,
): ts.CompilerHost {
  const baseHost = ts.createCompilerHost(compilerOptions, true);

  const fileExists = (fileName: string): boolean => {
    const key = normalizeFsPath(fileName);
    if (overlay.deleted.has(key)) {
      return false;
    }
    if (overlay.contents.has(key)) {
      return true;
    }
    return baseHost.fileExists(fileName);
  };

  const readFile = (fileName: string): string | undefined => {
    const key = normalizeFsPath(fileName);
    if (overlay.deleted.has(key)) {
      return undefined;
    }
    const overlaid = overlay.contents.get(key);
    if (overlaid !== undefined) {
      return overlaid;
    }
    return baseHost.readFile(fileName);
  };

  const getSourceFile = (
    fileName: string,
    languageVersionOrOptions: ts.ScriptTarget | ts.CreateSourceFileOptions,
    onError?: (message: string) => void,
    shouldCreateNewSourceFile?: boolean,
  ): ts.SourceFile | undefined => {
    const key = normalizeFsPath(fileName);
    if (overlay.deleted.has(key)) {
      return undefined;
    }

    const overlaid = overlay.contents.get(key);
    if (overlaid !== undefined) {
      return ts.createSourceFile(fileName, overlaid, languageVersionOrOptions, true);
    }

    if (!shouldCreateNewSourceFile && isCacheableLibraryPath(key)) {
      const targetKey =
        typeof languageVersionOrOptions === "number"
          ? String(languageVersionOrOptions)
          : String(languageVersionOrOptions.languageVersion);
      const cacheKey = `${key}::${targetKey}`;
      const cached = sharedLibCache.get(cacheKey);
      if (cached) {
        return cached;
      }
      const created = baseHost.getSourceFile(
        fileName,
        languageVersionOrOptions,
        onError,
        shouldCreateNewSourceFile,
      );
      if (created) {
        sharedLibCache.set(cacheKey, created);
      }
      return created;
    }

    return baseHost.getSourceFile(
      fileName,
      languageVersionOrOptions,
      onError,
      shouldCreateNewSourceFile,
    );
  };

  const moduleResolutionHost: ts.ModuleResolutionHost = {
    fileExists,
    readFile,
    directoryExists: baseHost.directoryExists?.bind(baseHost),
    getCurrentDirectory: baseHost.getCurrentDirectory.bind(baseHost),
    getDirectories: baseHost.getDirectories?.bind(baseHost),
    realpath: baseHost.realpath?.bind(baseHost),
    useCaseSensitiveFileNames: () => baseHost.useCaseSensitiveFileNames(),
  };

  const resolveSingleModule = (
    moduleName: string,
    containingFile: string,
  ): ts.ResolvedModuleFull | undefined => {
    const standard = ts.resolveModuleName(
      moduleName,
      containingFile,
      compilerOptions,
      moduleResolutionHost,
    );
    if (standard.resolvedModule) {
      return standard.resolvedModule;
    }

    // Fallback: resolve workspace package imports directly to their TypeScript source entry
    // when sibling packages haven't been built into dist/ yet.
    const exactPkg = workspacePackages.get(moduleName);
    if (exactPkg && fileExists(exactPkg.entryFile)) {
      return {
        resolvedFileName: exactPkg.entryFile,
        extension: extensionFromFile(exactPkg.entryFile),
        isExternalLibraryImport: false,
      };
    }

    // Subpath import like "@sample/core/order" (confined strictly inside pkg.dir)
    for (const [pkgName, pkg] of workspacePackages) {
      if (moduleName.startsWith(`${pkgName}/`)) {
        const safeSub = sanitizeSafeRelPath(moduleName.slice(pkgName.length + 1));
        if (!safeSub) {
          continue;
        }
        const candidates = [
          path.resolve(pkg.dir, "src", `${safeSub}.ts`),
          path.resolve(pkg.dir, "src", `${safeSub}.tsx`),
          path.resolve(pkg.dir, "src", safeSub, "index.ts"),
          path.resolve(pkg.dir, `${safeSub}.ts`),
        ];
        const hit = candidates.find((c) => isPathInside(pkg.dir, c) && fileExists(c));
        if (hit) {
          return {
            resolvedFileName: hit,
            extension: extensionFromFile(hit),
            isExternalLibraryImport: false,
          };
        }
      }
    }

    return undefined;
  };

  const host: ts.CompilerHost = {
    ...baseHost,
    fileExists,
    readFile,
    getSourceFile,
    writeFile: () => {
      // Strictly read-only: never mutate files on disk.
    },
    resolveModuleNameLiterals: (moduleLiterals, containingFile) =>
      moduleLiterals.map((lit) => ({
        resolvedModule: resolveSingleModule(lit.text, containingFile),
      })),
  };

  return host;
}

function extensionFromFile(filePath: string): ts.Extension {
  const lower = filePath.toLowerCase();
  if (lower.endsWith(".tsx")) return ts.Extension.Tsx;
  if (lower.endsWith(".mts")) return ts.Extension.Mts;
  if (lower.endsWith(".cts")) return ts.Extension.Cts;
  if (lower.endsWith(".d.ts")) return ts.Extension.Dts;
  if (lower.endsWith(".jsx")) return ts.Extension.Jsx;
  if (lower.endsWith(".mjs")) return ts.Extension.Mjs;
  if (lower.endsWith(".cjs")) return ts.Extension.Cjs;
  if (lower.endsWith(".js")) return ts.Extension.Js;
  return ts.Extension.Ts;
}

function defaultStandaloneOptions(options: AnalyzerOptions): ts.CompilerOptions {
  return {
    target: ts.ScriptTarget.ES2022,
    module: ts.ModuleKind.ESNext,
    moduleResolution: ts.ModuleResolutionKind.Bundler,
    jsx: ts.JsxEmit.Preserve,
    allowJs: options.allow_js,
    checkJs: options.check_js,
    strictNullChecks: options.strict_null_checks,
    esModuleInterop: true,
    allowSyntheticDefaultImports: true,
    skipLibCheck: true,
    noEmit: true,
  };
}

function tuneCompilerOptions(
  raw: ts.CompilerOptions,
  options: AnalyzerOptions,
): ts.CompilerOptions {
  const tuned: ts.CompilerOptions = {
    ...raw,
    noEmit: true,
    skipLibCheck: true,
    composite: undefined,
    incremental: undefined,
    tsBuildInfoFile: undefined,
    declaration: undefined,
    declarationMap: undefined,
    emitDeclarationOnly: undefined,
  };

  if (options.allow_js && tuned.allowJs === undefined) {
    tuned.allowJs = true;
  }
  if (options.check_js) {
    tuned.checkJs = true;
  }
  if (options.strict_null_checks) {
    tuned.strictNullChecks = true;
  }

  return tuned;
}

function parseTsconfig(
  tsconfigPath: string,
  diagnostics: SidecarDiagnostic[],
): ts.ParsedCommandLine | undefined {
  const readResult = ts.readConfigFile(tsconfigPath, (p) => ts.sys.readFile(p));
  if (readResult.error) {
    const msg = ts.flattenDiagnosticMessageText(readResult.error.messageText, " ");
    diagnostics.push({
      type: "diagnostic",
      level: "warn",
      message: `Failed to read ${tsconfigPath}: ${msg}`,
    });
    return undefined;
  }

  const parsed = ts.parseJsonConfigFileContent(
    readResult.config,
    ts.sys,
    path.dirname(tsconfigPath),
    undefined,
    tsconfigPath,
  );
  return parsed;
}

export function readPackageName(dir: string, repoRoot: string): string | undefined {
  const resolvedRoot = path.resolve(repoRoot);
  let cur = path.resolve(dir);
  while (true) {
    const pkgPath = path.join(cur, "package.json");
    if (fs.existsSync(pkgPath)) {
      try {
        const raw = JSON.parse(fs.readFileSync(pkgPath, "utf8")) as { name?: unknown };
        if (typeof raw.name === "string" && raw.name.trim().length > 0) {
          return raw.name.trim();
        }
      } catch (err) {
        process.stderr.write(
          `diffvet-ts: unable to parse '${pkgPath}': ${formatErrorMessage(err)}\n`,
        );
      }
    }
    if (cur === resolvedRoot) {
      break;
    }
    const parent = path.dirname(cur);
    if (parent === cur) {
      break;
    }
    cur = parent;
  }
  return undefined;
}

function findNearestTsconfig(absFilePath: string, repoRoot: string): string | undefined {
  const resolvedRoot = path.resolve(repoRoot);
  let dir = path.dirname(path.resolve(absFilePath));
  while (true) {
    const candidate = path.join(dir, "tsconfig.json");
    if (fs.existsSync(candidate)) {
      return candidate;
    }
    if (dir === resolvedRoot) {
      break;
    }
    const parent = path.dirname(dir);
    if (parent === dir || !isPathInside(resolvedRoot, parent)) {
      break;
    }
    dir = parent;
  }
  return undefined;
}

function discoverAllWorkspaceTsconfigs(repoRoot: string): string[] {
  const found: string[] = [];
  const resolvedRoot = path.resolve(repoRoot);

  function walk(dir: string, depth: number): void {
    if (depth > 5) {
      return;
    }
    const entries = readDirectoryEntries(dir);
    for (const entry of entries) {
      if (entry.isFile() && entry.name === "tsconfig.json") {
        found.push(path.join(dir, entry.name));
      } else if (
        entry.isDirectory() &&
        !IGNORED_DIRS.has(entry.name) &&
        !entry.name.startsWith(".")
      ) {
        walk(path.join(dir, entry.name), depth + 1);
      }
    }
  }

  walk(resolvedRoot, 0);
  found.sort();
  return found;
}

function resolveReferencedTsconfig(
  solutionConfig: ts.ParsedCommandLine,
  absFilePath: string,
  repoRoot: string,
  diagnostics: SidecarDiagnostic[],
): { tsconfigPath: string; parsed: ts.ParsedCommandLine } | undefined {
  if (!solutionConfig.projectReferences || solutionConfig.projectReferences.length === 0) {
    return undefined;
  }

  const targetKey = normalizeFsPath(absFilePath);
  for (const ref of solutionConfig.projectReferences) {
    const refConfigPath = path.resolve(
      ref.path.endsWith(".json") ? ref.path : path.join(ref.path, "tsconfig.json"),
    );
    if (!isPathInside(repoRoot, refConfigPath) || !fs.existsSync(refConfigPath)) {
      continue;
    }
    const parsed = parseTsconfig(refConfigPath, diagnostics);
    if (!parsed) {
      continue;
    }
    if (parsed.fileNames.some((f) => normalizeFsPath(f) === targetKey)) {
      return { tsconfigPath: refConfigPath, parsed };
    }
    const refDir = normalizeFsPath(path.dirname(refConfigPath));
    if (targetKey.startsWith(`${refDir}/`)) {
      return { tsconfigPath: refConfigPath, parsed };
    }
  }
  return undefined;
}

/**
 * Loads TypeScript `Program` pairs (before/after) with in-memory overlays for all changed files,
 * plus sibling workspace projects when `caller_impact` is enabled.
 */
export function loadWorkspaceProjects(
  repoRoot: string,
  files: readonly AnalyzeFileRequest[],
  options: AnalyzerOptions,
): WorkspaceProjects {
  const resolvedRoot = path.resolve(repoRoot);
  const diagnostics: SidecarDiagnostic[] = [];
  const { beforeOverlay, afterOverlay } = buildOverlays(resolvedRoot, files);
  const sharedLibCache = new Map<string, ts.SourceFile>();
  const workspacePackages = discoverWorkspacePackages(resolvedRoot, diagnostics);

  let explicitTsconfig: string | undefined;
  if (options.tsconfig) {
    const resolved = resolveRepoPath(resolvedRoot, options.tsconfig);
    if (resolved && fs.existsSync(resolved)) {
      explicitTsconfig = resolved;
    } else {
      diagnostics.push({
        type: "diagnostic",
        level: "warn",
        message: `Configured tsconfig '${options.tsconfig}' was not found inside repository root; falling back to nearest tsconfig discovery.`,
      });
    }
  }

  const parsedCache = new Map<string, ts.ParsedCommandLine | undefined>();
  const getParsed = (cfgPath: string): ts.ParsedCommandLine | undefined => {
    const key = normalizeFsPath(cfgPath);
    if (!parsedCache.has(key)) {
      parsedCache.set(key, parseTsconfig(cfgPath, diagnostics));
    }
    return parsedCache.get(key);
  };

  // Group changed files by their owning tsconfig.json path (or "__standalone__").
  const STANDALONE_KEY = "__standalone__";
  const groups = new Map<
    string,
    {
      tsconfigPath: string | undefined;
      parsed: ts.ParsedCommandLine | undefined;
      fileAbsPaths: string[];
      oldAbsPaths: string[];
    }
  >();

  for (const file of files) {
    const absPath = resolveRepoPath(resolvedRoot, file.path);
    if (!absPath) {
      diagnostics.push({
        type: "diagnostic",
        level: "warn",
        message: `Skipping unsafe or out-of-repo file path '${file.path}'.`,
      });
      continue;
    }
    const absOldPath = file.old_path ? resolveRepoPath(resolvedRoot, file.old_path) : undefined;

    let chosenPath = explicitTsconfig ?? findNearestTsconfig(absPath, resolvedRoot);
    let chosenParsed = chosenPath ? getParsed(chosenPath) : undefined;

    // If the nearest tsconfig is a solution-style config (files: [] + references), resolve into the referenced project.
    if (
      chosenParsed &&
      chosenParsed.fileNames.length === 0 &&
      chosenParsed.projectReferences &&
      chosenParsed.projectReferences.length > 0
    ) {
      const resolvedRef = resolveReferencedTsconfig(chosenParsed, absPath, resolvedRoot, diagnostics);
      if (resolvedRef) {
        chosenPath = resolvedRef.tsconfigPath;
        chosenParsed = resolvedRef.parsed;
      }
    }

    const groupKey = chosenPath && chosenParsed ? normalizeFsPath(chosenPath) : STANDALONE_KEY;
    let group = groups.get(groupKey);
    if (!group) {
      group = {
        tsconfigPath: chosenParsed ? chosenPath : undefined,
        parsed: chosenParsed,
        fileAbsPaths: [],
        oldAbsPaths: [],
      };
      groups.set(groupKey, group);
    }
    group.fileAbsPaths.push(absPath);
    if (absOldPath && normalizeFsPath(absOldPath) !== normalizeFsPath(absPath)) {
      group.oldAbsPaths.push(absOldPath);
    }
  }

  const targetProjects: LoadedProject[] = [];
  const allProjects: LoadedProject[] = [];
  const loadedTsconfigKeys = new Set<string>();
  const fileToProject = new Map<string, LoadedProject>();

  const buildLoadedProject = (
    tsconfigPath: string | undefined,
    parsed: ts.ParsedCommandLine | undefined,
    extraAfterFiles: readonly string[],
    extraBeforeFiles: readonly string[],
    ownedKeys: Set<string>,
  ): LoadedProject => {
    const projectDir = tsconfigPath ? path.dirname(tsconfigPath) : resolvedRoot;
    const compilerOptions = parsed
      ? tuneCompilerOptions(parsed.options, options)
      : defaultStandaloneOptions(options);

    const baseFileNames = parsed ? parsed.fileNames : [];

    const afterRootSet = new Map<string, string>();
    const beforeRootSet = new Map<string, string>();

    for (const f of baseFileNames) {
      const k = normalizeFsPath(f);
      if (!afterOverlay.deleted.has(k)) {
        afterRootSet.set(k, f);
      }
      if (!beforeOverlay.deleted.has(k)) {
        beforeRootSet.set(k, f);
      }
    }

    for (const f of extraAfterFiles) {
      const k = normalizeFsPath(f);
      if (!afterOverlay.deleted.has(k)) {
        afterRootSet.set(k, f);
      }
      if (!beforeOverlay.deleted.has(k) && (beforeOverlay.contents.has(k) || fs.existsSync(f))) {
        beforeRootSet.set(k, f);
      }
    }

    for (const f of extraBeforeFiles) {
      const k = normalizeFsPath(f);
      if (!beforeOverlay.deleted.has(k)) {
        beforeRootSet.set(k, f);
      }
    }

    const afterRoots = [...afterRootSet.values()];
    const beforeRoots = [...beforeRootSet.values()];

    const hasAfterOverlayChanges = afterRoots.some((f) => {
      const k = normalizeFsPath(f);
      return afterOverlay.contents.has(k) || afterOverlay.deleted.has(k);
    });

    const beforeHost = createOverlayCompilerHost(
      compilerOptions,
      beforeOverlay,
      sharedLibCache,
      workspacePackages,
    );

    const beforeProgram = ts.createProgram({
      rootNames: beforeRoots,
      options: compilerOptions,
      host: beforeHost,
    });

    // Build afterProgram lazily so unchanged sibling consumer projects never pay for a second compilation.
    let cachedAfterProgram: ts.Program | undefined;
    const getAfterProgram = (): ts.Program => {
      if (!cachedAfterProgram) {
        const afterHost = createOverlayCompilerHost(
          compilerOptions,
          afterOverlay,
          sharedLibCache,
          workspacePackages,
        );
        cachedAfterProgram = ts.createProgram({
          rootNames: afterRoots,
          options: compilerOptions,
          host: afterHost,
        });
      }
      return cachedAfterProgram;
    };

    return {
      tsconfigPath,
      projectDir,
      packageName: readPackageName(projectDir, resolvedRoot),
      compilerOptions,
      rootNames: afterRoots,
      beforeProgram,
      get afterProgram(): ts.Program {
        return getAfterProgram();
      },
      hasAfterOverlayChanges,
      ownedFileKeys: ownedKeys,
    };
  };

  for (const [groupKey, group] of groups) {
    if (groupKey === STANDALONE_KEY) {
      diagnostics.push({
        type: "diagnostic",
        level: "info",
        message:
          "No tsconfig.json found for one or more changed files; using standalone TypeScript compiler defaults.",
      });
    } else if (group.tsconfigPath) {
      loadedTsconfigKeys.add(normalizeFsPath(group.tsconfigPath));
    }

    const ownedKeys = new Set<string>(group.fileAbsPaths.map(normalizeFsPath));
    const project = buildLoadedProject(
      group.tsconfigPath,
      group.parsed,
      group.fileAbsPaths,
      group.oldAbsPaths,
      ownedKeys,
    );

    targetProjects.push(project);
    allProjects.push(project);
    for (const key of ownedKeys) {
      fileToProject.set(key, project);
    }
  }

  let siblingsLoaded = false;
  const getAllProjects = (): LoadedProject[] => {
    if (!siblingsLoaded && options.caller_impact) {
      siblingsLoaded = true;
      const allTsconfigs = discoverAllWorkspaceTsconfigs(resolvedRoot);
      for (const cfgPath of allTsconfigs) {
        const cfgKey = normalizeFsPath(cfgPath);
        if (loadedTsconfigKeys.has(cfgKey)) {
          continue;
        }
        const parsed = getParsed(cfgPath);
        if (!parsed || parsed.fileNames.length === 0) {
          continue;
        }
        loadedTsconfigKeys.add(cfgKey);
        const siblingProject = buildLoadedProject(cfgPath, parsed, [], [], new Set());
        allProjects.push(siblingProject);
      }
    }
    return allProjects;
  };

  return {
    repoRoot: resolvedRoot,
    beforeOverlay,
    afterOverlay,
    targetProjects,
    fileToProject,
    getAllProjects,
    diagnostics,
  };
}
