//! Public (`pub` / `pub(crate)`) Rust API snapshot extraction and breaking-change detection.

use std::collections::{BTreeMap, BTreeSet};

use quote::ToTokens;
use syn::spanned::Spanned;
use syn::{
    Attribute, Fields, FnArg, Generics, ImplItem, Item, ItemConst, ItemEnum, ItemFn, ItemImpl,
    ItemMod, ItemStatic, ItemStruct, ItemTrait, ItemType, ItemUse, Receiver, ReturnType, Signature,
    TraitItem, Type, UseTree, Visibility,
};

use crate::hunks::HunkSpanIndex;
use crate::test_regions::has_cfg_test_attr;

/// Normalized visibility tier for a Rust item or field.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ApiVisibility {
    /// Unqualified `pub` (externally visible outside the crate).
    Pub,
    /// `pub(crate)` (crate-wide API).
    PubCrate,
    /// `pub(super)` or `pub(in path)`.
    PubRestricted(String),
    /// Private (no `pub` modifier).
    Private,
}

impl ApiVisibility {
    /// Extracts [`ApiVisibility`] from a `syn::Visibility`.
    #[must_use]
    pub fn from_syn(vis: &Visibility) -> Self {
        match vis {
            Visibility::Public(_) => Self::Pub,
            Visibility::Restricted(res) => {
                let path_str = normalize_tokens(&res.path);
                if path_str == "crate" {
                    Self::PubCrate
                } else {
                    Self::PubRestricted(format!("pub({path_str})"))
                }
            }
            Visibility::Inherited => Self::Private,
        }
    }

    /// Returns `true` if this visibility is tracked by the public API surface checker.
    #[must_use]
    pub const fn is_tracked(&self, include_pub_crate: bool) -> bool {
        match self {
            Self::Pub => true,
            Self::PubCrate => include_pub_crate,
            Self::PubRestricted(_) | Self::Private => false,
        }
    }

    /// Returns a human-readable Rust visibility keyword string.
    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            Self::Pub => "pub",
            Self::PubCrate => "pub(crate)",
            Self::PubRestricted(s) => s.as_str(),
            Self::Private => "private",
        }
    }

    /// Returns `true` when changing from `self` to `after` strictly narrows visibility.
    #[must_use]
    pub fn is_narrowed_to(&self, after: &Self) -> bool {
        matches!(
            (self, after),
            (
                Self::Pub,
                Self::PubCrate | Self::PubRestricted(_) | Self::Private
            ) | (Self::PubCrate, Self::PubRestricted(_) | Self::Private)
                | (Self::PubRestricted(_), Self::Private)
        )
    }

    /// Combines enclosing module visibility with item visibility (effective visibility is the narrower of the two).
    #[must_use]
    pub fn effective_in(&self, parent: &Self) -> Self {
        match (parent, self) {
            (Self::Private, _) | (_, Self::Private) => Self::Private,
            (Self::PubRestricted(p), _) => Self::PubRestricted(p.clone()),
            (_, Self::PubRestricted(c)) => Self::PubRestricted(c.clone()),
            (Self::PubCrate, _) | (_, Self::PubCrate) => Self::PubCrate,
            (Self::Pub, Self::Pub) => Self::Pub,
        }
    }
}

/// Kind of Rust API item tracked for breaking contract changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApiItemKind {
    /// Free or module-scoped function.
    Function,
    /// Inherent `impl` method or associated function.
    Method,
    /// `struct` type definition.
    Struct,
    /// Field on a `pub` / `pub(crate)` struct.
    StructField,
    /// `enum` type definition.
    Enum,
    /// Variant of a `pub` / `pub(crate)` enum.
    EnumVariant,
    /// `trait` definition.
    Trait,
    /// Trait method, associated type, or associated const.
    TraitItem,
    /// `impl Trait for Type` implementation.
    TraitImpl,
    /// `type` alias.
    TypeAlias,
    /// `const` item.
    Const,
    /// `static` item.
    Static,
    /// `pub use` re-export.
    Reexport,
}

impl ApiItemKind {
    /// Short lowercase label for metadata attributes and explanations.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Method => "method",
            Self::Struct => "struct",
            Self::StructField => "struct_field",
            Self::Enum => "enum",
            Self::EnumVariant => "enum_variant",
            Self::Trait => "trait",
            Self::TraitItem => "trait_item",
            Self::TraitImpl => "trait_impl",
            Self::TypeAlias => "type_alias",
            Self::Const => "const",
            Self::Static => "static",
            Self::Reexport => "reexport",
        }
    }
}

/// Specific category of breaking API change detected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BreakingChangeKind {
    /// Public item, field, variant, or trait impl was removed.
    Removed,
    /// Visibility was narrowed (e.g. `pub` -> `pub(crate)` or private).
    VisibilityNarrowed,
    /// Signature, type, generics, or shape changed incompatibly.
    SignatureChanged,
    /// New variant added to an exhaustive enum or new field added to an all-public exhaustive struct.
    ExhaustivenessBreak,
    /// New required trait item added or default body removed from an existing trait item.
    TraitContractBreak,
}

impl BreakingChangeKind {
    /// Canonical `snake_case` identifier for metadata `attributes`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Removed => "removed",
            Self::VisibilityNarrowed => "visibility_narrowed",
            Self::SignatureChanged => "signature_changed",
            Self::ExhaustivenessBreak => "exhaustiveness_break",
            Self::TraitContractBreak => "trait_contract_break",
        }
    }
}

/// Normalized snapshot of one API entry extracted from a Rust file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiEntry {
    /// Stable identity key within the file (e.g. `"fn:orders::create_order"`).
    pub key: String,
    /// Display symbol name (e.g. `"OrderService::create_order"`).
    pub display_name: String,
    /// Leaf identifier used for caller impact lookup (e.g. `"create_order"`).
    pub leaf_ident: String,
    /// Optional owning type/enum/trait name for fields, variants, methods, and trait items.
    pub owner_ident: Option<String>,
    /// API item kind.
    pub kind: ApiItemKind,
    /// Effective visibility in the crate.
    pub visibility: ApiVisibility,
    /// Normalized signature string immune to whitespace/formatting differences.
    pub canonical_signature: String,
    /// Human-readable signature for explanations.
    pub readable_signature: String,
    /// 1-based starting line of the item declaration.
    pub line_start: u32,
    /// 1-based ending line of the item declaration.
    pub line_end: u32,
    /// Extra structural details for structs, enums, and traits.
    pub extra: ApiExtra,
}

/// Structural metadata used for exhaustiveness and trait-contract checks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApiExtra {
    /// Whether `#[non_exhaustive]` is present on the struct or enum.
    pub non_exhaustive: bool,
    /// For structs: whether all fields were public (so adding a field breaks struct literals).
    pub all_fields_public: bool,
    /// For trait items: whether the item has a default implementation/value.
    pub has_default: bool,
    /// For structs/enums/traits: ordered list of child member keys.
    pub child_names: BTreeSet<String>,
}

