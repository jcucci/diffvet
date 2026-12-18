//! Cross-crate and intra-crate workspace caller impact scanner for breaking Rust API changes.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{
    ExprCall, ExprField, ExprMethodCall, ExprPath, ExprStruct, ItemImpl, Member, PatStruct,
    PatTupleStruct, TypePath, UseTree,
};

use crate::api_diff::{ApiBreakingChange, ApiItemKind, ApiVisibility};
use crate::protocol::normalize_rel_path;
use crate::workspace::{DiscoveredWorkspace, WorkspacePackage};

/// Maximum number of concrete `path:Lline` caller entries serialized in `SidecarMetadata::callers`.
pub const MAX_REPORTED_CALLERS: usize = 25;

/// Impacted caller locations and affected workspace crates for one breaking API change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallerImpact {
    /// Total number of caller references found across the workspace.
    pub caller_count: usize,
    /// Up to [`MAX_REPORTED_CALLERS`] formatted `path:Lline` references.
    pub callers: Vec<String>,
    /// Distinct Cargo package names containing at least one impacted caller.
    pub affected_crates: Vec<String>,
}

/// Reusable parsed-file cache for scanning workspace callers without re-parsing the same `.rs`
/// files for every breaking symbol.
#[derive(Debug, Default)]
pub struct WorkspaceCallerScanner {
    sources: HashMap<String, CachedRustFile>,
}

#[derive(Debug)]
struct CachedRustFile {
    crate_name: Option<String>,
    content: String,
    parsed: Option<syn::File>,
    parse_attempted: bool,
}

impl WorkspaceCallerScanner {
    /// Creates a new scanner pre-populated with any `after_content` overlays from the request.
    #[must_use]
    pub fn new(overlay_contents: &HashMap<String, String>) -> Self {
        let mut sources = HashMap::new();
        for (rel_path, content) in overlay_contents {
            sources.insert(
                rel_path.clone(),
                CachedRustFile {
                    crate_name: None,
                    content: content.clone(),
                    parsed: None,
                    parse_attempted: false,
                },
            );
        }
        Self { sources }
    }

    /// Scans the Cargo workspace (or `repo_root` fallback) for callers impacted by `change`
    /// defined in `defining_rel_path`.
    #[must_use]
    pub fn find_impact(
        &mut self,
        change: &ApiBreakingChange,
        defining_rel_path: &str,
        canonical_repo_root: &Path,
        owner: Option<(&DiscoveredWorkspace, &WorkspacePackage)>,
    ) -> CallerImpact {
        let candidates =
            collect_candidate_files(canonical_repo_root, owner, &change.visibility_before);
        let defining_crate_ident = owner.map(|(_, pkg)| pkg.crate_ident.as_str());

        let mut all_hits: BTreeSet<(String, u32)> = BTreeSet::new();
        let mut affected_crates: BTreeSet<String> = BTreeSet::new();

        for (rel_path, abs_path, pkg_name) in candidates {
            let Some(mentions_owner_or_crate) = self.prefilter_candidate(
                &rel_path,
                &abs_path,
                pkg_name,
                &change.leaf_ident,
                change.owner_ident.as_deref(),
                defining_crate_ident,
            ) else {
                continue;
            };

            let Some((parsed, crate_name)) = self.parse_cached(&rel_path) else {
                continue;
            };

            let mut visitor = CallerVisitor {
                kind: change.kind,
                leaf_ident: &change.leaf_ident,
                owner_ident: change.owner_ident.as_deref(),
                defining_crate_ident,
                file_mentions_owner_or_crate: mentions_owner_or_crate,
                is_same_file: rel_path == defining_rel_path,
                def_line_start: change.line_start,
                def_line_end: change.line_end,
                hits: BTreeSet::new(),
            };
            visitor.visit_file(parsed);

            if !visitor.hits.is_empty() {
                if let Some(crate_n) = crate_name {
                    affected_crates.insert(crate_n.to_owned());
                }
                for line in visitor.hits {
                    all_hits.insert((rel_path.clone(), line));
                }
            }
        }

        let caller_count = all_hits.len();
        let callers = all_hits
            .into_iter()
            .take(MAX_REPORTED_CALLERS)
            .map(|(path, line)| format!("{path}:L{line}"))
            .collect();

        CallerImpact {
            caller_count,
            callers,
            affected_crates: affected_crates.into_iter().collect(),
        }
    }

