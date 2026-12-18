package cli

import (
	"bytes"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/jcucci/diffvet-go/internal/protocol"
)

func TestCLIFlags(t *testing.T) {
	t.Run("version", func(t *testing.T) {
		for _, flag := range []string{"--version", "-V"} {
			var out, errOut bytes.Buffer
			code := Run([]string{flag}, strings.NewReader(""), &out, &errOut)
			if code != 0 {
				t.Fatalf("%s exit code = %d, want 0", flag, code)
			}
			want := protocol.AnalyzerName + " " + protocol.AnalyzerVersion + "\n"
			if out.String() != want {
				t.Fatalf("%s stdout = %q, want %q", flag, out.String(), want)
			}
			if errOut.Len() != 0 {
				t.Fatalf("%s unexpected stderr: %q", flag, errOut.String())
			}
		}
	})

	t.Run("help", func(t *testing.T) {
		for _, flag := range []string{"--help", "-h"} {
			var out, errOut bytes.Buffer
			code := Run([]string{flag}, strings.NewReader(""), &out, &errOut)
			if code != 0 {
				t.Fatalf("%s exit code = %d, want 0", flag, code)
			}
			if !strings.Contains(out.String(), "Usage: diffvet-go") {
				t.Fatalf("%s stdout missing usage: %q", flag, out.String())
			}
			if errOut.Len() != 0 {
				t.Fatalf("%s unexpected stderr: %q", flag, errOut.String())
			}
		}
	})

	t.Run("unknown flag", func(t *testing.T) {
		var out, errOut bytes.Buffer
		code := Run([]string{"--bogus"}, strings.NewReader(""), &out, &errOut)
		if code != 2 {
			t.Fatalf("unknown flag exit code = %d, want 2", code)
		}
		if out.Len() != 0 {
			t.Fatalf("unknown flag wrote to stdout: %q", out.String())
		}
		if !strings.Contains(errOut.String(), "unrecognized argument") {
			t.Fatalf("unknown flag stderr = %q", errOut.String())
		}
	})
}

func TestDoctorProbeEmptyFilesIsFastAndValidNDJSON(t *testing.T) {
	// Even with a non-existent repo_root, empty files=[] must immediately emit hello + done
	// without invoking go/packages.
	req := `{"protocol_version":1,"analyzer":"go","repo_root":"/nonexistent/doctor/probe","source_label":"doctor","options":{},"files":[]}`
	var out, errOut bytes.Buffer
	code := Run([]string{"--stdio"}, strings.NewReader(req+"\n"), &out, &errOut)
	if code != 0 {
		t.Fatalf("doctor probe exit = %d, stderr = %q", code, errOut.String())
	}
	if errOut.Len() != 0 {
		t.Fatalf("doctor probe unexpected stderr: %q", errOut.String())
	}

	lines := nonEmptyLines(out.String())
	if len(lines) != 2 {
		t.Fatalf("doctor probe emitted %d lines, want 2 (hello + done):\n%s", len(lines), out.String())
	}

	var hello protocol.SidecarHello
	if err := json.Unmarshal([]byte(lines[0]), &hello); err != nil {
		t.Fatalf("invalid hello JSON: %v", err)
	}
	if hello.Type != "hello" || hello.ProtocolVersion != 1 || hello.Analyzer != "diffvet-go" {
		t.Fatalf("unexpected hello record: %+v", hello)
	}

	var done protocol.SidecarDone
	if err := json.Unmarshal([]byte(lines[1]), &done); err != nil {
		t.Fatalf("invalid done JSON: %v", err)
	}
	if done.Type != "done" || done.FilesAnalyzed != 0 {
		t.Fatalf("unexpected done record: %+v", done)
	}
}

func TestProtocolErrorHandling(t *testing.T) {
	t.Run("invalid JSON writes stderr and exits 2", func(t *testing.T) {
		var out, errOut bytes.Buffer
		code := RunStdio(strings.NewReader("{not-json"), &out, &errOut)
		if code != 2 {
			t.Fatalf("exit code = %d, want 2", code)
		}
		if !strings.Contains(errOut.String(), "invalid request JSON") {
			t.Fatalf("stderr = %q, want invalid request JSON", errOut.String())
		}
	})

	t.Run("unsupported protocol version emits diagnostic warning and done", func(t *testing.T) {
		var out, errOut bytes.Buffer
		req := `{"protocol_version":99,"analyzer":"go","repo_root":"/tmp","files":[]}`
		code := RunStdio(strings.NewReader(req), &out, &errOut)
		if code != 0 {
			t.Fatalf("exit code = %d, want 0", code)
		}
		lines := nonEmptyLines(out.String())
		if len(lines) != 3 {
			t.Fatalf("expected 3 NDJSON lines (hello, diagnostic, done), got %d:\n%s", len(lines), out.String())
		}
		var diag protocol.SidecarDiagnostic
		if err := json.Unmarshal([]byte(lines[1]), &diag); err != nil {
			t.Fatalf("invalid diagnostic JSON: %v", err)
		}
		if diag.Type != "diagnostic" || diag.Level != protocol.DiagnosticWarn || !strings.Contains(diag.Message, "Unsupported protocol_version 99") {
			t.Fatalf("unexpected diagnostic: %+v", diag)
		}
	})

	t.Run("empty stdin emits diagnostic warning and done", func(t *testing.T) {
		var out, errOut bytes.Buffer
		code := RunStdio(strings.NewReader("   \n"), &out, &errOut)
		if code != 0 {
			t.Fatalf("exit code = %d, want 0", code)
		}
		lines := nonEmptyLines(out.String())
		if len(lines) != 3 {
			t.Fatalf("expected 3 NDJSON lines, got %d:\n%s", len(lines), out.String())
		}
	})
}

