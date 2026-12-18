// Package cli implements the command-line and stdio Protocol v1 runner for diffvet-go.
package cli

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"strings"
	"time"

	"github.com/jcucci/diffvet-go/internal/analysis"
	"github.com/jcucci/diffvet-go/internal/protocol"
)

const usageText = `Usage: diffvet-go [--stdio] [--version] [--help]

First-party Go Deep Analyzer sidecar for diffvet (Protocol v1).
Reads one JSON AnalyzeRequest from stdin and streams NDJSON records to stdout.

Options:
      --stdio    Run in JSON-over-stdio mode (default)
  -V, --version  Print version and exit
  -h, --help     Print this help message and exit
`

// Run executes the CLI argument parser and dispatches to RunStdio.
func Run(args []string, in io.Reader, out io.Writer, errOut io.Writer) int {
	for _, arg := range args {
		switch arg {
		case "--version", "-V":
			_, _ = fmt.Fprintf(out, "%s %s\n", protocol.AnalyzerName, protocol.AnalyzerVersion)
			return 0
		case "--help", "-h":
			_, _ = io.WriteString(out, usageText)
			return 0
		case "--stdio":
			continue
		default:
			_, _ = fmt.Fprintf(errOut, "%s: unrecognized argument %q (run with `--help` for usage)\n", protocol.AnalyzerName, arg)
			return 2
		}
	}

	return RunStdio(in, out, errOut)
}

// RunStdio reads one Protocol v1 AnalyzeRequest from in and streams NDJSON records to out.
// All non-JSON diagnostic logs are written strictly to errOut.
func RunStdio(in io.Reader, out io.Writer, errOut io.Writer) int {
	started := time.Now()
	writer := protocol.NewWriter(out)

	if err := writer.Write(protocol.NewHello()); err != nil {
		_, _ = fmt.Fprintf(errOut, "%s: failed to write hello record: %v\n", protocol.AnalyzerName, err)
		return 1
	}

	raw, err := io.ReadAll(in)
	if err != nil {
		_, _ = fmt.Fprintf(errOut, "%s: failed to read stdin: %v\n", protocol.AnalyzerName, err)
		return 1
	}
	trimmed := bytes.TrimSpace(raw)
	if len(trimmed) == 0 {
		_ = writer.Write(protocol.NewDiagnostic(protocol.DiagnosticWarn, "Empty analysis request received on stdin."))
		_ = writer.Write(protocol.NewDone(0, uint64(time.Since(started).Milliseconds())))
		return 0
	}

	var req protocol.AnalyzeRequest
	if err := json.Unmarshal(trimmed, &req); err != nil {
		_, _ = fmt.Fprintf(errOut, "%s: invalid request JSON: %v\n", protocol.AnalyzerName, err)
		return 2
	}

	if req.ProtocolVersion != protocol.ProtocolVersion {
		_ = writer.Write(protocol.NewDiagnostic(
			protocol.DiagnosticWarn,
			fmt.Sprintf("Unsupported protocol_version %d; expected %d.", req.ProtocolVersion, protocol.ProtocolVersion),
		))
		_ = writer.Write(protocol.NewDone(0, uint64(time.Since(started).Milliseconds())))
		return 0
	}

	// Fast empty-file doctor probe: emit hello + done immediately without invoking go/packages.
	if len(req.Files) == 0 {
		_ = writer.Write(protocol.NewDone(0, uint64(time.Since(started).Milliseconds())))
		return 0
	}

	// Ensure non-empty repo_root for actual file analysis.
	if strings.TrimSpace(req.RepoRoot) == "" {
		_ = writer.Write(protocol.NewDiagnostic(protocol.DiagnosticWarn, "AnalyzeRequest.repo_root is empty; skipping analysis."))
		_ = writer.Write(protocol.NewDone(0, uint64(time.Since(started).Milliseconds())))
		return 0
	}

	res := analysis.Analyze(req)

	for _, diag := range res.Diagnostics {
		if err := writer.Write(diag); err != nil {
			_, _ = fmt.Fprintf(errOut, "%s: failed to write diagnostic: %v\n", protocol.AnalyzerName, err)
			return 1
		}
	}
	for _, finding := range res.Findings {
		if err := writer.Write(finding); err != nil {
			_, _ = fmt.Fprintf(errOut, "%s: failed to write finding: %v\n", protocol.AnalyzerName, err)
			return 1
		}
	}
	for _, meta := range res.Metadata {
		if err := writer.Write(meta); err != nil {
			_, _ = fmt.Fprintf(errOut, "%s: failed to write metadata: %v\n", protocol.AnalyzerName, err)
			return 1
		}
	}

	if err := writer.Write(protocol.NewDone(res.FilesAnalyzed, res.DurationMs)); err != nil {
		_, _ = fmt.Fprintf(errOut, "%s: failed to write done record: %v\n", protocol.AnalyzerName, err)
		return 1
	}

	return 0
}
