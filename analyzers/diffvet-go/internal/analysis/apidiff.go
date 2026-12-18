// Package analysis implements Go semantic diff passes powered by go/packages,
// go/types, and golang.org/x/tools/go/analysis.
package analysis

import (
	"fmt"
	"go/ast"
	"go/token"
	"go/types"
	"path/filepath"
	"sort"
	"strings"

	"golang.org/x/tools/go/packages"

	"github.com/jcucci/diffvet-go/internal/protocol"
	"github.com/jcucci/diffvet-go/internal/workspace"
)

// APIBreakingChange describes one detected exported Go API contract break.
type APIBreakingChange struct {
	Symbol          string
	SymbolKind      string
	ChangeKind      string
	Title           string
	Explanation     string
	RemediationHint string
	LineStart       uint32
	LineEnd         uint32
	HunkID          string

	// Target keys used for cross-package TypesInfo.Uses caller lookup.
	TargetKeys     []string
	DeclPkgPath    string
	DeclRelPath    string
	BeforeDeclLine uint32
	AfterDeclLine  uint32
}

// CallerImpact summarizes cross-package workspace callers referencing a changed API.
type CallerImpact struct {
	CallerCount      int
	Callers          []string
	AffectedPackages []string
}

type exportedFuncInfo struct {
	obj       *types.Func
	name      string
	sig       string
	line      uint32
	symbolKey string
	fullSym   string
}

type exportedFieldInfo struct {
	obj       *types.Var
	name      string
	typ       string
	embedded  bool
	line      uint32
	symbolKey string
	fullSym   string
}

type exportedMethodInfo struct {
	obj       *types.Func
	name      string
	sig       string
	ptrRecv   bool
	line      uint32
	symbolKey string
	fullSym   string
}

type exportedTypeInfo struct {
	obj            *types.TypeName
	name           string
	kind           string // "struct", "interface", "alias", "defined"
	underlyingType string
	typeParams     string
	fields         map[string]exportedFieldInfo
	methods        map[string]exportedMethodInfo
	ifaceMethods   map[string]exportedMethodInfo
	line           uint32
	symbolKey      string
	fullSym        string
}

type exportedValueInfo struct {
	obj       types.Object // *types.Var or *types.Const
	name      string
	kind      string // "var" or "const"
	typ       string
	line      uint32
	symbolKey string
	fullSym   string
}

type fileExportedSurface struct {
	pkgPath        string
	pkgName        string
	funcs          map[string]exportedFuncInfo
	types          map[string]exportedTypeInfo
	values         map[string]exportedValueInfo
	detachedMethod map[string]exportedMethodInfo // key: TypeName.MethodName for methods declared in this file on types declared elsewhere in pkg
}

func extractExportedSurface(pkg *packages.Package, absPath string) *fileExportedSurface {
	if pkg == nil || pkg.Types == nil || pkg.Fset == nil {
		return nil
	}
	scope := pkg.Types.Scope()
	if scope == nil {
		return nil
	}

	surface := &fileExportedSurface{
		pkgPath:        pkg.PkgPath,
		pkgName:        pkg.Name,
		funcs:          make(map[string]exportedFuncInfo),
		types:          make(map[string]exportedTypeInfo),
		values:         make(map[string]exportedValueInfo),
		detachedMethod: make(map[string]exportedMethodInfo),
	}

	typesInFile := make(map[string]bool)

	for _, name := range scope.Names() {
		obj := scope.Lookup(name)
		if obj == nil || !obj.Exported() {
			continue
		}
		if !posInFile(pkg.Fset, obj.Pos(), absPath) {
			continue
		}
		line := posLine(pkg.Fset, obj.Pos())
		fullSym := qualifySymbol(pkg.PkgPath, name)

		switch o := obj.(type) {
		case *types.Func:
			sig, _ := o.Type().(*types.Signature)
			surface.funcs[name] = exportedFuncInfo{
				obj:       o,
				name:      name,
				sig:       canonicalSignature(sig),
				line:      line,
				symbolKey: objectKey(o),
				fullSym:   fullSym,
			}
		case *types.TypeName:
			typesInFile[name] = true
			surface.types[name] = buildExportedTypeInfo(pkg, o, absPath, line, fullSym)
		case *types.Var:
			surface.values[name] = exportedValueInfo{
				obj:       o,
				name:      name,
				kind:      "var",
				typ:       canonicalType(o.Type()),
				line:      line,
				symbolKey: objectKey(o),
				fullSym:   fullSym,
			}
		case *types.Const:
			surface.values[name] = exportedValueInfo{
				obj:       o,
				name:      name,
				kind:      "const",
				typ:       canonicalType(o.Type()),
				line:      line,
				symbolKey: objectKey(o),
				fullSym:   fullSym,
			}
		}
	}

	// Collect exported methods declared in this file on exported named types declared in another file of the same package.
	for _, name := range scope.Names() {
		if typesInFile[name] {
			continue
		}
		tn, ok := scope.Lookup(name).(*types.TypeName)
		if !ok || !tn.Exported() || tn.IsAlias() {
			continue
		}
		named, ok := tn.Type().(*types.Named)
		if !ok {
			continue
		}
		for i := 0; i < named.NumMethods(); i++ {
			m := named.Method(i)
			if !m.Exported() || !posInFile(pkg.Fset, m.Pos(), absPath) {
				continue
			}
			key := name + "." + m.Name()
			surface.detachedMethod[key] = buildExportedMethodInfo(pkg, name, m)
		}
	}

	return surface
}

