package analysis

import (
	"fmt"
	"go/types"
	"os"
	"path/filepath"
	"reflect"
	"sort"
	"strconv"
	"strings"

	"golang.org/x/tools/go/analysis"
	"golang.org/x/tools/go/analysis/passes/copylock"
	"golang.org/x/tools/go/analysis/passes/loopclosure"
	"golang.org/x/tools/go/analysis/passes/lostcancel"
	"golang.org/x/tools/go/analysis/passes/nilness"
	"golang.org/x/tools/go/analysis/passes/printf"
	"golang.org/x/tools/go/packages"

	"github.com/jcucci/diffvet-go/internal/protocol"
	"github.com/jcucci/diffvet-go/internal/workspace"
)

type vetSpec struct {
	analyzer *analysis.Analyzer
	severity protocol.RuleSeverity
	hint     string
}

var targetVetAnalyzers = []vetSpec{
	{
		analyzer: copylock.Analyzer,
		severity: protocol.SeverityWarn,
		hint:     "Pass locks/sync primitives by pointer rather than by value to avoid copying mutex state.",
	},
	{
		analyzer: lostcancel.Analyzer,
		severity: protocol.SeverityWarn,
		hint:     "Always call `defer cancel()` on every return path after creating a cancellable context.",
	},
	{
		analyzer: loopclosure.Analyzer,
		severity: protocol.SeverityWarn,
		hint:     "Pass loop variables as explicit closure parameters or shadow them inside the loop body to avoid capturing the mutating iterator variable.",
	},
	{
		analyzer: nilness.Analyzer,
		severity: protocol.SeverityError,
		hint:     "Guard against nil before dereferencing or remove redundant nil checks flagged by SSA nilness analysis.",
	},
	{
		analyzer: printf.Analyzer,
		severity: protocol.SeverityWarn,
		hint:     "Fix the format string verbs and argument types/counts to match.",
	},
}

type actionKey struct {
	pkg      *packages.Package
	analyzer *analysis.Analyzer
}

type objFactKey struct {
	analyzer *analysis.Analyzer
	obj      types.Object
	factType reflect.Type
}

type pkgFactKey struct {
	analyzer *analysis.Analyzer
	pkg      *types.Package
	factType reflect.Type
}

type analysisRunner struct {
	overlay  map[string][]byte
	results  map[actionKey]any
	ran      map[actionKey]bool
	failed   map[actionKey]bool
	objFacts map[objFactKey]analysis.Fact
	pkgFacts map[pkgFactKey]analysis.Fact
	diags    map[actionKey][]analysis.Diagnostic
	notices  []protocol.SidecarDiagnostic
}

func newAnalysisRunner(overlay map[string][]byte) *analysisRunner {
	return &analysisRunner{
		overlay:  overlay,
		results:  make(map[actionKey]any),
		ran:      make(map[actionKey]bool),
		failed:   make(map[actionKey]bool),
		objFacts: make(map[objFactKey]analysis.Fact),
		pkgFacts: make(map[pkgFactKey]analysis.Fact),
		diags:    make(map[actionKey][]analysis.Diagnostic),
	}
}

