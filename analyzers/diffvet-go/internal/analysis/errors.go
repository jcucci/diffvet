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

var errorInterfaceType = types.Universe.Lookup("error").Type().Underlying().(*types.Interface)

// runErrorHandlingPass uses go/types to detect newly added calls returning `error`
// whose error return is ignored (`go.unchecked-error`) or checked and silently
// dropped without logging, wrapping, or returning (`go.swallowed-error`).
func runErrorHandlingPass(
	lf *workspace.LoadedFile,
	hunkScoped bool,
	rulePrefix string,
) []protocol.SidecarFinding {
	if lf == nil || lf.AfterPkg == nil || lf.AfterAST == nil || lf.AfterPkg.TypesInfo == nil || lf.AfterPkg.Fset == nil {
		return nil
	}

	pkg := lf.AfterPkg
	info := pkg.TypesInfo
	fset := pkg.Fset
	var findings []protocol.SidecarFinding

	ast.Inspect(lf.AfterAST, func(n ast.Node) bool {
		if n == nil {
			return false
		}
		switch node := n.(type) {
		case *ast.ExprStmt:
			if call, ok := node.X.(*ast.CallExpr); ok {
				if f, ok := checkUncheckedCallExpr(pkg, info, fset, lf, call, false, hunkScoped, rulePrefix); ok {
					findings = append(findings, f)
				}
			}

		case *ast.AssignStmt:
			findings = append(findings, checkBlankErrorAssignment(pkg, info, fset, lf, node, hunkScoped, rulePrefix)...)

		case *ast.IfStmt:
			if f, ok := checkSwallowedErrorIf(pkg, info, fset, lf, node, hunkScoped, rulePrefix); ok {
				findings = append(findings, f)
			}
		}
		return true
	})

	return findings
}

func isErrorType(t types.Type) bool {
	if t == nil {
		return false
	}
	if basic, ok := t.(*types.Basic); ok && basic.Kind() == types.UntypedNil {
		return false
	}
	return types.Implements(t, errorInterfaceType)
}

func callErrorReturnIndices(info *types.Info, call *ast.CallExpr) ([]int, string) {
	if info == nil || call == nil {
		return nil, ""
	}
	tv, ok := info.Types[call]
	if !ok || tv.Type == nil {
		return nil, ""
	}
	if tuple, ok := tv.Type.(*types.Tuple); ok {
		var indices []int
		for i := 0; i < tuple.Len(); i++ {
			if isErrorType(tuple.At(i).Type()) {
				indices = append(indices, i)
			}
		}
		return indices, canonicalType(tv.Type)
	}
	if isErrorType(tv.Type) {
		return []int{0}, canonicalType(tv.Type)
	}
	return nil, ""
}

// isBenignIgnoredErrorCall excludes a narrow set of Go stdlib functions whose error
// return is documented as always nil or universally ignored (e.g., fmt.Println,
// strings.Builder.WriteString, bytes.Buffer.Write, hash.Hash.Write).
func isBenignIgnoredErrorCall(info *types.Info, call *ast.CallExpr) bool {
	callee := resolveCalleeFunc(info, call)
	if callee == nil || callee.Pkg() == nil {
		return false
	}
	pkgPath := callee.Pkg().Path()
	name := callee.Name()

	switch pkgPath {
	case "fmt":
		return name == "Print" || name == "Printf" || name == "Println"
	case "strings":
		if recv := calleeRecvTypeName(callee); recv == "Builder" {
			return strings.HasPrefix(name, "Write")
		}
	case "bytes":
		if recv := calleeRecvTypeName(callee); recv == "Buffer" {
			return strings.HasPrefix(name, "Write")
		}
	case "hash":
		return name == "Write"
	}
	return false
}

func resolveCalleeFunc(info *types.Info, call *ast.CallExpr) *types.Func {
	if info == nil || call == nil {
		return nil
	}
	switch fn := call.Fun.(type) {
	case *ast.Ident:
		if f, ok := info.Uses[fn].(*types.Func); ok {
			return f
		}
	case *ast.SelectorExpr:
		if sel, ok := info.Selections[fn]; ok {
			if f, ok := sel.Obj().(*types.Func); ok {
				return f
			}
		}
		if f, ok := info.Uses[fn.Sel].(*types.Func); ok {
			return f
		}
	}
	return nil
}

func calleeRecvTypeName(fn *types.Func) string {
	if fn == nil {
		return ""
	}
	sig, ok := fn.Type().(*types.Signature)
	if !ok || sig.Recv() == nil {
		return ""
	}
	return receiverTypeName(sig.Recv().Type())
}