func buildExportedTypeInfo(pkg *packages.Package, tn *types.TypeName, absPath string, line uint32, fullSym string) exportedTypeInfo {
	info := exportedTypeInfo{
		obj:          tn,
		name:         tn.Name(),
		fields:       make(map[string]exportedFieldInfo),
		methods:      make(map[string]exportedMethodInfo),
		ifaceMethods: make(map[string]exportedMethodInfo),
		line:         line,
		symbolKey:    objectKey(tn),
		fullSym:      fullSym,
	}

	if tn.IsAlias() {
		info.kind = "alias"
		info.underlyingType = canonicalType(types.Unalias(tn.Type()))
		return info
	}

	if named, ok := tn.Type().(*types.Named); ok {
		info.typeParams = canonicalTypeParamList(named.TypeParams())
		for i := 0; i < named.NumMethods(); i++ {
			m := named.Method(i)
			if !m.Exported() {
				continue
			}
			info.methods[m.Name()] = buildExportedMethodInfo(pkg, tn.Name(), m)
		}
	}

	under := tn.Type().Underlying()
	switch u := under.(type) {
	case *types.Struct:
		info.kind = "struct"
		info.underlyingType = "struct"
		for i := 0; i < u.NumFields(); i++ {
			f := u.Field(i)
			if !f.Exported() {
				continue
			}
			fLine := posLine(pkg.Fset, f.Pos())
			if !posInFile(pkg.Fset, f.Pos(), absPath) {
				fLine = line
			}
			info.fields[f.Name()] = exportedFieldInfo{
				obj:       f,
				name:      f.Name(),
				typ:       canonicalType(f.Type()),
				embedded:  f.Embedded(),
				line:      fLine,
				symbolKey: exactFieldKey(pkg.PkgPath, tn.Name(), f.Name()),
				fullSym:   qualifySymbol(pkg.PkgPath, tn.Name()+"."+f.Name()),
			}
		}
	case *types.Interface:
		info.kind = "interface"
		info.underlyingType = "interface"
		for i := 0; i < u.NumMethods(); i++ {
			m := u.Method(i)
			if !m.Exported() {
				continue
			}
			sig, _ := m.Type().(*types.Signature)
			// Methods promoted from embedded interfaces (e.g. io.Reader) have Pos() in the
			// embedded interface's file; anchor them to the enclosing interface declaration line.
			mLine := posLine(pkg.Fset, m.Pos())
			if !posInFile(pkg.Fset, m.Pos(), absPath) {
				mLine = line
			}
			info.ifaceMethods[m.Name()] = exportedMethodInfo{
				obj:       m,
				name:      m.Name(),
				sig:       canonicalSignature(sig),
				line:      mLine,
				symbolKey: methodObjectKey(pkg.PkgPath, tn.Name(), m.Name()),
				fullSym:   qualifySymbol(pkg.PkgPath, tn.Name()+"."+m.Name()),
			}
		}
	default:
		info.kind = "defined"
		info.underlyingType = canonicalType(under)
	}

	return info
}

func buildExportedMethodInfo(pkg *packages.Package, typeName string, m *types.Func) exportedMethodInfo {
	sig, _ := m.Type().(*types.Signature)
	ptrRecv := false
	if sig != nil && sig.Recv() != nil {
		_, ptrRecv = sig.Recv().Type().(*types.Pointer)
	}
	return exportedMethodInfo{
		obj:       m,
		name:      m.Name(),
		sig:       canonicalSignature(sig),
		ptrRecv:   ptrRecv,
		line:      posLine(pkg.Fset, m.Pos()),
		symbolKey: methodObjectKey(pkg.PkgPath, typeName, m.Name()),
		fullSym:   qualifySymbol(pkg.PkgPath, typeName+"."+m.Name()),
	}
}