/// One detected breaking change on a public or `pub(crate)` Rust API item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiBreakingChange {
    /// Qualified symbol name (prefixed with crate name when known).
    pub symbol: String,
    /// Leaf identifier for caller scanning.
    pub leaf_ident: String,
    /// Optional owning type/trait/enum identifier.
    pub owner_ident: Option<String>,
    /// API item kind.
    pub kind: ApiItemKind,
    /// Specific breaking change kind.
    pub change_kind: BreakingChangeKind,
    /// Visibility before the change.
    pub visibility_before: ApiVisibility,
    /// Visibility after the change (or `Private` when removed).
    pub visibility_after: ApiVisibility,
    /// Concise one-line finding title.
    pub title: String,
    /// Detailed explanation of the signature/visibility/contract drift.
    pub explanation: String,
    /// Actionable remediation hint.
    pub remediation_hint: String,
    /// 1-based anchor line start in the new file (or nearest hunk anchor when removed).
    pub line_start: u32,
    /// 1-based anchor line end in the new file.
    pub line_end: u32,
    /// Optional resolved `hunk_id`.
    pub hunk_id: Option<String>,
}

/// Compares `before_syntax` and `after_syntax` for a single file and returns all hunk-overlapping
/// breaking public API changes.
#[must_use]
pub fn detect_breaking_changes(
    before_syntax: Option<&syn::File>,
    after_syntax: Option<&syn::File>,
    crate_prefix: Option<&str>,
    hunks: &HunkSpanIndex,
    include_pub_crate: bool,
    is_deleted_file: bool,
) -> Vec<ApiBreakingChange> {
    let Some(before_file) = before_syntax else {
        return Vec::new();
    };

    let before_entries = extract_api_entries(before_file);
    let after_entries = after_syntax.map(extract_api_entries).unwrap_or_default();

    let after_by_key: BTreeMap<&str, &ApiEntry> =
        after_entries.iter().map(|e| (e.key.as_str(), e)).collect();
    let before_by_key: BTreeMap<&str, &ApiEntry> =
        before_entries.iter().map(|e| (e.key.as_str(), e)).collect();

    let mut changes = Vec::new();
    check_existing_item_breaks(
        &before_entries,
        &after_by_key,
        crate_prefix,
        hunks,
        include_pub_crate,
        is_deleted_file,
        &mut changes,
    );
    check_additive_breaks(
        &after_entries,
        &before_by_key,
        crate_prefix,
        hunks,
        include_pub_crate,
        &mut changes,
    );
    changes
}

fn check_existing_item_breaks(
    before_entries: &[ApiEntry],
    after_by_key: &BTreeMap<&str, &ApiEntry>,
    crate_prefix: Option<&str>,
    hunks: &HunkSpanIndex,
    include_pub_crate: bool,
    is_deleted_file: bool,
    changes: &mut Vec<ApiBreakingChange>,
) {
    let mut suppressed_parents: BTreeSet<String> = BTreeSet::new();

    for before in before_entries {
        if !before.visibility.is_tracked(include_pub_crate) {
            continue;
        }
        if before.owner_ident.is_some()
            && before
                .display_name
                .rsplit_once("::")
                .is_some_and(|(parent, _)| suppressed_parents.contains(parent))
        {
            continue;
        }

        let matched_after = after_by_key.get(before.key.as_str()).copied();
        let overlaps_diff = is_deleted_file
            || hunks.is_empty()
            || hunks.overlaps_old_hunk(before.line_start, before.line_end)
            || matched_after
                .is_some_and(|after| hunks.overlaps_new_hunk(after.line_start, after.line_end));
        if !overlaps_diff {
            continue;
        }

        let symbol = qualify_symbol(crate_prefix, &before.display_name);
        match matched_after {
            None => {
                record_removed_item(
                    before,
                    &symbol,
                    hunks,
                    is_deleted_file,
                    &mut suppressed_parents,
                    changes,
                );
            }
            Some(after) => {
                record_modified_item(
                    before,
                    after,
                    &symbol,
                    hunks,
                    &mut suppressed_parents,
                    changes,
                );
            }
        }
    }
}

fn record_removed_item(
    before: &ApiEntry,
    symbol: &str,
    hunks: &HunkSpanIndex,
    is_deleted_file: bool,
    suppressed_parents: &mut BTreeSet<String>,
    changes: &mut Vec<ApiBreakingChange>,
) {
    if matches!(
        before.kind,
        ApiItemKind::Struct | ApiItemKind::Enum | ApiItemKind::Trait
    ) {
        suppressed_parents.insert(before.display_name.clone());
    }

    let anchor_line = if is_deleted_file {
        before.line_start.max(1)
    } else {
        hunks.anchor_new_line_for_old_span(before.line_start, before.line_end)
    };
    let hunk_id = hunks.find_hunk_id_for_old_span(before.line_start, before.line_end);

    changes.push(ApiBreakingChange {
        symbol: symbol.to_owned(),
        leaf_ident: before.leaf_ident.clone(),
        owner_ident: before.owner_ident.clone(),
        kind: before.kind,
        change_kind: BreakingChangeKind::Removed,
        visibility_before: before.visibility.clone(),
        visibility_after: ApiVisibility::Private,
        title: format!(
            "Removed {} {} `{}`",
            before.visibility.label(),
            before.kind.as_str(),
            before.display_name
        ),
        explanation: format!(
            "Previously exported {} {} `{}` (`{}`) was removed.",
            before.visibility.label(),
            before.kind.as_str(),
            symbol,
            before.readable_signature
        ),
        remediation_hint: "Restore the removed item, provide a deprecated compatibility shim, or update all downstream callers.".to_owned(),
        line_start: anchor_line,
        line_end: anchor_line,
        hunk_id,
    });
}

