// Package workspace loads Go packages via go/packages with in-memory before/after
// overlays so staged, commit-range, and checkpoint diffs analyze without touching disk.
package workspace

import (
	"bufio"
	"fmt"
	"go/ast"
	"go/parser"
	"go/token"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"

	"golang.org/x/tools/go/packages"

	"github.com/jcucci/diffvet-go/internal/protocol"
)

const loadMode = packages.NeedName |
	packages.NeedFiles |
	packages.NeedCompiledGoFiles |
	packages.NeedImports |
	packages.NeedDeps |
	packages.NeedTypes |
	packages.NeedSyntax |
	packages.NeedTypesInfo |
	packages.NeedTypesSizes |
	packages.NeedModule

// LoadedFile pairs a changed file request with its resolved paths and parsed ASTs/packages.
type LoadedFile struct {
	Request       protocol.AnalyzeFileRequest
	RelPath       string
	AbsPath       string
	BeforeAbsPath string
	Hunks         *protocol.HunkSpanIndex

	AfterPkg   *packages.Package
	AfterAST   *ast.File
	BeforePkg  *packages.Package
	BeforeAST  *ast.File
	ModuleRoot string
}

// ModuleSnapshot holds loaded before/after packages for one Go module (or standalone dir).
type ModuleSnapshot struct {
	Root           string
	HasGoMod       bool
	AfterPackages  []*packages.Package
	BeforePackages []*packages.Package
	AfterOverlay   map[string][]byte
	BeforeOverlay  map[string][]byte
}

// Workspace contains all loaded Go modules, changed file mappings, and non-fatal diagnostics.
type Workspace struct {
	RepoRoot    string
	Modules     []*ModuleSnapshot
	Files       []*LoadedFile
	Diagnostics []protocol.SidecarDiagnostic
}

