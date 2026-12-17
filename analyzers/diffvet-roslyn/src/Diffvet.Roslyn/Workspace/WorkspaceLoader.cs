using System.Text.Json;
using Diffvet.Roslyn.Protocol;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.MSBuild;
using Microsoft.CodeAnalysis.Text;

namespace Diffvet.Roslyn.Workspace;

public sealed class LoadedWorkspace : IDisposable
{
    private readonly Microsoft.CodeAnalysis.Workspace _workspace;

    public LoadedWorkspace(
        Microsoft.CodeAnalysis.Workspace workspace,
        Solution solution,
        IReadOnlyList<SidecarDiagnosticMessage> diagnostics,
        bool usedMsBuild)
    {
        _workspace = workspace;
        Solution = solution;
        Diagnostics = diagnostics;
        UsedMsBuild = usedMsBuild;
    }

    public Solution Solution { get; }

    public IReadOnlyList<SidecarDiagnosticMessage> Diagnostics { get; }

    public bool UsedMsBuild { get; }

    public Document? FindDocumentByFullPath(string fullPath)
    {
        var normalized = Path.GetFullPath(fullPath);
        foreach (var project in Solution.Projects)
        {
            foreach (var doc in project.Documents)
            {
                if (!string.IsNullOrEmpty(doc.FilePath) &&
                    string.Equals(Path.GetFullPath(doc.FilePath), normalized, StringComparison.OrdinalIgnoreCase))
                {
                    return doc;
                }
            }
        }

        return null;
    }

    public void Dispose() => _workspace.Dispose();
}

public static class WorkspaceLoader
{
    public static async Task<LoadedWorkspace> LoadAsync(
        AnalyzeRequest request,
        CancellationToken cancellationToken)
    {
        var diagnostics = new List<SidecarDiagnosticMessage>();
        var repoRoot = Path.GetFullPath(request.RepoRoot);
        var changedPaths = request.Files.Select(f => f.Path).ToList();
        var target = SolutionLocator.Discover(repoRoot, changedPaths, request.Options);

        var useMsBuild = !IsFallbackForced(request.Options) &&
                         (target.SolutionPath is not null || target.ProjectPaths.Count > 0);

        if (useMsBuild)
        {
            var msBuildResult = await TryLoadMsBuildWorkspaceAsync(
                repoRoot,
                target,
                request,
                diagnostics,
                cancellationToken).ConfigureAwait(false);
            if (msBuildResult is not null)
            {
                return msBuildResult;
            }
        }

        return await BuildAdhocWorkspaceAsync(repoRoot, request, diagnostics, cancellationToken)
            .ConfigureAwait(false);
    }

