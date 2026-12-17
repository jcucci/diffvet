using Diffvet.Roslyn.Protocol;
using Diffvet.Roslyn.Workspace;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.FindSymbols;
using Microsoft.CodeAnalysis.Text;

namespace Diffvet.Roslyn.Analysis;

public sealed record PublicApiPassResult(
    IReadOnlyList<SidecarFindingMessage> Findings,
    IReadOnlyList<SidecarMetadataMessage> Metadata);

public static class PublicApiBreakingChangePass
{
    private static readonly SymbolDisplayFormat CanonicalTypeFormat =
        SymbolDisplayFormat.FullyQualifiedFormat
            .WithMiscellaneousOptions(
                SymbolDisplayMiscellaneousOptions.IncludeNullableReferenceTypeModifier |
                SymbolDisplayMiscellaneousOptions.UseSpecialTypes);

    private sealed record ApiMemberSnapshot(
        string IdentityKey,
        string DisplayName,
        string Signature,
        string ReadableSignature,
        Accessibility Accessibility,
        SymbolKind Kind,
        int ParameterCount,
        int LineStart,
        int LineEnd,
        ISymbol Symbol);

    public static async Task<PublicApiPassResult> AnalyzeAsync(
        Solution afterSolution,
        Document? afterDocument,
        AnalyzeFileRequest file,
        string repoRoot,
        HunkSpanIndex hunks,
        CancellationToken cancellationToken)
    {
        var findings = new List<SidecarFindingMessage>();
        var metadata = new List<SidecarMetadataMessage>();

        if (string.IsNullOrWhiteSpace(file.BeforeContent) || afterDocument is null)
        {
            return new PublicApiPassResult(findings, metadata);
        }

        var beforeSolution = afterSolution.WithDocumentText(afterDocument.Id, SourceText.From(file.BeforeContent));
        var beforeDocument = beforeSolution.GetDocument(afterDocument.Id);
        if (beforeDocument is null)
        {
            return new PublicApiPassResult(findings, metadata);
        }

        var beforeCompilation = await beforeDocument.Project.GetCompilationAsync(cancellationToken).ConfigureAwait(false);
        var afterCompilation = await afterDocument.Project.GetCompilationAsync(cancellationToken).ConfigureAwait(false);
        var beforeTree = await beforeDocument.GetSyntaxTreeAsync(cancellationToken).ConfigureAwait(false);
        var afterTree = await afterDocument.GetSyntaxTreeAsync(cancellationToken).ConfigureAwait(false);

        if (beforeCompilation is null || afterCompilation is null || beforeTree is null || afterTree is null)
        {
            return new PublicApiPassResult(findings, metadata);
        }

        var beforeModel = beforeCompilation.GetSemanticModel(beforeTree);
        var afterModel = afterCompilation.GetSemanticModel(afterTree);

        var beforeMembers = CollectPublicApiMembers(beforeModel, beforeTree, cancellationToken);
        var afterMembers = CollectPublicApiMembers(afterModel, afterTree, cancellationToken);

        var beforeExactSignatures = new HashSet<string>(
            beforeMembers.Select(ExactKey),
            StringComparer.Ordinal);
        var afterExactSignatures = new HashSet<string>(
            afterMembers.Select(ExactKey),
            StringComparer.Ordinal);

        // Exclude surviving exact-signature overloads so removing/narrowing one overload never
        // falsely pairs against a sibling overload that stayed intact.
        var unmatchedAfterByIdentity = afterMembers
            .Where(m => !beforeExactSignatures.Contains(ExactKey(m)))
            .GroupBy(m => m.IdentityKey, StringComparer.Ordinal)
            .ToDictionary(g => g.Key, g => g.ToList(), StringComparer.Ordinal);

        foreach (var beforeMember in beforeMembers)
        {
            if (afterExactSignatures.Contains(ExactKey(beforeMember)))
            {
                continue;
            }

            if (!hunks.OverlapsOldHunk(beforeMember.LineStart, beforeMember.LineEnd))
            {
                continue;
            }

            var unmatchedAfter = unmatchedAfterByIdentity.TryGetValue(beforeMember.IdentityKey, out var candidates)
                ? candidates
                : null;

            var (changeSummary, explanation, targetLineStart, targetLineEnd) =
                ClassifyBreakingChange(beforeMember, unmatchedAfter, afterModel, afterTree, cancellationToken);

            var callers = await FindWorkspaceCallersAsync(
                beforeSolution,
                beforeMember.Symbol,
                repoRoot,
                cancellationToken).ConfigureAwait(false);

            var hunkId = hunks.FindHunkIdForNewSpan(targetLineStart, targetLineEnd)
                         ?? hunks.FindHunkIdForOldSpan(beforeMember.LineStart, beforeMember.LineEnd);

            EmitBreakingChange(
                findings,
                metadata,
                file.Path,
                beforeMember,
                changeSummary,
                explanation,
                targetLineStart,
                targetLineEnd,
                hunkId,
                callers);
        }

        return new PublicApiPassResult(findings, metadata);
    }

