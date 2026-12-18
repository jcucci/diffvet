// Package protocol defines the Deep Analyzer Sidecar Protocol v1 wire types,
// analyzer options parsing, path confinement helpers, and hunk coordinate indexing.
package protocol

import (
	"encoding/json"
	"io"
	"path/filepath"
	"strings"
)

const (
	// ProtocolVersion is the Deep Analyzer Sidecar Protocol major version supported by diffvet-go.
	ProtocolVersion = 1
	// AnalyzerName is the canonical sidecar binary identifier reported in hello messages.
	AnalyzerName = "diffvet-go"
	// AnalyzerVersion is the sidecar semantic version.
	AnalyzerVersion = "0.1.0"
	// DefaultRulePrefix is the rule prefix used when request.analyzer is omitted.
	DefaultRulePrefix = "go"
)

// FileStatus enumerates diffvet file statuses in AnalyzeFileRequest.
type FileStatus string

const (
	StatusAdded    FileStatus = "added"
	StatusModified FileStatus = "modified"
	StatusDeleted  FileStatus = "deleted"
	StatusRenamed  FileStatus = "renamed"
	StatusBinary   FileStatus = "binary"
)

// RuleSeverity enumerates diffvet finding severities.
type RuleSeverity string

const (
	SeverityInfo  RuleSeverity = "info"
	SeverityWarn  RuleSeverity = "warn"
	SeverityError RuleSeverity = "error"
)

// SeverityRank returns an ordering integer for deduplication (info < warn < error).
func SeverityRank(s RuleSeverity) int {
	switch s {
	case SeverityError:
		return 2
	case SeverityWarn:
		return 1
	default:
		return 0
	}
}

// RuleCategory enumerates diffvet high-level rule categories.
type RuleCategory string

const (
	CategorySecurity        RuleCategory = "security"
	CategoryScope           RuleCategory = "scope"
	CategoryObservability   RuleCategory = "observability"
	CategoryNoise           RuleCategory = "noise"
	CategoryEscapeHatch     RuleCategory = "escape_hatch"
	CategoryShortcut        RuleCategory = "shortcut"
	CategoryTests           RuleCategory = "tests"
	CategoryReliability     RuleCategory = "reliability"
	CategoryContract        RuleCategory = "contract"
	CategoryMaintainability RuleCategory = "maintainability"
	CategoryDuplication     RuleCategory = "duplication"
)

// DiagnosticLevel enumerates non-fatal sidecar diagnostic severities.
type DiagnosticLevel string

const (
	DiagnosticInfo DiagnosticLevel = "info"
	DiagnosticWarn DiagnosticLevel = "warn"
)

// AnalyzeRequest is the single-line JSON request sent by diffvet-core on stdin.
type AnalyzeRequest struct {
	ProtocolVersion uint32               `json:"protocol_version"`
	Analyzer        string               `json:"analyzer"`
	RepoRoot        string               `json:"repo_root"`
	SourceLabel     string               `json:"source_label"`
	Options         map[string]any       `json:"options"`
	Files           []AnalyzeFileRequest `json:"files"`
}

// AnalyzeFileRequest describes one changed file in an AnalyzeRequest.
type AnalyzeFileRequest struct {
	Path          string               `json:"path"`
	OldPath       *string              `json:"old_path,omitempty"`
	Status        FileStatus           `json:"status"`
	Hunks         []AnalyzeHunkRequest `json:"hunks"`
	BeforeContent *string              `json:"before_content,omitempty"`
	AfterContent  *string              `json:"after_content,omitempty"`
}

// AnalyzeHunkRequest describes one unified diff hunk in an AnalyzeFileRequest.
type AnalyzeHunkRequest struct {
	HunkID       string   `json:"hunk_id"`
	OldStart     uint32   `json:"old_start"`
	OldCount     uint32   `json:"old_count"`
	NewStart     uint32   `json:"new_start"`
	NewCount     uint32   `json:"new_count"`
	AddedLines   []uint32 `json:"added_lines"`
	RemovedLines []uint32 `json:"removed_lines"`
}

// SidecarHello is the initial Protocol v1 handshake message (`type = "hello"`).
type SidecarHello struct {
	Type            string `json:"type"`
	ProtocolVersion uint32 `json:"protocol_version"`
	Analyzer        string `json:"analyzer,omitempty"`
	Version         string `json:"version,omitempty"`
}

// NewHello builds the standard diffvet-go Protocol v1 hello record.
func NewHello() SidecarHello {
	return SidecarHello{
		Type:            "hello",
		ProtocolVersion: ProtocolVersion,
		Analyzer:        AnalyzerName,
		Version:         AnalyzerVersion,
	}
}