// Load resolves enclosing Go module roots for the changed Go files and loads
// before/after package graphs purely in memory via packages.Config.Overlay.
func Load(
	repoRoot string,
	files []protocol.AnalyzeFileRequest,
	opts protocol.AnalyzerOptions,
) *Workspace {
	ws := &Workspace{}
	absRoot, err := filepath.Abs(repoRoot)
	if err != nil {
		ws.Diagnostics = append(ws.Diagnostics, protocol.NewDiagnostic(
			protocol.DiagnosticWarn,
			fmt.Sprintf("Failed to resolve repo_root %q: %v", repoRoot, err),
		))
		return ws
	}
	if evalRoot, err := filepath.EvalSymlinks(absRoot); err == nil {
		absRoot = evalRoot
	}
	ws.RepoRoot = absRoot

	type filePrep struct {
		req           protocol.AnalyzeFileRequest
		relPath       string
		absPath       string
		beforeAbsPath string
		modRoot       string
		hasGoMod      bool
	}

	grouped := make(map[string][]filePrep)
	hasGoModByRoot := make(map[string]bool)
	var groupOrder []string

	for _, f := range files {
		if f.Status == protocol.StatusBinary || !protocol.IsGoFile(f.Path) {
			continue
		}
		absPath, ok := protocol.ResolveRepoPath(absRoot, f.Path)
		if !ok {
			ws.Diagnostics = append(ws.Diagnostics, protocol.NewDiagnostic(
				protocol.DiagnosticWarn,
				fmt.Sprintf("Skipping unsafe path outside repo_root: %q", f.Path),
			))
			continue
		}
		beforeAbsPath := absPath
		if f.OldPath != nil && *f.OldPath != "" {
			if resolvedOld, ok := protocol.ResolveRepoPath(absRoot, *f.OldPath); ok {
				beforeAbsPath = resolvedOld
			}
		}

		modRoot, hasGoMod := findModuleRoot(filepath.Dir(absPath), absRoot)
		if !hasGoMod && beforeAbsPath != absPath {
			if oldRoot, ok := findModuleRoot(filepath.Dir(beforeAbsPath), absRoot); ok {
				modRoot, hasGoMod = oldRoot, true
			}
		}
		if !hasGoMod {
			modRoot = filepath.Dir(absPath)
		}

		if _, exists := grouped[modRoot]; !exists {
			groupOrder = append(groupOrder, modRoot)
			hasGoModByRoot[modRoot] = hasGoMod
		}
		grouped[modRoot] = append(grouped[modRoot], filePrep{
			req:           f,
			relPath:       protocol.NormalizeRelPath(f.Path),
			absPath:       filepath.Clean(absPath),
			beforeAbsPath: filepath.Clean(beforeAbsPath),
			modRoot:       modRoot,
			hasGoMod:      hasGoMod,
		})
	}

	sort.Strings(groupOrder)
	hasRepoGoWork := hasFileInTree(absRoot, "go.work")

	for _, modRoot := range groupOrder {
		preps := grouped[modRoot]
		hasGoMod := hasGoModByRoot[modRoot]

		if !hasGoMod {
			relDir := modRoot
			if r, ok := protocol.ToRepoRelativePath(absRoot, modRoot); ok {
				relDir = r
			}
			ws.Diagnostics = append(ws.Diagnostics, protocol.NewDiagnostic(
				protocol.DiagnosticWarn,
				fmt.Sprintf("No go.mod found for %s; falling back to directory-scoped Go loading (cross-package resolution may be limited).", relDir),
			))
		}

		afterOverlay := make(map[string][]byte)
		beforeOverlay := make(map[string][]byte)
		needBefore := false
		hasTestChange := false

		for _, p := range preps {
			if protocol.IsTestGoFile(p.relPath) {
				hasTestChange = true
			}

			// Build afterOverlay.
			switch p.req.Status {
			case protocol.StatusDeleted:
				if fileExists(p.absPath) {
					if stub := buildEmptyPackageStub(p.req.BeforeContent, p.absPath); stub != "" {
						afterOverlay[p.absPath] = []byte(stub)
					}
				}
			default:
				if p.req.AfterContent != nil {
					afterOverlay[p.absPath] = []byte(*p.req.AfterContent)
				}
				if p.req.Status == protocol.StatusRenamed && p.beforeAbsPath != p.absPath && fileExists(p.beforeAbsPath) {
					if stub := buildEmptyPackageStub(p.req.BeforeContent, p.beforeAbsPath); stub != "" {
						afterOverlay[p.beforeAbsPath] = []byte(stub)
					}
				}
			}

			// Build beforeOverlay.
			switch p.req.Status {
			case protocol.StatusAdded:
				if fileExists(p.absPath) {
					if stub := buildEmptyPackageStub(p.req.AfterContent, p.absPath); stub != "" {
						beforeOverlay[p.absPath] = []byte(stub)
					}
				}
			default:
				needBefore = true
				if p.req.BeforeContent != nil {
					beforeOverlay[p.beforeAbsPath] = []byte(*p.req.BeforeContent)
				}
				if p.req.Status == protocol.StatusRenamed && p.beforeAbsPath != p.absPath && fileExists(p.absPath) {
					if stub := buildEmptyPackageStub(p.req.AfterContent, p.absPath); stub != "" {
						beforeOverlay[p.absPath] = []byte(stub)
					}
				}
			}
		}

		snap := &ModuleSnapshot{
			Root:          modRoot,
			HasGoMod:      hasGoMod,
			AfterOverlay:  afterOverlay,
			BeforeOverlay: beforeOverlay,
		}

		loadTests := opts.IncludeTests || hasTestChange
		patterns := []string{"./..."}
		if !hasGoMod {
			patterns = []string{"."}
		}

		if needBefore {
			var (
				afterPkgs, beforePkgs   []*packages.Package
				afterDiags, beforeDiags []protocol.SidecarDiagnostic
				wg                      sync.WaitGroup
			)
			wg.Add(2)
			go func() {
				defer wg.Done()
				afterPkgs, afterDiags = loadPackages(modRoot, patterns, afterOverlay, loadTests, hasRepoGoWork, opts.BuildTags, "after")
			}()
			go func() {
				defer wg.Done()
				beforePkgs, beforeDiags = loadPackages(modRoot, patterns, beforeOverlay, loadTests, hasRepoGoWork, opts.BuildTags, "before")
			}()
			wg.Wait()
			snap.AfterPackages = afterPkgs
			snap.BeforePackages = beforePkgs
			ws.Diagnostics = append(ws.Diagnostics, afterDiags...)
			ws.Diagnostics = append(ws.Diagnostics, beforeDiags...)
		} else {
			afterPkgs, afterDiags := loadPackages(modRoot, patterns, afterOverlay, loadTests, hasRepoGoWork, opts.BuildTags, "after")
			snap.AfterPackages = afterPkgs
			ws.Diagnostics = append(ws.Diagnostics, afterDiags...)
		}

		ws.Modules = append(ws.Modules, snap)

		for _, p := range preps {
			lf := &LoadedFile{
				Request:       p.req,
				RelPath:       p.relPath,
				AbsPath:       p.absPath,
				BeforeAbsPath: p.beforeAbsPath,
				Hunks:         protocol.NewHunkSpanIndex(p.req.Hunks),
				ModuleRoot:    modRoot,
			}

			if p.req.Status != protocol.StatusDeleted {
				lf.AfterPkg, lf.AfterAST = findPackageAndAST(snap.AfterPackages, p.absPath)
			}
			if needBefore && p.req.Status != protocol.StatusAdded {
				lf.BeforePkg, lf.BeforeAST = findPackageAndAST(snap.BeforePackages, p.beforeAbsPath)
			}

			ws.Files = append(ws.Files, lf)
		}
	}

	return ws
}