fn record_modified_item(
    before: &ApiEntry,
    after: &ApiEntry,
    symbol: &str,
    hunks: &HunkSpanIndex,
    suppressed_parents: &mut BTreeSet<String>,
    changes: &mut Vec<ApiBreakingChange>,
) {
    let hunk_id = hunks
        .find_hunk_id_for_new_span(after.line_start, after.line_end)
        .or_else(|| hunks.find_hunk_id_for_old_span(before.line_start, before.line_end));

    if before.visibility.is_narrowed_to(&after.visibility) {
        if matches!(
            before.kind,
            ApiItemKind::Struct | ApiItemKind::Enum | ApiItemKind::Trait
        ) {
            suppressed_parents.insert(before.display_name.clone());
        }
        changes.push(ApiBreakingChange {
            symbol: symbol.to_owned(),
            leaf_ident: before.leaf_ident.clone(),
            owner_ident: before.owner_ident.clone(),
            kind: before.kind,
            change_kind: BreakingChangeKind::VisibilityNarrowed,
            visibility_before: before.visibility.clone(),
            visibility_after: after.visibility.clone(),
            title: format!(
                "Narrowed visibility of `{}` ({} -> {})",
                before.display_name,
                before.visibility.label(),
                after.visibility.label()
            ),
            explanation: format!(
                "Visibility of {} `{}` narrowed from `{}` to `{}`, which breaks external callers.",
                before.kind.as_str(),
                symbol,
                before.visibility.label(),
                after.visibility.label()
            ),
            remediation_hint:
                "Keep the original visibility or migrate and verify all workspace callers."
                    .to_owned(),
            line_start: after.line_start,
            line_end: after.line_end,
            hunk_id,
        });
        return;
    }

    if before.canonical_signature != after.canonical_signature {
        changes.push(ApiBreakingChange {
            symbol: symbol.to_owned(),
            leaf_ident: before.leaf_ident.clone(),
            owner_ident: before.owner_ident.clone(),
            kind: before.kind,
            change_kind: BreakingChangeKind::SignatureChanged,
            visibility_before: before.visibility.clone(),
            visibility_after: after.visibility.clone(),
            title: format!(
                "Breaking {} signature change on `{}`",
                before.visibility.label(),
                before.display_name
            ),
            explanation: format!(
                "Signature of `{}` changed from `{}` to `{}`.",
                symbol, before.readable_signature, after.readable_signature
            ),
            remediation_hint: "Preserve a backwards-compatible signature or update all callers across the workspace.".to_owned(),
            line_start: after.line_start,
            line_end: after.line_end,
            hunk_id: hunk_id.clone(),
        });
    }

    record_contract_modifier_breaks(before, after, symbol, hunk_id, changes);
}

fn record_contract_modifier_breaks(
    before: &ApiEntry,
    after: &ApiEntry,
    symbol: &str,
    hunk_id: Option<String>,
    changes: &mut Vec<ApiBreakingChange>,
) {
    if before.kind == ApiItemKind::TraitItem && before.extra.has_default && !after.extra.has_default
    {
        changes.push(ApiBreakingChange {
            symbol: symbol.to_owned(),
            leaf_ident: before.leaf_ident.clone(),
            owner_ident: before.owner_ident.clone(),
            kind: before.kind,
            change_kind: BreakingChangeKind::TraitContractBreak,
            visibility_before: before.visibility.clone(),
            visibility_after: after.visibility.clone(),
            title: format!(
                "Removed default implementation on trait item `{}`",
                before.display_name
            ),
            explanation: format!(
                "Trait item `{symbol}` previously had a default implementation and is now required for all implementors."
            ),
            remediation_hint: "Keep a default implementation or update every trait implementation in the workspace.".to_owned(),
            line_start: after.line_start,
            line_end: after.line_end,
            hunk_id: hunk_id.clone(),
        });
    }

    if matches!(before.kind, ApiItemKind::Struct | ApiItemKind::Enum)
        && !before.extra.non_exhaustive
        && after.extra.non_exhaustive
    {
        changes.push(ApiBreakingChange {
            symbol: symbol.to_owned(),
            leaf_ident: before.leaf_ident.clone(),
            owner_ident: before.owner_ident.clone(),
            kind: before.kind,
            change_kind: BreakingChangeKind::ExhaustivenessBreak,
            visibility_before: before.visibility.clone(),
            visibility_after: after.visibility.clone(),
            title: format!("Added `#[non_exhaustive]` to `{}`", before.display_name),
            explanation: format!(
                "`{symbol}` became `#[non_exhaustive]`, breaking downstream exhaustive matches or struct literals."
            ),
            remediation_hint: "Ensure downstream crates handle non-exhaustive matching/construction or remove `#[non_exhaustive]`.".to_owned(),
            line_start: after.line_start,
            line_end: after.line_end,
            hunk_id,
        });
    }
}

fn check_additive_breaks(
    after_entries: &[ApiEntry],
    before_by_key: &BTreeMap<&str, &ApiEntry>,
    crate_prefix: Option<&str>,
    hunks: &HunkSpanIndex,
    include_pub_crate: bool,
    changes: &mut Vec<ApiBreakingChange>,
) {
    for after in after_entries {
        if before_by_key.contains_key(after.key.as_str())
            || !after.visibility.is_tracked(include_pub_crate)
        {
            continue;
        }
        if !hunks.is_empty() && !hunks.overlaps_new_hunk(after.line_start, after.line_end) {
            continue;
        }
        if let Some(change) =
            classify_additive_break(after, before_by_key, crate_prefix, hunks, include_pub_crate)
        {
            changes.push(change);
        }
    }
}

fn classify_additive_break(
    after: &ApiEntry,
    before_by_key: &BTreeMap<&str, &ApiEntry>,
    crate_prefix: Option<&str>,
    hunks: &HunkSpanIndex,
    include_pub_crate: bool,
) -> Option<ApiBreakingChange> {
    let symbol = qualify_symbol(crate_prefix, &after.display_name);
    let hunk_id = hunks.find_hunk_id_for_new_span(after.line_start, after.line_end);

    match after.kind {
        ApiItemKind::EnumVariant => {
            let parent_key = parent_container_key(after, "enum")?;
            let before_enum = before_by_key.get(parent_key.as_str())?;
            if !before_enum.visibility.is_tracked(include_pub_crate)
                || before_enum.extra.non_exhaustive
            {
                return None;
            }
            Some(ApiBreakingChange {
                symbol: symbol.clone(),
                leaf_ident: before_enum.leaf_ident.clone(),
                owner_ident: Some(before_enum.leaf_ident.clone()),
                kind: ApiItemKind::Enum,
                change_kind: BreakingChangeKind::ExhaustivenessBreak,
                visibility_before: before_enum.visibility.clone(),
                visibility_after: after.visibility.clone(),
                title: format!(
                    "Added variant `{}` to exhaustive {} enum `{}`",
                    after.leaf_ident,
                    before_enum.visibility.label(),
                    before_enum.display_name
                ),
                explanation: format!(
                    "Adding variant `{symbol}` to an exhaustive enum breaks downstream `match` expressions."
                ),
                remediation_hint: "Update all exhaustive `match` arms across dependent crates (or mark the enum `#[non_exhaustive]` in a major release).".to_owned(),
                line_start: after.line_start,
                line_end: after.line_end,
                hunk_id,
            })
        }
        ApiItemKind::StructField => {
            let parent_key = parent_container_key(after, "struct")?;
            let before_struct = before_by_key.get(parent_key.as_str())?;
            if !before_struct.visibility.is_tracked(include_pub_crate)
                || !before_struct.extra.all_fields_public
                || before_struct.extra.non_exhaustive
            {
                return None;
            }
            Some(ApiBreakingChange {
                symbol: symbol.clone(),
                leaf_ident: before_struct.leaf_ident.clone(),
                owner_ident: Some(before_struct.leaf_ident.clone()),
                kind: ApiItemKind::Struct,
                change_kind: BreakingChangeKind::ExhaustivenessBreak,
                visibility_before: before_struct.visibility.clone(),
                visibility_after: after.visibility.clone(),
                title: format!(
                    "Added field `{}` to exhaustive {} struct `{}`",
                    after.leaf_ident,
                    before_struct.visibility.label(),
                    before_struct.display_name
                ),
                explanation: format!(
                    "Adding field `{symbol}` breaks downstream struct literal construction and destructuring."
                ),
                remediation_hint: "Update all struct initializers/patterns across callers or provide a constructor/builder.".to_owned(),
                line_start: after.line_start,
                line_end: after.line_end,
                hunk_id,
            })
        }
        ApiItemKind::TraitItem if !after.extra.has_default => {
            let parent_key = parent_container_key(after, "trait")?;
            let before_trait = before_by_key.get(parent_key.as_str())?;
            if !before_trait.visibility.is_tracked(include_pub_crate) {
                return None;
            }
            Some(ApiBreakingChange {
                symbol: symbol.clone(),
                leaf_ident: before_trait.leaf_ident.clone(),
                owner_ident: Some(before_trait.leaf_ident.clone()),
                kind: ApiItemKind::Trait,
                change_kind: BreakingChangeKind::TraitContractBreak,
                visibility_before: before_trait.visibility.clone(),
                visibility_after: after.visibility.clone(),
                title: format!(
                    "Added required item `{}` to {} trait `{}`",
                    after.leaf_ident,
                    before_trait.visibility.label(),
                    before_trait.display_name
                ),
                explanation: format!(
                    "Adding required trait item `{symbol}` without a default implementation breaks all existing implementors."
                ),
                remediation_hint: "Provide a default implementation on the trait or update all downstream `impl` blocks.".to_owned(),
                line_start: after.line_start,
                line_end: after.line_end,
                hunk_id,
            })
        }
        _ => None,
    }
}