// SidecarFinding is a normalized finding anchored to a file/line span (`type = "finding"`).
type SidecarFinding struct {
	Type            string       `json:"type"`
	RuleID          string       `json:"rule_id"`
	Severity        RuleSeverity `json:"severity"`
	Path            string       `json:"path"`
	LineStart       uint32       `json:"line_start"`
	LineEnd         uint32       `json:"line_end,omitempty"`
	Title           string       `json:"title"`
	Explanation     string       `json:"explanation"`
	RemediationHint string       `json:"remediation_hint"`
	HunkID          string       `json:"hunk_id,omitempty"`
	Category        RuleCategory `json:"category,omitempty"`
	Symbol          string       `json:"symbol,omitempty"`
}

// SidecarMetadata is an optional symbol/caller impact metadata record (`type = "metadata"`).
type SidecarMetadata struct {
	Type        string         `json:"type"`
	Kind        string         `json:"kind"`
	Path        string         `json:"path"`
	LineStart   uint32         `json:"line_start,omitempty"`
	LineEnd     uint32         `json:"line_end,omitempty"`
	HunkID      string         `json:"hunk_id,omitempty"`
	Symbol      string         `json:"symbol,omitempty"`
	Summary     string         `json:"summary"`
	CallerCount *int           `json:"caller_count,omitempty"`
	Callers     []string       `json:"callers,omitempty"`
	Breaking    bool           `json:"breaking"`
	Attributes  map[string]any `json:"attributes,omitempty"`
}

// SidecarDiagnostic is a non-fatal operational notice (`type = "diagnostic"`).
type SidecarDiagnostic struct {
	Type    string          `json:"type"`
	Level   DiagnosticLevel `json:"level"`
	Message string          `json:"message"`
}

// NewDiagnostic constructs a SidecarDiagnostic record.
func NewDiagnostic(level DiagnosticLevel, message string) SidecarDiagnostic {
	return SidecarDiagnostic{
		Type:    "diagnostic",
		Level:   level,
		Message: message,
	}
}

// SidecarDone is the stream completion marker (`type = "done"`).
type SidecarDone struct {
	Type          string `json:"type"`
	FilesAnalyzed int    `json:"files_analyzed"`
	DurationMs    uint64 `json:"duration_ms"`
}

// NewDone constructs a SidecarDone record.
func NewDone(filesAnalyzed int, durationMs uint64) SidecarDone {
	return SidecarDone{
		Type:          "done",
		FilesAnalyzed: filesAnalyzed,
		DurationMs:    durationMs,
	}
}

// Writer streams NDJSON protocol messages to an io.Writer.
type Writer struct {
	enc *json.Encoder
}

// NewWriter creates a new NDJSON protocol writer without HTML escaping.
func NewWriter(w io.Writer) *Writer {
	enc := json.NewEncoder(w)
	enc.SetEscapeHTML(false)
	return &Writer{enc: enc}
}

// Write emits one NDJSON record followed by a newline.
func (w *Writer) Write(msg any) error {
	return w.enc.Encode(msg)
}

// AnalyzerOptions holds parsed sidecar configuration options from AnalyzeRequest.Options.
type AnalyzerOptions struct {
	HunkScoped   bool
	CallerImpact bool
	IncludeTests bool
	MaxCallers   int
	BuildTags    []string
}

// DefaultOptions returns the default review-focused options for diffvet-go.
func DefaultOptions() AnalyzerOptions {
	return AnalyzerOptions{
		HunkScoped:   true,
		CallerImpact: true,
		IncludeTests: true,
		MaxCallers:   25,
	}
}

// ParseOptions extracts recognized options from request.options with safe defaults.
func ParseOptions(raw map[string]any) AnalyzerOptions {
	opts := DefaultOptions()
	if raw == nil {
		return opts
	}

	if v, ok := raw["hunk_scoped"].(bool); ok {
		opts.HunkScoped = v
	}
	if v, ok := raw["caller_impact"].(bool); ok {
		opts.CallerImpact = v
	}
	if v, ok := raw["include_tests"].(bool); ok {
		opts.IncludeTests = v
	}
	if v, ok := raw["max_callers"].(float64); ok && v > 0 {
		opts.MaxCallers = int(v)
	}
	switch v := raw["build_tags"].(type) {
	case string:
		for _, tag := range strings.Split(v, ",") {
			if t := strings.TrimSpace(tag); t != "" {
				opts.BuildTags = append(opts.BuildTags, t)
			}
		}
	case []any:
		for _, item := range v {
			if s, ok := item.(string); ok {
				if t := strings.TrimSpace(s); t != "" {
					opts.BuildTags = append(opts.BuildTags, t)
				}
			}
		}
	}

	return opts
}

// FormatRuleID formats a canonical `<prefix>.<suffix>` external rule identifier.
func FormatRuleID(prefix, suffix string) string {
	trimmed := strings.TrimSpace(prefix)
	if trimmed == "" {
		trimmed = DefaultRulePrefix
	}
	return trimmed + "." + suffix
}