// detectBreakingAPIChanges compares before/after exported go/types API surfaces for one changed file.
func detectBreakingAPIChanges(
	lf *workspace.LoadedFile,
	modSnap *workspace.ModuleSnapshot,
) []APIBreakingChange {
	if lf == nil || protocol.IsTestGoFile(lf.RelPath) {
		return nil
	}
	if lf.BeforePkg == nil {
		return nil
	}

	beforeSurf := extractExportedSurface(lf.BeforePkg, lf.BeforeAbsPath)
	if beforeSurf == nil {
		return nil
	}

	isDeleted := lf.Request.Status == protocol.StatusDeleted
	var afterSurf *fileExportedSurface
	if !isDeleted && lf.AfterPkg != nil {
		afterSurf = extractExportedSurface(lf.AfterPkg, lf.AbsPath)
	}

	var changes []APIBreakingChange

	// 1. Exported package-level functions.
	for _, name := range sortedKeys(beforeSurf.funcs) {
		bf := beforeSurf.funcs[name]
		var af exportedFuncInfo
		var exists bool
		if afterSurf != nil {
			af, exists = afterSurf.funcs[name]
		}
		if !exists {
			// Check if it still exists in another file of the same package (moved between files in same pkg).
			if !isDeleted && lf.AfterPkg != nil && lf.AfterPkg.Types != nil {
				if movedObj := lf.AfterPkg.Types.Scope().Lookup(name); movedObj != nil && movedObj.Exported() {
					if movedFn, ok := movedObj.(*types.Func); ok {
						movedSig, _ := movedFn.Type().(*types.Signature)
						if canonicalSignature(movedSig) == bf.sig {
							continue
						}
					}
				}
			}
			line := lf.Hunks.AnchorNewLineForOldSpan(bf.line, bf.line)
			hunkID := lf.Hunks.FindHunkIDForOldSpan(bf.line, bf.line)
			changes = append(changes, APIBreakingChange{
				Symbol:          bf.fullSym,
				SymbolKind:      "function",
				ChangeKind:      "removed",
				Title:           fmt.Sprintf("Removed exported function `%s`", bf.name),
				Explanation:     fmt.Sprintf("Exported function `%s` with signature `func%s` was removed or unexported.", bf.fullSym, bf.sig),
				RemediationHint: fmt.Sprintf("Restore exported function `%s` (or keep a deprecated forwarding wrapper) and migrate all workspace callers first.", bf.name),
				LineStart:       line,
				LineEnd:         line,
				HunkID:          hunkID,
				TargetKeys:      []string{bf.symbolKey},
				DeclPkgPath:     beforeSurf.pkgPath,
				DeclRelPath:     lf.RelPath,
				BeforeDeclLine:  bf.line,
			})
			continue
		}

		if bf.sig != af.sig {
			hunkID := lf.Hunks.FindHunkIDForNewSpan(af.line, af.line)
			changes = append(changes, APIBreakingChange{
				Symbol:          af.fullSym,
				SymbolKind:      "function",
				ChangeKind:      "signature_changed",
				Title:           fmt.Sprintf("Breaking signature change on exported function `%s`", af.name),
				Explanation:     fmt.Sprintf("Exported function `%s` changed signature from `func%s` to `func%s`.", af.fullSym, bf.sig, af.sig),
				RemediationHint: fmt.Sprintf("Preserve the previous signature of `%s` (or introduce a new versioned function) and update all callers.", af.name),
				LineStart:       af.line,
				LineEnd:         af.line,
				HunkID:          hunkID,
				TargetKeys:      uniqueStrings(bf.symbolKey, af.symbolKey),
				DeclPkgPath:     beforeSurf.pkgPath,
				DeclRelPath:     lf.RelPath,
				BeforeDeclLine:  bf.line,
				AfterDeclLine:   af.line,
			})
		}
	}

	// 2. Exported package-level variables and constants.
	for _, name := range sortedKeys(beforeSurf.values) {
		bv := beforeSurf.values[name]
		var av exportedValueInfo
		var exists bool
		if afterSurf != nil {
			av, exists = afterSurf.values[name]
		}
		if !exists {
			if !isDeleted && lf.AfterPkg != nil && lf.AfterPkg.Types != nil {
				if movedObj := lf.AfterPkg.Types.Scope().Lookup(name); movedObj != nil && movedObj.Exported() {
					if canonicalType(movedObj.Type()) == bv.typ {
						continue
					}
				}
			}
			line := lf.Hunks.AnchorNewLineForOldSpan(bv.line, bv.line)
			hunkID := lf.Hunks.FindHunkIDForOldSpan(bv.line, bv.line)
			changes = append(changes, APIBreakingChange{
				Symbol:          bv.fullSym,
				SymbolKind:      bv.kind,
				ChangeKind:      "removed",
				Title:           fmt.Sprintf("Removed exported %s `%s`", bv.kind, bv.name),
				Explanation:     fmt.Sprintf("Exported %s `%s` (type `%s`) was removed or unexported.", bv.kind, bv.fullSym, bv.typ),
				RemediationHint: fmt.Sprintf("Restore exported %s `%s` or migrate all workspace references before removing it.", bv.kind, bv.name),
				LineStart:       line,
				LineEnd:         line,
				HunkID:          hunkID,
				TargetKeys:      []string{bv.symbolKey},
				DeclPkgPath:     beforeSurf.pkgPath,
				DeclRelPath:     lf.RelPath,
				BeforeDeclLine:  bv.line,
			})
			continue
		}

		if bv.kind != av.kind || bv.typ != av.typ {
			hunkID := lf.Hunks.FindHunkIDForNewSpan(av.line, av.line)
			changes = append(changes, APIBreakingChange{
				Symbol:          av.fullSym,
				SymbolKind:      av.kind,
				ChangeKind:      "type_changed",
				Title:           fmt.Sprintf("Breaking type change on exported %s `%s`", av.kind, av.name),
				Explanation:     fmt.Sprintf("Exported %s `%s` changed from `%s %s` to `%s %s`.", av.kind, av.fullSym, bv.kind, bv.typ, av.kind, av.typ),
				RemediationHint: fmt.Sprintf("Preserve the exported type of `%s` or update all callers cleanly.", av.name),
				LineStart:       av.line,
				LineEnd:         av.line,
				HunkID:          hunkID,
				TargetKeys:      uniqueStrings(bv.symbolKey, av.symbolKey),
				DeclPkgPath:     beforeSurf.pkgPath,
				DeclRelPath:     lf.RelPath,
				BeforeDeclLine:  bv.line,
				AfterDeclLine:   av.line,
			})
		}
	}

	// 3. Exported types (structs, interfaces, defined types, aliases, and their methods/fields).
	for _, name := range sortedKeys(beforeSurf.types) {
		bt := beforeSurf.types[name]
		var at exportedTypeInfo
		var exists bool
		if afterSurf != nil {
			at, exists = afterSurf.types[name]
		}
		if !exists {
			if !isDeleted && lf.AfterPkg != nil && lf.AfterPkg.Types != nil {
				if movedObj := lf.AfterPkg.Types.Scope().Lookup(name); movedObj != nil && movedObj.Exported() {
					continue
				}
			}
			line := lf.Hunks.AnchorNewLineForOldSpan(bt.line, bt.line)
			hunkID := lf.Hunks.FindHunkIDForOldSpan(bt.line, bt.line)
			changes = append(changes, APIBreakingChange{
				Symbol:          bt.fullSym,
				SymbolKind:      bt.kind,
				ChangeKind:      "removed",
				Title:           fmt.Sprintf("Removed exported type `%s`", bt.name),
				Explanation:     fmt.Sprintf("Exported %s type `%s` was removed or unexported.", bt.kind, bt.fullSym),
				RemediationHint: fmt.Sprintf("Restore exported type `%s` (or add a deprecated type alias) and migrate callers first.", bt.name),
				LineStart:       line,
				LineEnd:         line,
				HunkID:          hunkID,
				TargetKeys:      []string{bt.symbolKey},
				DeclPkgPath:     beforeSurf.pkgPath,
				DeclRelPath:     lf.RelPath,
				BeforeDeclLine:  bt.line,
			})
			continue
		}

		if bt.kind != at.kind || bt.typeParams != at.typeParams || (bt.kind != "struct" && bt.kind != "interface" && bt.underlyingType != at.underlyingType) {
			hunkID := lf.Hunks.FindHunkIDForNewSpan(at.line, at.line)
			changes = append(changes, APIBreakingChange{
				Symbol:          at.fullSym,
				SymbolKind:      at.kind,
				ChangeKind:      "type_changed",
				Title:           fmt.Sprintf("Breaking definition change on exported type `%s`", at.name),
				Explanation:     fmt.Sprintf("Exported type `%s` changed definition (%s%s -> %s%s).", at.fullSym, bt.kind, bt.typeParams, at.kind, at.typeParams),
				RemediationHint: fmt.Sprintf("Preserve the existing exported definition of `%s` to maintain backwards compatibility.", at.name),
				LineStart:       at.line,
				LineEnd:         at.line,
				HunkID:          hunkID,
				TargetKeys:      uniqueStrings(bt.symbolKey, at.symbolKey),
				DeclPkgPath:     beforeSurf.pkgPath,
				DeclRelPath:     lf.RelPath,
				BeforeDeclLine:  bt.line,
				AfterDeclLine:   at.line,
			})
			continue
		}

		// Struct exported fields comparison.
		if bt.kind == "struct" {
			for _, fname := range sortedKeys(bt.fields) {
				bf := bt.fields[fname]
				af, ok := at.fields[fname]
				if !ok {
					line := lf.Hunks.AnchorNewLineForOldSpan(bf.line, bf.line)
					hunkID := lf.Hunks.FindHunkIDForOldSpan(bf.line, bf.line)
					changes = append(changes, APIBreakingChange{
						Symbol:          bf.fullSym,
						SymbolKind:      "field",
						ChangeKind:      "removed",
						Title:           fmt.Sprintf("Removed exported struct field `%s.%s`", bt.name, bf.name),
						Explanation:     fmt.Sprintf("Exported field `%s` (type `%s`) was removed or unexported from struct `%s`.", bf.fullSym, bf.typ, bt.name),
						RemediationHint: fmt.Sprintf("Keep exported field `%s.%s` or migrate all workspace references before removing it.", bt.name, bf.name),
						LineStart:       line,
						LineEnd:         line,
						HunkID:          hunkID,
						TargetKeys:      []string{bf.symbolKey},
						DeclPkgPath:     beforeSurf.pkgPath,
						DeclRelPath:     lf.RelPath,
						BeforeDeclLine:  bf.line,
					})
					continue
				}
				if bf.typ != af.typ {
					hunkID := lf.Hunks.FindHunkIDForNewSpan(af.line, af.line)
					changes = append(changes, APIBreakingChange{
						Symbol:          af.fullSym,
						SymbolKind:      "field",
						ChangeKind:      "type_changed",
						Title:           fmt.Sprintf("Breaking type change on struct field `%s.%s`", at.name, af.name),
						Explanation:     fmt.Sprintf("Exported field `%s` changed type from `%s` to `%s`.", af.fullSym, bf.typ, af.typ),
						RemediationHint: fmt.Sprintf("Preserve field `%s.%s` with type `%s` or add a new field and update all callers.", at.name, af.name, bf.typ),
						LineStart:       af.line,
						LineEnd:         af.line,
						HunkID:          hunkID,
						TargetKeys:      uniqueStrings(bf.symbolKey, af.symbolKey),
						DeclPkgPath:     beforeSurf.pkgPath,
						DeclRelPath:     lf.RelPath,
						BeforeDeclLine:  bf.line,
						AfterDeclLine:   af.line,
					})
				}
			}
		}

		// Interface exported method set comparison (both removals/changes AND added required methods are breaking!).
		if bt.kind == "interface" {
			for _, mname := range sortedKeys(bt.ifaceMethods) {
				bm := bt.ifaceMethods[mname]
				am, ok := at.ifaceMethods[mname]
				if !ok {
					line := lf.Hunks.AnchorNewLineForOldSpan(bm.line, bm.line)
					hunkID := lf.Hunks.FindHunkIDForOldSpan(bm.line, bm.line)
					changes = append(changes, APIBreakingChange{
						Symbol:          bm.fullSym,
						SymbolKind:      "interface_method",
						ChangeKind:      "removed",
						Title:           fmt.Sprintf("Removed interface method `%s.%s`", bt.name, bm.name),
						Explanation:     fmt.Sprintf("Method `%s%s` was removed from exported interface `%s`.", bm.fullSym, bm.sig, bt.name),
						RemediationHint: fmt.Sprintf("Keep `%s` on interface `%s` or define a new interface to avoid breaking callers.", bm.name, bt.name),
						LineStart:       line,
						LineEnd:         line,
						HunkID:          hunkID,
						TargetKeys:      uniqueStrings(bm.symbolKey, bt.symbolKey),
						DeclPkgPath:     beforeSurf.pkgPath,
						DeclRelPath:     lf.RelPath,
						BeforeDeclLine:  bm.line,
					})
					continue
				}
				if bm.sig != am.sig {
					hunkID := lf.Hunks.FindHunkIDForNewSpan(am.line, am.line)
					changes = append(changes, APIBreakingChange{
						Symbol:          am.fullSym,
						SymbolKind:      "interface_method",
						ChangeKind:      "signature_changed",
						Title:           fmt.Sprintf("Breaking interface method signature `%s.%s`", at.name, am.name),
						Explanation:     fmt.Sprintf("Interface method `%s` changed signature from `%s` to `%s`.", am.fullSym, bm.sig, am.sig),
						RemediationHint: fmt.Sprintf("Preserve the method signature on `%s` or introduce a new interface method/extension interface.", at.name),
						LineStart:       am.line,
						LineEnd:         am.line,
						HunkID:          hunkID,
						TargetKeys:      uniqueStrings(bm.symbolKey, am.symbolKey, bt.symbolKey),
						DeclPkgPath:     beforeSurf.pkgPath,
						DeclRelPath:     lf.RelPath,
						BeforeDeclLine:  bm.line,
						AfterDeclLine:   am.line,
					})
				}
			}

			// Adding a required method to an exported interface breaks all existing implementations.
			for _, mname := range sortedKeys(at.ifaceMethods) {
				if _, existed := bt.ifaceMethods[mname]; existed {
					continue
				}
				am := at.ifaceMethods[mname]
				hunkID := lf.Hunks.FindHunkIDForNewSpan(am.line, am.line)
				changes = append(changes, APIBreakingChange{
					Symbol:          am.fullSym,
					SymbolKind:      "interface_method",
					ChangeKind:      "interface_method_added",
					Title:           fmt.Sprintf("Added required method `%s` to exported interface `%s`", am.name, at.name),
					Explanation:     fmt.Sprintf("Adding method `%s%s` to exported interface `%s` breaks all external and workspace implementations that do not define it.", am.name, am.sig, at.fullSym),
					RemediationHint: fmt.Sprintf("Introduce a separate optional extension interface (e.g., `%sV2` or a single-method interface) instead of expanding `%s` in place.", at.name, at.name),
					LineStart:       am.line,
					LineEnd:         am.line,
					HunkID:          hunkID,
					TargetKeys:      uniqueStrings(bt.symbolKey, at.symbolKey),
					DeclPkgPath:     beforeSurf.pkgPath,
					DeclRelPath:     lf.RelPath,
					BeforeDeclLine:  bt.line,
					AfterDeclLine:   am.line,
				})
			}
		}

		// Methods on exported named types (only emit here for methods declared in this file).
		for _, mname := range sortedKeys(bt.methods) {
			bm := bt.methods[mname]
			if !posInFile(lf.BeforePkg.Fset, bm.obj.Pos(), lf.BeforeAbsPath) {
				continue
			}
			am, ok := at.methods[mname]
			changes = append(changes, compareMethod(lf, beforeSurf.pkgPath, bt.name, bm, am, ok)...)
		}
	}

	// 4. Detached methods declared in this file on types declared in other files of the same package.
	for _, key := range sortedKeys(beforeSurf.detachedMethod) {
		bm := beforeSurf.detachedMethod[key]
		parts := strings.SplitN(key, ".", 2)
		typeName := parts[0]

		var am exportedMethodInfo
		var exists bool
		if afterSurf != nil {
			if found, ok := afterSurf.detachedMethod[key]; ok {
				am, exists = found, true
			} else if at, ok := afterSurf.types[typeName]; ok {
				am, exists = at.methods[bm.name]
			}
		}
		if !exists && !isDeleted && lf.AfterPkg != nil && lf.AfterPkg.Types != nil {
			if tn, ok := lf.AfterPkg.Types.Scope().Lookup(typeName).(*types.TypeName); ok {
				if named, ok := tn.Type().(*types.Named); ok {
					for i := 0; i < named.NumMethods(); i++ {
						m := named.Method(i)
						if m.Name() == bm.name && m.Exported() {
							am = buildExportedMethodInfo(lf.AfterPkg, typeName, m)
							exists = true
							break
						}
					}
				}
			}
		}
		changes = append(changes, compareMethod(lf, beforeSurf.pkgPath, typeName, bm, am, exists)...)
	}

	// 5. Interface satisfaction drift: did an exported concrete type stop implementing an exported interface?
	if !isDeleted && modSnap != nil && lf.AfterPkg != nil {
		changes = append(changes, detectInterfaceSatisfactionDrift(lf, beforeSurf, modSnap)...)
	}

	return changes
}