fn parent_container_key(child: &ApiEntry, container_prefix: &str) -> Option<String> {
    let owner = child.owner_ident.as_deref()?;
    let without_leaf = child.display_name.rsplit_once("::").map(|(p, _)| p)?;
    // `display_name` is either `Owner::leaf` or `mod::Owner::leaf`.
    if without_leaf == owner || without_leaf.ends_with(&format!("::{owner}")) {
        Some(format!("{container_prefix}:{without_leaf}"))
    } else {
        None
    }
}

fn qualify_symbol(crate_prefix: Option<&str>, display_name: &str) -> String {
    match crate_prefix {
        Some(prefix) if !prefix.is_empty() => format!("{prefix}::{display_name}"),
        _ => display_name.to_owned(),
    }
}

/// Extracts all API entries (including private ones so visibility narrowing can be detected cleanly)
/// from a parsed Rust source file, skipping `#[cfg(test)]` modules/items.
#[must_use]
pub fn extract_api_entries(file: &syn::File) -> Vec<ApiEntry> {
    let mut entries = Vec::new();
    let mut mod_path = Vec::new();
    collect_items(
        &file.items,
        &mut mod_path,
        &ApiVisibility::Pub,
        &mut entries,
    );
    entries
}

fn collect_items(
    items: &[Item],
    mod_path: &mut Vec<String>,
    parent_vis: &ApiVisibility,
    out: &mut Vec<ApiEntry>,
) {
    for item in items {
        match item {
            Item::Mod(item_mod) => collect_mod(item_mod, mod_path, parent_vis, out),
            Item::Fn(item_fn) => collect_fn(item_fn, mod_path, parent_vis, out),
            Item::Struct(item_struct) => collect_struct(item_struct, mod_path, parent_vis, out),
            Item::Enum(item_enum) => collect_enum(item_enum, mod_path, parent_vis, out),
            Item::Trait(item_trait) => collect_trait(item_trait, mod_path, parent_vis, out),
            Item::Impl(item_impl) => collect_impl(item_impl, mod_path, parent_vis, out),
            Item::Type(item_type) => collect_type_alias(item_type, mod_path, parent_vis, out),
            Item::Const(item_const) => collect_const(item_const, mod_path, parent_vis, out),
            Item::Static(item_static) => collect_static(item_static, mod_path, parent_vis, out),
            Item::Use(item_use) => collect_reexport(item_use, mod_path, parent_vis, out),
            _ => {}
        }
    }
}

fn collect_mod(
    item_mod: &ItemMod,
    mod_path: &mut Vec<String>,
    parent_vis: &ApiVisibility,
    out: &mut Vec<ApiEntry>,
) {
    if has_cfg_test_attr(&item_mod.attrs) {
        return;
    }
    let vis = ApiVisibility::from_syn(&item_mod.vis).effective_in(parent_vis);
    if let Some((_, content)) = &item_mod.content {
        mod_path.push(item_mod.ident.to_string());
        collect_items(content, mod_path, &vis, out);
        mod_path.pop();
    }
}

fn collect_fn(
    item_fn: &ItemFn,
    mod_path: &[String],
    parent_vis: &ApiVisibility,
    out: &mut Vec<ApiEntry>,
) {
    if has_cfg_test_attr(&item_fn.attrs) {
        return;
    }
    let vis = ApiVisibility::from_syn(&item_fn.vis).effective_in(parent_vis);
    let name = item_fn.sig.ident.to_string();
    let display = join_path(mod_path, &name);
    let (canonical, readable) = format_fn_signature(&item_fn.sig);
    let (line_start, line_end) = span_lines(item_fn.sig.span());

    out.push(ApiEntry {
        key: format!("fn:{display}"),
        display_name: display,
        leaf_ident: name,
        owner_ident: None,
        kind: ApiItemKind::Function,
        visibility: vis,
        canonical_signature: canonical,
        readable_signature: readable,
        line_start,
        line_end,
        extra: ApiExtra::default(),
    });
}