func loadPackages(
	dir string,
	patterns []string,
	overlay map[string][]byte,
	tests bool,
	hasRepoGoWork bool,
	buildTags []string,
	phase string,
) ([]*packages.Package, []protocol.SidecarDiagnostic) {
	var diags []protocol.SidecarDiagnostic

	env := append([]string(nil), os.Environ()...)
	if !hasRepoGoWork {
		env = append(env, "GOWORK=off")
	}

	var buildFlags []string
	if len(buildTags) > 0 {
		buildFlags = append(buildFlags, "-tags="+strings.Join(buildTags, ","))
	}

	cfg := &packages.Config{
		Mode:       loadMode,
		Dir:        dir,
		Env:        env,
		BuildFlags: buildFlags,
		Overlay:    overlay,
		Tests:      tests,
		Fset:       token.NewFileSet(),
		ParseFile: func(fset *token.FileSet, filename string, src []byte) (*ast.File, error) {
			return parser.ParseFile(fset, filename, src, parser.ParseComments)
		},
	}

	pkgs, err := packages.Load(cfg, patterns...)
	if err != nil {
		diags = append(diags, protocol.NewDiagnostic(
			protocol.DiagnosticWarn,
			fmt.Sprintf("go/packages failed to load %s snapshot in %s: %v", phase, dir, err),
		))
		return nil, diags
	}

	filtered := make([]*packages.Package, 0, len(pkgs))
	seenListErr := make(map[string]struct{})
	for _, pkg := range pkgs {
		if isSyntheticTestMain(pkg) {
			continue
		}
		for _, pkgErr := range pkg.Errors {
			if pkgErr.Kind == packages.ListError || pkgErr.Kind == packages.UnknownError {
				msg := strings.TrimSpace(pkgErr.Error())
				if msg != "" {
					if _, dup := seenListErr[msg]; !dup {
						seenListErr[msg] = struct{}{}
						diags = append(diags, protocol.NewDiagnostic(
							protocol.DiagnosticWarn,
							fmt.Sprintf("go/packages (%s): %s", phase, msg),
						))
					}
				}
			}
		}
		filtered = append(filtered, pkg)
	}

	return filtered, diags
}

// isSyntheticTestMain identifies the synthetic `foo.test` main package generated by `go list -test`.
func isSyntheticTestMain(pkg *packages.Package) bool {
	if pkg == nil {
		return true
	}
	if pkg.Name == "main" && strings.HasSuffix(pkg.ID, ".test") {
		return true
	}
	return false
}

