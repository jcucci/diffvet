using System.Text.Json;
using Diffvet.Roslyn.Analysis;
using Diffvet.Roslyn.Protocol;
using Diffvet.Roslyn.Workspace;
using Xunit;

namespace Diffvet.Roslyn.Tests;

public sealed class SemanticAnalysisTests
{
    static SemanticAnalysisTests()
    {
        MsBuildBootstrap.EnsureRegistered();
    }

    [Fact]
    public async Task CompilerDiagnostics_ReportsDiagnosticsOnlyOnChangedHunks()
    {
        var code = """
            namespace Demo;
            public class NullCheckSample
            {
                public int PreExistingUntouched(string? s)
                {
                    return s.Length;
                }

                public int NewlyAddedMethod(string? input)
                {
                    return input.Length;
                }
            }
            """;

        var result = await AnalyzeSingleFileAsync(
            fileName: "NullCheckSample.cs",
            beforeContent: null,
            afterContent: code,
            hunk: new AnalyzeHunkRequest("hunk-null", 0, 0, 9, 4, [9, 10, 11, 12], []));

        var cs8602 = result.Findings.Where(f => f.RuleId == "roslyn.CS8602").ToList();
        Assert.Single(cs8602);
        Assert.Equal(11, cs8602[0].LineStart);
        Assert.Equal("warn", cs8602[0].Severity);
        Assert.Equal("hunk-null", cs8602[0].HunkId);
    }

    [Fact]
    public async Task PublicApiBreakingChange_DetectsSignatureChangeNarrowedVisibilityAndRemoval()
    {
        var before = """
            namespace Demo;
            public class PaymentGateway
            {
                public string Charge(string accountId, decimal amount) => accountId;
                public void Refund(string txId) { }
                public bool IsHealthy() => true;
            }
            """;

        var after = """
            namespace Demo;
            public class PaymentGateway
            {
                public int Charge(int accountId, decimal amount) => accountId;
                internal void Refund(string txId) { }
            }
            """;

        var result = await AnalyzeSingleFileAsync(
            fileName: "PaymentGateway.cs",
            beforeContent: before,
            afterContent: after,
            hunk: new AnalyzeHunkRequest("hunk-api", 4, 3, 4, 2, [4, 5], [4, 5, 6]));

        var breaking = result.Findings.Where(f => f.RuleId == "roslyn.api-breaking-change").ToList();
        Assert.Equal(3, breaking.Count);
        Assert.All(breaking, f =>
        {
            Assert.Equal("error", f.Severity);
            Assert.Equal("contract", f.Category);
        });
        Assert.Contains(breaking, f => f.Explanation.Contains("Charge", StringComparison.Ordinal));
        Assert.Contains(breaking, f => f.Explanation.Contains("Refund", StringComparison.Ordinal) &&
                                       f.Explanation.Contains("Internal", StringComparison.Ordinal));
        Assert.Contains(breaking, f => f.Explanation.Contains("IsHealthy", StringComparison.Ordinal) &&
                                       f.Explanation.Contains("removed", StringComparison.OrdinalIgnoreCase));

        Assert.Equal(3, result.Metadata.Count);
        Assert.All(result.Metadata, m =>
        {
            Assert.Equal("public_api_impact", m.Kind);
            Assert.True(m.Breaking);
        });
    }