fn collect_struct(
    item_struct: &ItemStruct,
    mod_path: &[String],
    parent_vis: &ApiVisibility,
    out: &mut Vec<ApiEntry>,
) {
    if has_cfg_test_attr(&item_struct.attrs) {
        return;
    }
    let vis = ApiVisibility::from_syn(&item_struct.vis).effective_in(parent_vis);
    let name = item_struct.ident.to_string();
    let display = join_path(mod_path, &name);
    let non_exhaustive = has_non_exhaustive_attr(&item_struct.attrs);
    let generics = format_generics(&item_struct.generics);
    let shape = match &item_struct.fields {
        Fields::Named(_) => "named",
        Fields::Unnamed(_) => "tuple",
        Fields::Unit => "unit",
    };
    let canonical = format!("struct {name}{generics} [{shape}]");
    let readable = format!("struct {name}{generics}");
    let (line_start, line_end) = span_lines(item_struct.ident.span());

    let mut all_fields_public = true;
    let mut child_names = BTreeSet::new();
    let mut child_entries = Vec::new();

    match &item_struct.fields {
        Fields::Named(named) => {
            for field in &named.named {
                let field_vis = ApiVisibility::from_syn(&field.vis).effective_in(&vis);
                if field_vis != ApiVisibility::Pub && field_vis != ApiVisibility::PubCrate {
                    all_fields_public = false;
                }
                if let Some(ident) = &field.ident {
                    let fname = ident.to_string();
                    child_names.insert(fname.clone());
                    let fdisplay = format!("{display}::{fname}");
                    let ftype = normalize_type(&field.ty);
                    let (fs, fe) = span_lines(field.span());
                    child_entries.push(ApiEntry {
                        key: format!("field:{fdisplay}"),
                        display_name: fdisplay,
                        leaf_ident: fname.clone(),
                        owner_ident: Some(name.clone()),
                        kind: ApiItemKind::StructField,
                        visibility: field_vis,
                        canonical_signature: format!("{fname}: {ftype}"),
                        readable_signature: format!("{fname}: {ftype}"),
                        line_start: fs,
                        line_end: fe,
                        extra: ApiExtra::default(),
                    });
                }
            }
        }
        Fields::Unnamed(unnamed) => {
            for (idx, field) in unnamed.unnamed.iter().enumerate() {
                let field_vis = ApiVisibility::from_syn(&field.vis).effective_in(&vis);
                if field_vis != ApiVisibility::Pub && field_vis != ApiVisibility::PubCrate {
                    all_fields_public = false;
                }
                let fname = idx.to_string();
                child_names.insert(fname.clone());
                let fdisplay = format!("{display}::{fname}");
                let ftype = normalize_type(&field.ty);
                let (fs, fe) = span_lines(field.span());
                child_entries.push(ApiEntry {
                    key: format!("field:{fdisplay}"),
                    display_name: fdisplay,
                    leaf_ident: fname.clone(),
                    owner_ident: Some(name.clone()),
                    kind: ApiItemKind::StructField,
                    visibility: field_vis,
                    canonical_signature: format!("{fname}: {ftype}"),
                    readable_signature: format!("tuple field {fname}: {ftype}"),
                    line_start: fs,
                    line_end: fe,
                    extra: ApiExtra::default(),
                });
            }
        }
        Fields::Unit => {}
    }

    // Push parent struct before its fields so parent removal/narrowing suppresses child duplicates.
    out.push(ApiEntry {
        key: format!("struct:{display}"),
        display_name: display,
        leaf_ident: name,
        owner_ident: None,
        kind: ApiItemKind::Struct,
        visibility: vis,
        canonical_signature: canonical,
        readable_signature: readable,
        line_start,
        line_end,
        extra: ApiExtra {
            non_exhaustive,
            all_fields_public,
            has_default: false,
            child_names,
        },
    });
    out.extend(child_entries);
}

fn collect_enum(
    item_enum: &ItemEnum,
    mod_path: &[String],
    parent_vis: &ApiVisibility,
    out: &mut Vec<ApiEntry>,
) {
    if has_cfg_test_attr(&item_enum.attrs) {
        return;
    }
    let vis = ApiVisibility::from_syn(&item_enum.vis).effective_in(parent_vis);
    let name = item_enum.ident.to_string();
    let display = join_path(mod_path, &name);
    let non_exhaustive = has_non_exhaustive_attr(&item_enum.attrs);
    let generics = format_generics(&item_enum.generics);
    let canonical = format!("enum {name}{generics}");
    let (line_start, line_end) = span_lines(item_enum.ident.span());

    let mut child_names = BTreeSet::new();
    let mut child_entries = Vec::new();
    for variant in &item_enum.variants {
        let vname = variant.ident.to_string();
        child_names.insert(vname.clone());
        let vdisplay = format!("{display}::{vname}");
        let vsig = format_variant_signature(&vname, &variant.fields);
        let (vs, ve) = span_lines(variant.span());

        child_entries.push(ApiEntry {
            key: format!("variant:{vdisplay}"),
            display_name: vdisplay,
            leaf_ident: vname,
            owner_ident: Some(name.clone()),
            kind: ApiItemKind::EnumVariant,
            visibility: vis.clone(),
            canonical_signature: vsig.clone(),
            readable_signature: vsig,
            line_start: vs,
            line_end: ve,
            extra: ApiExtra::default(),
        });
    }

    // Push parent enum before its variants so parent removal/narrowing suppresses child duplicates.
    out.push(ApiEntry {
        key: format!("enum:{display}"),
        display_name: display,
        leaf_ident: name,
        owner_ident: None,
        kind: ApiItemKind::Enum,
        visibility: vis,
        canonical_signature: canonical.clone(),
        readable_signature: canonical,
        line_start,
        line_end,
        extra: ApiExtra {
            non_exhaustive,
            all_fields_public: false,
            has_default: false,
            child_names,
        },
    });
    out.extend(child_entries);
}

fn collect_trait(
    item_trait: &ItemTrait,
    mod_path: &[String],
    parent_vis: &ApiVisibility,
    out: &mut Vec<ApiEntry>,
) {
    if has_cfg_test_attr(&item_trait.attrs) {
        return;
    }
    let vis = ApiVisibility::from_syn(&item_trait.vis).effective_in(parent_vis);
    let name = item_trait.ident.to_string();
    let display = join_path(mod_path, &name);
    let unsafe_kw = if item_trait.unsafety.is_some() {
        "unsafe "
    } else {
        ""
    };
    let generics = format_generics(&item_trait.generics);
    let supertraits = if item_trait.supertraits.is_empty() {
        String::new()
    } else {
        let bounds: Vec<String> = item_trait
            .supertraits
            .iter()
            .map(normalize_tokens)
            .collect();
        format!(": {}", bounds.join(" + "))
    };
    let canonical = format!("{unsafe_kw}trait {name}{generics}{supertraits}");
    let (line_start, line_end) = span_lines(item_trait.ident.span());

    let mut child_names = BTreeSet::new();
    let mut child_entries = Vec::new();
    for item in &item_trait.items {
        collect_trait_item(
            item,
            &display,
            &name,
            &vis,
            &mut child_names,
            &mut child_entries,
        );
    }

    // Push parent trait before its items so parent removal/narrowing suppresses child duplicates.
    out.push(ApiEntry {
        key: format!("trait:{display}"),
        display_name: display,
        leaf_ident: name,
        owner_ident: None,
        kind: ApiItemKind::Trait,
        visibility: vis,
        canonical_signature: canonical.clone(),
        readable_signature: canonical,
        line_start,
        line_end,
        extra: ApiExtra {
            non_exhaustive: false,
            all_fields_public: false,
            has_default: false,
            child_names,
        },
    });
    out.extend(child_entries);
}