func (r *analysisRunner) run(pkg *packages.Package, a *analysis.Analyzer) (any, bool) {
	if pkg == nil || a == nil || pkg.Types == nil || pkg.TypesInfo == nil || len(pkg.Syntax) == 0 {
		return nil, false
	}

	key := actionKey{pkg: pkg, analyzer: a}
	if r.ran[key] {
		return r.results[key], !r.failed[key]
	}
	r.ran[key] = true

	if pkg.IllTyped && !a.RunDespiteErrors {
		r.failed[key] = true
		return nil, false
	}

	// Run on direct imported workspace packages first when the analyzer uses facts.
	if len(a.FactTypes) > 0 && len(pkg.Imports) > 0 {
		impPaths := make([]string, 0, len(pkg.Imports))
		for p := range pkg.Imports {
			impPaths = append(impPaths, p)
		}
		sort.Strings(impPaths)
		for _, impPath := range impPaths {
			imp := pkg.Imports[impPath]
			if imp != nil && len(imp.Syntax) > 0 && imp.Types != nil && imp.TypesInfo != nil {
				r.run(imp, a)
			}
		}
	}

	// Run prerequisite analyzers on the same package.
	resultOf := make(map[*analysis.Analyzer]any, len(a.Requires))
	for _, req := range a.Requires {
		res, ok := r.run(pkg, req)
		if !ok {
			r.failed[key] = true
			return nil, false
		}
		resultOf[req] = res
	}

	var mod *analysis.Module
	if pkg.Module != nil {
		mod = &analysis.Module{
			Path:      pkg.Module.Path,
			Version:   pkg.Module.Version,
			GoVersion: pkg.Module.GoVersion,
		}
	}

	visiblePkgs := transitiveImportSet(pkg.Types)
	var reported []analysis.Diagnostic
	pass := &analysis.Pass{
		Analyzer:     a,
		Fset:         pkg.Fset,
		Files:        pkg.Syntax,
		OtherFiles:   pkg.OtherFiles,
		IgnoredFiles: pkg.IgnoredFiles,
		Pkg:          pkg.Types,
		TypesInfo:    pkg.TypesInfo,
		TypesSizes:   pkg.TypesSizes,
		TypeErrors:   pkg.TypeErrors,
		Module:       mod,
		ResultOf:     resultOf,
		Report: func(d analysis.Diagnostic) {
			reported = append(reported, d)
		},
		ReadFile: func(filename string) ([]byte, error) {
			clean := filepath.Clean(filename)
			if data, ok := r.overlay[clean]; ok {
				return data, nil
			}
			return os.ReadFile(clean)
		},
		ImportObjectFact: func(obj types.Object, ptr analysis.Fact) bool {
			if obj == nil || ptr == nil {
				return false
			}
			fk := objFactKey{analyzer: a, obj: obj, factType: reflect.TypeOf(ptr)}
			if fact, ok := r.objFacts[fk]; ok {
				reflect.ValueOf(ptr).Elem().Set(reflect.ValueOf(fact).Elem())
				return true
			}
			return false
		},
		ExportObjectFact: func(obj types.Object, fact analysis.Fact) {
			if obj == nil || fact == nil {
				return
			}
			fk := objFactKey{analyzer: a, obj: obj, factType: reflect.TypeOf(fact)}
			r.objFacts[fk] = fact
		},
		ImportPackageFact: func(p *types.Package, ptr analysis.Fact) bool {
			if p == nil || ptr == nil {
				return false
			}
			fk := pkgFactKey{analyzer: a, pkg: p, factType: reflect.TypeOf(ptr)}
			if fact, ok := r.pkgFacts[fk]; ok {
				reflect.ValueOf(ptr).Elem().Set(reflect.ValueOf(fact).Elem())
				return true
			}
			return false
		},
		ExportPackageFact: func(fact analysis.Fact) {
			if fact == nil {
				return
			}
			fk := pkgFactKey{analyzer: a, pkg: pkg.Types, factType: reflect.TypeOf(fact)}
			r.pkgFacts[fk] = fact
		},
		AllObjectFacts: func() []analysis.ObjectFact {
			var out []analysis.ObjectFact
			for fk, fact := range r.objFacts {
				if fk.analyzer == a && fk.obj != nil && visiblePkgs[fk.obj.Pkg()] {
					out = append(out, analysis.ObjectFact{Object: fk.obj, Fact: fact})
				}
			}
			return out
		},
		AllPackageFacts: func() []analysis.PackageFact {
			var out []analysis.PackageFact
			for fk, fact := range r.pkgFacts {
				if fk.analyzer == a && visiblePkgs[fk.pkg] {
					out = append(out, analysis.PackageFact{Package: fk.pkg, Fact: fact})
				}
			}
			return out
		},
	}

	var res any
	var runErr error
	func() {
		defer func() {
			if rec := recover(); rec != nil {
				runErr = fmt.Errorf("panic in %s: %v", a.Name, rec)
			}
		}()
		res, runErr = a.Run(pass)
	}()

	if runErr != nil {
		r.failed[key] = true
		r.notices = append(r.notices, protocol.NewDiagnostic(
			protocol.DiagnosticWarn,
			fmt.Sprintf("go/analysis pass %s skipped on %s: %v", a.Name, pkg.PkgPath, runErr),
		))
		return nil, false
	}

	r.results[key] = res
	r.diags[key] = reported
	return res, true
}