    fn prefilter_candidate(
        &mut self,
        rel_path: &str,
        abs_path: &Path,
        pkg_name: Option<String>,
        leaf_ident: &str,
        owner_ident: Option<&str>,
        defining_crate_ident: Option<&str>,
    ) -> Option<bool> {
        if !self.sources.contains_key(rel_path) {
            let content = fs::read_to_string(abs_path).ok()?;
            self.sources.insert(
                rel_path.to_owned(),
                CachedRustFile {
                    crate_name: pkg_name,
                    content,
                    parsed: None,
                    parse_attempted: false,
                },
            );
        } else if let Some(existing) = self.sources.get_mut(rel_path)
            && existing.crate_name.is_none()
        {
            existing.crate_name = pkg_name;
        }

        let entry = self.sources.get(rel_path)?;
        if !contains_whole_word(&entry.content, leaf_ident) {
            return None;
        }

        let mentions_owner_or_crate = owner_ident
            .is_some_and(|owner_id| contains_whole_word(&entry.content, owner_id))
            || defining_crate_ident
                .is_some_and(|crate_id| contains_whole_word(&entry.content, crate_id));
        Some(mentions_owner_or_crate)
    }

    fn parse_cached(&mut self, rel_path: &str) -> Option<(&syn::File, Option<&str>)> {
        let entry = self.sources.get_mut(rel_path)?;
        if !entry.parse_attempted {
            entry.parse_attempted = true;
            entry.parsed = syn::parse_file(&entry.content).ok();
        }
        entry
            .parsed
            .as_ref()
            .map(|ast| (ast, entry.crate_name.as_deref()))
    }
}

fn collect_candidate_files(
    canonical_repo_root: &Path,
    owner: Option<(&DiscoveredWorkspace, &WorkspacePackage)>,
    visibility: &ApiVisibility,
) -> Vec<(String, PathBuf, Option<String>)> {
    let mut results = Vec::new();
    let mut seen_rel = BTreeSet::new();

    if let Some((ws, pkg)) = owner {
        let mut scan_packages: Vec<&WorkspacePackage> = vec![pkg];
        if *visibility == ApiVisibility::Pub
            && let Some(dependents) = ws.reverse_deps.get(&pkg.name)
        {
            for dep_name in dependents {
                if let Some(dep_pkg) = ws.packages.get(dep_name) {
                    scan_packages.push(dep_pkg);
                }
            }
        }

        // Scan deeper (nested) workspace packages before root packages so nested crates are
        // attributed to their own package name and excluded when scanning a parent package.
        scan_packages.sort_by_key(|p| std::cmp::Reverse(p.root_dir.as_os_str().len()));

        let all_pkg_roots: Vec<&Path> =
            ws.packages.values().map(|p| p.root_dir.as_path()).collect();

        for scan_pkg in scan_packages {
            let nested_excluded: Vec<&Path> = all_pkg_roots
                .iter()
                .copied()
                .filter(|other| {
                    *other != scan_pkg.root_dir.as_path() && other.starts_with(&scan_pkg.root_dir)
                })
                .collect();
            collect_rs_files_under(
                &scan_pkg.root_dir,
                canonical_repo_root,
                Some(scan_pkg.name.as_str()),
                &nested_excluded,
                &mut seen_rel,
                &mut results,
            );
        }
    } else {
        collect_rs_files_under(
            canonical_repo_root,
            canonical_repo_root,
            None,
            &[],
            &mut seen_rel,
            &mut results,
        );
    }

    results
}

fn collect_rs_files_under(
    dir: &Path,
    canonical_repo_root: &Path,
    pkg_name: Option<&str>,
    excluded_subroots: &[&Path],
    seen_rel: &mut BTreeSet<String>,
    out: &mut Vec<(String, PathBuf, Option<String>)>,
) {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current_dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                if entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| matches!(name, "target" | ".git" | "node_modules" | "dist"))
                {
                    continue;
                }
                let canon_dir = path.canonicalize().unwrap_or_else(|_| path.clone());
                if excluded_subroots
                    .iter()
                    .any(|excluded| canon_dir.starts_with(excluded))
                {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let abs = path.canonicalize().unwrap_or(path);
            let Ok(rel_path) = abs.strip_prefix(canonical_repo_root) else {
                continue;
            };
            let Some(rel_str) = rel_path.to_str() else {
                continue;
            };
            let normalized = normalize_rel_path(rel_str);
            if seen_rel.insert(normalized.clone()) {
                out.push((normalized, abs, pkg_name.map(str::to_owned)));
            }
        }
    }
}

fn contains_whole_word(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let nlen = needle.len();
    let mut offset = 0;
    while let Some(pos) = haystack[offset..].find(needle) {
        let start = offset + pos;
        let end = start + nlen;
        let left_ok = start == 0 || !is_ident_byte(bytes[start - 1]);
        let right_ok = end >= bytes.len() || !is_ident_byte(bytes[end]);
        if left_ok && right_ok {
            return true;
        }
        offset = start + 1;
    }
    false
}

const fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_common_method_name(name: &str) -> bool {
    matches!(
        name,
        "new"
            | "default"
            | "get"
            | "set"
            | "len"
            | "is_empty"
            | "from"
            | "into"
            | "clone"
            | "fmt"
            | "build"
            | "run"
            | "parse"
            | "push"
            | "pop"
            | "iter"
            | "next"
            | "read"
            | "write"
    )
}

struct CallerVisitor<'a> {
    kind: ApiItemKind,
    leaf_ident: &'a str,
    owner_ident: Option<&'a str>,
    defining_crate_ident: Option<&'a str>,
    file_mentions_owner_or_crate: bool,
    is_same_file: bool,
    def_line_start: u32,
    def_line_end: u32,
    hits: BTreeSet<u32>,
}

impl CallerVisitor<'_> {
    fn record(&mut self, span: proc_macro2::Span) {
        let line = u32::try_from(span.start().line).unwrap_or(0);
        if line == 0 {
            return;
        }
        if self.is_same_file && line >= self.def_line_start && line <= self.def_line_end {
            return;
        }
        self.hits.insert(line);
    }

    fn path_matches(&self, path: &syn::Path) -> bool {
        let Some(last) = path.segments.last() else {
            return false;
        };
        if last.ident != self.leaf_ident {
            return false;
        }
        // For owner-scoped items (methods, variants, trait items), require either explicit
        // `Owner::leaf` qualification or file-level reference to the owner/crate.
        if let Some(owner) = self.owner_ident {
            let has_owner_segment = path
                .segments
                .iter()
                .rev()
                .skip(1)
                .any(|seg| seg.ident == owner);
            if has_owner_segment {
                return true;
            }
            if matches!(
                self.kind,
                ApiItemKind::Method | ApiItemKind::TraitItem | ApiItemKind::EnumVariant
            ) {
                return self.file_mentions_owner_or_crate || self.is_same_file;
            }
        }
        if is_common_method_name(self.leaf_ident) {
            return self.is_same_file
                || self.file_mentions_owner_or_crate
                || self.defining_crate_ident.is_none();
        }
        true
    }
}

