using Diffvet.Roslyn.Protocol;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;

namespace Diffvet.Roslyn.Analysis;

public static class SwallowedExceptionPass
{
    private static readonly string[] LoggerMethodHints =
    [
        "LogError",
        "LogWarning",
        "LogCritical",
        "LogInformation",
        "LogDebug",
        "LogTrace",
        "CaptureException",
        "RecordException",
        "TrackException",
        "ReportError",
        "WriteError",
    ];

    public static IReadOnlyList<SidecarFindingMessage> Analyze(
        SemanticModel semanticModel,
        SyntaxTree syntaxTree,
        string relativePath,
        HunkSpanIndex hunks,
        CancellationToken cancellationToken)
    {
        var findings = new List<SidecarFindingMessage>();
        var root = syntaxTree.GetRoot(cancellationToken);

        foreach (var catchClause in root.DescendantNodes().OfType<CatchClauseSyntax>())
        {
            var span = catchClause.GetLocation().GetMappedLineSpan();
            var startLine = span.StartLinePosition.Line + 1;
            var endLine = Math.Max(startLine, span.EndLinePosition.Line + 1);

            if (!hunks.OverlapsAddedLines(startLine, endLine))
            {
                continue;
            }

            if (catchClause.Filter is not null)
            {
                // `catch (Exception ex) when (...)` indicates intentional filtered handling.
                continue;
            }

            var caughtType = ResolveCaughtType(semanticModel, catchClause, cancellationToken);
            if (!IsBroadExceptionCatch(catchClause, caughtType))
            {
                continue;
            }

            var analysis = AnalyzeCatchBody(semanticModel, catchClause, cancellationToken);
            if (!analysis.IsSwallowed)
            {
                continue;
            }

            var caughtTypeName = caughtType?.ToDisplayString(SymbolDisplayFormat.MinimallyQualifiedFormat)
                                 ?? "all exceptions";

            findings.Add(new SidecarFindingMessage(
                RuleId: "roslyn.swallowed-exception",
                Severity: "warn",
                Path: relativePath,
                LineStart: startLine,
                LineEnd: endLine,
                Title: $"Broad catch ({caughtTypeName}) swallows exception: {analysis.Reason}",
                Explanation: $"Semantic catch analysis on `{relativePath}:L{startLine}-L{endLine}` detected a broad catch block (`{caughtTypeName}`) that {analysis.Reason} without rethrowing, logging, or propagating the exception.",
                RemediationHint: "Catch a specific expected exception type, log the exception with structured context, or rethrow it with `throw;`.",
                HunkId: hunks.FindHunkIdForNewSpan(startLine, endLine),
                Category: "reliability"));
        }

        return findings;
    }

    private static ITypeSymbol? ResolveCaughtType(
        SemanticModel semanticModel,
        CatchClauseSyntax catchClause,
        CancellationToken cancellationToken)
    {
        if (catchClause.Declaration is null)
        {
            return null;
        }

        return semanticModel.GetTypeInfo(catchClause.Declaration.Type, cancellationToken).Type;
    }

    private static bool IsBroadExceptionCatch(CatchClauseSyntax catchClause, ITypeSymbol? caughtType)
    {
        if (catchClause.Declaration is null)
        {
            return true;
        }

        if (caughtType is null)
        {
            return false;
        }

        var fullName = caughtType.ToDisplayString(SymbolDisplayFormat.FullyQualifiedFormat);
        return fullName is "global::System.Exception" or "global::System.SystemException";
    }

    private static (bool IsSwallowed, string Reason) AnalyzeCatchBody(
        SemanticModel semanticModel,
        CatchClauseSyntax catchClause,
        CancellationToken cancellationToken)
    {
        var block = catchClause.Block;
        if (block.Statements.Count == 0)
        {
            return (true, "empty catch block");
        }

        if (ContainsDirectThrow(block))
        {
            return (false, string.Empty);
        }

        if (CallsLoggerOrTelemetry(semanticModel, block, cancellationToken))
        {
            return (false, string.Empty);
        }

        // If an exception variable is declared (`catch (Exception ex)`), check whether it is ever read.
        var exceptionSymbol = catchClause.Declaration is not null &&
                              !string.IsNullOrEmpty(catchClause.Declaration.Identifier.ValueText)
            ? semanticModel.GetDeclaredSymbol(catchClause.Declaration, cancellationToken)
            : null;

        if (exceptionSymbol is not null)
        {
            var dataFlow = semanticModel.AnalyzeDataFlow(block);
            if (dataFlow is not null && dataFlow.Succeeded)
            {
                var exceptionRead = dataFlow.ReadInside.Contains(exceptionSymbol, SymbolEqualityComparer.Default) ||
                                    dataFlow.Captured.Contains(exceptionSymbol, SymbolEqualityComparer.Default);
                if (!exceptionRead)
                {
                    return (true, $"ignores caught exception `{exceptionSymbol.Name}`");
                }

                // Exception was meaningfully inspected/passed/returned (and didn't merely return a default).
                return (false, string.Empty);
            }
        }

        // Bare `catch` or unnamed `catch (Exception)` returning a silent default/constant.
        if (IsSilentDefaultReturnOnly(block))
        {
            return (true, "returns a silent default value");
        }

        return (false, string.Empty);
    }

    private static bool ContainsDirectThrow(BlockSyntax block)
    {
        return block
            .DescendantNodes(descendIntoChildren: node =>
                node is not (AnonymousFunctionExpressionSyntax or LocalFunctionStatementSyntax))
            .Any(node => node is ThrowStatementSyntax or ThrowExpressionSyntax);
    }

    private static bool CallsLoggerOrTelemetry(
        SemanticModel semanticModel,
        BlockSyntax block,
        CancellationToken cancellationToken)
    {
        var invocations = block
            .DescendantNodes(descendIntoChildren: node =>
                node is not (AnonymousFunctionExpressionSyntax or LocalFunctionStatementSyntax))
            .OfType<InvocationExpressionSyntax>();

        foreach (var invocation in invocations)
        {
            var symbol = semanticModel.GetSymbolInfo(invocation, cancellationToken).Symbol as IMethodSymbol;
            var methodName = symbol?.Name ?? ExtractSimpleMethodName(invocation);
            if (string.IsNullOrEmpty(methodName))
            {
                continue;
            }

            if (LoggerMethodHints.Any(hint => string.Equals(methodName, hint, StringComparison.OrdinalIgnoreCase)))
            {
                return true;
            }

            var containingType = symbol?.ContainingType?.Name;
            if (!string.IsNullOrEmpty(containingType) &&
                (containingType.Contains("Logger", StringComparison.OrdinalIgnoreCase) ||
                 containingType.Contains("Telemetry", StringComparison.OrdinalIgnoreCase)))
            {
                return true;
            }
        }

        return false;
    }

    private static string? ExtractSimpleMethodName(InvocationExpressionSyntax invocation) =>
        invocation.Expression switch
        {
            MemberAccessExpressionSyntax memberAccess => memberAccess.Name.Identifier.ValueText,
            IdentifierNameSyntax identifier => identifier.Identifier.ValueText,
            _ => null,
        };

    private static bool IsSilentDefaultReturnOnly(BlockSyntax block)
    {
        if (block.Statements.Count != 1)
        {
            return false;
        }

        if (block.Statements[0] is not ReturnStatementSyntax returnStmt)
        {
            return false;
        }

        if (returnStmt.Expression is null)
        {
            return true;
        }

        return returnStmt.Expression is LiteralExpressionSyntax
            or DefaultExpressionSyntax
            or CollectionExpressionSyntax { Elements.Count: 0 };
    }
}