// runVetAndTypecheckPass executes targeted golang.org/x/tools/go/analysis passes
// (copylocks, lostcancel, loopclosure, nilness, printf) and surfaces compiler
// parse/type-checker errors strictly anchored to changed hunks.
func runVetAndTypecheckPass(
	ws *workspace.Workspace,
	modSnap *workspace.ModuleSnapshot,
	modFiles []*workspace.LoadedFile,
	hunkScoped bool,
	rulePrefix string,
) ([]protocol.SidecarFinding, []protocol.SidecarDiagnostic) {
	if modSnap == nil || len(modFiles) == 0 {
		return nil, nil
	}

	fileByAbs := make(map[string]*workspace.LoadedFile, len(modFiles))
	pkgSet := make(map[*packages.Package]struct{})
	var targetPkgs []*packages.Package

	for _, lf := range modFiles {
		if lf.Request.Status == protocol.StatusDeleted {
			continue
		}
		cleanAbs := filepath.Clean(lf.AbsPath)
		fileByAbs[cleanAbs] = lf
		if evalAbs, err := filepath.EvalSymlinks(cleanAbs); err == nil {
			fileByAbs[evalAbs] = lf
		}
		if lf.AfterPkg != nil {
			if _, ok := pkgSet[lf.AfterPkg]; !ok {
				pkgSet[lf.AfterPkg] = struct{}{}
				targetPkgs = append(targetPkgs, lf.AfterPkg)
			}
		}
	}

	var findings []protocol.SidecarFinding
	var notices []protocol.SidecarDiagnostic

	// 1. Hunk-scoped compiler / type-checker errors (`go.typecheck`).
	for _, pkg := range targetPkgs {
		for _, pkgErr := range pkg.Errors {
			if pkgErr.Kind != packages.TypeError && pkgErr.Kind != packages.ParseError {
				continue
			}
			errFile, line, ok := parsePackageErrorPos(pkgErr.Pos, modSnap.Root)
			if !ok {
				continue
			}
			lf := lookupLoadedFile(fileByAbs, errFile)
			if lf == nil {
				continue
			}
			if hunkScoped && !lf.Hunks.OverlapsNewHunk(line, line) {
				continue
			}
			msg := strings.TrimSpace(pkgErr.Msg)
			if msg == "" {
				msg = strings.TrimSpace(pkgErr.Error())
			}
			findings = append(findings, protocol.SidecarFinding{
				Type:            "finding",
				RuleID:          protocol.FormatRuleID(rulePrefix, "typecheck"),
				Severity:        protocol.SeverityError,
				Path:            lf.RelPath,
				LineStart:       line,
				LineEnd:         line,
				Title:           msg,
				Explanation:     fmt.Sprintf("Go compiler %s diagnostic: %s", kindLabel(pkgErr.Kind), msg),
				RemediationHint: "Resolve the Go compiler/type-checker error before merging.",
				HunkID:          lf.Hunks.FindHunkIDForNewSpan(line, line),
				Category:        protocol.CategoryReliability,
			})
		}
	}

	// 2. Targeted golang.org/x/tools/go/analysis passes.
	runner := newAnalysisRunner(modSnap.AfterOverlay)
	for _, pkg := range targetPkgs {
		for _, spec := range targetVetAnalyzers {
			_, ok := runner.run(pkg, spec.analyzer)
			if !ok {
				continue
			}
			diags := runner.diags[actionKey{pkg: pkg, analyzer: spec.analyzer}]
			for _, d := range diags {
				if pkg.Fset == nil || !d.Pos.IsValid() {
					continue
				}
				startPos := pkg.Fset.Position(d.Pos)
				if !startPos.IsValid() || startPos.Filename == "" || startPos.Line <= 0 {
					continue
				}
				lf := lookupLoadedFile(fileByAbs, startPos.Filename)
				if lf == nil {
					continue
				}
				lineStart := uint32(startPos.Line)
				lineEnd := lineStart
				if d.End.IsValid() {
					endPos := pkg.Fset.Position(d.End)
					if endPos.IsValid() && endPos.Filename == startPos.Filename && endPos.Line >= startPos.Line {
						lineEnd = uint32(endPos.Line)
					}
				}
				if hunkScoped && !lf.Hunks.OverlapsNewHunk(lineStart, lineEnd) {
					continue
				}
				msg := strings.TrimSpace(d.Message)
				findings = append(findings, protocol.SidecarFinding{
					Type:            "finding",
					RuleID:          protocol.FormatRuleID(rulePrefix, spec.analyzer.Name),
					Severity:        spec.severity,
					Path:            lf.RelPath,
					LineStart:       lineStart,
					LineEnd:         lineEnd,
					Title:           msg,
					Explanation:     fmt.Sprintf("Go static analyzer `%s` reported: %s", spec.analyzer.Name, msg),
					RemediationHint: spec.hint,
					HunkID:          lf.Hunks.FindHunkIDForNewSpan(lineStart, lineEnd),
					Category:        protocol.CategoryReliability,
				})
			}
		}
	}
	notices = append(notices, runner.notices...)

	// Suppress duplicate compiler parse/type warnings for untouched files.
	_ = ws
	return findings, notices
}

