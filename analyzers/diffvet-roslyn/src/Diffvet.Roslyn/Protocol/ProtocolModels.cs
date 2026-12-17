using System.Text.Json;
using System.Text.Json.Serialization;

namespace Diffvet.Roslyn.Protocol;

public static class ProtocolConstants
{
    public const int ProtocolVersion = 1;
    public const string AnalyzerName = "diffvet-roslyn";
    public const string AnalyzerVersion = "0.1.0";

    public static readonly JsonSerializerOptions JsonOptions = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,
        WriteIndented = false,
    };
}

public sealed record AnalyzeRequest(
    [property: JsonPropertyName("protocol_version")] int ProtocolVersion,
    [property: JsonPropertyName("analyzer")] string Analyzer,
    [property: JsonPropertyName("repo_root")] string RepoRoot,
    [property: JsonPropertyName("source_label")] string SourceLabel,
    [property: JsonPropertyName("options")] Dictionary<string, JsonElement>? Options,
    [property: JsonPropertyName("files")] List<AnalyzeFileRequest> Files);

public sealed record AnalyzeFileRequest(
    [property: JsonPropertyName("path")] string Path,
    [property: JsonPropertyName("old_path")] string? OldPath,
    [property: JsonPropertyName("status")] string Status,
    [property: JsonPropertyName("hunks")] List<AnalyzeHunkRequest> Hunks,
    [property: JsonPropertyName("before_content")] string? BeforeContent,
    [property: JsonPropertyName("after_content")] string? AfterContent);

public sealed record AnalyzeHunkRequest(
    [property: JsonPropertyName("hunk_id")] string HunkId,
    [property: JsonPropertyName("old_start")] int OldStart,
    [property: JsonPropertyName("old_count")] int OldCount,
    [property: JsonPropertyName("new_start")] int NewStart,
    [property: JsonPropertyName("new_count")] int NewCount,
    [property: JsonPropertyName("added_lines")] List<int>? AddedLines,
    [property: JsonPropertyName("removed_lines")] List<int>? RemovedLines);

public sealed record SidecarHelloMessage(
    [property: JsonPropertyName("protocol_version")] int ProtocolVersion,
    [property: JsonPropertyName("analyzer")] string Analyzer,
    [property: JsonPropertyName("version")] string Version)
{
    [JsonPropertyName("type")]
    public string Type => "hello";
}

public sealed record SidecarFindingMessage(
    [property: JsonPropertyName("rule_id")] string RuleId,
    [property: JsonPropertyName("severity")] string Severity,
    [property: JsonPropertyName("path")] string Path,
    [property: JsonPropertyName("line_start")] int LineStart,
    [property: JsonPropertyName("line_end")] int LineEnd,
    [property: JsonPropertyName("title")] string Title,
    [property: JsonPropertyName("explanation")] string Explanation,
    [property: JsonPropertyName("remediation_hint")] string RemediationHint,
    [property: JsonPropertyName("hunk_id")] string? HunkId = null,
    [property: JsonPropertyName("category")] string? Category = null,
    [property: JsonPropertyName("symbol")] string? Symbol = null)
{
    [JsonPropertyName("type")]
    public string Type => "finding";
}

public sealed record SidecarMetadataMessage(
    [property: JsonPropertyName("kind")] string Kind,
    [property: JsonPropertyName("path")] string Path,
    [property: JsonPropertyName("line_start")] int? LineStart,
    [property: JsonPropertyName("line_end")] int? LineEnd,
    [property: JsonPropertyName("hunk_id")] string? HunkId,
    [property: JsonPropertyName("symbol")] string? Symbol,
    [property: JsonPropertyName("summary")] string Summary,
    [property: JsonPropertyName("caller_count")] int? CallerCount = null,
    [property: JsonPropertyName("callers")] List<string>? Callers = null,
    [property: JsonPropertyName("breaking")] bool Breaking = false,
    [property: JsonPropertyName("attributes")] Dictionary<string, object?>? Attributes = null)
{
    [JsonPropertyName("type")]
    public string Type => "metadata";
}

public sealed record SidecarDiagnosticMessage(
    [property: JsonPropertyName("level")] string Level,
    [property: JsonPropertyName("message")] string Message)
{
    [JsonPropertyName("type")]
    public string Type => "diagnostic";
}

public sealed record SidecarDoneMessage(
    [property: JsonPropertyName("files_analyzed")] int FilesAnalyzed,
    [property: JsonPropertyName("duration_ms")] long DurationMs)
{
    [JsonPropertyName("type")]
    public string Type => "done";
}