    private static async Task<LoadedWorkspace?> TryLoadMsBuildWorkspaceAsync(
        string repoRoot,
        WorkspaceTarget target,
        AnalyzeRequest request,
        List<SidecarDiagnosticMessage> diagnostics,
        CancellationToken cancellationToken)
    {
        MSBuildWorkspace? workspace = null;
        var transferredOwnership = false;
        try
        {
            var properties = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
            {
                ["DesignTimeBuild"] = "true",
            };
            if (request.Options is not null &&
                request.Options.TryGetValue("configuration", out var cfgElem) &&
                cfgElem.ValueKind == JsonValueKind.String &&
                !string.IsNullOrWhiteSpace(cfgElem.GetString()))
            {
                properties["Configuration"] = cfgElem.GetString()!.Trim();
            }

            workspace = MSBuildWorkspace.Create(properties);
            var failureCount = 0;
            string? firstFailure = null;
            workspace.RegisterWorkspaceFailedHandler(args =>
            {
                if (args.Diagnostic.Kind == WorkspaceDiagnosticKind.Failure)
                {
                    failureCount++;
                    firstFailure ??= args.Diagnostic.Message;
                }
            });

            if (target.SolutionPath is not null)
            {
                await workspace.OpenSolutionAsync(target.SolutionPath, cancellationToken: cancellationToken)
                    .ConfigureAwait(false);
            }
            else
            {
                foreach (var projPath in target.ProjectPaths)
                {
                    await workspace.OpenProjectAsync(projPath, cancellationToken: cancellationToken)
                        .ConfigureAwait(false);
                }
            }

            if (!workspace.CurrentSolution.Projects.Any())
            {
                diagnostics.Add(new SidecarDiagnosticMessage(
                    "warn",
                    "MSBuild workspace loaded 0 projects; falling back to Roslyn ad-hoc compilation."));
                return null;
            }

            if (failureCount > 0)
            {
                diagnostics.Add(new SidecarDiagnosticMessage(
                    "warn",
                    $"MSBuild workspace reported {failureCount} load diagnostic(s) (first: {Truncate(firstFailure ?? string.Empty, 160)})."));
            }

            var solution = OverlayDiffContents(workspace.CurrentSolution, repoRoot, request.Files);

            // Verify at least one changed non-deleted C# file resolved into a project with references.
            var hasMatchedDoc = request.Files.Any(file =>
            {
                if (string.Equals(file.Status, "deleted", StringComparison.OrdinalIgnoreCase))
                {
                    return true;
                }

                var full = SolutionLocator.ResolveAgainstRoot(repoRoot, file.Path);
                return solution.Projects.Any(p =>
                    p.Documents.Any(d =>
                        !string.IsNullOrEmpty(d.FilePath) &&
                        string.Equals(Path.GetFullPath(d.FilePath), full, StringComparison.OrdinalIgnoreCase)));
            });

            if (!hasMatchedDoc)
            {
                diagnostics.Add(new SidecarDiagnosticMessage(
                    "warn",
                    "Changed C# files were not part of the discovered MSBuild projects; falling back to Roslyn ad-hoc workspace."));
                return null;
            }

            // Ensure every project has core metadata references (e.g., if the project wasn't restored yet).
            var hasMissingCoreReferences = solution.Projects.Any(p => !p.MetadataReferences.Any());
            if (hasMissingCoreReferences)
            {
                var fallbackRefs = GetTrustedPlatformReferences();
                foreach (var projectId in solution.ProjectIds)
                {
                    var proj = solution.GetProject(projectId);
                    if (proj is not null && !proj.MetadataReferences.Any())
                    {
                        solution = solution.WithProjectMetadataReferences(projectId, fallbackRefs);
                    }
                }

                diagnostics.Add(new SidecarDiagnosticMessage(
                    "warn",
                    "One or more MSBuild projects lacked restored references; supplemented with runtime BCL references."));
            }

            var loaded = new LoadedWorkspace(workspace, solution, diagnostics, usedMsBuild: true);
            transferredOwnership = true;
            return loaded;
        }
        catch (OperationCanceledException)
        {
            throw;
        }
        catch (Exception ex)
        {
            diagnostics.Add(new SidecarDiagnosticMessage(
                "warn",
                $"MSBuild workspace load failed ({Truncate(ex.Message, 160)}); falling back to Roslyn ad-hoc workspace."));
            return null;
        }
        finally
        {
            if (!transferredOwnership)
            {
                workspace?.Dispose();
            }
        }
    }

