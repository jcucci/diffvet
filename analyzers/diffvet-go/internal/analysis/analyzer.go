package analysis

import (
	"fmt"
	"sort"
	"strings"
	"time"

	"github.com/jcucci/diffvet-go/internal/protocol"
	"github.com/jcucci/diffvet-go/internal/workspace"
)

// Result aggregates all protocol records produced for one AnalyzeRequest.
type Result struct {
	Findings      []protocol.SidecarFinding
	Metadata      []protocol.SidecarMetadata
	Diagnostics   []protocol.SidecarDiagnostic
	FilesAnalyzed int
	DurationMs    uint64
}

// Analyze executes the full diffvet-go semantic pipeline for an AnalyzeRequest.
func Analyze(req protocol.AnalyzeRequest) Result {
	started := time.Now()
	opts := protocol.ParseOptions(req.Options)
	rulePrefix := req.Analyzer
	if strings.TrimSpace(rulePrefix) == "" {
		rulePrefix = protocol.DefaultRulePrefix
	}

	ws := workspace.Load(req.RepoRoot, req.Files, opts)

	var findings []protocol.SidecarFinding
	var metadata []protocol.SidecarMetadata
	diagnostics := append([]protocol.SidecarDiagnostic(nil), ws.Diagnostics...)

	modByRoot := make(map[string]*workspace.ModuleSnapshot, len(ws.Modules))
	filesByMod := make(map[string][]*workspace.LoadedFile, len(ws.Modules))
	for _, m := range ws.Modules {
		modByRoot[m.Root] = m
	}

	var callerIdx *workspaceCallerIndex
	filesAnalyzed := 0
	for _, lf := range ws.Files {
		modSnap := modByRoot[lf.ModuleRoot]
		filesByMod[lf.ModuleRoot] = append(filesByMod[lf.ModuleRoot], lf)

		if lf.AfterPkg != nil || lf.BeforePkg != nil {
			filesAnalyzed++
		}

		// 1. Breaking exported API contracts & interface drift + cross-package caller blast radius.
		apiChanges := detectBreakingAPIChanges(lf, modSnap)
		if len(apiChanges) > 0 && opts.CallerImpact && callerIdx == nil {
			// Build the workspace caller index lazily once only when breaking API changes exist.
			callerIdx = buildCallerIndex(ws)
		}
		for _, change := range apiChanges {
			var impact CallerImpact
			if opts.CallerImpact {
				impact = callerIdx.lookup(change, opts.MaxCallers)
			}
			f, m := buildAPIBreakingRecords(lf.RelPath, change, impact, rulePrefix)
			findings = append(findings, f)
			metadata = append(metadata, m)
		}

		if lf.Request.Status == protocol.StatusDeleted {
			continue
		}

		// 2. Semantic error-handling review smells (`go.unchecked-error`, `go.swallowed-error`).
		findings = append(findings, runErrorHandlingPass(lf, opts.HunkScoped, rulePrefix)...)

		// 3. Unused newly added unexported symbols (`go.unused-symbol`).
		findings = append(findings, runUnusedSymbolPass(lf, modSnap, opts.HunkScoped, rulePrefix)...)
	}

	// 4. Hunk-scoped compiler & targeted golang.org/x/tools/go/analysis vet passes.
	for _, modSnap := range ws.Modules {
		modFiles := filesByMod[modSnap.Root]
		if len(modFiles) == 0 {
			continue
		}
		vetFindings, vetNotices := runVetAndTypecheckPass(ws, modSnap, modFiles, opts.HunkScoped, rulePrefix)
		findings = append(findings, vetFindings...)
		diagnostics = append(diagnostics, vetNotices...)
	}

	elapsedMs := uint64(time.Since(started).Milliseconds())
	return Result{
		Findings:      dedupAndSortFindings(findings),
		Metadata:      sortMetadata(metadata),
		Diagnostics:   dedupDiagnostics(diagnostics),
		FilesAnalyzed: filesAnalyzed,
		DurationMs:    elapsedMs,
	}
}

