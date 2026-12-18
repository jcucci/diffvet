package analysis

import (
	"fmt"
	"go/ast"
	"go/token"
	"go/types"
	"strings"

	"golang.org/x/tools/go/packages"

	"github.com/jcucci/diffvet-go/internal/protocol"
	"github.com/jcucci/diffvet-go/internal/workspace"
)

// runUnusedSymbolPass flags newly added unexported package-level functions, methods,
// variables, constants, and struct fields that have zero references across the package.
func runUnusedSymbolPass(
	lf *workspace.LoadedFile,
	modSnap *workspace.ModuleSnapshot,
	hunkScoped bool,
	rulePrefix string,
) []protocol.SidecarFinding {
	if lf == nil || lf.AfterPkg == nil || lf.AfterAST == nil || lf.AfterPkg.TypesInfo == nil || lf.AfterPkg.Fset == nil {
		return nil
	}
	// Avoid false unused-symbol reports when the package does not type-check cleanly.
	if lf.AfterPkg.IllTyped {
		return nil
	}

	pkg := lf.AfterPkg
	fset := pkg.Fset

	// Gather all packages sharing this package path (including internal [pkg.test] variants)
	// so unexported helpers referenced only from internal tests are never flagged as unused.
	samePkgVariants := collectSamePackageVariants(modSnap, pkg)
	usedKeys, usedObjects, ifaceMethodNames := collectPackageUsageIndex(samePkgVariants)

	var findings []protocol.SidecarFinding

	for _, decl := range lf.AfterAST.Decls {
		switch d := decl.(type) {
		case *ast.FuncDecl:
			if d.Name == nil {
				continue
			}
			name := d.Name.Name
			if name == "_" || ast.IsExported(name) {
				continue
			}
			if d.Recv == nil && (name == "main" || name == "init") {
				continue
			}
			if hasDirectiveComment(d.Doc, "//go:linkname") || hasDirectiveComment(d.Doc, "//export ") {
				continue
			}

			lineStart := posLine(fset, d.Name.Pos())
			lineEnd := posLine(fset, d.Name.End())
			if hunkScoped && !lf.Hunks.OverlapsStrictlyAddedLines(lineStart, lineEnd) {
				continue
			}

			obj := pkg.TypesInfo.Defs[d.Name]
			if obj == nil {
				continue
			}
			if d.Recv != nil && ifaceMethodNames[name] {
				continue
			}
			if isObjectReferenced(obj, "", usedKeys, usedObjects) {
				continue
			}

			kind := "function"
			sym := qualifySymbol(pkg.PkgPath, name)
			if d.Recv != nil {
				kind = "method"
				if fn, ok := obj.(*types.Func); ok {
					if recv := calleeRecvTypeName(fn); recv != "" {
						sym = qualifySymbol(pkg.PkgPath, recv+"."+name)
					}
				}
			}

			findings = append(findings, protocol.SidecarFinding{
				Type:            "finding",
				RuleID:          protocol.FormatRuleID(rulePrefix, "unused-symbol"),
				Severity:        protocol.SeverityInfo,
				Path:            lf.RelPath,
				LineStart:       lineStart,
				LineEnd:         lineEnd,
				Title:           fmt.Sprintf("Unused unexported %s `%s`", kind, name),
				Explanation:     fmt.Sprintf("Newly added unexported %s `%s` has zero references across package `%s`.", kind, sym, pkg.Name),
				RemediationHint: fmt.Sprintf("Remove unused %s `%s` or wire it into the intended call path.", kind, name),
				HunkID:          lf.Hunks.FindHunkIDForNewSpan(lineStart, lineEnd),
				Category:        protocol.CategoryMaintainability,
				Symbol:          sym,
			})

		case *ast.GenDecl:
			switch d.Tok {
			case token.VAR, token.CONST:
				kind := "variable"
				if d.Tok == token.CONST {
					kind = "constant"
				}
				for _, spec := range d.Specs {
					vs, ok := spec.(*ast.ValueSpec)
					if !ok {
						continue
					}
					for _, ident := range vs.Names {
						if ident == nil || ident.Name == "_" || ast.IsExported(ident.Name) {
							continue
						}
						lineStart := posLine(fset, ident.Pos())
						lineEnd := posLine(fset, ident.End())
						if hunkScoped && !lf.Hunks.OverlapsStrictlyAddedLines(lineStart, lineEnd) {
							continue
						}
						obj := pkg.TypesInfo.Defs[ident]
						if obj == nil {
							continue
						}
						if isObjectReferenced(obj, "", usedKeys, usedObjects) {
							continue
						}
						sym := qualifySymbol(pkg.PkgPath, ident.Name)
						findings = append(findings, protocol.SidecarFinding{
							Type:            "finding",
							RuleID:          protocol.FormatRuleID(rulePrefix, "unused-symbol"),
							Severity:        protocol.SeverityInfo,
							Path:            lf.RelPath,
							LineStart:       lineStart,
							LineEnd:         lineEnd,
							Title:           fmt.Sprintf("Unused unexported %s `%s`", kind, ident.Name),
							Explanation:     fmt.Sprintf("Newly added unexported package %s `%s` has zero references across package `%s`.", kind, sym, pkg.Name),
							RemediationHint: fmt.Sprintf("Remove dead %s `%s` left behind by the refactor or reference it where needed.", kind, ident.Name),
							HunkID:          lf.Hunks.FindHunkIDForNewSpan(lineStart, lineEnd),
							Category:        protocol.CategoryMaintainability,
							Symbol:          sym,
						})
					}
				}

			case token.TYPE:
				for _, spec := range d.Specs {
					ts, ok := spec.(*ast.TypeSpec)
					if !ok || ts.Name == nil {
						continue
					}
					st, ok := ts.Type.(*ast.StructType)
					if !ok || st.Fields == nil {
						continue
					}
					structName := ts.Name.Name
					for _, field := range st.Fields.List {
						// Skip embedded/anonymous fields.
						if len(field.Names) == 0 {
							continue
						}
						for _, ident := range field.Names {
							if ident == nil || ident.Name == "_" || ast.IsExported(ident.Name) {
								continue
							}
							if ident.Name == "noCopy" {
								continue
							}
							lineStart := posLine(fset, ident.Pos())
							lineEnd := posLine(fset, ident.End())
							if hunkScoped && !lf.Hunks.OverlapsStrictlyAddedLines(lineStart, lineEnd) {
								continue
							}
							obj := pkg.TypesInfo.Defs[ident]
							if obj == nil {
								continue
							}
							if isZeroSizeMarkerField(obj.Type()) {
								continue
							}
							fieldKey := exactFieldKey(pkg.PkgPath, structName, ident.Name)
							if isObjectReferenced(obj, fieldKey, usedKeys, usedObjects) {
								continue
							}
							sym := qualifySymbol(pkg.PkgPath, structName+"."+ident.Name)
							findings = append(findings, protocol.SidecarFinding{
								Type:            "finding",
								RuleID:          protocol.FormatRuleID(rulePrefix, "unused-symbol"),
								Severity:        protocol.SeverityInfo,
								Path:            lf.RelPath,
								LineStart:       lineStart,
								LineEnd:         lineEnd,
								Title:           fmt.Sprintf("Unused unexported struct field `%s.%s`", structName, ident.Name),
								Explanation:     fmt.Sprintf("Newly added unexported field `%s` is never read or written anywhere in package `%s`.", sym, pkg.Name),
								RemediationHint: fmt.Sprintf("Remove unused field `%s.%s` or wire it into the struct's methods.", structName, ident.Name),
								HunkID:          lf.Hunks.FindHunkIDForNewSpan(lineStart, lineEnd),
								Category:        protocol.CategoryMaintainability,
								Symbol:          sym,
							})
						}
					}
				}
			}
		}
	}

	return findings
}

