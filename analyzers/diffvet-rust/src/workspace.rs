//! Cargo workspace discovery, package mapping, and cross-crate dependency graph resolution.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::protocol::{
    AnalyzeFileRequest, SidecarDiagnostic, SidecarDiagnosticLevel, normalize_rel_path,
    sanitize_safe_rel_path,
};

/// Discovered Cargo workspace containing one or more changed `.rs` files.
#[derive(Debug, Clone)]
pub struct DiscoveredWorkspace {
    /// Canonical root directory of the Cargo workspace.
    pub workspace_root: PathBuf,
    /// Cargo `target` directory reported by `cargo metadata`.
    pub target_directory: PathBuf,
    /// Workspace member packages indexed by package name.
    pub packages: BTreeMap<String, WorkspacePackage>,
    /// Mapping from package name to all workspace packages that depend on it (directly or transitively).
    pub reverse_deps: BTreeMap<String, BTreeSet<String>>,
    /// Distinct package names containing at least one changed `.rs` file.
    pub changed_packages: BTreeSet<String>,
    /// Mapping from normalized repo-relative file path to owning workspace package name.
    pub file_to_package: HashMap<String, String>,
}

/// One Cargo workspace member package.
#[derive(Debug, Clone)]
pub struct WorkspacePackage {
    /// Cargo package name (e.g. `"diffvet-core"`).
    pub name: String,
    /// Rust crate identifier (hyphens replaced with underscores, e.g. `"diffvet_core"`).
    pub crate_ident: String,
    /// Absolute path to the package's `Cargo.toml`.
    pub manifest_path: PathBuf,
    /// Absolute directory containing the package's `Cargo.toml`.
    pub root_dir: PathBuf,
    /// Direct workspace dependency package names.
    pub workspace_deps: BTreeSet<String>,
    /// Whether this package has at least one library or binary target (eligible for default `cargo clippy`).
    pub has_prod_target: bool,
}

/// Result of workspace discovery across all changed `.rs` files.
#[derive(Debug, Default)]
pub struct WorkspaceDiscovery {
    /// Discovered Cargo workspaces (usually 1, or more when a repo contains standalone Cargo packages).
    pub workspaces: Vec<DiscoveredWorkspace>,
    /// Non-fatal diagnostics collected during discovery (e.g. missing `cargo` or invalid `Cargo.toml`).
    pub diagnostics: Vec<SidecarDiagnostic>,
}

impl WorkspaceDiscovery {
    /// Looks up the workspace and owning package for a normalized repo-relative `.rs` path.
    #[must_use]
    pub fn find_owner(&self, rel_path: &str) -> Option<(&DiscoveredWorkspace, &WorkspacePackage)> {
        for ws in &self.workspaces {
            if let Some(pkg_name) = ws.file_to_package.get(rel_path)
                && let Some(pkg) = ws.packages.get(pkg_name)
            {
                return Some((ws, pkg));
            }
        }
        None
    }
}

#[derive(Debug, Deserialize)]
struct CargoMetadataOutput {
    workspace_root: PathBuf,
    target_directory: PathBuf,
    packages: Vec<CargoMetadataPackage>,
}

#[derive(Debug, Deserialize)]
struct CargoMetadataPackage {
    name: String,
    manifest_path: PathBuf,
    #[serde(default)]
    dependencies: Vec<CargoMetadataDependency>,
    #[serde(default)]
    targets: Vec<CargoMetadataTarget>,
}