    public static async Task<PublicApiPassResult> AnalyzeDeletedFileAsync(
        Solution afterSolution,
        string fullPath,
        AnalyzeFileRequest file,
        string repoRoot,
        HunkSpanIndex hunks,
        CancellationToken cancellationToken)
    {
        var findings = new List<SidecarFindingMessage>();
        var metadata = new List<SidecarMetadataMessage>();

        if (string.IsNullOrWhiteSpace(file.BeforeContent))
        {
            return new PublicApiPassResult(findings, metadata);
        }

        var targetProject = FindBestProjectForPath(afterSolution, fullPath);
        if (targetProject is null)
        {
            return new PublicApiPassResult(findings, metadata);
        }

        var existingDoc = targetProject.Documents.FirstOrDefault(d =>
            !string.IsNullOrEmpty(d.FilePath) &&
            string.Equals(Path.GetFullPath(d.FilePath), fullPath, StringComparison.OrdinalIgnoreCase));

        Solution beforeSolution;
        DocumentId beforeDocId;
        if (existingDoc is not null)
        {
            beforeDocId = existingDoc.Id;
            beforeSolution = afterSolution.WithDocumentText(beforeDocId, SourceText.From(file.BeforeContent));
        }
        else
        {
            beforeDocId = DocumentId.CreateNewId(targetProject.Id, fullPath);
            beforeSolution = afterSolution.AddDocument(
                DocumentInfo.Create(
                    beforeDocId,
                    Path.GetFileName(fullPath),
                    loader: TextLoader.From(TextAndVersion.Create(
                        SourceText.From(file.BeforeContent),
                        VersionStamp.Create(),
                        fullPath)),
                    filePath: fullPath));
        }

        var beforeDocument = beforeSolution.GetDocument(beforeDocId);
        if (beforeDocument is null)
        {
            return new PublicApiPassResult(findings, metadata);
        }

        var beforeCompilation = await beforeDocument.Project.GetCompilationAsync(cancellationToken).ConfigureAwait(false);
        var beforeTree = await beforeDocument.GetSyntaxTreeAsync(cancellationToken).ConfigureAwait(false);
        if (beforeCompilation is null || beforeTree is null)
        {
            return new PublicApiPassResult(findings, metadata);
        }

        var beforeModel = beforeCompilation.GetSemanticModel(beforeTree);
        var beforeMembers = CollectPublicApiMembers(beforeModel, beforeTree, cancellationToken);

        foreach (var beforeMember in beforeMembers)
        {
            var callers = await FindWorkspaceCallersAsync(
                beforeSolution,
                beforeMember.Symbol,
                repoRoot,
                cancellationToken).ConfigureAwait(false);

            var hunkId = hunks.FindHunkIdForOldSpan(beforeMember.LineStart, beforeMember.LineEnd);
            var summary = $"Public API member `{beforeMember.DisplayName}` was removed (file deleted)";
            var explanation = $"Deleted file `{file.Path}` removed previously exposed public API member `{beforeMember.DisplayName}` (`{beforeMember.ReadableSignature}`).";

            EmitBreakingChange(
                findings,
                metadata,
                file.Path,
                beforeMember,
                summary,
                explanation,
                beforeMember.LineStart,
                beforeMember.LineEnd,
                hunkId,
                callers);
        }

        return new PublicApiPassResult(findings, metadata);
    }

    private static void EmitBreakingChange(
        List<SidecarFindingMessage> findings,
        List<SidecarMetadataMessage> metadata,
        string relativePath,
        ApiMemberSnapshot beforeMember,
        string changeSummary,
        string explanation,
        int targetLineStart,
        int targetLineEnd,
        string? hunkId,
        List<string> callers)
    {
        var callerSuffix = callers.Count > 0
            ? $" ({callers.Count} workspace caller{(callers.Count == 1 ? "" : "s")} impacted)"
            : string.Empty;

        findings.Add(new SidecarFindingMessage(
            RuleId: "roslyn.api-breaking-change",
            Severity: "error",
            Path: relativePath,
            LineStart: targetLineStart,
            LineEnd: targetLineEnd,
            Title: $"Breaking public API change on `{beforeMember.DisplayName}`{callerSuffix}",
            Explanation: explanation,
            RemediationHint: "Preserve the existing public signature (or add a backwards-compatible overload) and update all affected callers.",
            HunkId: hunkId,
            Category: "contract",
            Symbol: beforeMember.DisplayName));

        metadata.Add(new SidecarMetadataMessage(
            Kind: "public_api_impact",
            Path: relativePath,
            LineStart: targetLineStart,
            LineEnd: targetLineEnd,
            HunkId: hunkId,
            Symbol: beforeMember.DisplayName,
            Summary: $"{changeSummary}{callerSuffix}",
            CallerCount: callers.Count,
            Callers: callers.Take(10).ToList(),
            Breaking: true));
    }