func collectSamePackageVariants(modSnap *workspace.ModuleSnapshot, target *packages.Package) []*packages.Package {
	if modSnap == nil {
		return []*packages.Package{target}
	}
	var out []*packages.Package
	seen := make(map[*packages.Package]struct{})
	add := func(p *packages.Package) {
		if p == nil || p.TypesInfo == nil {
			return
		}
		if _, ok := seen[p]; !ok {
			seen[p] = struct{}{}
			out = append(out, p)
		}
	}
	add(target)
	for _, p := range modSnap.AfterPackages {
		if p == nil || p.TypesInfo == nil {
			continue
		}
		if p.PkgPath == target.PkgPath && p.Name == target.Name {
			add(p)
		}
	}
	return out
}

func collectPackageUsageIndex(pkgs []*packages.Package) (map[string]struct{}, map[types.Object]struct{}, map[string]bool) {
	usedKeys := make(map[string]struct{})
	usedObjects := make(map[types.Object]struct{})
	ifaceMethodNames := make(map[string]bool)

	for _, pkg := range pkgs {
		if pkg == nil || pkg.TypesInfo == nil {
			continue
		}
		// Record all direct identifier uses.
		for _, obj := range pkg.TypesInfo.Uses {
			if obj == nil {
				continue
			}
			usedObjects[obj] = struct{}{}
			if k := objectKey(obj); k != "" {
				usedKeys[k] = struct{}{}
			}
		}
		// Record selector expressions with exact struct/receiver qualification.
		for _, sel := range pkg.TypesInfo.Selections {
			if sel == nil || sel.Obj() == nil {
				continue
			}
			obj := sel.Obj()
			usedObjects[obj] = struct{}{}
			if k := objectKey(obj); k != "" {
				usedKeys[k] = struct{}{}
			}
			if v, ok := obj.(*types.Var); ok && v.IsField() {
				if structName := declaringStructForSelection(sel); structName != "" && v.Pkg() != nil {
					usedKeys[exactFieldKey(v.Pkg().Path(), structName, v.Name())] = struct{}{}
				}
			}
		}
		// Record keyed struct literal fields (`MyStruct{unusedField: 1}`) with exact struct qualification.
		for _, f := range pkg.Syntax {
			ast.Inspect(f, func(n ast.Node) bool {
				lit, ok := n.(*ast.CompositeLit)
				if !ok {
					return true
				}
				tv, ok := pkg.TypesInfo.Types[lit]
				if !ok || tv.Type == nil {
					return true
				}
				structName := receiverTypeName(tv.Type)
				if structName == "" {
					return true
				}
				for _, elt := range lit.Elts {
					kv, ok := elt.(*ast.KeyValueExpr)
					if !ok {
						continue
					}
					if keyIdent, ok := kv.Key.(*ast.Ident); ok {
						if obj := pkg.TypesInfo.Uses[keyIdent]; obj != nil && obj.Pkg() != nil {
							usedKeys[exactFieldKey(obj.Pkg().Path(), structName, keyIdent.Name)] = struct{}{}
						}
					}
				}
				return true
			})
		}
		// Collect unexported interface method names so concrete implementations aren't flagged.
		if pkg.Types != nil && pkg.Types.Scope() != nil {
			for _, name := range pkg.Types.Scope().Names() {
				if tn, ok := pkg.Types.Scope().Lookup(name).(*types.TypeName); ok {
					if iface, ok := tn.Type().Underlying().(*types.Interface); ok {
						for i := 0; i < iface.NumMethods(); i++ {
							m := iface.Method(i)
							if !m.Exported() {
								ifaceMethodNames[m.Name()] = true
							}
						}
					}
				}
			}
		}
	}

	return usedKeys, usedObjects, ifaceMethodNames
}

func isObjectReferenced(
	obj types.Object,
	exactField string,
	usedKeys map[string]struct{},
	usedObjects map[types.Object]struct{},
) bool {
	if _, ok := usedObjects[obj]; ok {
		return true
	}
	if exactField != "" {
		_, ok := usedKeys[exactField]
		return ok
	}
	if k := objectKey(obj); k != "" {
		_, ok := usedKeys[k]
		return ok
	}
	return false
}

func exactFieldKey(pkgPath, structName, fieldName string) string {
	return "structfield:" + pkgPath + "." + structName + "." + fieldName
}

func isZeroSizeMarkerField(t types.Type) bool {
	if t == nil {
		return false
	}
	switch u := t.Underlying().(type) {
	case *types.Struct:
		return u.NumFields() == 0
	case *types.Array:
		return u.Len() == 0
	}
	return false
}

func hasDirectiveComment(group *ast.CommentGroup, prefix string) bool {
	if group == nil {
		return false
	}
	for _, c := range group.List {
		if strings.HasPrefix(c.Text, prefix) {
			return true
		}
	}
	return false
}