func compareMethod(
	lf *workspace.LoadedFile,
	pkgPath, typeName string,
	bm, am exportedMethodInfo,
	exists bool,
) []APIBreakingChange {
	if !exists {
		line := lf.Hunks.AnchorNewLineForOldSpan(bm.line, bm.line)
		hunkID := lf.Hunks.FindHunkIDForOldSpan(bm.line, bm.line)
		return []APIBreakingChange{{
			Symbol:          bm.fullSym,
			SymbolKind:      "method",
			ChangeKind:      "removed",
			Title:           fmt.Sprintf("Removed exported method `%s.%s`", typeName, bm.name),
			Explanation:     fmt.Sprintf("Exported method `%s` with signature `func%s` was removed or unexported.", bm.fullSym, bm.sig),
			RemediationHint: fmt.Sprintf("Restore method `%s.%s` or migrate all workspace callers first.", typeName, bm.name),
			LineStart:       line,
			LineEnd:         line,
			HunkID:          hunkID,
			TargetKeys:      []string{bm.symbolKey},
			DeclPkgPath:     pkgPath,
			DeclRelPath:     lf.RelPath,
			BeforeDeclLine:  bm.line,
		}}
	}

	if bm.sig != am.sig {
		hunkID := lf.Hunks.FindHunkIDForNewSpan(am.line, am.line)
		return []APIBreakingChange{{
			Symbol:          am.fullSym,
			SymbolKind:      "method",
			ChangeKind:      "signature_changed",
			Title:           fmt.Sprintf("Breaking signature change on method `%s.%s`", typeName, am.name),
			Explanation:     fmt.Sprintf("Exported method `%s` changed signature from `func%s` to `func%s`.", am.fullSym, bm.sig, am.sig),
			RemediationHint: fmt.Sprintf("Preserve the signature of `%s.%s` or introduce a new method and update all callers.", typeName, am.name),
			LineStart:       am.line,
			LineEnd:         am.line,
			HunkID:          hunkID,
			TargetKeys:      uniqueStrings(bm.symbolKey, am.symbolKey),
			DeclPkgPath:     pkgPath,
			DeclRelPath:     lf.RelPath,
			BeforeDeclLine:  bm.line,
			AfterDeclLine:   am.line,
		}}
	}

	if !bm.ptrRecv && am.ptrRecv {
		hunkID := lf.Hunks.FindHunkIDForNewSpan(am.line, am.line)
		return []APIBreakingChange{{
			Symbol:          am.fullSym,
			SymbolKind:      "method",
			ChangeKind:      "receiver_narrowed",
			Title:           fmt.Sprintf("Method `%s.%s` changed from value to pointer receiver", typeName, am.name),
			Explanation:     fmt.Sprintf("Exported method `%s` changed receiver from `%s` to `*%s`, breaking non-addressable value calls and value-typed interface satisfaction.", am.fullSym, typeName, typeName),
			RemediationHint: fmt.Sprintf("Keep a value receiver on `%s.%s` or verify all callers and interface assignments use `*%s`.", typeName, am.name, typeName),
			LineStart:       am.line,
			LineEnd:         am.line,
			HunkID:          hunkID,
			TargetKeys:      uniqueStrings(bm.symbolKey, am.symbolKey),
			DeclPkgPath:     pkgPath,
			DeclRelPath:     lf.RelPath,
			BeforeDeclLine:  bm.line,
			AfterDeclLine:   am.line,
		}}
	}

	return nil
}