    private static async Task<LoadedWorkspace> BuildAdhocWorkspaceAsync(
        string repoRoot,
        AnalyzeRequest request,
        List<SidecarDiagnosticMessage> diagnostics,
        CancellationToken cancellationToken)
    {
        var workspace = new AdhocWorkspace();
        var references = GetTrustedPlatformReferences();
        var compilationOptions = new CSharpCompilationOptions(
            OutputKind.DynamicallyLinkedLibrary,
            nullableContextOptions: NullableContextOptions.Enable);
        var parseOptions = CSharpParseOptions.Default.WithLanguageVersion(LanguageVersion.Latest);

        var projectId = ProjectId.CreateNewId("DiffvetAdhocProject");
        var projectInfo = ProjectInfo.Create(
            projectId,
            VersionStamp.Create(),
            "DiffvetAdhoc",
            "DiffvetAdhoc",
            LanguageNames.CSharp,
            compilationOptions: compilationOptions,
            parseOptions: parseOptions,
            metadataReferences: references);

        var solution = workspace.CurrentSolution.AddProject(projectInfo);
        var addedFiles = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        // Add sibling C# files from the same directories as changed files so cross-file callers resolve.
        var candidateDirs = request.Files
            .Select(f => Path.GetDirectoryName(SolutionLocator.ResolveAgainstRoot(repoRoot, f.Path)))
            .Where(d => !string.IsNullOrEmpty(d) && Directory.Exists(d))
            .Distinct(StringComparer.OrdinalIgnoreCase)
            .ToList();

        foreach (var dir in candidateDirs)
        {
            foreach (var csFile in Directory.EnumerateFiles(dir!, "*.cs", SearchOption.TopDirectoryOnly))
            {
                var full = Path.GetFullPath(csFile);
                if (IsBuildArtifactPath(full) || !addedFiles.Add(full))
                {
                    continue;
                }

                var text = await File.ReadAllTextAsync(full, cancellationToken).ConfigureAwait(false);
                var docId = DocumentId.CreateNewId(projectId, full);
                solution = solution.AddDocument(
                    DocumentInfo.Create(
                        docId,
                        Path.GetFileName(full),
                        loader: TextLoader.From(TextAndVersion.Create(SourceText.From(text), VersionStamp.Create(), full)),
                        filePath: full));
            }
        }

        // Overlay changed diff contents (and add any virtual/unwritten files present only in AfterContent).
        foreach (var file in request.Files)
        {
            if (string.Equals(file.Status, "deleted", StringComparison.OrdinalIgnoreCase))
            {
                continue;
            }

            var full = SolutionLocator.ResolveAgainstRoot(repoRoot, file.Path);
            var content = file.AfterContent;
            if (content is null && File.Exists(full))
            {
                content = await File.ReadAllTextAsync(full, cancellationToken).ConfigureAwait(false);
            }

            if (content is null)
            {
                continue;
            }

            var existing = solution.GetProject(projectId)?.Documents
                .FirstOrDefault(d => !string.IsNullOrEmpty(d.FilePath) &&
                                     string.Equals(Path.GetFullPath(d.FilePath), full, StringComparison.OrdinalIgnoreCase));
            if (existing is not null)
            {
                solution = solution.WithDocumentText(existing.Id, SourceText.From(content));
            }
            else if (addedFiles.Add(full))
            {
                var docId = DocumentId.CreateNewId(projectId, full);
                solution = solution.AddDocument(
                    DocumentInfo.Create(
                        docId,
                        Path.GetFileName(full),
                        loader: TextLoader.From(TextAndVersion.Create(SourceText.From(content), VersionStamp.Create(), full)),
                        filePath: full));
            }
        }

        return new LoadedWorkspace(workspace, solution, diagnostics, usedMsBuild: false);
    }

    private static Solution OverlayDiffContents(
        Solution solution,
        string repoRoot,
        IReadOnlyList<AnalyzeFileRequest> files)
    {
        foreach (var file in files)
        {
            if (file.AfterContent is null ||
                string.Equals(file.Status, "deleted", StringComparison.OrdinalIgnoreCase))
            {
                continue;
            }

            var full = SolutionLocator.ResolveAgainstRoot(repoRoot, file.Path);
            var matchingIds = solution.Projects
                .SelectMany(p => p.Documents)
                .Where(d => !string.IsNullOrEmpty(d.FilePath) &&
                            string.Equals(Path.GetFullPath(d.FilePath), full, StringComparison.OrdinalIgnoreCase))
                .Select(d => d.Id)
                .ToList();

            var sourceText = SourceText.From(file.AfterContent);
            foreach (var docId in matchingIds)
            {
                solution = solution.WithDocumentText(docId, sourceText);
            }
        }

        return solution;
    }

    public static IReadOnlyList<MetadataReference> GetTrustedPlatformReferences()
    {
        var tpa = AppContext.GetData("TRUSTED_PLATFORM_ASSEMBLIES") as string;
        if (string.IsNullOrWhiteSpace(tpa))
        {
            return [MetadataReference.CreateFromFile(typeof(object).Assembly.Location)];
        }

        var refs = new List<MetadataReference>();
        foreach (var path in tpa.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries))
        {
            if (File.Exists(path))
            {
                refs.Add(MetadataReference.CreateFromFile(path));
            }
        }

        return refs;
    }

    private static bool IsFallbackForced(Dictionary<string, JsonElement>? options)
    {
        return options is not null &&
               options.TryGetValue("workspace_mode", out var mode) &&
               mode.ValueKind == JsonValueKind.String &&
               string.Equals(mode.GetString(), "adhoc", StringComparison.OrdinalIgnoreCase);
    }

    private static bool IsBuildArtifactPath(string fullPath)
    {
        var sep = Path.DirectorySeparatorChar;
        return fullPath.Contains($"{sep}obj{sep}", StringComparison.OrdinalIgnoreCase) ||
               fullPath.Contains($"{sep}bin{sep}", StringComparison.OrdinalIgnoreCase);
    }

    private static string Truncate(string text, int maxLen)
    {
        var singleLine = string.Join(' ', text.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries));
        return singleLine.Length <= maxLen ? singleLine : singleLine[..(maxLen - 3)] + "...";
    }
}
