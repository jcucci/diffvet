using Diffvet.Roslyn.Protocol;

namespace Diffvet.Roslyn.Analysis;

public sealed class HunkSpanIndex
{
    private readonly List<(int Start, int End, string HunkId)> _newSpans = [];
    private readonly List<(int Start, int End, string HunkId)> _oldSpans = [];
    private readonly HashSet<int> _addedLines = [];
    private readonly HashSet<int> _removedLines = [];

    public HunkSpanIndex(IReadOnlyList<AnalyzeHunkRequest> hunks)
    {
        foreach (var hunk in hunks)
        {
            if (hunk.NewCount > 0)
            {
                var start = Math.Max(1, hunk.NewStart);
                var end = start + hunk.NewCount - 1;
                _newSpans.Add((start, end, hunk.HunkId));
            }

            if (hunk.OldCount > 0)
            {
                var start = Math.Max(1, hunk.OldStart);
                var end = start + hunk.OldCount - 1;
                _oldSpans.Add((start, end, hunk.HunkId));
            }

            if (hunk.AddedLines is not null)
            {
                foreach (var line in hunk.AddedLines)
                {
                    _addedLines.Add(line);
                }
            }

            if (hunk.RemovedLines is not null)
            {
                foreach (var line in hunk.RemovedLines)
                {
                    _removedLines.Add(line);
                }
            }
        }
    }

    public bool OverlapsAddedLines(int startLine, int endLine)
    {
        if (_addedLines.Count == 0)
        {
            return OverlapsNewHunk(startLine, endLine);
        }

        for (var line = startLine; line <= endLine; line++)
        {
            if (_addedLines.Contains(line))
            {
                return true;
            }
        }

        return false;
    }

    public bool OverlapsNewHunk(int startLine, int endLine) =>
        _newSpans.Any(span => startLine <= span.End && endLine >= span.Start);

    public bool OverlapsOldHunk(int startLine, int endLine)
    {
        if (_removedLines.Count > 0)
        {
            for (var line = startLine; line <= endLine; line++)
            {
                if (_removedLines.Contains(line))
                {
                    return true;
                }
            }
        }

        return _oldSpans.Any(span => startLine <= span.End && endLine >= span.Start);
    }

    public string? FindHunkIdForNewSpan(int startLine, int endLine)
    {
        foreach (var (start, end, hunkId) in _newSpans)
        {
            if (startLine <= end && endLine >= start)
            {
                return hunkId;
            }
        }

        return null;
    }

    public string? FindHunkIdForOldSpan(int startLine, int endLine)
    {
        foreach (var (start, end, hunkId) in _oldSpans)
        {
            if (startLine <= end && endLine >= start)
            {
                return hunkId;
            }
        }

        return _newSpans.Count > 0 ? _newSpans[0].HunkId : null;
    }
}