func calleeDisplayName(info *types.Info, call *ast.CallExpr) string {
	if fn := resolveCalleeFunc(info, call); fn != nil {
		recv := calleeRecvTypeName(fn)
		if recv != "" {
			return recv + "." + fn.Name()
		}
		if fn.Pkg() != nil && fn.Pkg().Name() != "" {
			return fn.Pkg().Name() + "." + fn.Name()
		}
		return fn.Name()
	}
	switch expr := call.Fun.(type) {
	case *ast.Ident:
		return expr.Name
	case *ast.SelectorExpr:
		return expr.Sel.Name
	default:
		return "call"
	}
}

func checkUncheckedCallExpr(
	pkg *packages.Package,
	info *types.Info,
	fset *token.FileSet,
	lf *workspace.LoadedFile,
	call *ast.CallExpr,
	explicitBlank bool,
	hunkScoped bool,
	rulePrefix string,
) (protocol.SidecarFinding, bool) {
	indices, retType := callErrorReturnIndices(info, call)
	if len(indices) == 0 || isBenignIgnoredErrorCall(info, call) {
		return protocol.SidecarFinding{}, false
	}

	lineStart := posLine(fset, call.Pos())
	lineEnd := posLine(fset, call.End())
	if hunkScoped && !lf.Hunks.OverlapsStrictlyAddedLines(lineStart, lineEnd) {
		return protocol.SidecarFinding{}, false
	}

	calleeName := calleeDisplayName(info, call)
	title := fmt.Sprintf("Unchecked error return from `%s`", calleeName)
	explanation := fmt.Sprintf("Call to `%s` returns `%s` (implementing `error`), but its error return value is completely ignored.", calleeName, retType)
	if explicitBlank {
		title = fmt.Sprintf("Explicitly discarded error return from `%s`", calleeName)
		explanation = fmt.Sprintf("Call to `%s` returns `%s` (implementing `error`), but the error value is discarded via `_`.", calleeName, retType)
	}

	var sym string
	if fn := resolveCalleeFunc(info, call); fn != nil && fn.Pkg() != nil {
		if recv := calleeRecvTypeName(fn); recv != "" {
			sym = qualifySymbol(fn.Pkg().Path(), recv+"."+fn.Name())
		} else {
			sym = qualifySymbol(fn.Pkg().Path(), fn.Name())
		}
	}

	return protocol.SidecarFinding{
		Type:            "finding",
		RuleID:          protocol.FormatRuleID(rulePrefix, "unchecked-error"),
		Severity:        protocol.SeverityWarn,
		Path:            lf.RelPath,
		LineStart:       lineStart,
		LineEnd:         lineEnd,
		Title:           title,
		Explanation:     explanation,
		RemediationHint: fmt.Sprintf("Capture and handle the error returned by `%s` (e.g., `if err := ...; err != nil { return fmt.Errorf(\"...: %%w\", err) }`).", calleeName),
		HunkID:          lf.Hunks.FindHunkIDForNewSpan(lineStart, lineEnd),
		Category:        protocol.CategoryReliability,
		Symbol:          sym,
	}, true
}

func checkBlankErrorAssignment(
	pkg *packages.Package,
	info *types.Info,
	fset *token.FileSet,
	lf *workspace.LoadedFile,
	stmt *ast.AssignStmt,
	hunkScoped bool,
	rulePrefix string,
) []protocol.SidecarFinding {
	stmtStart := posLine(fset, stmt.Pos())
	stmtEnd := posLine(fset, stmt.End())
	if hunkScoped && !lf.Hunks.OverlapsStrictlyAddedLines(stmtStart, stmtEnd) {
		return nil
	}

	var findings []protocol.SidecarFinding

	if len(stmt.Rhs) == 1 {
		call, ok := stmt.Rhs[0].(*ast.CallExpr)
		if !ok {
			return nil
		}
		indices, _ := callErrorReturnIndices(info, call)
		if len(indices) == 0 {
			return nil
		}
		for _, idx := range indices {
			if idx < len(stmt.Lhs) && isBlankIdent(stmt.Lhs[idx]) {
				// Hunk overlap was already verified on the full assignment statement span.
				if f, ok := checkUncheckedCallExpr(pkg, info, fset, lf, call, true, false, rulePrefix); ok {
					f.LineStart = stmtStart
					f.LineEnd = stmtEnd
					f.HunkID = lf.Hunks.FindHunkIDForNewSpan(stmtStart, stmtEnd)
					findings = append(findings, f)
				}
				break
			}
		}
		return findings
	}

	if len(stmt.Rhs) == len(stmt.Lhs) {
		for i, rhs := range stmt.Rhs {
			if !isBlankIdent(stmt.Lhs[i]) {
				continue
			}
			call, ok := rhs.(*ast.CallExpr)
			if !ok {
				continue
			}
			pairStart := posLine(fset, stmt.Lhs[i].Pos())
			pairEnd := posLine(fset, rhs.End())
			if hunkScoped && !lf.Hunks.OverlapsStrictlyAddedLines(pairStart, pairEnd) {
				continue
			}
			if f, ok := checkUncheckedCallExpr(pkg, info, fset, lf, call, true, false, rulePrefix); ok {
				f.LineStart = pairStart
				f.LineEnd = pairEnd
				f.HunkID = lf.Hunks.FindHunkIDForNewSpan(pairStart, pairEnd)
				findings = append(findings, f)
			}
		}
	}

	return findings
}