func detectInterfaceSatisfactionDrift(
	lf *workspace.LoadedFile,
	beforeSurf *fileExportedSurface,
	modSnap *workspace.ModuleSnapshot,
) []APIBreakingChange {
	if lf.BeforePkg == nil || lf.AfterPkg == nil || lf.AfterPkg.Types == nil {
		return nil
	}

	// Collect exported non-empty interfaces from before and after workspace packages.
	type ifaceRef struct {
		pkgPath string
		name    string
		iface   *types.Interface
		key     string
	}
	beforeIfaces := make(map[string]ifaceRef)
	for _, pkg := range modSnap.BeforePackages {
		if pkg == nil || pkg.Types == nil || workspace.IsTestVariant(pkg) {
			continue
		}
		sc := pkg.Types.Scope()
		for _, n := range sc.Names() {
			tn, ok := sc.Lookup(n).(*types.TypeName)
			if !ok || !tn.Exported() {
				continue
			}
			iface, ok := tn.Type().Underlying().(*types.Interface)
			if !ok || iface.NumMethods() == 0 {
				continue
			}
			id := pkg.PkgPath + "." + n
			beforeIfaces[id] = ifaceRef{pkgPath: pkg.PkgPath, name: n, iface: iface, key: objectKey(tn)}
		}
	}

	afterIfaces := make(map[string]*types.Interface)
	for _, pkg := range modSnap.AfterPackages {
		if pkg == nil || pkg.Types == nil || workspace.IsTestVariant(pkg) {
			continue
		}
		sc := pkg.Types.Scope()
		for _, n := range sc.Names() {
			tn, ok := sc.Lookup(n).(*types.TypeName)
			if !ok || !tn.Exported() {
				continue
			}
			iface, ok := tn.Type().Underlying().(*types.Interface)
			if !ok || iface.NumMethods() == 0 {
				continue
			}
			afterIfaces[pkg.PkgPath+"."+n] = iface
		}
	}

	// Candidate concrete exported types whose declaration or methods were touched in this file.
	candidateNames := make(map[string]struct{})
	for name, bt := range beforeSurf.types {
		if bt.kind != "interface" {
			candidateNames[name] = struct{}{}
		}
	}
	for key := range beforeSurf.detachedMethod {
		parts := strings.SplitN(key, ".", 2)
		candidateNames[parts[0]] = struct{}{}
	}

	var changes []APIBreakingChange
	for _, typeName := range sortedSet(candidateNames) {
		bObj, ok := lf.BeforePkg.Types.Scope().Lookup(typeName).(*types.TypeName)
		if !ok || !bObj.Exported() {
			continue
		}
		aObj, ok := lf.AfterPkg.Types.Scope().Lookup(typeName).(*types.TypeName)
		if !ok || !aObj.Exported() {
			continue
		}
		bType := bObj.Type()
		aType := aObj.Type()
		bPtr := types.NewPointer(bType)
		aPtr := types.NewPointer(aType)

		for _, ifaceID := range sortedKeys(beforeIfaces) {
			bIface := beforeIfaces[ifaceID]
			aIface, ok := afterIfaces[ifaceID]
			if !ok {
				continue
			}

			valBefore := types.Implements(bType, bIface.iface)
			ptrBefore := types.Implements(bPtr, bIface.iface)
			if !valBefore && !ptrBefore {
				continue
			}

			valAfter := types.Implements(aType, aIface)
			ptrAfter := types.Implements(aPtr, aIface)

			if (valBefore && !valAfter) || (ptrBefore && !ptrAfter) {
				anchorLine := posLine(lf.AfterPkg.Fset, aObj.Pos())
				if !posInFile(lf.AfterPkg.Fset, aObj.Pos(), lf.AbsPath) {
					anchorLine = lf.Hunks.AnchorNewLineForOldSpan(1, 1)
				}
				hunkID := lf.Hunks.FindHunkIDForNewSpan(anchorLine, anchorLine)
				if hunkID == "" {
					hunkID = lf.Hunks.FindHunkIDForOldSpan(1, 1)
				}
				fullSym := qualifySymbol(lf.AfterPkg.PkgPath, typeName)
				changes = append(changes, APIBreakingChange{
					Symbol:          fullSym,
					SymbolKind:      "interface_impl",
					ChangeKind:      "interface_drift",
					Title:           fmt.Sprintf("Type `%s` no longer implements `%s`", typeName, bIface.name),
					Explanation:     fmt.Sprintf("Exported type `%s` previously satisfied interface `%s` but no longer implements its method set.", fullSym, ifaceID),
					RemediationHint: fmt.Sprintf("Restore the missing or changed method(s) on `%s` required by `%s`, or add a compile-time `var _ %s = (*%s)(nil)` guard.", typeName, bIface.name, bIface.name, typeName),
					LineStart:       anchorLine,
					LineEnd:         anchorLine,
					HunkID:          hunkID,
					TargetKeys:      uniqueStrings(objectKey(bObj), objectKey(aObj), bIface.key),
					DeclPkgPath:     lf.AfterPkg.PkgPath,
					DeclRelPath:     lf.RelPath,
					BeforeDeclLine:  posLine(lf.BeforePkg.Fset, bObj.Pos()),
					AfterDeclLine:   anchorLine,
				})
			}
		}
	}

	return changes
}