fn collect_trait_item(
    item: &TraitItem,
    trait_display: &str,
    trait_name: &str,
    vis: &ApiVisibility,
    child_names: &mut BTreeSet<String>,
    out: &mut Vec<ApiEntry>,
) {
    match item {
        TraitItem::Fn(method) => {
            let mname = method.sig.ident.to_string();
            child_names.insert(mname.clone());
            let mdisplay = format!("{trait_display}::{mname}");
            let (mcan, mread) = format_fn_signature(&method.sig);
            let (ms, me) = span_lines(method.sig.span());
            out.push(ApiEntry {
                key: format!("trait_item:{mdisplay}"),
                display_name: mdisplay,
                leaf_ident: mname,
                owner_ident: Some(trait_name.to_owned()),
                kind: ApiItemKind::TraitItem,
                visibility: vis.clone(),
                canonical_signature: mcan,
                readable_signature: mread,
                line_start: ms,
                line_end: me,
                extra: ApiExtra {
                    has_default: method.default.is_some(),
                    ..ApiExtra::default()
                },
            });
        }
        TraitItem::Type(assoc_ty) => {
            let tname = assoc_ty.ident.to_string();
            child_names.insert(tname.clone());
            let tdisplay = format!("{trait_display}::{tname}");
            let bounds: Vec<String> = assoc_ty.bounds.iter().map(normalize_tokens).collect();
            let sig = if bounds.is_empty() {
                format!("type {tname}{}", format_generics(&assoc_ty.generics))
            } else {
                format!(
                    "type {tname}{}: {}",
                    format_generics(&assoc_ty.generics),
                    bounds.join(" + ")
                )
            };
            let (ts, te) = span_lines(assoc_ty.span());
            out.push(ApiEntry {
                key: format!("trait_item:{tdisplay}"),
                display_name: tdisplay,
                leaf_ident: tname,
                owner_ident: Some(trait_name.to_owned()),
                kind: ApiItemKind::TraitItem,
                visibility: vis.clone(),
                canonical_signature: sig.clone(),
                readable_signature: sig,
                line_start: ts,
                line_end: te,
                extra: ApiExtra {
                    has_default: assoc_ty.default.is_some(),
                    ..ApiExtra::default()
                },
            });
        }
        TraitItem::Const(assoc_const) => {
            let cname = assoc_const.ident.to_string();
            child_names.insert(cname.clone());
            let cdisplay = format!("{trait_display}::{cname}");
            let sig = format!("const {cname}: {}", normalize_type(&assoc_const.ty));
            let (cs, ce) = span_lines(assoc_const.span());
            out.push(ApiEntry {
                key: format!("trait_item:{cdisplay}"),
                display_name: cdisplay,
                leaf_ident: cname,
                owner_ident: Some(trait_name.to_owned()),
                kind: ApiItemKind::TraitItem,
                visibility: vis.clone(),
                canonical_signature: sig.clone(),
                readable_signature: sig,
                line_start: cs,
                line_end: ce,
                extra: ApiExtra {
                    has_default: assoc_const.default.is_some(),
                    ..ApiExtra::default()
                },
            });
        }
        _ => {}
    }
}

fn collect_impl(
    item_impl: &ItemImpl,
    mod_path: &[String],
    parent_vis: &ApiVisibility,
    out: &mut Vec<ApiEntry>,
) {
    if has_cfg_test_attr(&item_impl.attrs) {
        return;
    }
    let self_type_name = extract_self_type_ident(&item_impl.self_ty)
        .unwrap_or_else(|| normalize_type(&item_impl.self_ty));

    if let Some((_, trait_path, _)) = &item_impl.trait_ {
        let trait_name = normalize_tokens(trait_path);
        let full_self = normalize_type(&item_impl.self_ty);
        let display = join_path(mod_path, &format!("{full_self} as {trait_name}"));
        let (line_start, line_end) = span_lines(item_impl.self_ty.span());
        let leaf_trait = trait_path
            .segments
            .last()
            .map_or_else(|| trait_name.clone(), |s| s.ident.to_string());
        out.push(ApiEntry {
            key: format!("trait_impl:{display}"),
            display_name: display,
            leaf_ident: leaf_trait,
            owner_ident: Some(self_type_name),
            kind: ApiItemKind::TraitImpl,
            visibility: parent_vis.clone(),
            canonical_signature: format!("impl {trait_name} for {full_self}"),
            readable_signature: format!("impl {trait_name} for {full_self}"),
            line_start,
            line_end,
            extra: ApiExtra::default(),
        });
        return;
    }

    let type_display = join_path(mod_path, &self_type_name);
    for impl_item in &item_impl.items {
        match impl_item {
            ImplItem::Fn(method) => {
                if has_cfg_test_attr(&method.attrs) {
                    continue;
                }
                let vis = ApiVisibility::from_syn(&method.vis).effective_in(parent_vis);
                let mname = method.sig.ident.to_string();
                let display = format!("{type_display}::{mname}");
                let (canonical, readable) = format_fn_signature(&method.sig);
                let (line_start, line_end) = span_lines(method.sig.span());
                out.push(ApiEntry {
                    key: format!("method:{display}"),
                    display_name: display,
                    leaf_ident: mname,
                    owner_ident: Some(self_type_name.clone()),
                    kind: ApiItemKind::Method,
                    visibility: vis,
                    canonical_signature: canonical,
                    readable_signature: readable,
                    line_start,
                    line_end,
                    extra: ApiExtra::default(),
                });
            }
            ImplItem::Const(assoc_const) => {
                if has_cfg_test_attr(&assoc_const.attrs) {
                    continue;
                }
                let vis = ApiVisibility::from_syn(&assoc_const.vis).effective_in(parent_vis);
                let cname = assoc_const.ident.to_string();
                let display = format!("{type_display}::{cname}");
                let sig = format!("const {cname}: {}", normalize_type(&assoc_const.ty));
                let (line_start, line_end) = span_lines(assoc_const.span());
                out.push(ApiEntry {
                    key: format!("assoc_const:{display}"),
                    display_name: display,
                    leaf_ident: cname,
                    owner_ident: Some(self_type_name.clone()),
                    kind: ApiItemKind::Const,
                    visibility: vis,
                    canonical_signature: sig.clone(),
                    readable_signature: sig,
                    line_start,
                    line_end,
                    extra: ApiExtra::default(),
                });
            }
            _ => {}
        }
    }
}