impl<'ast> Visit<'ast> for CallerVisitor<'_> {
    fn visit_expr_call(&mut self, node: &'ast ExprCall) {
        if let syn::Expr::Path(ep) = node.func.as_ref()
            && matches!(
                self.kind,
                ApiItemKind::Function
                    | ApiItemKind::Method
                    | ApiItemKind::TraitItem
                    | ApiItemKind::EnumVariant
                    | ApiItemKind::Struct
                    | ApiItemKind::Reexport
            )
            && self.path_matches(&ep.path)
        {
            self.record(ep.path.span());
        }
        visit::visit_expr_call(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast ExprMethodCall) {
        if matches!(self.kind, ApiItemKind::Method | ApiItemKind::TraitItem)
            && node.method == self.leaf_ident
            && (self.is_same_file
                || self.file_mentions_owner_or_crate
                || !is_common_method_name(self.leaf_ident))
        {
            self.record(node.method.span());
        }
        visit::visit_expr_method_call(self, node);
    }

    fn visit_expr_field(&mut self, node: &'ast ExprField) {
        if self.kind == ApiItemKind::StructField {
            let matched = match &node.member {
                Member::Named(ident) => ident == self.leaf_ident,
                Member::Unnamed(idx) => idx.index.to_string() == self.leaf_ident,
            };
            if matched && (self.is_same_file || self.file_mentions_owner_or_crate) {
                self.record(node.member.span());
            }
        }
        visit::visit_expr_field(self, node);
    }

    fn visit_expr_struct(&mut self, node: &'ast ExprStruct) {
        if matches!(
            self.kind,
            ApiItemKind::Struct | ApiItemKind::EnumVariant | ApiItemKind::Reexport
        ) && self.path_matches(&node.path)
        {
            self.record(node.path.span());
        }
        if self.kind == ApiItemKind::StructField
            && self.owner_ident.is_none_or(|owner| {
                node.path
                    .segments
                    .last()
                    .is_some_and(|seg| seg.ident == owner)
            })
        {
            for field in &node.fields {
                if let Member::Named(ident) = &field.member
                    && ident == self.leaf_ident
                {
                    self.record(ident.span());
                }
            }
        }
        visit::visit_expr_struct(self, node);
    }

    fn visit_expr_path(&mut self, node: &'ast ExprPath) {
        if matches!(
            self.kind,
            ApiItemKind::Function
                | ApiItemKind::Const
                | ApiItemKind::Static
                | ApiItemKind::EnumVariant
                | ApiItemKind::Struct
                | ApiItemKind::Enum
                | ApiItemKind::Reexport
                | ApiItemKind::Method
                | ApiItemKind::TraitItem
        ) && self.path_matches(&node.path)
        {
            self.record(node.path.span());
        }
        visit::visit_expr_path(self, node);
    }

    fn visit_type_path(&mut self, node: &'ast TypePath) {
        if matches!(
            self.kind,
            ApiItemKind::Struct
                | ApiItemKind::Enum
                | ApiItemKind::Trait
                | ApiItemKind::TypeAlias
                | ApiItemKind::Reexport
                | ApiItemKind::TraitImpl
        ) && self.path_matches(&node.path)
        {
            self.record(node.path.span());
        }
        visit::visit_type_path(self, node);
    }

    fn visit_pat_tuple_struct(&mut self, node: &'ast PatTupleStruct) {
        if matches!(self.kind, ApiItemKind::EnumVariant | ApiItemKind::Struct)
            && self.path_matches(&node.path)
        {
            self.record(node.path.span());
        }
        visit::visit_pat_tuple_struct(self, node);
    }

    fn visit_pat_struct(&mut self, node: &'ast PatStruct) {
        if matches!(self.kind, ApiItemKind::Struct | ApiItemKind::EnumVariant)
            && self.path_matches(&node.path)
        {
            self.record(node.path.span());
        }
        if self.kind == ApiItemKind::StructField
            && self.owner_ident.is_none_or(|owner| {
                node.path
                    .segments
                    .last()
                    .is_some_and(|seg| seg.ident == owner)
            })
        {
            for field in &node.fields {
                if let Member::Named(ident) = &field.member
                    && ident == self.leaf_ident
                {
                    self.record(ident.span());
                }
            }
        }
        visit::visit_pat_struct(self, node);
    }

    fn visit_item_impl(&mut self, node: &'ast ItemImpl) {
        if matches!(self.kind, ApiItemKind::Trait | ApiItemKind::TraitImpl)
            && let Some((_, trait_path, _)) = &node.trait_
            && self.path_matches(trait_path)
        {
            self.record(trait_path.span());
        }
        visit::visit_item_impl(self, node);
    }

    fn visit_use_tree(&mut self, node: &'ast UseTree) {
        if matches!(
            self.kind,
            ApiItemKind::Function
                | ApiItemKind::Struct
                | ApiItemKind::Enum
                | ApiItemKind::Trait
                | ApiItemKind::TypeAlias
                | ApiItemKind::Const
                | ApiItemKind::Static
                | ApiItemKind::Reexport
        ) {
            match node {
                UseTree::Name(n) if n.ident == self.leaf_ident => self.record(n.ident.span()),
                UseTree::Rename(r) if r.ident == self.leaf_ident => self.record(r.ident.span()),
                _ => {}
            }
        }
        visit::visit_use_tree(self, node);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::WorkspaceCallerScanner;
    use crate::api_diff::{ApiBreakingChange, ApiItemKind, ApiVisibility, BreakingChangeKind};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn prefilter_skips_ast_parsing_for_unrelated_files() {
        let dir = std::env::temp_dir().join(format!(
            "diffvet-rust-prefilter-{}-{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(dir.join("src")).expect("create temp src");
        fs::write(
            dir.join("src/unrelated.rs"),
            "pub fn something_completely_different() -> i32 { 42 }\n",
        )
        .expect("write unrelated");
        fs::write(
            dir.join("src/caller.rs"),
            "pub fn run() { target_fn(1); }\n",
        )
        .expect("write caller");

        let canonical = dir.canonicalize().expect("canonicalize");
        let mut scanner = WorkspaceCallerScanner::new(&HashMap::new());
        let change = ApiBreakingChange {
            symbol: "demo::target_fn".to_owned(),
            leaf_ident: "target_fn".to_owned(),
            owner_ident: None,
            kind: ApiItemKind::Function,
            change_kind: BreakingChangeKind::SignatureChanged,
            visibility_before: ApiVisibility::Pub,
            visibility_after: ApiVisibility::Pub,
            title: "changed".to_owned(),
            explanation: String::new(),
            remediation_hint: String::new(),
            line_start: 1,
            line_end: 1,
            hunk_id: None,
        };

        let impact = scanner.find_impact(&change, "src/lib.rs", &canonical, None);
        assert_eq!(impact.caller_count, 1);
        assert_eq!(impact.callers, vec!["src/caller.rs:L1"]);
        assert!(
            !scanner.sources["src/unrelated.rs"].parse_attempted,
            "unrelated file must not be AST-parsed when whole-word pre-filter fails"
        );
        assert!(scanner.sources["src/caller.rs"].parse_attempted);

        let _ = fs::remove_dir_all(&dir);
    }
}