    private static Project? FindBestProjectForPath(Solution solution, string fullPath)
    {
        var normalizedFile = Path.GetFullPath(fullPath);
        Project? bestMatch = null;
        var bestPrefixLen = -1;

        foreach (var project in solution.Projects)
        {
            if (string.IsNullOrEmpty(project.FilePath))
            {
                bestMatch ??= project;
                continue;
            }

            var projDir = Path.GetDirectoryName(Path.GetFullPath(project.FilePath));
            if (string.IsNullOrEmpty(projDir))
            {
                continue;
            }

            var prefix = projDir.EndsWith(Path.DirectorySeparatorChar)
                ? projDir
                : projDir + Path.DirectorySeparatorChar;
            if (normalizedFile.StartsWith(prefix, StringComparison.OrdinalIgnoreCase) &&
                prefix.Length > bestPrefixLen)
            {
                bestPrefixLen = prefix.Length;
                bestMatch = project;
            }
        }

        return bestMatch ?? solution.Projects.FirstOrDefault();
    }

    private static string ExactKey(ApiMemberSnapshot member) => $"{member.IdentityKey}|{member.Signature}";

    private static (string Summary, string Explanation, int LineStart, int LineEnd) ClassifyBreakingChange(
        ApiMemberSnapshot beforeMember,
        List<ApiMemberSnapshot>? unmatchedAfter,
        SemanticModel afterModel,
        SyntaxTree afterTree,
        CancellationToken cancellationToken)
    {
        // Check whether an unmatched public symbol with the same identity exists (closest arity & line).
        if (unmatchedAfter is { Count: > 0 })
        {
            var matchIdx = FindClosestOverloadIndex(beforeMember, unmatchedAfter);
            var afterMatch = unmatchedAfter[matchIdx];
            unmatchedAfter.RemoveAt(matchIdx);

            return (
                $"Public signature changed on `{beforeMember.DisplayName}`",
                $"Public API member `{beforeMember.DisplayName}` changed from `{beforeMember.ReadableSignature}` to `{afterMatch.ReadableSignature}`.",
                afterMatch.LineStart,
                afterMatch.LineEnd);
        }

        // Check whether the symbol still exists in the file but had its visibility narrowed (e.g. public -> internal/private).
        var narrowed = FindNarrowedSymbolInTree(beforeMember, afterModel, afterTree, cancellationToken);
        if (narrowed is not null)
        {
            var span = narrowed.Locations.FirstOrDefault(l => l.IsInSource)?.GetMappedLineSpan();
            var lineStart = span is not null ? span.Value.StartLinePosition.Line + 1 : beforeMember.LineStart;
            var lineEnd = span is not null ? Math.Max(lineStart, span.Value.EndLinePosition.Line + 1) : beforeMember.LineEnd;
            return (
                $"Public visibility narrowed on `{beforeMember.DisplayName}` ({beforeMember.Accessibility} -> {narrowed.DeclaredAccessibility})",
                $"Symbol `{beforeMember.DisplayName}` changed visibility from `{beforeMember.Accessibility}` to `{narrowed.DeclaredAccessibility}`, breaking external callers.",
                lineStart,
                lineEnd);
        }

        return (
            $"Public API member `{beforeMember.DisplayName}` was removed",
            $"Previously exposed member `{beforeMember.DisplayName}` (`{beforeMember.ReadableSignature}`) was removed from the public API surface.",
            beforeMember.LineStart,
            beforeMember.LineEnd);
    }

