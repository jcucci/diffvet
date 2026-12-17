using System.Diagnostics;
using Diffvet.Roslyn.Protocol;
using Diffvet.Roslyn.Workspace;

namespace Diffvet.Roslyn.Analysis;

public sealed record AnalysisExecutionResult(
    IReadOnlyList<SidecarFindingMessage> Findings,
    IReadOnlyList<SidecarMetadataMessage> Metadata,
    IReadOnlyList<SidecarDiagnosticMessage> Diagnostics,
    int FilesAnalyzed,
    long DurationMs);

public sealed class RoslynDiffAnalyzer
{
    public async Task<AnalysisExecutionResult> AnalyzeAsync(
        AnalyzeRequest request,
        CancellationToken cancellationToken = default)
    {
        var stopwatch = Stopwatch.StartNew();
        var findings = new List<SidecarFindingMessage>();
        var metadata = new List<SidecarMetadataMessage>();
        var diagnostics = new List<SidecarDiagnosticMessage>();

        var csFiles = request.Files
            .Where(f => f.Path.EndsWith(".cs", StringComparison.OrdinalIgnoreCase))
            .ToList();

        if (csFiles.Count == 0)
        {
            stopwatch.Stop();
            return new AnalysisExecutionResult(findings, metadata, diagnostics, 0, stopwatch.ElapsedMilliseconds);
        }

        using var loaded = await WorkspaceLoader.LoadAsync(request, cancellationToken).ConfigureAwait(false);
        diagnostics.AddRange(loaded.Diagnostics);

        var repoRoot = Path.GetFullPath(request.RepoRoot);
        var filesAnalyzed = 0;

        foreach (var file in csFiles)
        {
            cancellationToken.ThrowIfCancellationRequested();

            var fullPath = SolutionLocator.ResolveAgainstRoot(repoRoot, file.Path);
            var document = loaded.FindDocumentByFullPath(fullPath);
            var hunks = new HunkSpanIndex(file.Hunks);

            if (string.Equals(file.Status, "deleted", StringComparison.OrdinalIgnoreCase))
            {
                if (!string.IsNullOrWhiteSpace(file.BeforeContent))
                {
                    filesAnalyzed++;
                    var deletedApiResult = await PublicApiBreakingChangePass.AnalyzeDeletedFileAsync(
                        loaded.Solution,
                        fullPath,
                        file,
                        repoRoot,
                        hunks,
                        cancellationToken).ConfigureAwait(false);
                    findings.AddRange(deletedApiResult.Findings);
                    metadata.AddRange(deletedApiResult.Metadata);
                }

                continue;
            }

            if (document is null)
            {
                continue;
            }

            filesAnalyzed++;
            var compilation = await document.Project.GetCompilationAsync(cancellationToken).ConfigureAwait(false);
            var syntaxTree = await document.GetSyntaxTreeAsync(cancellationToken).ConfigureAwait(false);
            if (compilation is null || syntaxTree is null)
            {
                continue;
            }

            var semanticModel = compilation.GetSemanticModel(syntaxTree);

            // 1. Roslyn compiler/semantic diagnostics overlapping changed hunks.
            var compilerResult = CompilerDiagnosticsPass.Analyze(compilation, syntaxTree, file.Path, hunks);
            findings.AddRange(compilerResult.Findings);

            // 2. Breaking public API signature & visibility changes (+ cross-file caller impact metadata).
            var apiResult = await PublicApiBreakingChangePass.AnalyzeAsync(
                loaded.Solution,
                document,
                file,
                repoRoot,
                hunks,
                cancellationToken).ConfigureAwait(false);
            findings.AddRange(apiResult.Findings);
            metadata.AddRange(apiResult.Metadata);

            // 3. Semantic unused private members and local variables on changed hunks.
            var unusedFindings = await UnusedSymbolPass.AnalyzeAsync(
                loaded.Solution,
                document,
                semanticModel,
                syntaxTree,
                file.Path,
                hunks,
                compilerResult.UnusedDiagnosticLines,
                cancellationToken).ConfigureAwait(false);
            findings.AddRange(unusedFindings);

            // 4. Semantic swallowed exception detection beyond syntax-only AST matching.
            var swallowedFindings = SwallowedExceptionPass.Analyze(
                semanticModel,
                syntaxTree,
                file.Path,
                hunks,
                cancellationToken);
            findings.AddRange(swallowedFindings);
        }

        stopwatch.Stop();
        return new AnalysisExecutionResult(
            findings,
            metadata,
            diagnostics,
            filesAnalyzed,
            stopwatch.ElapsedMilliseconds);
    }
}