func isBlankIdent(expr ast.Expr) bool {
	id, ok := expr.(*ast.Ident)
	return ok && id.Name == "_"
}

// checkSwallowedErrorIf inspects `if err != nil { ... }` statements where `err`
// resolves via go/types to an `error` type and the body silently drops it without
// returning, wrapping, logging, storing, or panicking.
func checkSwallowedErrorIf(
	pkg *packages.Package,
	info *types.Info,
	fset *token.FileSet,
	lf *workspace.LoadedFile,
	ifStmt *ast.IfStmt,
	hunkScoped bool,
	rulePrefix string,
) (protocol.SidecarFinding, bool) {
	errIdent, errObj := extractErrorNotNilCheck(info, ifStmt.Cond)
	if errIdent == nil || errObj == nil || ifStmt.Body == nil {
		return protocol.SidecarFinding{}, false
	}

	lineStart := posLine(fset, ifStmt.Pos())
	lineEnd := posLine(fset, ifStmt.Body.End())
	if hunkScoped && !lf.Hunks.OverlapsStrictlyAddedLines(lineStart, lineEnd) {
		return protocol.SidecarFinding{}, false
	}

	if isErrorHandledInBlock(info, ifStmt.Body, errObj) {
		return protocol.SidecarFinding{}, false
	}

	reason := "silently ignores the error without logging, wrapping, or returning it"
	if len(ifStmt.Body.List) == 0 {
		reason = "has an empty body that silently drops the error"
	} else if blockOnlyReturnsNilOrZero(ifStmt.Body) {
		reason = "returns nil/zero values without logging, wrapping, or propagating the error"
	}

	return protocol.SidecarFinding{
		Type:            "finding",
		RuleID:          protocol.FormatRuleID(rulePrefix, "swallowed-error"),
		Severity:        protocol.SeverityWarn,
		Path:            lf.RelPath,
		LineStart:       lineStart,
		LineEnd:         lineEnd,
		Title:           fmt.Sprintf("Swallowed error `%s` in `if %s != nil` block", errIdent.Name, errIdent.Name),
		Explanation:     fmt.Sprintf("Checked error `%s` (type `%s`) %s.", errIdent.Name, canonicalType(errObj.Type()), reason),
		RemediationHint: fmt.Sprintf("Propagate `%s` (e.g., `return fmt.Errorf(\"...: %%w\", %s)`), log it explicitly, or convert it into an explicit domain error.", errIdent.Name, errIdent.Name),
		HunkID:          lf.Hunks.FindHunkIDForNewSpan(lineStart, lineEnd),
		Category:        protocol.CategoryReliability,
	}, true
}

func extractErrorNotNilCheck(info *types.Info, cond ast.Expr) (*ast.Ident, types.Object) {
	bin, ok := cond.(*ast.BinaryExpr)
	if !ok || bin.Op != token.NEQ {
		return nil, nil
	}

	var cand *ast.Ident
	if isNilIdent(info, bin.Y) {
		cand, _ = bin.X.(*ast.Ident)
	} else if isNilIdent(info, bin.X) {
		cand, _ = bin.Y.(*ast.Ident)
	}
	if cand == nil {
		return nil, nil
	}

	obj := info.ObjectOf(cand)
	if obj == nil || !isErrorType(obj.Type()) {
		return nil, nil
	}
	return cand, obj
}

func isNilIdent(info *types.Info, expr ast.Expr) bool {
	id, ok := expr.(*ast.Ident)
	if !ok || id.Name != "nil" {
		return false
	}
	if info == nil {
		return true
	}
	_, isNil := info.ObjectOf(id).(*types.Nil)
	return isNil || info.ObjectOf(id) == nil
}

