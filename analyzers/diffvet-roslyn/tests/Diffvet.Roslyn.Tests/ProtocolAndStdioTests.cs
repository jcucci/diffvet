using System.Text.Json;
using Diffvet.Roslyn;
using Diffvet.Roslyn.Protocol;
using Diffvet.Roslyn.Workspace;
using Xunit;

namespace Diffvet.Roslyn.Tests;

public sealed class ProtocolAndStdioTests
{
    static ProtocolAndStdioTests()
    {
        MsBuildBootstrap.EnsureRegistered();
    }

    [Fact]
    public async Task RunStdio_StreamsHelloFindingsMetadataAndDone()
    {
        var tempDir = Path.Combine(Path.GetTempPath(), $"diffvet-roslyn-proto-{Guid.NewGuid():N}");
        Directory.CreateDirectory(tempDir);
        try
        {
            var before = """
                namespace Demo;
                public class Greeter
                {
                    public string Greet(string name) => $"Hi {name}";
                }
                """;
            var after = """
                namespace Demo;
                public class Greeter
                {
                    public int Greet(int id)
                    {
                        var deadLocal = 123;
                        return id;
                    }
                }
                """;
            var filePath = Path.Combine(tempDir, "Greeter.cs");
            await File.WriteAllTextAsync(filePath, after);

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
                        Path: "Greeter.cs",
                        OldPath: null,
                        Status: "modified",
                        Hunks:
                        [
                            new AnalyzeHunkRequest(
                                HunkId: "hunk-greeter-1",
                                OldStart: 4,
                                OldCount: 1,
                                NewStart: 4,
                                NewCount: 5,
                                AddedLines: [4, 5, 6, 7, 8],
                                RemovedLines: [4]),
                        ],
                        BeforeContent: before,
                        AfterContent: after),
                ]);

            var reqJson = JsonSerializer.Serialize(request, ProtocolConstants.JsonOptions);
            using var reader = new StringReader(reqJson);
            using var stdout = new StringWriter();
            using var stderr = new StringWriter();

            var exitCode = await Program.RunStdioAsync(reader, stdout, stderr);

            Assert.Equal(0, exitCode);
            Assert.Equal(string.Empty, stderr.ToString());

            var lines = stdout.ToString()
                .Split('\n', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
            Assert.True(lines.Length >= 3, $"Expected hello, findings/metadata, and done records. Got:\n{stdout}");

            var parsedTypes = lines
                .Select(l => JsonDocument.Parse(l).RootElement.GetProperty("type").GetString())
                .ToList();
            Assert.Equal("hello", parsedTypes[0]);
            Assert.Equal("done", parsedTypes[^1]);
            Assert.Contains("finding", parsedTypes);
            Assert.Contains("metadata", parsedTypes);
        }
        finally
        {
            if (Directory.Exists(tempDir))
            {
                Directory.Delete(tempDir, recursive: true);
            }
        }
    }

    [Fact]
    public async Task RunStdio_ReturnsErrorCodeOnInvalidJson()
    {
        using var reader = new StringReader("{not valid json");
        using var stdout = new StringWriter();
        using var stderr = new StringWriter();

        var exitCode = await Program.RunStdioAsync(reader, stdout, stderr);

        Assert.Equal(2, exitCode);
        Assert.Contains("invalid request JSON", stderr.ToString(), StringComparison.OrdinalIgnoreCase);
    }

    [Fact]
    public async Task RunStdio_EmitsWarningDiagnosticOnUnsupportedProtocolVersion()
    {
        var raw = """{"protocol_version":99,"analyzer":"roslyn","repo_root":".","source_label":"working tree","files":[]}""";
        using var reader = new StringReader(raw);
        using var stdout = new StringWriter();
        using var stderr = new StringWriter();

        var exitCode = await Program.RunStdioAsync(reader, stdout, stderr);

        Assert.Equal(0, exitCode);
        Assert.Contains("\"type\":\"diagnostic\"", stdout.ToString(), StringComparison.Ordinal);
        Assert.Contains("Unsupported protocol_version 99", stdout.ToString(), StringComparison.Ordinal);
    }
}
