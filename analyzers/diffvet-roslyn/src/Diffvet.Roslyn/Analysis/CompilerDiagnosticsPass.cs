using Diffvet.Roslyn.Protocol;
using Microsoft.CodeAnalysis;

namespace Diffvet.Roslyn.Analysis;

public sealed record CompilerDiagnosticsResult(
    IReadOnlyList<SidecarFindingMessage> Findings,
    IReadOnlySet<int> UnusedDiagnosticLines);

public static class CompilerDiagnosticsPass
{
    private static readonly HashSet<string> UnusedSymbolDiagnosticIds = new(StringComparer.Ordinal)
    {
        "CS0168", // Variable declared but never used
        "CS0169", // Field is never used
        "CS0219", // Variable is assigned but its value is never used
        "CS0414", // Field is assigned but its value is never used
        "CS8321", // Local function is declared but never used
    };

    public static CompilerDiagnosticsResult Analyze(
        Compilation compilation,
        SyntaxTree syntaxTree,
        string relativePath,
        HunkSpanIndex hunks)
    {
        var findings = new List<SidecarFindingMessage>();
        var unusedLines = new HashSet<int>();

        foreach (var diagnostic in compilation.GetDiagnostics())
        {
            if (diagnostic.IsSuppressed ||
                diagnostic.Location.SourceTree != syntaxTree ||
                diagnostic.Severity is not (DiagnosticSeverity.Error or DiagnosticSeverity.Warning))
            {
                continue;
            }

            var lineSpan = diagnostic.Location.GetMappedLineSpan();
            var startLine = lineSpan.StartLinePosition.Line + 1;
            var endLine = Math.Max(startLine, lineSpan.EndLinePosition.Line + 1);

            if (!hunks.OverlapsAddedLines(startLine, endLine) && !hunks.OverlapsNewHunk(startLine, endLine))
            {
                continue;
            }

            if (UnusedSymbolDiagnosticIds.Contains(diagnostic.Id))
            {
                for (var line = startLine; line <= endLine; line++)
                {
                    unusedLines.Add(line);
                }
            }

            var severity = diagnostic.Severity == DiagnosticSeverity.Error ? "error" : "warn";
            var message = diagnostic.GetMessage();
            var hunkId = hunks.FindHunkIdForNewSpan(startLine, endLine);

            findings.Add(new SidecarFindingMessage(
                RuleId: $"roslyn.{diagnostic.Id}",
                Severity: severity,
                Path: relativePath,
                LineStart: startLine,
                LineEnd: endLine,
                Title: $"{message} ({diagnostic.Id})",
                Explanation: $"Roslyn compiler diagnostic {diagnostic.Id}: {message}",
                RemediationHint: BuildRemediationHint(diagnostic),
                HunkId: hunkId,
                Category: MapCategory(diagnostic)));
        }

        return new CompilerDiagnosticsResult(findings, unusedLines);
    }

    private static string BuildRemediationHint(Diagnostic diagnostic)
    {
        if (UnusedSymbolDiagnosticIds.Contains(diagnostic.Id))
        {
            return $"Remove the unused symbol or reference it meaningfully to resolve {diagnostic.Id}.";
        }

        if (diagnostic.Id.StartsWith("CS86", StringComparison.Ordinal))
        {
            return $"Add an explicit null check, guard, or non-nullable annotation to resolve nullability diagnostic {diagnostic.Id}.";
        }

        return diagnostic.Severity == DiagnosticSeverity.Error
            ? $"Fix compiler error {diagnostic.Id} so the project compiles cleanly."
            : $"Address compiler warning {diagnostic.Id} in the modified code instead of suppressing it.";
    }

    private static string MapCategory(Diagnostic diagnostic)
    {
        if (diagnostic.Id.StartsWith("CS86", StringComparison.Ordinal) ||
            diagnostic.Severity == DiagnosticSeverity.Error)
        {
            return "reliability";
        }

        return "maintainability";
    }
}
