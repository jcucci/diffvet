using Microsoft.Build.Locator;

namespace Diffvet.Roslyn.Workspace;

public static class MsBuildBootstrap
{
    private static readonly object LocatorLock = new();

    public static void EnsureRegistered()
    {
        lock (LocatorLock)
        {
            if (MSBuildLocator.IsRegistered)
            {
                return;
            }

            var instances = MSBuildLocator.QueryVisualStudioInstances()
                .OrderByDescending(i => i.Version)
                .ToList();

            if (instances.Count > 0)
            {
                MSBuildLocator.RegisterInstance(instances[0]);
            }
            else
            {
                MSBuildLocator.RegisterDefaults();
            }
        }
    }
}
