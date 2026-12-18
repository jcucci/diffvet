//! Detection of Rust test files and `#[cfg(test)]` / `#[test]` regions so production-focused
//! review lints stay quiet inside unit and integration tests.

use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Attribute, Item, ItemFn, ItemImpl, ItemMod, Meta};

/// Line ranges inside a Rust source file that belong to test code (`#[cfg(test)]` or `#[test]`).
#[derive(Debug, Clone, Default)]
pub struct TestRegionIndex {
    whole_file_is_test: bool,
    ranges: Vec<(u32, u32)>,
}

impl TestRegionIndex {
    /// Builds a [`TestRegionIndex`] from a repo-relative file path and optional parsed AST.
    #[must_use]
    pub fn build(rel_path: &str, syntax: Option<&syn::File>) -> Self {
        let whole_file_is_test = is_test_only_path(rel_path);
        let mut ranges = Vec::new();
        if !whole_file_is_test && let Some(file) = syntax {
            let mut collector = TestRegionVisitor {
                ranges: &mut ranges,
            };
            collector.visit_file(file);
        }
        Self {
            whole_file_is_test,
            ranges,
        }
    }

    /// Returns `true` if the entire file is under a test/bench/example path or `line_start..=line_end`
    /// falls inside a `#[cfg(test)]` or `#[test]` item.
    #[must_use]
    pub fn is_test_span(&self, line_start: u32, line_end: u32) -> bool {
        if self.whole_file_is_test {
            return true;
        }
        let start = line_start.max(1);
        let end = line_end.max(start);
        self.ranges.iter().any(|&(rs, re)| start >= rs && end <= re)
    }

    /// Returns `true` when the entire file path is classified as a test/bench/example file.
    #[must_use]
    pub const fn is_whole_file_test(&self) -> bool {
        self.whole_file_is_test
    }
}

/// Returns `true` if `rel_path` belongs to a Rust test, benchmark, or example directory/file.
#[must_use]
pub fn is_test_only_path(rel_path: &str) -> bool {
    let normalized = rel_path.replace('\\', "/");
    let segments: Vec<&str> = normalized.split('/').collect();
    if segments
        .iter()
        .take(segments.len().saturating_sub(1))
        .any(|seg| matches!(*seg, "tests" | "benches" | "examples" | "test_fixtures"))
    {
        return true;
    }
    segments.last().is_some_and(|file| {
        file.ends_with("_test.rs")
            || file.ends_with("_tests.rs")
            || *file == "tests.rs"
            || *file == "test.rs"
    })
}

/// Returns `true` if any attribute on an item represents `#[cfg(test)]` (or `#[cfg(any(..., test))]`).
#[must_use]
pub fn has_cfg_test_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(is_cfg_test_attr)
}

/// Returns `true` if any attribute marks a function as a test (`#[test]`, `#[tokio::test]`,
/// `#[async_std::test]`, `#[rstest]`, etc.).
#[must_use]
pub fn has_test_fn_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if is_cfg_test_attr(attr) {
            return true;
        }
        let path = attr.path();
        path.segments.last().is_some_and(|seg| {
            let ident = seg.ident.to_string();
            ident == "test" || ident == "rstest" || ident == "proptest" || ident == "bench"
        })
    })
}

fn is_cfg_test_attr(attr: &Attribute) -> bool {
    if !attr.path().is_ident("cfg") {
        return false;
    }
    let Meta::List(list) = &attr.meta else {
        return false;
    };
    cfg_tokens_contain_test(&list.tokens.to_string())
}

fn cfg_tokens_contain_test(tokens: &str) -> bool {
    let trimmed = tokens.trim();
    if trimmed == "test" {
        return true;
    }
    // Handle `any(..., test)` and `all(..., test)` while ignoring `not(test)`.
    let mut chars = trimmed.chars().peekable();
    let mut prev_ident = String::new();
    let mut in_not = false;
    let mut paren_depth: usize = 0;
    let mut not_depth: Option<usize> = None;

    while let Some(ch) = chars.next() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            let mut ident = String::new();
            ident.push(ch);
            while let Some(&next) = chars.peek() {
                if next.is_ascii_alphanumeric() || next == '_' {
                    ident.push(next);
                    chars.next();
                } else {
                    break;
                }
            }
            if ident == "test" && !in_not {
                return true;
            }
            prev_ident = ident;
        } else if ch == '(' {
            paren_depth = paren_depth.saturating_add(1);
            if prev_ident == "not" && !in_not {
                in_not = true;
                not_depth = Some(paren_depth);
            }
            prev_ident.clear();
        } else if ch == ')' {
            if not_depth == Some(paren_depth) {
                in_not = false;
                not_depth = None;
            }
            paren_depth = paren_depth.saturating_sub(1);
            prev_ident.clear();
        } else if !ch.is_whitespace() {
            prev_ident.clear();
        }
    }
    false
}

