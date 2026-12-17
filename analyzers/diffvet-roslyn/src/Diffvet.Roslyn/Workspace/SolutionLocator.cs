using System.Text.Json;

namespace Diffvet.Roslyn.Workspace;

public sealed record WorkspaceTarget(
    string? SolutionPath,
    IReadOnlyList<string> ProjectPaths);

public static class SolutionLocator
{
    public static WorkspaceTarget Discover(
        string repoRoot,
        IReadOnlyList<string> changedRelativePaths,
        Dictionary<string, JsonElement>? options)
    {
        var fullRoot = Path.GetFullPath(repoRoot);

        if (TryGetStringOption(options, "solution", out var explicitSln))
        {
            var resolved = ResolveAgainstRoot(fullRoot, explicitSln);
            if (File.Exists(resolved))
            {
                return new WorkspaceTarget(resolved, []);
            }
        }

        if (TryGetStringOption(options, "project", out var explicitProj))
        {
            var resolved = ResolveAgainstRoot(fullRoot, explicitProj);
            if (File.Exists(resolved))
            {
                return new WorkspaceTarget(null, [resolved]);
            }
        }

        var projects = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var solutions = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        foreach (var relPath in changedRelativePaths)
        {
            var fullFile = ResolveAgainstRoot(fullRoot, relPath);
            var startDir = Path.GetDirectoryName(fullFile);
            if (string.IsNullOrEmpty(startDir))
            {
                continue;
            }

            WalkUpToRoot(startDir, fullRoot, projects, solutions);
        }

        if (solutions.Count > 0)
        {
            var chosen = solutions.OrderBy(p => p.Length).ThenBy(p => p, StringComparer.Ordinal).First();
            return new WorkspaceTarget(chosen, projects.OrderBy(p => p, StringComparer.Ordinal).ToList());
        }

        if (Directory.Exists(fullRoot))
        {
            var rootSln = Directory
                .EnumerateFiles(fullRoot, "*.sln", SearchOption.TopDirectoryOnly)
                .OrderBy(p => p, StringComparer.Ordinal)
                .FirstOrDefault();
            if (rootSln is not null)
            {
                return new WorkspaceTarget(rootSln, projects.OrderBy(p => p, StringComparer.Ordinal).ToList());
            }
        }

        return new WorkspaceTarget(null, projects.OrderBy(p => p, StringComparer.Ordinal).ToList());
    }

    public static string ResolveAgainstRoot(string repoRoot, string path)
    {
        var normalized = path.Replace('/', Path.DirectorySeparatorChar).Replace('\\', Path.DirectorySeparatorChar);
        return Path.IsPathRooted(normalized)
            ? Path.GetFullPath(normalized)
            : Path.GetFullPath(Path.Combine(repoRoot, normalized));
    }

    public static string NormalizeRelativePath(string repoRoot, string fullPath)
    {
        var relative = Path.GetRelativePath(repoRoot, fullPath);
        return relative.Replace('\\', '/');
    }

    private static void WalkUpToRoot(
        string startDir,
        string repoRoot,
        HashSet<string> projects,
        HashSet<string> solutions)
    {
        var current = Path.GetFullPath(startDir);
        var normalizedRoot = Path.GetFullPath(repoRoot)
            .TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);

        while (!string.IsNullOrEmpty(current) && Directory.Exists(current))
        {
            foreach (var csproj in Directory.EnumerateFiles(current, "*.csproj", SearchOption.TopDirectoryOnly))
            {
                projects.Add(Path.GetFullPath(csproj));
            }

            foreach (var sln in Directory.EnumerateFiles(current, "*.sln", SearchOption.TopDirectoryOnly))
            {
                solutions.Add(Path.GetFullPath(sln));
            }

            var trimmedCurrent = current.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
            if (string.Equals(trimmedCurrent, normalizedRoot, StringComparison.OrdinalIgnoreCase))
            {
                break;
            }

            var parent = Directory.GetParent(current);
            if (parent is null)
            {
                break;
            }

            current = parent.FullName;
        }
    }

    private static bool TryGetStringOption(
        Dictionary<string, JsonElement>? options,
        string key,
        out string value)
    {
        value = string.Empty;
        if (options is null || !options.TryGetValue(key, out var elem) || elem.ValueKind != JsonValueKind.String)
        {
            return false;
        }

        var str = elem.GetString();
        if (string.IsNullOrWhiteSpace(str))
        {
            return false;
        }

        value = str.Trim();
        return true;
    }
}