    [Fact]
    public async Task UnusedSymbol_DetectsUnusedPrivateMethodFieldAndLocalWithoutFalsePositives()
    {
        var code = """
            namespace Demo;
            public class Worker
            {
                private readonly int _usedField = 10;
                private int _deadField;

                public int Run()
                {
                    var usedLocal = Compute(_usedField);
                    var orphanLocal = new object();
                    return usedLocal;
                }

                private int Compute(int x) => x * 2;

                private int DeadHelper(int x) => x + 1;
            }
            """;

        var result = await AnalyzeSingleFileAsync(
            fileName: "Worker.cs",
            beforeContent: null,
            afterContent: code,
            hunk: new AnalyzeHunkRequest("hunk-unused", 0, 0, 1, 17, Enumerable.Range(1, 17).ToList(), []));

        var unusedRules = result.Findings
            .Where(f => f.RuleId is "roslyn.unused-symbol" or "roslyn.CS0169" or "roslyn.CS0219")
            .ToList();

        Assert.Contains(unusedRules, f => f.Title.Contains("DeadHelper", StringComparison.Ordinal));
        Assert.Contains(unusedRules, f => f.Title.Contains("orphanLocal", StringComparison.Ordinal));
        Assert.Contains(unusedRules, f => f.Title.Contains("_deadField", StringComparison.Ordinal));

        Assert.DoesNotContain(unusedRules, f => f.Title.Contains("_usedField", StringComparison.Ordinal));
        Assert.DoesNotContain(unusedRules, f => f.Title.Contains("usedLocal", StringComparison.Ordinal));
        Assert.DoesNotContain(unusedRules, f => f.Title.Contains("Compute", StringComparison.Ordinal));
    }

    [Fact]
    public async Task SwallowedException_DistinguishesAliasedBroadCatchesFromLoggedAndSpecificCatches()
    {
        var code = """
            using System;
            using AppError = System.Exception;

            namespace Demo;

            public interface IAppLogger
            {
                void LogError(Exception ex, string message);
            }

            public class ResilientClient
            {
                public int SwallowsAliasedException()
                {
                    try { return 1; }
                    catch (AppError ex)
                    {
                        var fallback = 0;
                        return fallback;
                    }
                }

                public int ProperlyLogs(IAppLogger logger)
                {
                    try { return 1; }
                    catch (Exception ex)
                    {
                        logger.LogError(ex, "failed");
                        return 0;
                    }
                }

                public int Rethrows()
                {
                    try { return 1; }
                    catch (Exception)
                    {
                        throw;
                    }
                }

                public int SpecificException()
                {
                    try { return 1; }
                    catch (FormatException)
                    {
                        return 0;
                    }
                }
            }
            """;

        var result = await AnalyzeSingleFileAsync(
            fileName: "ResilientClient.cs",
            beforeContent: null,
            afterContent: code,
            hunk: new AnalyzeHunkRequest("hunk-catch", 0, 0, 1, 50, Enumerable.Range(1, 50).ToList(), []));

        var swallowed = result.Findings.Where(f => f.RuleId == "roslyn.swallowed-exception").ToList();
        Assert.Single(swallowed);
        Assert.Equal(16, swallowed[0].LineStart);
        Assert.Contains("ignores caught exception `ex`", swallowed[0].Title, StringComparison.Ordinal);
        Assert.Equal("reliability", swallowed[0].Category);
    }

    [Fact]
    public async Task PublicApiBreakingChange_HandlesMethodOverloadsWithoutMisattribution()
    {
        var before = """
            namespace Demo;
            public class SearchService
            {
                public string Find(string query) => query;
                public string Find(int id) => id.ToString();
                public string Find(Guid key) => key.ToString();
            }
            """;

        // Keep Find(string) intact, narrow Find(int) to internal, and remove Find(Guid).
        var after = """
            namespace Demo;
            public class SearchService
            {
                public string Find(string query) => query;
                internal string Find(int id) => id.ToString();
            }
            """;

        var result = await AnalyzeSingleFileAsync(
            fileName: "SearchService.cs",
            beforeContent: before,
            afterContent: after,
            hunk: new AnalyzeHunkRequest("hunk-overloads", 4, 3, 4, 2, [4, 5], [4, 5, 6]));

        var breaking = result.Findings.Where(f => f.RuleId == "roslyn.api-breaking-change").ToList();
        Assert.Equal(2, breaking.Count);
        Assert.Contains(breaking, f => f.Explanation.Contains("Find(int)", StringComparison.Ordinal) &&
                                       f.Explanation.Contains("Internal", StringComparison.Ordinal));
        Assert.Contains(breaking, f => f.Explanation.Contains("Find(Guid)", StringComparison.Ordinal) &&
                                       f.Explanation.Contains("removed", StringComparison.OrdinalIgnoreCase));
        Assert.DoesNotContain(breaking, f => f.Explanation.Contains("Find(string)", StringComparison.Ordinal));
    }