struct TestRegionVisitor<'a> {
    ranges: &'a mut Vec<(u32, u32)>,
}

impl TestRegionVisitor<'_> {
    fn push_span(&mut self, span: proc_macro2::Span) {
        let start = u32::try_from(span.start().line).unwrap_or(u32::MAX);
        let end = u32::try_from(span.end().line).unwrap_or(start);
        if start > 0 {
            self.ranges.push((start, end.max(start)));
        }
    }
}

impl<'ast> Visit<'ast> for TestRegionVisitor<'_> {
    fn visit_item(&mut self, item: &'ast Item) {
        match item {
            Item::Mod(item_mod) => self.visit_item_mod(item_mod),
            Item::Fn(item_fn) => self.visit_item_fn(item_fn),
            Item::Impl(item_impl) => self.visit_item_impl(item_impl),
            _ => {
                if let Some(attrs) = item_attrs(item)
                    && has_cfg_test_attr(attrs)
                {
                    self.push_span(item.span());
                    return;
                }
                visit::visit_item(self, item);
            }
        }
    }

    fn visit_item_mod(&mut self, node: &'ast ItemMod) {
        if has_cfg_test_attr(&node.attrs) {
            self.push_span(node.span());
            return;
        }
        visit::visit_item_mod(self, node);
    }

    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        if has_test_fn_attr(&node.attrs) {
            self.push_span(node.span());
            return;
        }
        visit::visit_item_fn(self, node);
    }

    fn visit_item_impl(&mut self, node: &'ast ItemImpl) {
        if has_cfg_test_attr(&node.attrs) {
            self.push_span(node.span());
            return;
        }
        visit::visit_item_impl(self, node);
    }
}

fn item_attrs(item: &Item) -> Option<&[Attribute]> {
    match item {
        Item::Const(i) => Some(&i.attrs),
        Item::Enum(i) => Some(&i.attrs),
        Item::ExternCrate(i) => Some(&i.attrs),
        Item::Fn(i) => Some(&i.attrs),
        Item::ForeignMod(i) => Some(&i.attrs),
        Item::Impl(i) => Some(&i.attrs),
        Item::Macro(i) => Some(&i.attrs),
        Item::Mod(i) => Some(&i.attrs),
        Item::Static(i) => Some(&i.attrs),
        Item::Struct(i) => Some(&i.attrs),
        Item::Trait(i) => Some(&i.attrs),
        Item::TraitAlias(i) => Some(&i.attrs),
        Item::Type(i) => Some(&i.attrs),
        Item::Union(i) => Some(&i.attrs),
        Item::Use(i) => Some(&i.attrs),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{TestRegionIndex, is_test_only_path};

    #[test]
    fn classifies_test_paths_and_cfg_test_modules() {
        assert!(is_test_only_path("crates/foo/tests/integration.rs"));
        assert!(is_test_only_path("src/order_test.rs"));
        assert!(is_test_only_path("benches/perf.rs"));
        assert!(!is_test_only_path("crates/foo/src/lib.rs"));

        let src = r"
pub fn prod() -> i32 {
    let x = Some(1);
    x.unwrap()
}

#[cfg(test)]
mod tests {
    #[test]
    fn works() {
        let x = Some(1);
        assert_eq!(x.unwrap(), 1);
    }
}

#[cfg(not(test))]
pub fn prod_only() -> i32 {
    Some(2).unwrap()
}
";
        let parsed = syn::parse_file(src).expect("valid rust");
        let idx = TestRegionIndex::build("src/lib.rs", Some(&parsed));
        assert!(!idx.is_test_span(4, 4));
        assert!(idx.is_test_span(12, 12));
        assert!(!idx.is_test_span(18, 18));
    }
}
