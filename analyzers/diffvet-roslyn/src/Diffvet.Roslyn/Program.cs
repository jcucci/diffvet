using System.Text.Json;
using Diffvet.Roslyn.Analysis;
using Diffvet.Roslyn.Protocol;
using Diffvet.Roslyn.Workspace;

namespace Diffvet.Roslyn;

public static class Program
{
    public static async Task<int> Main(string[] args)
    {
        if (args.Any(a => a is "--version" or "-V"))
        {
            await Console.Out.WriteLineAsync($"{ProtocolConstants.AnalyzerName} {ProtocolConstants.AnalyzerVersion}")
                .ConfigureAwait(false);
            return 0;
        }

        if (args.Any(a => a is "--help" or "-h"))
        {
            await Console.Out.WriteLineAsync(
                "Usage: diffvet-roslyn [--stdio] [--version]\n" +
                "Reads a Deep Analyzer Protocol v1 JSON request from stdin and streams NDJSON records to stdout.")
                .ConfigureAwait(false);
            return 0;
        }

        // Register MSBuild before entering any method referencing Microsoft.CodeAnalysis.MSBuild types.
        MsBuildBootstrap.EnsureRegistered();

        return await RunStdioAsync(Console.In, Console.Out, Console.Error).ConfigureAwait(false);
    }

    public static async Task<int> RunStdioAsync(
        TextReader input,
        TextWriter output,
        TextWriter error,
        CancellationToken cancellationToken = default)
    {
        var writer = new ProtocolWriter(output);
        await writer.WriteAsync(
            new SidecarHelloMessage(
                ProtocolConstants.ProtocolVersion,
                ProtocolConstants.AnalyzerName,
                ProtocolConstants.AnalyzerVersion),
            cancellationToken).ConfigureAwait(false);

        var rawRequest = await input.ReadToEndAsync(cancellationToken).ConfigureAwait(false);
        if (string.IsNullOrWhiteSpace(rawRequest))
        {
            await writer.WriteAsync(
                new SidecarDiagnosticMessage("warn", "Empty analysis request received on stdin."),
                cancellationToken).ConfigureAwait(false);
            await writer.WriteAsync(new SidecarDoneMessage(0, 0), cancellationToken).ConfigureAwait(false);
            return 0;
        }

        AnalyzeRequest? request;
        try
        {
            request = JsonSerializer.Deserialize<AnalyzeRequest>(rawRequest, ProtocolConstants.JsonOptions);
        }
        catch (JsonException ex)
        {
            await error.WriteLineAsync($"diffvet-roslyn: invalid request JSON: {ex.Message}").ConfigureAwait(false);
            return 2;
        }

        if (request is null)
        {
            await error.WriteLineAsync("diffvet-roslyn: null request payload").ConfigureAwait(false);
            return 2;
        }

        if (request.ProtocolVersion != ProtocolConstants.ProtocolVersion)
        {
            await writer.WriteAsync(
                new SidecarDiagnosticMessage(
                    "warn",
                    $"Unsupported protocol_version {request.ProtocolVersion}; expected {ProtocolConstants.ProtocolVersion}."),
                cancellationToken).ConfigureAwait(false);
            await writer.WriteAsync(new SidecarDoneMessage(0, 0), cancellationToken).ConfigureAwait(false);
            return 0;
        }

        var analyzer = new RoslynDiffAnalyzer();
        var result = await analyzer.AnalyzeAsync(request, cancellationToken).ConfigureAwait(false);

        foreach (var diag in result.Diagnostics)
        {
            await writer.WriteAsync(diag, cancellationToken).ConfigureAwait(false);
        }

        foreach (var finding in result.Findings)
        {
            await writer.WriteAsync(finding, cancellationToken).ConfigureAwait(false);
        }

        foreach (var meta in result.Metadata)
        {
            await writer.WriteAsync(meta, cancellationToken).ConfigureAwait(false);
        }

        await writer.WriteAsync(
            new SidecarDoneMessage(result.FilesAnalyzed, result.DurationMs),
            cancellationToken).ConfigureAwait(false);

        return 0;
    }
}
