using Diffvet.Roslyn.Protocol;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.FindSymbols;

namespace Diffvet.Roslyn.Analysis;

public static class UnusedSymbolPass
{
    public static async Task<IReadOnlyList<SidecarFindingMessage>> AnalyzeAsync(
        Solution solution,
        Document document,
        SemanticModel semanticModel,
        SyntaxTree syntaxTree,
        string relativePath,
        HunkSpanIndex hunks,
        IReadOnlySet<int> coveredUnusedLines,
        CancellationToken cancellationToken)
    {
        var findings = new List<SidecarFindingMessage>();
        var root = await syntaxTree.GetRootAsync(cancellationToken).ConfigureAwait(false);
        var dataFlowCache = new Dictionary<SyntaxNode, DataFlowAnalysis?>();

        foreach (var node in root.DescendantNodes())
        {
            switch (node)
            {
                case MethodDeclarationSyntax methodDecl:
                    await CheckPrivateMemberAsync(
                        solution,
                        semanticModel,
                        methodDecl,
                        methodDecl.Identifier,
                        "private method",
                        relativePath,
                        hunks,
                        coveredUnusedLines,
                        findings,
                        cancellationToken).ConfigureAwait(false);
                    break;

                case PropertyDeclarationSyntax propDecl:
                    await CheckPrivateMemberAsync(
                        solution,
                        semanticModel,
                        propDecl,
                        propDecl.Identifier,
                        "private property",
                        relativePath,
                        hunks,
                        coveredUnusedLines,
                        findings,
                        cancellationToken).ConfigureAwait(false);
                    break;

                case FieldDeclarationSyntax fieldDecl:
                    foreach (var variable in fieldDecl.Declaration.Variables)
                    {
                        await CheckPrivateMemberAsync(
                            solution,
                            semanticModel,
                            variable,
                            variable.Identifier,
                            "private field",
                            relativePath,
                            hunks,
                            coveredUnusedLines,
                            findings,
                            cancellationToken).ConfigureAwait(false);
                    }

                    break;

                case LocalDeclarationStatementSyntax localDecl:
                    CheckUnusedLocal(
                        semanticModel,
                        localDecl,
                        relativePath,
                        hunks,
                        coveredUnusedLines,
                        dataFlowCache,
                        findings,
                        cancellationToken);
                    break;
            }
        }

        return findings;
    }

    private static async Task CheckPrivateMemberAsync(
        Solution solution,
        SemanticModel semanticModel,
        SyntaxNode declarationNode,
        SyntaxToken identifier,
        string kindLabel,
        string relativePath,
        HunkSpanIndex hunks,
        IReadOnlySet<int> coveredUnusedLines,
        List<SidecarFindingMessage> findings,
        CancellationToken cancellationToken)
    {
        var lineSpan = identifier.GetLocation().GetMappedLineSpan();
        var startLine = lineSpan.StartLinePosition.Line + 1;
        var endLine = Math.Max(startLine, lineSpan.EndLinePosition.Line + 1);

        if (coveredUnusedLines.Contains(startLine) || !hunks.OverlapsAddedLines(startLine, endLine))
        {
            return;
        }

        var symbol = semanticModel.GetDeclaredSymbol(declarationNode, cancellationToken);
        if (symbol is null || symbol.DeclaredAccessibility != Accessibility.Private)
        {
            return;
        }

        if (ShouldSkipPrivateSymbol(symbol))
        {
            return;
        }

        var references = await SymbolFinder.FindReferencesAsync(symbol, solution, cancellationToken)
            .ConfigureAwait(false);
        var hasReference = references.Any(r => r.Locations.Any());
        if (hasReference)
        {
            return;
        }

        findings.Add(new SidecarFindingMessage(
            RuleId: "roslyn.unused-symbol",
            Severity: "warn",
            Path: relativePath,
            LineStart: startLine,
            LineEnd: endLine,
            Title: $"Unused {kindLabel} `{symbol.Name}` has no references",
            Explanation: $"Semantic analysis found zero references to {kindLabel} `{symbol.ToDisplayString(SymbolDisplayFormat.CSharpShortErrorMessageFormat)}` across the loaded workspace.",
            RemediationHint: $"Remove unused {kindLabel} `{symbol.Name}` or wire it into the intended call site.",
            HunkId: hunks.FindHunkIdForNewSpan(startLine, endLine),
            Category: "maintainability",
            Symbol: symbol.ToDisplayString(SymbolDisplayFormat.CSharpShortErrorMessageFormat)));
    }