type callerEntry struct {
	relPath string
	line    uint32
	pkgPath string
}

// workspaceCallerIndex pre-indexes every symbol use, struct-field selection, and keyed
// struct literal across all loaded workspace packages in a single pass so breaking-API
// caller lookup runs in O(callers) per change rather than rescanning ASTs.
type workspaceCallerIndex struct {
	byKey map[string][]callerEntry
}

func buildCallerIndex(ws *workspace.Workspace) *workspaceCallerIndex {
	idx := &workspaceCallerIndex{
		byKey: make(map[string][]callerEntry),
	}
	if ws == nil {
		return idx
	}

	record := func(key string, pkg *packages.Package, pos token.Pos) {
		if key == "" || pkg == nil || pkg.Fset == nil || !pos.IsValid() {
			return
		}
		p := pkg.Fset.Position(pos)
		if !p.IsValid() || p.Filename == "" || p.Line <= 0 {
			return
		}
		relPath, ok := protocol.ToRepoRelativePath(ws.RepoRoot, p.Filename)
		if !ok {
			return
		}
		cleanPkg := ""
		if pkg.PkgPath != "" {
			cleanPkg = strings.Split(pkg.PkgPath, " ")[0]
		}
		idx.byKey[key] = append(idx.byKey[key], callerEntry{
			relPath: relPath,
			line:    uint32(p.Line),
			pkgPath: cleanPkg,
		})
	}

	scanPackages := func(pkgs []*packages.Package) {
		for _, pkg := range pkgs {
			if pkg == nil || pkg.TypesInfo == nil || pkg.Fset == nil {
				continue
			}

			// 1. Direct TypesInfo.Uses for funcs, methods, types, vars, consts.
			for ident, obj := range pkg.TypesInfo.Uses {
				if ident == nil || obj == nil {
					continue
				}
				if v, ok := obj.(*types.Var); ok && v.IsField() {
					// Struct fields are indexed with exact struct qualification below.
					continue
				}
				record(objectKey(obj), pkg, ident.Pos())
			}

			// 2. Struct-qualified field selections (handling embedded/promoted fields accurately).
			for selExpr, sel := range pkg.TypesInfo.Selections {
				if selExpr == nil || sel == nil || sel.Obj() == nil {
					continue
				}
				v, ok := sel.Obj().(*types.Var)
				if !ok || !v.IsField() || v.Pkg() == nil {
					continue
				}
				structName := declaringStructForSelection(sel)
				if structName == "" {
					continue
				}
				record(exactFieldKey(v.Pkg().Path(), structName, v.Name()), pkg, selExpr.Sel.Pos())
			}

			// 3. Keyed struct literals (`Order{CustomerID: ...}`).
			for _, f := range pkg.Syntax {
				if f == nil {
					continue
				}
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
						keyIdent, ok := kv.Key.(*ast.Ident)
						if !ok {
							continue
						}
						if obj := pkg.TypesInfo.Uses[keyIdent]; obj != nil && obj.Pkg() != nil {
							record(exactFieldKey(obj.Pkg().Path(), structName, keyIdent.Name), pkg, keyIdent.Pos())
						}
					}
					return true
				})
			}
		}
	}

	for _, mod := range ws.Modules {
		scanPackages(mod.BeforePackages)
		scanPackages(mod.AfterPackages)
	}

	return idx
}