func TestEndToEndStdioNDJSONStream(t *testing.T) {
	root := t.TempDir()
	mustWrite := func(rel, content string) {
		t.Helper()
		full := filepath.Join(root, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatalf("mkdir %s: %v", full, err)
		}
		if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
			t.Fatalf("write %s: %v", full, err)
		}
	}

	beforeAPI := `package api

func Greet(name string) error {
	return nil
}
`
	afterAPI := `package api

func Greet(id int) error {
	runCheck()
	return nil
}

func runCheck() error { return nil }
`
	mustWrite("go.mod", "module example.com/e2e\n\ngo 1.24\n")
	mustWrite("api/api.go", beforeAPI)
	mustWrite("app/app.go", `package app

import "example.com/e2e/api"

func Run() error {
	return api.Greet("world")
}
`)

	req := protocol.AnalyzeRequest{
		ProtocolVersion: 1,
		Analyzer:        "go",
		RepoRoot:        root,
		SourceLabel:     "working tree",
		Options:         map[string]any{"hunk_scoped": true, "caller_impact": true},
		Files: []protocol.AnalyzeFileRequest{
			{
				Path:   "api/api.go",
				Status: protocol.StatusModified,
				Hunks: []protocol.AnalyzeHunkRequest{
					{
						HunkID:       "hunk-e2e",
						OldStart:     3,
						OldCount:     3,
						NewStart:     3,
						NewCount:     6,
						AddedLines:   []uint32{3, 4, 8},
						RemovedLines: []uint32{3},
					},
				},
				BeforeContent: &beforeAPI,
				AfterContent:  &afterAPI,
			},
		},
	}

	reqBytes, err := json.Marshal(req)
	if err != nil {
		t.Fatalf("marshal request: %v", err)
	}

	var out, errOut bytes.Buffer
	code := Run([]string{"--stdio"}, bytes.NewReader(append(reqBytes, '\n')), &out, &errOut)
	if code != 0 {
		t.Fatalf("Run exit = %d, stderr = %q", code, errOut.String())
	}
	if errOut.Len() != 0 {
		t.Fatalf("expected empty stderr, got %q", errOut.String())
	}

	lines := nonEmptyLines(out.String())
	if len(lines) < 4 {
		t.Fatalf("expected >= 4 NDJSON lines (hello, findings, metadata, done), got %d:\n%s", len(lines), out.String())
	}

	var sawHello, sawBreakingFinding, sawUncheckedFinding, sawMeta, sawDone bool
	for i, line := range lines {
		var envelope struct {
			Type string `json:"type"`
		}
		if err := json.Unmarshal([]byte(line), &envelope); err != nil {
			t.Fatalf("line %d is not valid JSON: %v\n%s", i, err, line)
		}
		switch envelope.Type {
		case "hello":
			if i != 0 {
				t.Errorf("hello record must be first line, found at %d", i)
			}
			sawHello = true
		case "finding":
			var f protocol.SidecarFinding
			if err := json.Unmarshal([]byte(line), &f); err != nil {
				t.Fatalf("unmarshal finding: %v", err)
			}
			if f.RuleID == "go.api-breaking-change" && f.Category == protocol.CategoryContract {
				sawBreakingFinding = true
			}
			if f.RuleID == "go.unchecked-error" {
				sawUncheckedFinding = true
			}
		case "metadata":
			var m protocol.SidecarMetadata
			if err := json.Unmarshal([]byte(line), &m); err != nil {
				t.Fatalf("unmarshal metadata: %v", err)
			}
			if m.Kind == "public_api_impact" && m.Breaking && m.CallerCount != nil && *m.CallerCount == 1 {
				sawMeta = true
			}
		case "done":
			if i != len(lines)-1 {
				t.Errorf("done record must be last line, found at %d", i)
			}
			var d protocol.SidecarDone
			if err := json.Unmarshal([]byte(line), &d); err != nil {
				t.Fatalf("unmarshal done: %v", err)
			}
			if d.FilesAnalyzed != 1 {
				t.Errorf("done.files_analyzed = %d, want 1", d.FilesAnalyzed)
			}
			sawDone = true
		}
	}

	if !sawHello || !sawBreakingFinding || !sawUncheckedFinding || !sawMeta || !sawDone {
		t.Fatalf("missing expected NDJSON records: hello=%v breaking=%v unchecked=%v meta=%v done=%v\noutput:\n%s",
			sawHello, sawBreakingFinding, sawUncheckedFinding, sawMeta, sawDone, out.String())
	}
}

func nonEmptyLines(s string) []string {
	var out []string
	for _, line := range strings.Split(s, "\n") {
		if trimmed := strings.TrimSpace(line); trimmed != "" {
			out = append(out, trimmed)
		}
	}
	return out
}