    private static void CheckUnusedLocal(
        SemanticModel semanticModel,
        LocalDeclarationStatementSyntax localDecl,
        string relativePath,
        HunkSpanIndex hunks,
        IReadOnlySet<int> coveredUnusedLines,
        Dictionary<SyntaxNode, DataFlowAnalysis?> dataFlowCache,
        List<SidecarFindingMessage> findings,
        CancellationToken cancellationToken)
    {
        if (localDecl.UsingKeyword.IsKind(SyntaxKind.UsingKeyword))
        {
            return;
        }

        var container = localDecl.Parent;
        if (container is not (BlockSyntax or SwitchSectionSyntax))
        {
            return;
        }

        DataFlowAnalysis? dataFlow = null;

        foreach (var variable in localDecl.Declaration.Variables)
        {
            var name = variable.Identifier.ValueText;
            if (string.IsNullOrEmpty(name) || name == "_")
            {
                continue;
            }

            var lineSpan = variable.Identifier.GetLocation().GetMappedLineSpan();
            var startLine = lineSpan.StartLinePosition.Line + 1;
            var endLine = Math.Max(startLine, lineSpan.EndLinePosition.Line + 1);

            if (coveredUnusedLines.Contains(startLine) || !hunks.OverlapsAddedLines(startLine, endLine))
            {
                continue;
            }

            var symbol = semanticModel.GetDeclaredSymbol(variable, cancellationToken);
            if (symbol is not ILocalSymbol)
            {
                continue;
            }

            dataFlow ??= GetOrAnalyzeDataFlow(semanticModel, container, dataFlowCache);
            if (dataFlow is null || !dataFlow.Succeeded)
            {
                continue;
            }

            var isRead = dataFlow.ReadInside.Contains(symbol, SymbolEqualityComparer.Default) ||
                         dataFlow.Captured.Contains(symbol, SymbolEqualityComparer.Default);
            if (isRead)
            {
                continue;
            }

            findings.Add(new SidecarFindingMessage(
                RuleId: "roslyn.unused-symbol",
                Severity: "warn",
                Path: relativePath,
                LineStart: startLine,
                LineEnd: endLine,
                Title: $"Unused local variable `{name}` is never read",
                Explanation: $"Local variable `{name}` declared in the modified hunk is never read or captured within its enclosing block.",
                RemediationHint: $"Remove unused local variable `{name}` or use its value.",
                HunkId: hunks.FindHunkIdForNewSpan(startLine, endLine),
                Category: "maintainability",
                Symbol: name));
        }
    }

    private static DataFlowAnalysis? GetOrAnalyzeDataFlow(
        SemanticModel semanticModel,
        SyntaxNode container,
        Dictionary<SyntaxNode, DataFlowAnalysis?> cache)
    {
        if (cache.TryGetValue(container, out var cached))
        {
            return cached;
        }

        var analysis = container switch
        {
            BlockSyntax block => semanticModel.AnalyzeDataFlow(block),
            SwitchSectionSyntax { Statements.Count: > 0 } section =>
                semanticModel.AnalyzeDataFlow(section.Statements.First(), section.Statements.Last()),
            _ => null,
        };
        cache[container] = analysis;
        return analysis;
    }

    private static bool ShouldSkipPrivateSymbol(ISymbol symbol)
    {
        // Skip attributed members (e.g., serialization/DI/reflection hooks, test attributes).
        if (symbol.GetAttributes().Length > 0)
        {
            return true;
        }

        if (symbol is IMethodSymbol method)
        {
            if (method.IsOverride ||
                method.ExplicitInterfaceImplementations.Length > 0 ||
                method.Name is "Main" or "Dispose" or "DisposeAsync" ||
                method.MethodKind != MethodKind.Ordinary)
            {
                return true;
            }
        }

        return false;
    }
}