fn collect_type_alias(
    item_type: &ItemType,
    mod_path: &[String],
    parent_vis: &ApiVisibility,
    out: &mut Vec<ApiEntry>,
) {
    if has_cfg_test_attr(&item_type.attrs) {
        return;
    }
    let vis = ApiVisibility::from_syn(&item_type.vis).effective_in(parent_vis);
    let name = item_type.ident.to_string();
    let display = join_path(mod_path, &name);
    let sig = format!(
        "type {name}{} = {}",
        format_generics(&item_type.generics),
        normalize_type(&item_type.ty)
    );
    let (line_start, line_end) = span_lines(item_type.span());
    out.push(ApiEntry {
        key: format!("type:{display}"),
        display_name: display,
        leaf_ident: name,
        owner_ident: None,
        kind: ApiItemKind::TypeAlias,
        visibility: vis,
        canonical_signature: sig.clone(),
        readable_signature: sig,
        line_start,
        line_end,
        extra: ApiExtra::default(),
    });
}

fn collect_const(
    item_const: &ItemConst,
    mod_path: &[String],
    parent_vis: &ApiVisibility,
    out: &mut Vec<ApiEntry>,
) {
    if has_cfg_test_attr(&item_const.attrs) {
        return;
    }
    let vis = ApiVisibility::from_syn(&item_const.vis).effective_in(parent_vis);
    let name = item_const.ident.to_string();
    let display = join_path(mod_path, &name);
    let sig = format!("const {name}: {}", normalize_type(&item_const.ty));
    let (line_start, line_end) = span_lines(item_const.span());
    out.push(ApiEntry {
        key: format!("const:{display}"),
        display_name: display,
        leaf_ident: name,
        owner_ident: None,
        kind: ApiItemKind::Const,
        visibility: vis,
        canonical_signature: sig.clone(),
        readable_signature: sig,
        line_start,
        line_end,
        extra: ApiExtra::default(),
    });
}

fn collect_static(
    item_static: &ItemStatic,
    mod_path: &[String],
    parent_vis: &ApiVisibility,
    out: &mut Vec<ApiEntry>,
) {
    if has_cfg_test_attr(&item_static.attrs) {
        return;
    }
    let vis = ApiVisibility::from_syn(&item_static.vis).effective_in(parent_vis);
    let name = item_static.ident.to_string();
    let display = join_path(mod_path, &name);
    let mut_kw = match item_static.mutability {
        syn::StaticMutability::Mut(_) => "mut ",
        _ => "",
    };
    let sig = format!("static {mut_kw}{name}: {}", normalize_type(&item_static.ty));
    let (line_start, line_end) = span_lines(item_static.span());
    out.push(ApiEntry {
        key: format!("static:{display}"),
        display_name: display,
        leaf_ident: name,
        owner_ident: None,
        kind: ApiItemKind::Static,
        visibility: vis,
        canonical_signature: sig.clone(),
        readable_signature: sig,
        line_start,
        line_end,
        extra: ApiExtra::default(),
    });
}

fn collect_reexport(
    item_use: &ItemUse,
    mod_path: &[String],
    parent_vis: &ApiVisibility,
    out: &mut Vec<ApiEntry>,
) {
    if has_cfg_test_attr(&item_use.attrs) {
        return;
    }
    let vis = ApiVisibility::from_syn(&item_use.vis).effective_in(parent_vis);
    if !matches!(vis, ApiVisibility::Pub | ApiVisibility::PubCrate) {
        return;
    }
    let mut exported_names = Vec::new();
    flatten_use_tree(&item_use.tree, &mut exported_names);
    let (line_start, line_end) = span_lines(item_use.span());

    for name in exported_names {
        if name == "*" || name == "_" || name == "self" {
            continue;
        }
        let display = join_path(mod_path, &name);
        out.push(ApiEntry {
            key: format!("reexport:{display}"),
            display_name: display,
            leaf_ident: name.clone(),
            owner_ident: None,
            kind: ApiItemKind::Reexport,
            visibility: vis.clone(),
            canonical_signature: format!("pub use {name}"),
            readable_signature: format!("{} use {name}", vis.label()),
            line_start,
            line_end,
            extra: ApiExtra::default(),
        });
    }
}

fn flatten_use_tree(tree: &UseTree, out: &mut Vec<String>) {
    match tree {
        UseTree::Path(p) => flatten_use_tree(&p.tree, out),
        UseTree::Name(n) => out.push(n.ident.to_string()),
        UseTree::Rename(r) => out.push(r.rename.to_string()),
        UseTree::Glob(_) => out.push("*".to_owned()),
        UseTree::Group(g) => {
            for item in &g.items {
                flatten_use_tree(item, out);
            }
        }
    }
}

fn format_fn_signature(sig: &Signature) -> (String, String) {
    let mut prefix = String::new();
    if sig.constness.is_some() {
        prefix.push_str("const ");
    }
    if sig.asyncness.is_some() {
        prefix.push_str("async ");
    }
    if sig.unsafety.is_some() {
        prefix.push_str("unsafe ");
    }
    if let Some(abi) = &sig.abi {
        prefix.push_str(&normalize_tokens(abi));
        prefix.push(' ');
    }

    let generics = format_generics(&sig.generics);
    let mut canonical_params = Vec::with_capacity(sig.inputs.len());
    let mut readable_params = Vec::with_capacity(sig.inputs.len());

    for arg in &sig.inputs {
        match arg {
            FnArg::Receiver(recv) => {
                let r = format_receiver(recv);
                canonical_params.push(r.clone());
                readable_params.push(r);
            }
            FnArg::Typed(pat_ty) => {
                let ty = normalize_type(&pat_ty.ty);
                let pat = normalize_tokens(&pat_ty.pat);
                // Canonical signature compares parameter types (ignoring pure parameter renames).
                canonical_params.push(ty.clone());
                readable_params.push(format!("{pat}: {ty}"));
            }
        }
    }

    let ret = match &sig.output {
        ReturnType::Default => String::new(),
        ReturnType::Type(_, ty) => format!(" -> {}", normalize_type(ty)),
    };

    let where_clause = sig
        .generics
        .where_clause
        .as_ref()
        .map(|wc| format!(" where {}", format_where_predicates(wc)))
        .unwrap_or_default();

    let name = &sig.ident;
    let canonical = format!(
        "{prefix}fn {name}{generics}({}){ret}{where_clause}",
        canonical_params.join(", ")
    );
    let readable = format!(
        "{prefix}fn {name}{generics}({}){ret}{where_clause}",
        readable_params.join(", ")
    );
    (canonical, readable)
}

fn format_receiver(recv: &Receiver) -> String {
    match (&recv.reference, &recv.mutability) {
        (Some((_, Some(lt))), Some(_)) => format!("&{} mut self", normalize_tokens(lt)),
        (Some((_, Some(lt))), None) => format!("&{} self", normalize_tokens(lt)),
        (Some((_, None)), Some(_)) => "&mut self".to_owned(),
        (Some((_, None)), None) => "&self".to_owned(),
        (None, Some(_)) => "mut self".to_owned(),
        (None, None) => "self".to_owned(),
    }
}

fn format_generics(generics: &Generics) -> String {
    if generics.params.is_empty() {
        return String::new();
    }
    let params: Vec<String> = generics.params.iter().map(normalize_tokens).collect();
    format!("<{}>", params.join(", "))
}