#[derive(Debug, Deserialize)]
struct CargoMetadataDependency {
    name: String,
    #[serde(default)]
    path: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
struct CargoMetadataTarget {
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: Vec<String>,
}

/// Discovers Cargo workspace(s) covering `rust_files` under `repo_root`.
///
/// Degrades gracefully with a [`SidecarDiagnostic`] warning if `cargo` is unavailable,
/// no `Cargo.toml` exists, or `cargo metadata` fails.
#[must_use]
pub fn discover_workspaces(
    repo_root: &Path,
    rust_files: &[&AnalyzeFileRequest],
) -> WorkspaceDiscovery {
    let mut result = WorkspaceDiscovery::default();
    if rust_files.is_empty() {
        return result;
    }

    let canonical_root = repo_root
        .canonicalize()
        .unwrap_or_else(|_| repo_root.to_path_buf());

    let mut manifest_candidates: BTreeSet<PathBuf> = BTreeSet::new();
    for file in rust_files {
        let Some(safe_rel) = sanitize_safe_rel_path(&file.path) else {
            continue;
        };
        let abs = canonical_root.join(&safe_rel);
        if let Some(manifest) = find_nearest_manifest(&abs, &canonical_root) {
            manifest_candidates.insert(manifest);
        }
    }
    let root_manifest = canonical_root.join("Cargo.toml");
    if manifest_candidates.is_empty() && root_manifest.is_file() {
        manifest_candidates.insert(root_manifest);
    }

    if manifest_candidates.is_empty() {
        result.diagnostics.push(SidecarDiagnostic {
            level: SidecarDiagnosticLevel::Info,
            message: "No Cargo.toml found for changed Rust files; running AST-only analysis."
                .to_owned(),
        });
        return result;
    }

    let mut seen_workspace_roots: HashSet<PathBuf> = HashSet::new();
    for manifest in manifest_candidates {
        match run_cargo_metadata(&manifest) {
            Ok(meta) => {
                let ws_root = meta
                    .workspace_root
                    .canonicalize()
                    .unwrap_or(meta.workspace_root);
                if !seen_workspace_roots.insert(ws_root.clone()) {
                    continue;
                }
                let ws = build_discovered_workspace(
                    ws_root,
                    meta.target_directory,
                    meta.packages,
                    &canonical_root,
                    rust_files,
                );
                result.workspaces.push(ws);
            }
            Err(err_msg) => {
                result.diagnostics.push(SidecarDiagnostic {
                    level: SidecarDiagnosticLevel::Warn,
                    message: format!(
                        "Failed to load Cargo workspace metadata for `{}`: {err_msg}; continuing with AST-only analysis.",
                        manifest.display()
                    ),
                });
            }
        }
    }

    result
}

fn find_nearest_manifest(file_path: &Path, stop_at: &Path) -> Option<PathBuf> {
    let mut current = file_path.parent();
    while let Some(dir) = current {
        let candidate = dir.join("Cargo.toml");
        if candidate.is_file() {
            return Some(candidate);
        }
        if dir == stop_at {
            break;
        }
        current = dir.parent();
    }
    None
}

fn run_cargo_metadata(manifest_path: &Path) -> Result<CargoMetadataOutput, String> {
    let output = Command::new("cargo")
        .arg("metadata")
        .arg("--format-version")
        .arg("1")
        .arg("--no-deps")
        .arg("--manifest-path")
        .arg(manifest_path)
        .output()
        .map_err(|err| format!("failed to invoke `cargo metadata`: {err}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first_line = stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("cargo metadata exited with a non-zero status");
        return Err(first_line.to_owned());
    }

    serde_json::from_slice::<CargoMetadataOutput>(&output.stdout)
        .map_err(|err| format!("failed to parse `cargo metadata` JSON: {err}"))
}

fn build_discovered_workspace(
    workspace_root: PathBuf,
    target_directory: PathBuf,
    raw_packages: Vec<CargoMetadataPackage>,
    canonical_repo_root: &Path,
    rust_files: &[&AnalyzeFileRequest],
) -> DiscoveredWorkspace {
    let package_names: HashSet<String> = raw_packages.iter().map(|p| p.name.clone()).collect();
    let mut packages: BTreeMap<String, WorkspacePackage> = BTreeMap::new();

    for raw in raw_packages {
        let manifest_path = raw
            .manifest_path
            .canonicalize()
            .unwrap_or(raw.manifest_path);
        let root_dir = manifest_path
            .parent()
            .map_or_else(|| workspace_root.clone(), Path::to_path_buf);

        let workspace_deps: BTreeSet<String> = raw
            .dependencies
            .into_iter()
            .filter(|dep| dep.path.is_some() || package_names.contains(&dep.name))
            .filter(|dep| package_names.contains(&dep.name))
            .map(|dep| dep.name)
            .collect();

        let has_prod_target = raw.targets.iter().any(|t| {
            t.kind.iter().any(|k| {
                matches!(
                    k.as_str(),
                    "lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro" | "bin"
                )
            })
        });

        let crate_ident = raw
            .targets
            .iter()
            .find(|t| {
                !t.name.is_empty()
                    && t.kind.iter().any(|k| {
                        matches!(
                            k.as_str(),
                            "lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro"
                        )
                    })
            })
            .map_or_else(|| raw.name.replace('-', "_"), |t| t.name.replace('-', "_"));
        packages.insert(
            raw.name.clone(),
            WorkspacePackage {
                name: raw.name,
                crate_ident,
                manifest_path,
                root_dir,
                workspace_deps,
                has_prod_target,
            },
        );
    }

    let reverse_deps = compute_transitive_reverse_deps(&packages);

    // Sort packages by descending root_dir path length so nested crates match before workspace root.
    let mut sorted_roots: Vec<(&str, &Path)> = packages
        .values()
        .map(|p| (p.name.as_str(), p.root_dir.as_path()))
        .collect();
    sorted_roots.sort_by_key(|(_, root)| std::cmp::Reverse(root.as_os_str().len()));

    let mut changed_packages = BTreeSet::new();
    let mut file_to_package = HashMap::new();

    for file in rust_files {
        let Some(safe_rel) = sanitize_safe_rel_path(&file.path) else {
            continue;
        };
        let rel = normalize_rel_path(&file.path);
        let abs = canonical_repo_root.join(&safe_rel);
        let probe = abs.canonicalize().unwrap_or(abs);
        if let Some((pkg_name, _)) = sorted_roots
            .iter()
            .find(|(_, root)| probe.starts_with(root))
        {
            changed_packages.insert((*pkg_name).to_owned());
            file_to_package.insert(rel, (*pkg_name).to_owned());
        }
    }

    DiscoveredWorkspace {
        workspace_root,
        target_directory,
        packages,
        reverse_deps,
        changed_packages,
        file_to_package,
    }
}

fn compute_transitive_reverse_deps(
    packages: &BTreeMap<String, WorkspacePackage>,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut direct_rev: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for pkg in packages.values() {
        for dep in &pkg.workspace_deps {
            direct_rev
                .entry(dep.clone())
                .or_default()
                .push(pkg.name.clone());
        }
    }

    let mut result = BTreeMap::new();
    for pkg_name in packages.keys() {
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::new();
        if let Some(dependents) = direct_rev.get(pkg_name) {
            for dep in dependents {
                if visited.insert(dep.clone()) {
                    queue.push_back(dep.clone());
                }
            }
        }
        while let Some(curr) = queue.pop_front() {
            if let Some(dependents) = direct_rev.get(&curr) {
                for dep in dependents {
                    if dep != pkg_name && visited.insert(dep.clone()) {
                        queue.push_back(dep.clone());
                    }
                }
            }
        }
        result.insert(pkg_name.clone(), visited);
    }
    result
}

/// Converts a file path reported by Cargo/rustc (relative to `exec_workspace_root` or absolute)
/// into a normalized repository-relative path under `canonical_repo_root`.
#[must_use]
pub fn map_diagnostic_path_to_repo_rel(
    file_name: &str,
    exec_workspace_root: &Path,
    real_workspace_root: &Path,
    canonical_repo_root: &Path,
) -> Option<String> {
    let raw = Path::new(file_name);
    let resolved_in_real_ws = if raw.is_absolute() {
        let canon = raw.canonicalize().unwrap_or_else(|_| raw.to_path_buf());
        if let Ok(rel_from_exec) = canon.strip_prefix(exec_workspace_root) {
            real_workspace_root.join(rel_from_exec)
        } else {
            canon
        }
    } else {
        real_workspace_root.join(raw)
    };

    let normalized_abs = resolved_in_real_ws
        .canonicalize()
        .unwrap_or(resolved_in_real_ws);

    let rel = normalized_abs.strip_prefix(canonical_repo_root).ok()?;
    let rel_str = rel.to_str()?;
    Some(normalize_rel_path(rel_str))
}
