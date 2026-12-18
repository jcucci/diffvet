package protocol

import (
	"os"
	"path/filepath"
	"testing"
)

func TestSanitizeSafeRelPath(t *testing.T) {
	valid := map[string]string{
		"pkg/orders/service.go":   "pkg/orders/service.go",
		"./pkg/orders/service.go": "pkg/orders/service.go",
		`pkg\orders\service.go`:   "pkg/orders/service.go",
		"pkg//orders/./a.go":      "pkg/orders/a.go",
	}
	for in, want := range valid {
		got, ok := SanitizeSafeRelPath(in)
		if !ok || got != want {
			t.Errorf("SanitizeSafeRelPath(%q) = (%q, %v), want (%q, true)", in, got, ok, want)
		}
	}

	invalid := []string{
		"",
		"../outside.go",
		"pkg/../../outside.go",
		"/etc/passwd",
		`C:\repo\file.go`,
		"pkg/bad\x00.go",
		".",
	}
	for _, in := range invalid {
		if got, ok := SanitizeSafeRelPath(in); ok {
			t.Errorf("SanitizeSafeRelPath(%q) unexpectedly succeeded with %q", in, got)
		}
	}
}

func TestResolveAndToRepoRelativePath(t *testing.T) {
	root := t.TempDir()
	abs, ok := ResolveRepoPath(root, "pkg/orders/service.go")
	if !ok {
		t.Fatalf("ResolveRepoPath failed for valid relative path")
	}
	wantAbs := filepath.Join(root, "pkg", "orders", "service.go")
	if abs != wantAbs {
		t.Fatalf("ResolveRepoPath = %q, want %q", abs, wantAbs)
	}

	rel, ok := ToRepoRelativePath(root, abs)
	if !ok || rel != "pkg/orders/service.go" {
		t.Fatalf("ToRepoRelativePath = (%q, %v), want (%q, true)", rel, ok, "pkg/orders/service.go")
	}

	if _, ok := ResolveRepoPath(root, "../escape.go"); ok {
		t.Fatalf("ResolveRepoPath unexpectedly allowed traversal")
	}
	if _, ok := ToRepoRelativePath(root, filepath.Dir(root)); ok {
		t.Fatalf("ToRepoRelativePath unexpectedly allowed parent outside root")
	}
}

func TestSymlinkConfinementAndCanonicalization(t *testing.T) {
	outside := t.TempDir()
	secretFile := filepath.Join(outside, "secret.go")
	if err := os.WriteFile(secretFile, []byte("package secret\n"), 0o644); err != nil {
		t.Fatalf("write secret: %v", err)
	}

	realRoot := t.TempDir()
	pkgDir := filepath.Join(realRoot, "pkg")
	if err := os.MkdirAll(pkgDir, 0o755); err != nil {
		t.Fatalf("mkdir pkg: %v", err)
	}

	// Direct file symlink pointing outside repo_root MUST be rejected.
	fileLink := filepath.Join(pkgDir, "escape.go")
	if err := os.Symlink(secretFile, fileLink); err != nil {
		t.Fatalf("symlink file: %v", err)
	}
	if got, ok := ResolveRepoPath(realRoot, "pkg/escape.go"); ok {
		t.Fatalf("ResolveRepoPath unexpectedly allowed escaping file symlink -> %q", got)
	}

	// Non-existent leaf inside a symlinked directory pointing outside repo_root MUST be rejected.
	dirLink := filepath.Join(realRoot, "ext")
	if err := os.Symlink(outside, dirLink); err != nil {
		t.Fatalf("symlink dir: %v", err)
	}
	if got, ok := ResolveRepoPath(realRoot, "ext/newfile.go"); ok {
		t.Fatalf("ResolveRepoPath unexpectedly allowed escaping dir symlink -> %q", got)
	}

	// Symmetric canonicalization: symlinked repoRoot still maps real files cleanly.
	symlinkRootParent := t.TempDir()
	symlinkRoot := filepath.Join(symlinkRootParent, "repo-link")
	if err := os.Symlink(realRoot, symlinkRoot); err != nil {
		t.Fatalf("symlink root: %v", err)
	}
	validFile := filepath.Join(pkgDir, "ok.go")
	if err := os.WriteFile(validFile, []byte("package pkg\n"), 0o644); err != nil {
		t.Fatalf("write ok.go: %v", err)
	}
	rel, ok := ToRepoRelativePath(symlinkRoot, validFile)
	if !ok || rel != "pkg/ok.go" {
		t.Fatalf("ToRepoRelativePath with symlinked root = (%q, %v), want (%q, true)", rel, ok, "pkg/ok.go")
	}
}

func TestParseOptions(t *testing.T) {
	opts := ParseOptions(map[string]any{
		"hunk_scoped":   false,
		"caller_impact": false,
		"include_tests": false,
		"max_callers":   float64(10),
		"build_tags":    []any{"integration", "e2e"},
	})
	if opts.HunkScoped || opts.CallerImpact || opts.IncludeTests {
		t.Fatalf("expected boolean overrides to be false, got %+v", opts)
	}
	if opts.MaxCallers != 10 {
		t.Fatalf("MaxCallers = %d, want 10", opts.MaxCallers)
	}
	if len(opts.BuildTags) != 2 || opts.BuildTags[0] != "integration" || opts.BuildTags[1] != "e2e" {
		t.Fatalf("BuildTags = %v, want [integration e2e]", opts.BuildTags)
	}
}

func TestHunkSpanIndex(t *testing.T) {
	idx := NewHunkSpanIndex([]AnalyzeHunkRequest{
		{
			HunkID:       "h1",
			OldStart:     10,
			OldCount:     3,
			NewStart:     10,
			NewCount:     5,
			AddedLines:   []uint32{12, 13},
			RemovedLines: []uint32{11},
		},
	})

	if !idx.OverlapsAddedLines(12, 12) {
		t.Errorf("expected line 12 to overlap added lines")
	}
	if !idx.OverlapsStrictlyAddedLines(11, 12) {
		t.Errorf("expected 11..12 to overlap strictly added lines")
	}
	if idx.OverlapsStrictlyAddedLines(10, 11) {
		t.Errorf("did not expect 10..11 to overlap strictly added lines")
	}
	if !idx.OverlapsNewHunk(10, 10) {
		t.Errorf("expected line 10 to overlap new hunk")
	}
	if !idx.OverlapsOldHunk(11, 11) {
		t.Errorf("expected line 11 to overlap old hunk")
	}
	if idx.OverlapsOldHunk(20, 22) {
		t.Errorf("did not expect 20..22 to overlap old hunk")
	}
	if got := idx.FindHunkIDForNewSpan(12, 14); got != "h1" {
		t.Errorf("FindHunkIDForNewSpan = %q, want h1", got)
	}
	if got := idx.FindHunkIDForOldSpan(11, 11); got != "h1" {
		t.Errorf("FindHunkIDForOldSpan = %q, want h1", got)
	}
	if got := idx.AnchorNewLineForOldSpan(11, 11); got != 10 {
		t.Errorf("AnchorNewLineForOldSpan = %d, want 10", got)
	}
}