    [Fact]
    public async Task SwallowedException_DoesNotTreatMathLogOrNestedLambdaThrowAsHandling()
    {
        var code = """
            using System;

            namespace Demo;

            public class TrickyCatches
            {
                public double CallsMathLog()
                {
                    try { return 1.0; }
                    catch (Exception ex)
                    {
                        return Math.Log(2.0);
                    }
                }

                public Action NestedLambdaThrow()
                {
                    try { return () => { }; }
                    catch (Exception ex)
                    {
                        return () => throw new InvalidOperationException();
                    }
                }
            }
            """;

        var result = await AnalyzeSingleFileAsync(
            fileName: "TrickyCatches.cs",
            beforeContent: null,
            afterContent: code,
            hunk: new AnalyzeHunkRequest("hunk-tricky", 0, 0, 1, 25, Enumerable.Range(1, 25).ToList(), []));

        var swallowed = result.Findings.Where(f => f.RuleId == "roslyn.swallowed-exception").ToList();
        Assert.Equal(2, swallowed.Count);
    }

    [Fact]
    public async Task UnusedSymbol_DetectsUnusedLocalInsideSwitchSection()
    {
        var code = """
            namespace Demo;

            public class SwitchSample
            {
                public int Evaluate(int kind)
                {
                    switch (kind)
                    {
                        case 1:
                            var unusedInSwitch = new object();
                            return 10;
                        default:
                            return 0;
                    }
                }
            }
            """;

        var result = await AnalyzeSingleFileAsync(
            fileName: "SwitchSample.cs",
            beforeContent: null,
            afterContent: code,
            hunk: new AnalyzeHunkRequest("hunk-switch", 0, 0, 1, 17, Enumerable.Range(1, 17).ToList(), []));

        Assert.Contains(result.Findings, f =>
            f.RuleId is "roslyn.unused-symbol" or "roslyn.CS0219" &&
            f.Title.Contains("unusedInSwitch", StringComparison.Ordinal));
    }

    private static async Task<AnalysisExecutionResult> AnalyzeSingleFileAsync(
        string fileName,
        string? beforeContent,
        string afterContent,
        AnalyzeHunkRequest hunk)
    {
        var tempDir = Path.Combine(Path.GetTempPath(), $"diffvet-roslyn-unit-{Guid.NewGuid():N}");
        Directory.CreateDirectory(tempDir);
        try
        {
            await File.WriteAllTextAsync(Path.Combine(tempDir, fileName), afterContent);
            var request = new AnalyzeRequest(
                ProtocolVersion: ProtocolConstants.ProtocolVersion,
                Analyzer: "roslyn",
                RepoRoot: tempDir,
                SourceLabel: "working tree",
                Options: new Dictionary<string, JsonElement>
                {
                    ["workspace_mode"] = JsonDocument.Parse("\"adhoc\"").RootElement.Clone(),
                },
                Files:
                [
                    new AnalyzeFileRequest(
                        Path: fileName,
                        OldPath: null,
                        Status: beforeContent is null ? "added" : "modified",
                        Hunks: [hunk],
                        BeforeContent: beforeContent,
                        AfterContent: afterContent),
                ]);

            var analyzer = new RoslynDiffAnalyzer();
            return await analyzer.AnalyzeAsync(request);
        }
        finally
        {
            if (Directory.Exists(tempDir))
            {
                Directory.Delete(tempDir, recursive: true);
            }
        }
    }
}