func buildAPIBreakingRecords(
	relPath string,
	change APIBreakingChange,
	impact CallerImpact,
	rulePrefix string,
) (protocol.SidecarFinding, protocol.SidecarMetadata) {
	callerNote := formatCallerSummary(impact)
	explanation := change.Explanation
	if impact.CallerCount > 0 {
		explanation = fmt.Sprintf("%s (%s.)", change.Explanation, callerNote)
	}

	finding := protocol.SidecarFinding{
		Type:            "finding",
		RuleID:          protocol.FormatRuleID(rulePrefix, "api-breaking-change"),
		Severity:        protocol.SeverityError,
		Path:            relPath,
		LineStart:       change.LineStart,
		LineEnd:         change.LineEnd,
		Title:           change.Title,
		Explanation:     explanation,
		RemediationHint: change.RemediationHint,
		HunkID:          change.HunkID,
		Category:        protocol.CategoryContract,
		Symbol:          change.Symbol,
	}

	attrs := map[string]any{
		"change_kind": change.ChangeKind,
		"symbol_kind": change.SymbolKind,
	}
	if change.DeclPkgPath != "" {
		attrs["package"] = change.DeclPkgPath
	}
	if len(impact.AffectedPackages) > 0 {
		attrs["affected_packages"] = impact.AffectedPackages
	}

	summary := fmt.Sprintf("%s (no workspace callers detected)", change.Title)
	if impact.CallerCount > 0 {
		summary = fmt.Sprintf("%s (%s)", change.Title, callerNote)
	}

	callerCount := impact.CallerCount
	meta := protocol.SidecarMetadata{
		Type:        "metadata",
		Kind:        "public_api_impact",
		Path:        relPath,
		LineStart:   change.LineStart,
		LineEnd:     change.LineEnd,
		HunkID:      change.HunkID,
		Symbol:      change.Symbol,
		Summary:     summary,
		CallerCount: &callerCount,
		Callers:     impact.Callers,
		Breaking:    true,
		Attributes:  attrs,
	}

	return finding, meta
}

func formatCallerSummary(impact CallerImpact) string {
	noun := "workspace callers"
	if impact.CallerCount == 1 {
		noun = "workspace caller"
	}
	if len(impact.AffectedPackages) == 0 {
		return fmt.Sprintf("%d %s impacted", impact.CallerCount, noun)
	}
	quoted := make([]string, len(impact.AffectedPackages))
	for i, p := range impact.AffectedPackages {
		quoted[i] = "`" + p + "`"
	}
	return fmt.Sprintf("%d %s impacted across %s", impact.CallerCount, noun, strings.Join(quoted, ", "))
}

func dedupAndSortFindings(findings []protocol.SidecarFinding) []protocol.SidecarFinding {
	bestByKey := make(map[string]protocol.SidecarFinding, len(findings))
	for _, f := range findings {
		key := fmt.Sprintf("%s::%d::%s::%s::%s", f.Path, f.LineStart, f.RuleID, f.Symbol, f.Title)
		if existing, ok := bestByKey[key]; !ok || protocol.SeverityRank(f.Severity) > protocol.SeverityRank(existing.Severity) {
			bestByKey[key] = f
		}
	}

	out := make([]protocol.SidecarFinding, 0, len(bestByKey))
	for _, f := range bestByKey {
		out = append(out, f)
	}
	sort.Slice(out, func(i, j int) bool {
		if out[i].Path != out[j].Path {
			return out[i].Path < out[j].Path
		}
		if out[i].LineStart != out[j].LineStart {
			return out[i].LineStart < out[j].LineStart
		}
		if out[i].LineEnd != out[j].LineEnd {
			return out[i].LineEnd < out[j].LineEnd
		}
		if out[i].RuleID != out[j].RuleID {
			return out[i].RuleID < out[j].RuleID
		}
		return out[i].Title < out[j].Title
	})
	return out
}

func sortMetadata(metadata []protocol.SidecarMetadata) []protocol.SidecarMetadata {
	out := append([]protocol.SidecarMetadata(nil), metadata...)
	sort.Slice(out, func(i, j int) bool {
		if out[i].Path != out[j].Path {
			return out[i].Path < out[j].Path
		}
		if out[i].LineStart != out[j].LineStart {
			return out[i].LineStart < out[j].LineStart
		}
		if out[i].Symbol != out[j].Symbol {
			return out[i].Symbol < out[j].Symbol
		}
		return out[i].Summary < out[j].Summary
	})
	return out
}

func dedupDiagnostics(diags []protocol.SidecarDiagnostic) []protocol.SidecarDiagnostic {
	seen := make(map[string]struct{}, len(diags))
	out := make([]protocol.SidecarDiagnostic, 0, len(diags))
	for _, d := range diags {
		key := string(d.Level) + "::" + d.Message
		if _, ok := seen[key]; !ok {
			seen[key] = struct{}{}
			out = append(out, d)
		}
	}
	return out
}