// NormalizeRelPath converts backslashes to forward slashes and strips leading "./".
func NormalizeRelPath(p string) string {
	forward := strings.ReplaceAll(p, "\\", "/")
	for strings.HasPrefix(forward, "./") {
		forward = strings.TrimPrefix(forward, "./")
	}
	return forward
}

// SanitizeSafeRelPath validates that relPath is strictly repository-relative
// with no parent traversal, root prefix, null bytes, or Windows drive prefix.
func SanitizeSafeRelPath(relPath string) (string, bool) {
	if relPath == "" || strings.ContainsRune(relPath, '\x00') {
		return "", false
	}
	norm := NormalizeRelPath(relPath)
	if norm == "" || strings.HasPrefix(norm, "/") {
		return "", false
	}
	if len(norm) >= 2 && ((norm[0] >= 'A' && norm[0] <= 'Z') || (norm[0] >= 'a' && norm[0] <= 'z')) && norm[1] == ':' {
		return "", false
	}

	parts := strings.Split(norm, "/")
	clean := make([]string, 0, len(parts))
	for _, part := range parts {
		if part == "" || part == "." {
			continue
		}
		if part == ".." {
			return "", false
		}
		clean = append(clean, part)
	}
	if len(clean) == 0 {
		return "", false
	}
	return strings.Join(clean, "/"), true
}

// canonicalizePath returns an absolute, symlink-resolved path. When p does not
// exist yet on disk (e.g. an added/deleted overlay file), symlinks are resolved
// on the deepest existing ancestor directory and the remaining relative tail is re-joined.
func canonicalizePath(p string) (string, bool) {
	abs, absErr := filepath.Abs(p)
	if absErr != nil {
		return "", false
	}
	abs = filepath.Clean(abs)
	if resolved, evalErr := filepath.EvalSymlinks(abs); evalErr == nil {
		return filepath.Clean(resolved), true
	}

	// Walk upward until we reach an existing ancestor so symlinked parent
	// directories are still resolved even when the leaf file does not exist.
	cur := abs
	var tail []string
	for {
		parent := filepath.Dir(cur)
		if parent == cur {
			return abs, true
		}
		tail = append(tail, filepath.Base(cur))
		cur = parent
		if resolved, evalErr := filepath.EvalSymlinks(cur); evalErr == nil {
			parts := make([]string, 0, len(tail)+1)
			parts = append(parts, resolved)
			for i := len(tail) - 1; i >= 0; i-- {
				parts = append(parts, tail[i])
			}
			return filepath.Clean(filepath.Join(parts...)), true
		}
	}
}

func isWithinRoot(canonRoot, canonPath string) (string, bool) {
	rel, relErr := filepath.Rel(canonRoot, canonPath)
	if relErr != nil || rel == "" || rel == "." || rel == ".." ||
		strings.HasPrefix(rel, ".."+string(filepath.Separator)) || filepath.IsAbs(rel) {
		return "", false
	}
	return rel, true
}

// ResolveRepoPath resolves a safe repository-relative path strictly confined inside
// repoRoot, rejecting both lexical traversal and symlinks escaping repoRoot.
func ResolveRepoPath(repoRoot, relPath string) (string, bool) {
	safe, ok := SanitizeSafeRelPath(relPath)
	if !ok {
		return "", false
	}
	canonRoot, ok := canonicalizePath(repoRoot)
	if !ok {
		return "", false
	}
	candidate := filepath.Join(canonRoot, filepath.FromSlash(safe))
	canonCandidate, ok := canonicalizePath(candidate)
	if !ok {
		return "", false
	}
	if _, ok := isWithinRoot(canonRoot, canonCandidate); !ok {
		return "", false
	}
	return canonCandidate, true
}

// ToRepoRelativePath converts an absolute path inside repoRoot back into a
// forward-slash repository-relative path, canonicalizing symlinks symmetrically.
func ToRepoRelativePath(repoRoot, absPath string) (string, bool) {
	canonRoot, ok := canonicalizePath(repoRoot)
	if !ok {
		return "", false
	}
	canonTarget, ok := canonicalizePath(absPath)
	if !ok {
		return "", false
	}
	rel, ok := isWithinRoot(canonRoot, canonTarget)
	if !ok {
		return "", false
	}
	return NormalizeRelPath(rel), true
}

// IsGoFile returns true when path has a `.go` extension (case-insensitive).
func IsGoFile(p string) bool {
	return strings.EqualFold(filepath.Ext(p), ".go")
}

// IsTestGoFile returns true when path ends with `_test.go`.
func IsTestGoFile(p string) bool {
	return strings.HasSuffix(strings.ToLower(p), "_test.go")
}