func kindLabel(k packages.ErrorKind) string {
	switch k {
	case packages.ParseError:
		return "parse"
	case packages.TypeError:
		return "typecheck"
	default:
		return "compiler"
	}
}

// parsePackageErrorPos parses `file.go:line:col` or `file.go:line` into (absPath, line, ok).
func parsePackageErrorPos(pos string, baseDir string) (string, uint32, bool) {
	pos = strings.TrimSpace(pos)
	if pos == "" || pos == "-" {
		return "", 0, false
	}

	// Strip trailing :col if the last two segments are numeric.
	lastColon := strings.LastIndexByte(pos, ':')
	if lastColon <= 0 {
		return "", 0, false
	}
	lastPart := pos[lastColon+1:]
	n1, err := strconv.Atoi(lastPart)
	if err != nil || n1 <= 0 {
		return "", 0, false
	}

	prefix := pos[:lastColon]
	line := n1
	if prevColon := strings.LastIndexByte(prefix, ':'); prevColon > 0 {
		if n2, err2 := strconv.Atoi(prefix[prevColon+1:]); err2 == nil && n2 > 0 {
			line = n2
			prefix = prefix[:prevColon]
		}
	}

	filePath := prefix
	if !filepath.IsAbs(filePath) {
		filePath = filepath.Join(baseDir, filePath)
	}
	return filepath.Clean(filePath), uint32(line), true
}

func lookupLoadedFile(fileByAbs map[string]*workspace.LoadedFile, path string) *workspace.LoadedFile {
	clean := filepath.Clean(path)
	if lf, ok := fileByAbs[clean]; ok {
		return lf
	}
	if eval, err := filepath.EvalSymlinks(clean); err == nil {
		if lf, ok := fileByAbs[eval]; ok {
			return lf
		}
	}
	return nil
}

// transitiveImportSet returns the set containing root and all its transitive imports.
func transitiveImportSet(root *types.Package) map[*types.Package]bool {
	seen := make(map[*types.Package]bool)
	var walk func(p *types.Package)
	walk = func(p *types.Package) {
		if p == nil || seen[p] {
			return
		}
		seen[p] = true
		for _, imp := range p.Imports() {
			walk(imp)
		}
	}
	walk(root)
	return seen
}