    private static int FindClosestOverloadIndex(
        ApiMemberSnapshot beforeMember,
        List<ApiMemberSnapshot> candidates)
    {
        var bestIdx = 0;
        var bestParamDiff = int.MaxValue;
        var bestLineDiff = int.MaxValue;

        for (var i = 0; i < candidates.Count; i++)
        {
            var paramDiff = Math.Abs(candidates[i].ParameterCount - beforeMember.ParameterCount);
            var lineDiff = Math.Abs(candidates[i].LineStart - beforeMember.LineStart);
            if (paramDiff < bestParamDiff || (paramDiff == bestParamDiff && lineDiff < bestLineDiff))
            {
                bestIdx = i;
                bestParamDiff = paramDiff;
                bestLineDiff = lineDiff;
            }
        }

        return bestIdx;
    }

    private static ISymbol? FindNarrowedSymbolInTree(
        ApiMemberSnapshot beforeMember,
        SemanticModel model,
        SyntaxTree tree,
        CancellationToken cancellationToken)
    {
        var root = tree.GetRoot(cancellationToken);

        foreach (var node in root.DescendantNodes())
        {
            var symbol = model.GetDeclaredSymbol(node, cancellationToken);
            if (symbol is null || symbol.IsImplicitlyDeclared || IsExternallyVisible(symbol))
            {
                continue;
            }

            if (!string.Equals(BuildIdentityKey(symbol), beforeMember.IdentityKey, StringComparison.Ordinal))
            {
                continue;
            }

            if (beforeMember.Symbol is IMethodSymbol beforeMethod && symbol is IMethodSymbol afterMethod)
            {
                if (string.Equals(
                    BuildMethodParametersSignature(beforeMethod, CanonicalTypeFormat),
                    BuildMethodParametersSignature(afterMethod, CanonicalTypeFormat),
                    StringComparison.Ordinal))
                {
                    return symbol;
                }

                continue;
            }

            return symbol;
        }

        return null;
    }

    private static List<ApiMemberSnapshot> CollectPublicApiMembers(
        SemanticModel model,
        SyntaxTree tree,
        CancellationToken cancellationToken)
    {
        var results = new List<ApiMemberSnapshot>();
        var seen = new HashSet<string>(StringComparer.Ordinal);
        var root = tree.GetRoot(cancellationToken);

        foreach (var node in root.DescendantNodes())
        {
            var symbol = model.GetDeclaredSymbol(node, cancellationToken);
            if (symbol is null || symbol.IsImplicitlyDeclared || !IsExternallyVisible(symbol))
            {
                continue;
            }

            if (symbol is not (INamedTypeSymbol or IMethodSymbol or IPropertySymbol or IFieldSymbol or IEventSymbol))
            {
                continue;
            }

            if (symbol is IMethodSymbol { MethodKind: MethodKind.PropertyGet or MethodKind.PropertySet or MethodKind.EventAdd or MethodKind.EventRemove })
            {
                continue;
            }

            var location = symbol.Locations.FirstOrDefault(l => l.SourceTree == tree);
            if (location is null)
            {
                continue;
            }

            var span = location.GetMappedLineSpan();
            var lineStart = span.StartLinePosition.Line + 1;
            var lineEnd = Math.Max(lineStart, span.EndLinePosition.Line + 1);
            var identityKey = BuildIdentityKey(symbol);
            var signature = BuildSignature(symbol, CanonicalTypeFormat);
            var readableSignature = BuildSignature(symbol, SymbolDisplayFormat.MinimallyQualifiedFormat);
            var uniqueKey = $"{identityKey}|{signature}";

            if (!seen.Add(uniqueKey))
            {
                continue;
            }

            var paramCount = symbol is IMethodSymbol m ? m.Parameters.Length : 0;
            results.Add(new ApiMemberSnapshot(
                IdentityKey: identityKey,
                DisplayName: symbol.ToDisplayString(SymbolDisplayFormat.CSharpShortErrorMessageFormat),
                Signature: signature,
                ReadableSignature: readableSignature,
                Accessibility: symbol.DeclaredAccessibility,
                Kind: symbol.Kind,
                ParameterCount: paramCount,
                LineStart: lineStart,
                LineEnd: lineEnd,
                Symbol: symbol));
        }

        return results;
    }

    private static bool IsExternallyVisible(ISymbol symbol)
    {
        if (symbol.DeclaredAccessibility is not (Accessibility.Public or Accessibility.Protected or Accessibility.ProtectedOrInternal))
        {
            return false;
        }

        var parent = symbol.ContainingType;
        while (parent is not null)
        {
            if (parent.DeclaredAccessibility is not (Accessibility.Public or Accessibility.Protected or Accessibility.ProtectedOrInternal))
            {
                return false;
            }

            parent = parent.ContainingType;
        }

        return true;
    }