func (idx *workspaceCallerIndex) lookup(change APIBreakingChange, maxCallers int) CallerImpact {
	if idx == nil || len(change.TargetKeys) == 0 {
		return CallerImpact{}
	}

	seenLocs := make(map[string]struct{})
	affectedPkgs := make(map[string]struct{})

	for _, key := range change.TargetKeys {
		for _, entry := range idx.byKey[key] {
			// Skip self-references on either the old or new declaration line.
			if entry.relPath == change.DeclRelPath &&
				((change.BeforeDeclLine > 0 && entry.line == change.BeforeDeclLine) ||
					(change.AfterDeclLine > 0 && entry.line == change.AfterDeclLine)) {
				continue
			}
			loc := fmt.Sprintf("%s:L%d", entry.relPath, entry.line)
			seenLocs[loc] = struct{}{}
			if entry.pkgPath != "" && entry.pkgPath != change.DeclPkgPath {
				affectedPkgs[entry.pkgPath] = struct{}{}
			}
		}
	}

	allCallers := sortedSet(seenLocs)
	pkgs := sortedSet(affectedPkgs)

	sample := allCallers
	if maxCallers > 0 && len(sample) > maxCallers {
		sample = sample[:maxCallers]
	}

	return CallerImpact{
		CallerCount:      len(allCallers),
		Callers:          sample,
		AffectedPackages: pkgs,
	}
}