func isErrorHandledInBlock(info *types.Info, block *ast.BlockStmt, errObj types.Object) bool {
	if block == nil || len(block.List) == 0 {
		return false
	}

	handled := false
	ast.Inspect(block, func(n ast.Node) bool {
		if handled || n == nil {
			return false
		}
		switch node := n.(type) {
		case *ast.AssignStmt:
			// `_ = err` explicitly does NOT count as handling the error.
			if len(node.Lhs) == 1 && isBlankIdent(node.Lhs[0]) && len(node.Rhs) == 1 {
				if id, ok := node.Rhs[0].(*ast.Ident); ok && info.ObjectOf(id) == errObj {
					return false
				}
			}
			// Assigning err into a non-blank destination (e.g., outerErr = err or s.err = err) handles it.
			for i, rhs := range node.Rhs {
				if exprUsesObject(info, rhs, errObj) {
					if i < len(node.Lhs) && !isBlankIdent(node.Lhs[i]) {
						handled = true
						return false
					}
					if len(node.Rhs) == 1 && !allBlank(node.Lhs) {
						handled = true
						return false
					}
				}
			}

		case *ast.SendStmt:
			if exprUsesObject(info, node.Value, errObj) {
				handled = true
				return false
			}

		case *ast.ReturnStmt:
			for _, res := range node.Results {
				if exprUsesObject(info, res, errObj) {
					handled = true
					return false
				}
				// Returning a distinct non-nil error value (e.g. ErrNotFound or errors.New(...)) is explicit translation.
				if !isNilIdent(info, res) {
					if tv, ok := info.Types[res]; ok && isErrorType(tv.Type) {
						handled = true
						return false
					}
				}
			}

		case *ast.CallExpr:
			// Calling panic(...) or any function/method with errObj (logging, wrapping, errors.Is/As, recording) handles it.
			if isPanicOrLogCall(info, node) {
				handled = true
				return false
			}
			if exprUsesObject(info, node.Fun, errObj) {
				handled = true
				return false
			}
			for _, arg := range node.Args {
				if exprUsesObject(info, arg, errObj) {
					handled = true
					return false
				}
			}

		case *ast.CompositeLit:
			for _, elt := range node.Elts {
				if exprUsesObject(info, elt, errObj) {
					handled = true
					return false
				}
			}
		}
		return true
	})

	return handled
}

func exprUsesObject(info *types.Info, expr ast.Expr, target types.Object) bool {
	if expr == nil || target == nil {
		return false
	}
	found := false
	ast.Inspect(expr, func(n ast.Node) bool {
		if found || n == nil {
			return false
		}
		if id, ok := n.(*ast.Ident); ok && info.ObjectOf(id) == target {
			found = true
			return false
		}
		return true
	})
	return found
}

func allBlank(exprs []ast.Expr) bool {
	for _, e := range exprs {
		if !isBlankIdent(e) {
			return false
		}
	}
	return true
}

func isPanicOrLogCall(info *types.Info, call *ast.CallExpr) bool {
	switch fn := call.Fun.(type) {
	case *ast.Ident:
		if fn.Name == "panic" {
			return true
		}
	case *ast.SelectorExpr:
		name := strings.ToLower(fn.Sel.Name)
		// Check resolved stdlib/common logging packages or testing.T failure methods.
		if f := resolveCalleeFunc(info, call); f != nil && f.Pkg() != nil {
			pkgPath := f.Pkg().Path()
			if pkgPath == "log" || pkgPath == "log/slog" || pkgPath == "testing" ||
				strings.Contains(pkgPath, "zap") || strings.Contains(pkgPath, "logrus") ||
				strings.Contains(pkgPath, "zerolog") {
				return true
			}
		}
		if xIdent, ok := fn.X.(*ast.Ident); ok {
			xName := strings.ToLower(xIdent.Name)
			if xName == "log" || xName == "logger" || xName == "slog" {
				return true
			}
		}
		if strings.HasPrefix(name, "fatal") || strings.HasPrefix(name, "error") ||
			strings.HasPrefix(name, "warn") || strings.HasPrefix(name, "panic") {
			if xIdent, ok := fn.X.(*ast.Ident); ok && (xIdent.Name == "t" || xIdent.Name == "b" || xIdent.Name == "log" || xIdent.Name == "logger" || xIdent.Name == "slog") {
				return true
			}
		}
	}
	return false
}

func blockOnlyReturnsNilOrZero(block *ast.BlockStmt) bool {
	if block == nil || len(block.List) == 0 {
		return false
	}
	for _, stmt := range block.List {
		if _, ok := stmt.(*ast.ReturnStmt); ok {
			return true
		}
	}
	return false
}