// IsTestVariant reports whether pkg is a test-augmented copy of a normal package (e.g. `mod/pkg [mod/pkg.test]`).
func IsTestVariant(pkg *packages.Package) bool {
	if pkg == nil {
		return false
	}
	return strings.Contains(pkg.ID, ".test]")
}

// findPackageAndAST locates the canonical package and parsed *ast.File for absPath.
// For non-test files it strongly prefers the primary (non-test-variant) package.
func findPackageAndAST(pkgs []*packages.Package, absPath string) (*packages.Package, *ast.File) {
	cleanTarget := filepath.Clean(absPath)
	isTestFile := protocol.IsTestGoFile(cleanTarget)

	var fallbackPkg *packages.Package
	var fallbackFile *ast.File

	for _, pkg := range pkgs {
		if pkg == nil || pkg.Fset == nil {
			continue
		}
		for _, f := range pkg.Syntax {
			if f == nil {
				continue
			}
			tf := pkg.Fset.File(f.FileStart)
			if tf == nil {
				continue
			}
			if !samePath(tf.Name(), cleanTarget) {
				continue
			}
			if !isTestFile && IsTestVariant(pkg) {
				if fallbackPkg == nil {
					fallbackPkg, fallbackFile = pkg, f
				}
				continue
			}
			return pkg, f
		}
	}

	return fallbackPkg, fallbackFile
}

func samePath(a, b string) bool {
	ca, cb := filepath.Clean(a), filepath.Clean(b)
	if ca == cb {
		return true
	}
	if ea, err := filepath.EvalSymlinks(ca); err == nil {
		ca = ea
	}
	if eb, err := filepath.EvalSymlinks(cb); err == nil {
		cb = eb
	}
	return ca == cb
}

func findModuleRoot(startDir, repoRoot string) (string, bool) {
	dir := filepath.Clean(startDir)
	root := filepath.Clean(repoRoot)

	// Walk upward while still inside (or equal to) repoRoot.
	for {
		if fileExists(filepath.Join(dir, "go.mod")) {
			return dir, true
		}
		if dir == root {
			break
		}
		parent := filepath.Dir(dir)
		if parent == dir {
			break
		}
		rel, err := filepath.Rel(root, parent)
		if err != nil || rel == ".." || strings.HasPrefix(rel, ".."+string(filepath.Separator)) {
			break
		}
		dir = parent
	}
	return "", false
}

func hasFileInTree(root, filename string) bool {
	return fileExists(filepath.Join(root, filename))
}

func fileExists(p string) bool {
	info, err := os.Stat(p)
	return err == nil && !info.IsDir()
}

// buildEmptyPackageStub produces a declaration-free Go file stub preserving any
// leading `//go:build` / `// +build` constraints so overlay stubs never trigger
// build-tag package conflicts in multi-platform directories.
func buildEmptyPackageStub(content *string, absPath string) string {
	var src string
	if content != nil {
		src = *content
	} else if data, err := os.ReadFile(absPath); err == nil {
		src = string(data)
	}
	if src == "" {
		return ""
	}

	fset := token.NewFileSet()
	f, err := parser.ParseFile(fset, absPath, src, parser.PackageClauseOnly)
	if err != nil || f.Name == nil || f.Name.Name == "" {
		return ""
	}

	var b strings.Builder
	scanner := bufio.NewScanner(strings.NewReader(src))
	hasBuildTag := false
	for scanner.Scan() {
		line := scanner.Text()
		trimmed := strings.TrimSpace(line)
		if strings.HasPrefix(trimmed, "package ") {
			break
		}
		if strings.HasPrefix(trimmed, "//go:build ") || strings.HasPrefix(trimmed, "// +build ") || strings.HasPrefix(trimmed, "//+build ") {
			b.WriteString(trimmed)
			b.WriteByte('\n')
			hasBuildTag = true
		}
	}
	if hasBuildTag {
		b.WriteByte('\n')
	}
	b.WriteString("package ")
	b.WriteString(f.Name.Name)
	b.WriteByte('\n')
	return b.String()
}