func objectKey(obj types.Object) string {
	if obj == nil {
		return ""
	}
	pkgPath := ""
	if obj.Pkg() != nil {
		pkgPath = obj.Pkg().Path()
	}

	switch o := obj.(type) {
	case *types.Func:
		if sig, ok := o.Type().(*types.Signature); ok && sig.Recv() != nil {
			recvName := receiverTypeName(sig.Recv().Type())
			if recvName != "" {
				return methodObjectKey(pkgPath, recvName, o.Name())
			}
		}
		return "func:" + pkgPath + "." + o.Name()
	case *types.Var:
		if o.IsField() {
			return "field:" + pkgPath + "." + o.Name()
		}
		return "var:" + pkgPath + "." + o.Name()
	case *types.Const:
		return "const:" + pkgPath + "." + o.Name()
	case *types.TypeName:
		return "type:" + pkgPath + "." + o.Name()
	default:
		return pkgPath + "." + obj.Name()
	}
}

func methodObjectKey(pkgPath, typeName, methodName string) string {
	return "method:" + pkgPath + "." + typeName + "." + methodName
}

func receiverTypeName(t types.Type) string {
	if t == nil {
		return ""
	}
	t = types.Unalias(t)
	if ptr, ok := t.(*types.Pointer); ok {
		t = types.Unalias(ptr.Elem())
	}
	if named, ok := t.(*types.Named); ok && named.Obj() != nil {
		return named.Obj().Name()
	}
	return ""
}

// declaringStructForSelection resolves the named struct type that actually declares
// sel.Obj(), walking embedded struct hops in sel.Index() so promoted fields map to
// their defining struct rather than the outer embedding struct.
func declaringStructForSelection(sel *types.Selection) string {
	if sel == nil {
		return ""
	}
	cur := sel.Recv()
	index := sel.Index()
	// Walk all embedded-field hops except the final field index itself.
	for i := 0; i < len(index)-1; i++ {
		if cur == nil {
			return ""
		}
		cur = types.Unalias(cur)
		if ptr, ok := cur.(*types.Pointer); ok {
			cur = types.Unalias(ptr.Elem())
		}
		st, ok := cur.Underlying().(*types.Struct)
		if !ok || index[i] < 0 || index[i] >= st.NumFields() {
			return ""
		}
		cur = st.Field(index[i]).Type()
	}
	return receiverTypeName(cur)
}

// canonicalSignature formats a function/method signature ignoring parameter/result names
// so parameter renames and source reformatting never cause false positives.
func canonicalSignature(sig *types.Signature) string {
	if sig == nil {
		return "()"
	}
	var b strings.Builder
	b.WriteString(canonicalTypeParamList(sig.TypeParams()))
	b.WriteByte('(')
	params := sig.Params()
	for i := 0; i < params.Len(); i++ {
		if i > 0 {
			b.WriteString(", ")
		}
		pt := params.At(i).Type()
		if sig.Variadic() && i == params.Len()-1 {
			if sl, ok := pt.(*types.Slice); ok {
				b.WriteString("...")
				b.WriteString(canonicalType(sl.Elem()))
				continue
			}
		}
		b.WriteString(canonicalType(pt))
	}
	b.WriteByte(')')

	results := sig.Results()
	if results.Len() == 1 {
		b.WriteByte(' ')
		b.WriteString(canonicalType(results.At(0).Type()))
	} else if results.Len() > 1 {
		b.WriteString(" (")
		for i := 0; i < results.Len(); i++ {
			if i > 0 {
				b.WriteString(", ")
			}
			b.WriteString(canonicalType(results.At(i).Type()))
		}
		b.WriteByte(')')
	}
	return b.String()
}

func canonicalTypeParamList(tp *types.TypeParamList) string {
	if tp == nil || tp.Len() == 0 {
		return ""
	}
	var b strings.Builder
	b.WriteByte('[')
	for i := 0; i < tp.Len(); i++ {
		if i > 0 {
			b.WriteString(", ")
		}
		b.WriteString(canonicalType(tp.At(i).Constraint()))
	}
	b.WriteByte(']')
	return b.String()
}

func canonicalType(t types.Type) string {
	if t == nil {
		return "<invalid>"
	}
	return types.TypeString(t, func(p *types.Package) string {
		if p == nil {
			return ""
		}
		return p.Path()
	})
}

func qualifySymbol(pkgPath, name string) string {
	if pkgPath == "" {
		return name
	}
	return pkgPath + "." + name
}

func posInFile(fset *token.FileSet, pos token.Pos, absPath string) bool {
	if fset == nil || !pos.IsValid() {
		return false
	}
	tf := fset.File(pos)
	if tf == nil {
		return false
	}
	ca, cb := filepath.Clean(tf.Name()), filepath.Clean(absPath)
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

func posLine(fset *token.FileSet, pos token.Pos) uint32 {
	if fset == nil || !pos.IsValid() {
		return 1
	}
	p := fset.Position(pos)
	if p.Line <= 0 {
		return 1
	}
	return uint32(p.Line)
}

func sortedKeys[V any](m map[string]V) []string {
	keys := make([]string, 0, len(m))
	for k := range m {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	return keys
}

func sortedSet(m map[string]struct{}) []string {
	keys := make([]string, 0, len(m))
	for k := range m {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	return keys
}

func uniqueStrings(items ...string) []string {
	seen := make(map[string]struct{}, len(items))
	out := make([]string, 0, len(items))
	for _, s := range items {
		if s == "" {
			continue
		}
		if _, ok := seen[s]; !ok {
			seen[s] = struct{}{}
			out = append(out, s)
		}
	}
	return out
}