fn format_where_predicates(wc: &syn::WhereClause) -> String {
    let preds: Vec<String> = wc.predicates.iter().map(normalize_tokens).collect();
    preds.join(", ")
}

fn format_variant_signature(name: &str, fields: &Fields) -> String {
    match fields {
        Fields::Unit => name.to_owned(),
        Fields::Unnamed(unnamed) => {
            let tys: Vec<String> = unnamed
                .unnamed
                .iter()
                .map(|f| normalize_type(&f.ty))
                .collect();
            format!("{name}({})", tys.join(", "))
        }
        Fields::Named(named) => {
            let flds: Vec<String> = named
                .named
                .iter()
                .map(|f| {
                    let fname = f
                        .ident
                        .as_ref()
                        .map_or_else(|| "_".to_owned(), ToString::to_string);
                    format!("{fname}: {}", normalize_type(&f.ty))
                })
                .collect();
            format!("{name} {{ {} }}", flds.join(", "))
        }
    }
}

fn normalize_type(ty: &Type) -> String {
    normalize_tokens(ty)
}

fn normalize_tokens<T: ToTokens>(node: &T) -> String {
    let raw = node.to_token_stream().to_string();
    // Collapse token-stream spacing around Rust punctuation for clean, deterministic comparison.
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch.is_whitespace() {
            while chars.peek().is_some_and(|c| c.is_whitespace()) {
                chars.next();
            }
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
    out.replace(" :: ", "::")
        .replace(" < ", "<")
        .replace(" >", ">")
        .replace(" ,", ",")
        .replace("& ", "&")
        .trim()
        .to_owned()
}

fn extract_self_type_ident(ty: &Type) -> Option<String> {
    if let Type::Path(tp) = ty {
        tp.path.segments.last().map(|seg| seg.ident.to_string())
    } else {
        None
    }
}

fn has_non_exhaustive_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| a.path().is_ident("non_exhaustive"))
}

fn join_path(mod_path: &[String], name: &str) -> String {
    if mod_path.is_empty() {
        name.to_owned()
    } else {
        format!("{}::{name}", mod_path.join("::"))
    }
}

fn span_lines(span: proc_macro2::Span) -> (u32, u32) {
    let start = u32::try_from(span.start().line).unwrap_or(1).max(1);
    let end = u32::try_from(span.end().line).unwrap_or(start).max(start);
    (start, end)
}

#[cfg(test)]
mod tests {
    use super::{BreakingChangeKind, detect_breaking_changes};
    use crate::hunks::HunkSpanIndex;

    #[test]
    fn detects_fn_signature_and_visibility_breaks_and_ignores_reformatting() {
        let before = r"
pub fn compute(x: i32, y: i32) -> i64 {
    (x + y) as i64
}

pub fn reformatted(a: String, b: usize) -> bool {
    a.len() == b
}

pub fn narrowed() {}
";
        let after = r"
pub fn compute(x: i32, y: i64) -> i64 {
    (x as i64) + y
}

pub fn reformatted(
    renamed_a: String,
    b: usize,
) -> bool {
    renamed_a.len() == b
}

pub(crate) fn narrowed() {}
";
        let b = syn::parse_file(before).expect("before parses");
        let a = syn::parse_file(after).expect("after parses");
        let changes = detect_breaking_changes(
            Some(&b),
            Some(&a),
            Some("my_crate"),
            &HunkSpanIndex::default(),
            true,
            false,
        );

        assert_eq!(changes.len(), 2);
        assert!(changes.iter().any(|c| {
            c.symbol == "my_crate::compute" && c.change_kind == BreakingChangeKind::SignatureChanged
        }));
        assert!(changes.iter().any(|c| {
            c.symbol == "my_crate::narrowed"
                && c.change_kind == BreakingChangeKind::VisibilityNarrowed
        }));
        assert!(!changes.iter().any(|c| c.symbol.contains("reformatted")));
    }

    #[test]
    fn detects_struct_field_enum_variant_and_trait_breaks() {
        let before = r"
pub struct Order {
    pub id: u64,
    pub amount: i64,
}

pub enum Status {
    Pending,
    Paid(u64),
}

pub trait Gateway {
    fn charge(&self, cents: i64) -> bool;
}
";
        let after = r"
pub struct Order {
    pub id: u64,
    pub amount: u64,
    pub currency: String,
}

pub enum Status {
    Pending,
    Paid(u64),
    Refunded,
}

pub trait Gateway {
    fn charge(&self, cents: i64) -> bool;
    fn refund(&self, tx_id: &str) -> bool;
}
";
        let b = syn::parse_file(before).expect("before parses");
        let a = syn::parse_file(after).expect("after parses");
        let changes = detect_breaking_changes(
            Some(&b),
            Some(&a),
            Some("orders"),
            &HunkSpanIndex::default(),
            true,
            false,
        );

        assert!(changes.iter().any(|c| {
            c.symbol == "orders::Order::amount"
                && c.change_kind == BreakingChangeKind::SignatureChanged
        }));
        assert!(changes.iter().any(|c| {
            c.symbol == "orders::Order::currency"
                && c.change_kind == BreakingChangeKind::ExhaustivenessBreak
        }));
        assert!(changes.iter().any(|c| {
            c.symbol == "orders::Status::Refunded"
                && c.change_kind == BreakingChangeKind::ExhaustivenessBreak
        }));
        assert!(changes.iter().any(|c| {
            c.symbol == "orders::Gateway::refund"
                && c.change_kind == BreakingChangeKind::TraitContractBreak
        }));
    }

    #[test]
    fn removing_parent_container_suppresses_child_duplicates_without_cross_module_collision() {
        let before = r"
pub struct Record {
    pub id: u64,
    pub label: String,
}

pub enum Mode {
    Fast,
    Safe,
}

pub trait Runner {
    fn start(&self);
    fn stop(&self);
}

pub mod nested {
    pub struct Record {
        pub count: i32,
    }
}
";
        let after = r"
pub mod nested {
    pub struct Record {
        pub count: u64,
    }
}
";
        let b = syn::parse_file(before).expect("before parses");
        let a = syn::parse_file(after).expect("after parses");
        let changes = detect_breaking_changes(
            Some(&b),
            Some(&a),
            Some("demo"),
            &HunkSpanIndex::default(),
            true,
            false,
        );

        let symbols: Vec<&str> = changes.iter().map(|c| c.symbol.as_str()).collect();
        // Exactly one finding each for removed `Record`, `Mode`, `Runner` (no child field/variant/method noise),
        // AND `nested::Record::count` is NOT falsely suppressed by top-level `Record` removal.
        assert_eq!(
            symbols,
            vec![
                "demo::Record",
                "demo::Mode",
                "demo::Runner",
                "demo::nested::Record::count",
            ]
        );
    }
}
