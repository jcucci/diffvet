using Diffvet.Roslyn.Analysis;
using Diffvet.Roslyn.Protocol;
using Diffvet.Roslyn.Workspace;
using Xunit;

namespace Diffvet.Roslyn.Tests;

public sealed class SampleSolutionIntegrationTests
{
    static SampleSolutionIntegrationTests()
    {
        MsBuildBootstrap.EnsureRegistered();
    }

    [Fact]
    public async Task LoadsSampleSolutionViaMsBuildAndSurfacesBreakingChangeWithCrossProjectCallers()
    {
        var fixtureRoot = LocateSampleSolutionRoot();
        var orderServiceRel = "src/SampleApp/OrderService.cs";
        var orderServiceFull = Path.Combine(fixtureRoot, "src", "SampleApp", "OrderService.cs");
        var beforeContent = await File.ReadAllTextAsync(orderServiceFull);

        var afterContent = """
            namespace SampleApp;

            public sealed record OrderReceipt(string OrderId, decimal Total);

            public class OrderService
            {
                public OrderReceipt CreateOrder(Guid customerId, decimal amount)
                {
                    try
                    {
                        return new OrderReceipt($"{customerId}-001", amount);
                    }
                    catch (Exception ex)
                    {
                        return new OrderReceipt("fallback", 0m);
                    }
                }

                public decimal CalculateDiscount(decimal amount) => amount >= 100m ? amount * 0.1m : 0m;

                private string NeverCalledAuditTag() => "unused";
            }
            """;

        var request = new AnalyzeRequest(
            ProtocolVersion: ProtocolConstants.ProtocolVersion,
            Analyzer: "roslyn",
            RepoRoot: fixtureRoot,
            SourceLabel: "working tree",
            Options: null,
            Files:
            [
                new AnalyzeFileRequest(
                    Path: orderServiceRel,
                    OldPath: null,
                    Status: "modified",
                    Hunks:
                    [
                        new AnalyzeHunkRequest(
                            HunkId: "hunk-order-service",
                            OldStart: 7,
                            OldCount: 10,
                            NewStart: 7,
                            NewCount: 16,
                            AddedLines: Enumerable.Range(7, 16).ToList(),
                            RemovedLines: Enumerable.Range(7, 10).ToList()),
                    ],
                    BeforeContent: beforeContent,
                    AfterContent: afterContent),
            ]);

        var analyzer = new RoslynDiffAnalyzer();
        var result = await analyzer.AnalyzeAsync(request);

        Assert.Equal(1, result.FilesAnalyzed);

        // 1. Breaking public API change on CreateOrder(string, decimal) -> CreateOrder(Guid, decimal)
        var breaking = Assert.Single(result.Findings, f => f.RuleId == "roslyn.api-breaking-change");
        Assert.Equal("error", breaking.Severity);
        Assert.Equal("hunk-order-service", breaking.HunkId);

        // 2. Cross-project caller impact metadata includes both SampleApp and SampleApp.Consumer!
        var impact = Assert.Single(result.Metadata, m => m.Kind == "public_api_impact");
        Assert.True(impact.Breaking);
        Assert.NotNull(impact.Callers);
        Assert.True(impact.CallerCount >= 2, $"Expected >= 2 cross-project callers, found {impact.CallerCount}");
        Assert.Contains(impact.Callers!, c => c.StartsWith("src/SampleApp/CheckoutController.cs:L", StringComparison.Ordinal));
        Assert.Contains(impact.Callers!, c => c.StartsWith("src/SampleApp.Consumer/OrderWorkflow.cs:L", StringComparison.Ordinal));

        // 3. Semantic swallowed exception on `catch (Exception ex)` ignoring `ex`
        Assert.Contains(result.Findings, f => f.RuleId == "roslyn.swallowed-exception");

        // 4. Semantic unused private method `NeverCalledAuditTag`
        Assert.Contains(result.Findings, f =>
            f.RuleId == "roslyn.unused-symbol" &&
            f.Title.Contains("NeverCalledAuditTag", StringComparison.Ordinal));
    }

    [Fact]
    public async Task DeletedFileInSampleSolution_SurfacesRemovedPublicApiAndCrossProjectCallers()
    {
        var fixtureRoot = LocateSampleSolutionRoot();
        var orderServiceRel = "src/SampleApp/OrderService.cs";
        var orderServiceFull = Path.Combine(fixtureRoot, "src", "SampleApp", "OrderService.cs");
        var beforeContent = await File.ReadAllTextAsync(orderServiceFull);

        var request = new AnalyzeRequest(
            ProtocolVersion: ProtocolConstants.ProtocolVersion,
            Analyzer: "roslyn",
            RepoRoot: fixtureRoot,
            SourceLabel: "working tree",
            Options: null,
            Files:
            [
                new AnalyzeFileRequest(
                    Path: orderServiceRel,
                    OldPath: null,
                    Status: "deleted",
                    Hunks:
                    [
                        new AnalyzeHunkRequest(
                            HunkId: "hunk-deleted-order-service",
                            OldStart: 1,
                            OldCount: 19,
                            NewStart: 0,
                            NewCount: 0,
                            AddedLines: [],
                            RemovedLines: Enumerable.Range(1, 19).ToList()),
                    ],
                    BeforeContent: beforeContent,
                    AfterContent: null),
            ]);

        var analyzer = new RoslynDiffAnalyzer();
        var result = await analyzer.AnalyzeAsync(request);

        Assert.Equal(1, result.FilesAnalyzed);
        Assert.Contains(result.Findings, f =>
            f.RuleId == "roslyn.api-breaking-change" &&
            f.Explanation.Contains("Deleted file", StringComparison.Ordinal) &&
            f.Explanation.Contains("CreateOrder", StringComparison.Ordinal));
        var createOrderImpact = Assert.Single(result.Metadata, m =>
            m.Kind == "public_api_impact" &&
            m.Symbol is not null &&
            m.Symbol.Contains("CreateOrder", StringComparison.Ordinal));
        Assert.True(createOrderImpact.Breaking);
        Assert.True(createOrderImpact.CallerCount >= 2);
    }

    private static string LocateSampleSolutionRoot()
    {
        var dir = new DirectoryInfo(AppContext.BaseDirectory);
        while (dir is not null)
        {
            var candidate = Path.Combine(dir.FullName, "fixtures", "SampleSolution");
            if (File.Exists(Path.Combine(candidate, "SampleSolution.sln")))
            {
                return candidate;
            }

            dir = dir.Parent;
        }

        throw new DirectoryNotFoundException("Could not locate analyzers/diffvet-roslyn/fixtures/SampleSolution.");
    }
}