    private static string BuildIdentityKey(ISymbol symbol)
    {
        var container = symbol.ContainingType?.ToDisplayString(SymbolDisplayFormat.FullyQualifiedFormat)
                        ?? symbol.ContainingNamespace?.ToDisplayString(SymbolDisplayFormat.FullyQualifiedFormat)
                        ?? string.Empty;
        return $"{symbol.Kind}:{container}.{symbol.Name}";
    }

    private static string BuildSignature(ISymbol symbol, SymbolDisplayFormat typeFormat)
    {
        return symbol switch
        {
            IMethodSymbol method => BuildMethodSignature(method, typeFormat),
            IPropertySymbol prop => BuildPropertySignature(prop, typeFormat),
            IFieldSymbol field => $"{field.DeclaredAccessibility} {(field.IsStatic ? "static " : "")}{(field.IsReadOnly ? "readonly " : "")}{field.Type.ToDisplayString(typeFormat)} {field.Name}",
            IEventSymbol ev => $"{ev.DeclaredAccessibility} {(ev.IsStatic ? "static " : "")}event {ev.Type.ToDisplayString(typeFormat)} {ev.Name}",
            INamedTypeSymbol type => $"{type.DeclaredAccessibility} {type.TypeKind} {type.ToDisplayString(typeFormat)}",
            _ => symbol.ToDisplayString(typeFormat),
        };
    }

    private static string BuildMethodSignature(IMethodSymbol method, SymbolDisplayFormat typeFormat)
    {
        var parameters = BuildMethodParametersSignature(method, typeFormat);
        var staticMod = method.IsStatic ? "static " : string.Empty;
        var returnType = method.MethodKind == MethodKind.Constructor
            ? string.Empty
            : $"{method.ReturnType.ToDisplayString(typeFormat)} ";
        var typeParams = method.TypeParameters.Length > 0
            ? $"<{string.Join(", ", method.TypeParameters.Select(tp => tp.Name))}>"
            : string.Empty;
        return $"{method.DeclaredAccessibility} {staticMod}{returnType}{method.Name}{typeParams}({parameters})";
    }

    private static string BuildMethodParametersSignature(IMethodSymbol method, SymbolDisplayFormat typeFormat)
    {
        return string.Join(", ", method.Parameters.Select(p =>
        {
            var refPrefix = p.RefKind switch
            {
                RefKind.Ref => "ref ",
                RefKind.Out => "out ",
                RefKind.In => "in ",
                RefKind.RefReadOnlyParameter => "ref readonly ",
                _ => string.Empty,
            };
            var paramsPrefix = p.IsParams ? "params " : string.Empty;
            var optionalSuffix = p.HasExplicitDefaultValue ? " = <default>" : string.Empty;
            return $"{paramsPrefix}{refPrefix}{p.Type.ToDisplayString(typeFormat)}{optionalSuffix}";
        }));
    }

    private static string BuildPropertySignature(IPropertySymbol prop, SymbolDisplayFormat typeFormat)
    {
        var getAcc = prop.GetMethod is not null && IsExternallyVisible(prop.GetMethod) ? "get;" : string.Empty;
        var setAcc = prop.SetMethod is not null && IsExternallyVisible(prop.SetMethod)
            ? (prop.SetMethod.IsInitOnly ? "init;" : "set;")
            : string.Empty;
        var staticMod = prop.IsStatic ? "static " : string.Empty;
        return $"{prop.DeclaredAccessibility} {staticMod}{prop.Type.ToDisplayString(typeFormat)} {prop.Name} {{ {getAcc} {setAcc} }}";
    }

    private static async Task<List<string>> FindWorkspaceCallersAsync(
        Solution solution,
        ISymbol symbol,
        string repoRoot,
        CancellationToken cancellationToken)
    {
        var callers = new SortedSet<string>(StringComparer.Ordinal);
        try
        {
            var refs = await SymbolFinder.FindReferencesAsync(symbol, solution, cancellationToken)
                .ConfigureAwait(false);
            foreach (var referenced in refs)
            {
                foreach (var loc in referenced.Locations)
                {
                    var filePath = loc.Document.FilePath;
                    if (string.IsNullOrEmpty(filePath))
                    {
                        continue;
                    }

                    var line = loc.Location.GetMappedLineSpan().StartLinePosition.Line + 1;
                    var rel = SolutionLocator.NormalizeRelativePath(repoRoot, filePath);
                    callers.Add($"{rel}:L{line}");
                }
            }
        }
        catch (Exception) when (!cancellationToken.IsCancellationRequested)
        {
            // Caller lookup is best-effort impact enrichment; never fail analysis if workspace refs are incomplete.
        }

        return callers.ToList();
    }
}
