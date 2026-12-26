//! Declarative embedded sub-language injection, bounded range extraction, and parsing.
//!
//! Inspired by Difftastic's `TreeSitterSubLanguage`, this module allows multi-language host
//! formats (HTML `<script>`/`<style>`, Vue/Svelte single-file components, Razor/CSHTML `@code`
//! blocks and directives, and Markdown fenced code blocks) to declare embedded regions that
//! [`crate::LanguageRegistry`] parses via bounded Tree-sitter [`tree_sitter::Parser::set_included_ranges`]
//! calls and merges into [`crate::ParsedFile`] highlighting, AST equivalence, symbol lookup,
//! and Tier 2 semantic analysis.

use std::ops::Range as ByteRange;

use tree_sitter::{Node, Point, Query, Range as TsRange, Tree};

use crate::analysis::TextSpan;
use crate::highlight::HighlightSpan;
use crate::queries::HighlightKind;
use crate::support::{LanguageSemantics, LanguageTier};

/// Maximum recursive embedded sub-language nesting depth (for example, Markdown -> HTML -> JS).
///
/// Guards against recursive self-injection (such as a Markdown block inside Markdown) and
/// pathological deeply nested inputs.
pub const MAX_EMBEDDED_DEPTH: usize = 2;

/// Maximum number of embedded sub-language regions parsed per file.
///
/// Bounds worst-case parsing time on adversarial inputs containing thousands of tiny blocks.
pub const MAX_EMBEDDED_REGIONS: usize = 256;

/// Declarative specification describing how a host [`crate::LanguageSupport`] pack embeds
/// sub-languages within its source buffer.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubLanguageSpec {
    /// Extracts the `raw_text` body of an HTML-style container element (such as `script_element`
    /// or `style_element`), dispatching the target language and optional dialect from start-tag
    /// attributes (`lang`, `type`).
    HtmlElement {
        /// Host AST node kind representing the container element (e.g., `"script_element"`,
        /// `"style_element"`).
        element_kind: &'static str,
        /// Default target language pack ID when no attribute overrides it (e.g., `"typescript"`
        /// for `<script>`, `"css"` for `<style>`).
        default_language: &'static str,
        /// Optional synthetic file extension passed to the target pack's
        /// [`crate::LanguageSupport::language_for_path`] for multi-dialect selection
        /// (e.g., `Some("js")` for `<script>` without `lang="ts"`).
        default_dialect_ext: Option<&'static str>,
        /// Optional attribute name inspected first for an explicit language hint (e.g., `Some("lang")`).
        lang_attribute: Option<&'static str>,
        /// Optional attribute name inspected for MIME or module type hints (e.g., `Some("type")`).
        type_attribute: Option<&'static str>,
    },
    /// Extracts Razor/CSHTML embedded C# blocks (`@code { ... }`, `@functions { ... }`,
    /// `@{ ... }`), C# directives (`@using`, `@inject`, `@model`, etc.), and Razor comments
    /// (`@* ... *@`), while restricting host HTML parsing to non-C# regions.
    RazorBlocks,
    /// Extracts `CommonMark` fenced code blocks (```` ``` ```` / `~~~`) and dispatches each
    /// block's info string to any matching registered language pack.
    MarkdownFences,
}

impl SubLanguageSpec {
    /// Standard HTML/Vue/Svelte `<script>` injection spec (defaults to JS via the `typescript`
    /// pack's TSX/JS dialect, upgrading to TypeScript on `lang="ts"` / `type="text/typescript"`
    /// and JSON on `type="application/json"` / `type="importmap"` / `type="application/ld+json"`).
    #[must_use]
    pub const fn html_script() -> Self {
        Self::HtmlElement {
            element_kind: "script_element",
            default_language: "typescript",
            default_dialect_ext: Some("js"),
            lang_attribute: Some("lang"),
            type_attribute: Some("type"),
        }
    }

    /// Standard HTML/Vue/Svelte `<style>` injection spec (defaults to CSS, respecting `lang`
    /// and `type` attributes and degrading gracefully on unrecognized preprocessors).
    #[must_use]
    pub const fn html_style() -> Self {
        Self::HtmlElement {
            element_kind: "style_element",
            default_language: "css",
            default_dialect_ext: Some("css"),
            lang_attribute: Some("lang"),
            type_attribute: Some("type"),
        }
    }
}

/// A single embedded sub-language region discovered within a host source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedRegion {
    /// Target language identifier, alias, or extension hint (e.g., `"typescript"`, `"css"`, `"csharp"`).
    pub language_hint: String,
    /// Optional synthetic file extension for multi-dialect selection (e.g., `"ts"`, `"js"`, `"c"`).
    pub dialect_ext: Option<String>,
    /// Sorted, non-overlapping byte and row/column ranges in the host source buffer.
    pub ranges: Vec<TsRange>,
    /// Optional parser-wrapping hint for constructs (such as Razor `@code { ... }` member blocks)
    /// that require class-body context if direct top-level parsing produces syntax errors.
    pub(crate) wrap_kind: EmbeddedWrapKind,
    /// Whether this embedded region represents live executable code eligible for Tier 2 semantic
    /// smell extraction (e.g., `true` for HTML/Vue/Svelte `<script>` and Razor `@code`, `false`
    /// for Markdown documentation snippets).
    pub(crate) run_semantic_analysis: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum EmbeddedWrapKind {
    /// Parse directly inside the host source buffer via `Parser::set_included_ranges`.
    #[default]
    None,
    /// C# class-member block (Razor `@code { ... }` / `@functions { ... }`): parsed directly via
    /// `set_included_ranges` first, with a synthetic `class __Razor { ... }` fallback mapped back
    /// to exact host coordinates when `tree-sitter-c-sharp` rejects top-level member modifiers.
    CSharpMemberBlock,
}

/// Public summary describing a successfully parsed embedded sub-language section inside a
/// [`crate::ParsedFile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedSection {
    /// Canonical identifier of the language pack that parsed this embedded region.
    pub language_id: &'static str,
    /// Capability tier of the embedded language pack.
    pub tier: LanguageTier,
    /// 1-based inclusive line and byte span covering this embedded section in the host file.
    pub span: TextSpan,
    /// Whether this embedded parse tree contains Tree-sitter `ERROR`/`MISSING` nodes.
    pub has_syntax_errors: bool,
}

/// Byte/point coordinate mapping for an embedded parse tree.
///
/// In the normal `IncludedRanges` mode, Tree-sitter parses the original host buffer directly via
/// `Parser::set_included_ranges`, so every AST node's byte and `(row, column)` coordinates already
/// match the host file identically (zero translation).
///
/// In `SyntheticWrapper` mode (used only when a Razor `@code { ... }` / `@functions { ... }`
/// member block requires a synthetic C# class wrapper to parse cleanly), the embedded tree was
/// parsed against an owned synthetic buffer `prefix + host_slice + suffix` and coordinates are
/// translated cleanly back to exact host byte offsets and 1-based line numbers.
#[derive(Debug)]
pub(crate) enum EmbeddedSource {
    /// Parsed directly against the host source buffer using `Parser::set_included_ranges`.
    HostBuffer,
    /// Parsed against a synthetic wrapped buffer covering `[host_start..host_end)` in the host file.
    SyntheticWrapper {
        buffer: String,
        prefix_bytes: usize,
        prefix_lines: usize,
        host_start_byte: usize,
        host_end_byte: usize,
        host_start_row: usize,
        host_start_col: usize,
    },
}

/// Name of the synthetic class wrapper used when parsing Razor `@code` / `@functions` member
/// blocks that require class-body grammar context in `tree-sitter-c-sharp`.
pub(crate) const SYNTHETIC_RAZOR_CLASS_NAME: &str = "__DiffvetRazorCode";

impl EmbeddedSource {
    pub(crate) fn csharp_member_wrapper(host_source: &str, range: TsRange) -> Option<Self> {
        let slice = host_source.get(range.start_byte..range.end_byte)?;
        let prefix = format!("class {SYNTHETIC_RAZOR_CLASS_NAME} {{\n");
        let prefix_bytes = prefix.len();
        let mut buffer = String::with_capacity(prefix_bytes + slice.len() + 3);
        buffer.push_str(&prefix);
        buffer.push_str(slice);
        buffer.push_str("\n}\n");
        Some(Self::SyntheticWrapper {
            buffer,
            prefix_bytes,
            prefix_lines: 1,
            host_start_byte: range.start_byte,
            host_end_byte: range.end_byte,
            host_start_row: range.start_point.row,
            host_start_col: range.start_point.column,
        })
    }

    pub(crate) fn inner_byte_window(&self) -> Option<(usize, usize)> {
        match self {
            Self::HostBuffer => None,
            Self::SyntheticWrapper {
                prefix_bytes,
                host_start_byte,
                host_end_byte,
                ..
            } => {
                let inner_len = host_end_byte.saturating_sub(*host_start_byte);
                Some((*prefix_bytes, prefix_bytes.saturating_add(inner_len)))
            }
        }
    }

    pub(crate) fn parse_source<'a>(&'a self, host_source: &'a str) -> &'a str {
        match self {
            Self::HostBuffer => host_source,
            Self::SyntheticWrapper { buffer, .. } => buffer.as_str(),
        }
    }

    /// Maps a byte range `(start, end)` from the embedded tree's buffer into host source bytes.
    /// Returns `None` if the span lies entirely inside the synthetic wrapper prefix/suffix.
    pub(crate) fn map_byte_range(&self, start: usize, end: usize) -> Option<(usize, usize)> {
        match self {
            Self::HostBuffer => (start < end).then_some((start, end)),
            Self::SyntheticWrapper {
                prefix_bytes,
                host_start_byte,
                host_end_byte,
                ..
            } => {
                let inner_len = host_end_byte.saturating_sub(*host_start_byte);
                let inner_end_in_buf = prefix_bytes.saturating_add(inner_len);
                let clamped_start = start.max(*prefix_bytes).min(inner_end_in_buf);
                let clamped_end = end.max(*prefix_bytes).min(inner_end_in_buf);
                if clamped_start >= clamped_end {
                    return None;
                }
                let mapped_start = host_start_byte.saturating_add(clamped_start - *prefix_bytes);
                let mapped_end = host_start_byte.saturating_add(clamped_end - *prefix_bytes);
                Some((mapped_start, mapped_end))
            }
        }
    }

    /// Maps a [`TextSpan`] extracted from the embedded tree into host source coordinates.
    /// Returns `None` if the span lies entirely inside the synthetic wrapper prefix/suffix.
    pub(crate) fn map_text_span(&self, span: TextSpan, host_source: &str) -> Option<TextSpan> {
        match self {
            Self::HostBuffer => Some(span),
            Self::SyntheticWrapper {
                prefix_bytes,
                prefix_lines,
                host_start_byte,
                host_end_byte,
                host_start_row,
                host_start_col,
                ..
            } => {
                let (mapped_start_byte, mapped_end_byte) =
                    self.map_byte_range(span.start_byte, span.end_byte)?;
                let inner_len = host_end_byte.saturating_sub(*host_start_byte);
                let inner_end_in_buf = prefix_bytes.saturating_add(inner_len);

                // Reject synthetic wrapper nodes (such as the synthetic `class __Razor`).
                if span.start_byte < *prefix_bytes || span.end_byte > inner_end_in_buf {
                    return None;
                }

                let rel_start_row = usize::try_from(span.start_line.saturating_sub(1))
                    .unwrap_or(0)
                    .saturating_sub(*prefix_lines);
                let rel_end_row = usize::try_from(span.end_line.saturating_sub(1))
                    .unwrap_or(0)
                    .saturating_sub(*prefix_lines);

                let mapped_start_row = host_start_row.saturating_add(rel_start_row);
                let mapped_end_row = host_start_row.saturating_add(rel_end_row);

                let mapped_start_col = if rel_start_row == 0 {
                    usize::try_from(span.start_col)
                        .unwrap_or(0)
                        .saturating_add(*host_start_col)
                } else {
                    usize::try_from(span.start_col).unwrap_or(0)
                };
                let mapped_end_col = if rel_end_row == 0 {
                    usize::try_from(span.end_col)
                        .unwrap_or(0)
                        .saturating_add(*host_start_col)
                } else {
                    usize::try_from(span.end_col).unwrap_or(0)
                };

                let _ = host_source;
                Some(TextSpan {
                    start_line: usize_to_u32_saturating(mapped_start_row.saturating_add(1)),
                    end_line: usize_to_u32_saturating(mapped_end_row.saturating_add(1)),
                    start_col: usize_to_u32_saturating(mapped_start_col),
                    end_col: usize_to_u32_saturating(mapped_end_col),
                    start_byte: mapped_start_byte,
                    end_byte: mapped_end_byte,
                })
            }
        }
    }

    /// Maps a 1-based line number from the embedded buffer back to the host file's 1-based line.
    pub(crate) fn map_line(&self, line: u32) -> u32 {
        match self {
            Self::HostBuffer => line,
            Self::SyntheticWrapper {
                prefix_lines,
                host_start_row,
                ..
            } => {
                let rel_row = usize::try_from(line.saturating_sub(1))
                    .unwrap_or(0)
                    .saturating_sub(*prefix_lines);
                usize_to_u32_saturating(host_start_row.saturating_add(rel_row).saturating_add(1))
            }
        }
    }

    /// Maps a 1-based inclusive host line range `(start_line, end_line)` into a Tree-sitter
    /// `Point` range in the embedded tree's buffer, or `None` if it does not overlap.
    pub(crate) fn host_line_range_to_point_range(
        &self,
        start_line: u32,
        end_line: u32,
        host_start_line: u32,
        host_end_line: u32,
    ) -> Option<std::ops::Range<Point>> {
        if end_line < host_start_line || start_line > host_end_line {
            return None;
        }
        match self {
            Self::HostBuffer => {
                let start_row = usize::try_from(start_line.saturating_sub(1)).unwrap_or(0);
                let end_row = usize::try_from(end_line).unwrap_or(usize::MAX);
                Some(Point::new(start_row, 0)..Point::new(end_row, 0))
            }
            Self::SyntheticWrapper {
                prefix_lines,
                host_start_row,
                ..
            } => {
                let clamped_start = start_line.max(host_start_line);
                let clamped_end = end_line.min(host_end_line);
                let rel_start = usize::try_from(clamped_start.saturating_sub(1))
                    .unwrap_or(0)
                    .saturating_sub(*host_start_row);
                let rel_end = usize::try_from(clamped_end)
                    .unwrap_or(usize::MAX)
                    .saturating_sub(*host_start_row);
                Some(
                    Point::new(prefix_lines.saturating_add(rel_start), 0)
                        ..Point::new(prefix_lines.saturating_add(rel_end), 0),
                )
            }
        }
    }
}

/// Parsed embedded sub-language syntax tree paired with its precompiled queries and metadata.
#[derive(Debug)]
pub(crate) struct EmbeddedTree<'a> {
    pub(crate) language_id: &'static str,
    pub(crate) tier: LanguageTier,
    pub(crate) ranges: Vec<TsRange>,
    pub(crate) start_byte: usize,
    pub(crate) end_byte: usize,
    pub(crate) start_line: u32,
    pub(crate) end_line: u32,
    pub(crate) tree: Tree,
    pub(crate) source_mode: EmbeddedSource,
    pub(crate) semantic_query: Option<&'a Query>,
    pub(crate) symbols_query: Option<&'a Query>,
    pub(crate) highlights_query: Option<&'a Query>,
    pub(crate) semantics: LanguageSemantics,
    pub(crate) run_semantic_analysis: bool,
    pub(crate) nested: Vec<EmbeddedTree<'a>>,
}

impl EmbeddedTree<'_> {
    pub(crate) fn to_section(&self) -> EmbeddedSection {
        let start_pt = self
            .ranges
            .first()
            .map_or(Point::new(0, 0), |r| r.start_point);
        let end_pt = self.ranges.last().map_or(start_pt, |r| r.end_point);
        EmbeddedSection {
            language_id: self.language_id,
            tier: self.tier,
            span: TextSpan {
                start_line: self.start_line,
                end_line: self.end_line,
                start_col: usize_to_u32_saturating(start_pt.column),
                end_col: usize_to_u32_saturating(end_pt.column),
                start_byte: self.start_byte,
                end_byte: self.end_byte,
            },
            has_syntax_errors: self.tree.root_node().has_error(),
        }
    }
}

/// Pre-parse scan result produced for host formats that split a source file into host regions,
/// embedded sub-language regions, lightweight host highlights, and comment ranges before the host
/// Tree-sitter parser runs (such as Razor/CSHTML and Markdown).
#[derive(Debug, Default)]
pub(crate) struct HostPreScan {
    /// Included ranges to pass to the host Tree-sitter parser (`None` means parse the entire file).
    pub(crate) host_included_ranges: Option<Vec<TsRange>>,
    /// Byte spans covered by the host tree's included ranges (used by `diff.rs` to ensure bytes
    /// excluded from the host tree and not parsed by an embedded tree are emitted as literal tokens).
    pub(crate) host_covered_spans: Option<Vec<ByteRange<usize>>>,
    /// Embedded regions extracted directly by the lexical pre-scan.
    pub(crate) regions: Vec<EmbeddedRegion>,
    /// Lightweight host highlight spans (such as Markdown headings/fences/inline code or Razor
    /// directives and `@* ... *@` comments).
    pub(crate) host_highlights: Vec<HighlightSpan>,
    /// Byte spans of host-level comments excluded from the host Tree-sitter grammar (such as
    /// Razor `@* ... *@` comments) so AST diff equivalence classifies comment-only edits cleanly.
    pub(crate) host_comment_spans: Vec<ByteRange<usize>>,
    /// Whether blank lines inside uncovered host slices carry structural meaning (such as
    /// Markdown paragraph/block separators) and must be preserved as canonical literal tokens.
    pub(crate) preserve_uncovered_blank_lines: bool,
}

/// Fast UTF-8 byte-offset to Tree-sitter [`Point`] converter.
#[derive(Debug, Clone)]
pub(crate) struct LineIndex {
    line_starts: Vec<usize>,
    source_len: usize,
}

impl LineIndex {
    pub(crate) fn new(source: &str) -> Self {
        let mut line_starts = vec![0usize];
        for (idx, byte) in source.bytes().enumerate() {
            if byte == b'\n' {
                line_starts.push(idx.saturating_add(1));
            }
        }
        Self {
            line_starts,
            source_len: source.len(),
        }
    }

    pub(crate) fn point_at(&self, byte_offset: usize) -> Point {
        let clamped = byte_offset.min(self.source_len);
        let row = self
            .line_starts
            .partition_point(|&start| start <= clamped)
            .saturating_sub(1);
        let line_start = self.line_starts.get(row).copied().unwrap_or(0);
        Point::new(row, clamped.saturating_sub(line_start))
    }

    pub(crate) fn range_for(
        &self,
        source: &str,
        start_byte: usize,
        end_byte: usize,
    ) -> Option<TsRange> {
        if start_byte >= end_byte || end_byte > source.len() {
            return None;
        }
        if !source.is_char_boundary(start_byte) || !source.is_char_boundary(end_byte) {
            return None;
        }
        Some(TsRange {
            start_byte,
            end_byte,
            start_point: self.point_at(start_byte),
            end_point: self.point_at(end_byte),
        })
    }

    pub(crate) fn empty_origin_range() -> TsRange {
        TsRange {
            start_byte: 0,
            end_byte: 0,
            start_point: Point::new(0, 0),
            end_point: Point::new(0, 0),
        }
    }

    pub(crate) fn complement_ranges(
        &self,
        source: &str,
        excluded: &[ByteRange<usize>],
    ) -> (Vec<TsRange>, Vec<ByteRange<usize>>) {
        let merged = merge_byte_ranges(excluded, source.len());
        let mut ranges = Vec::new();
        let mut spans = Vec::new();
        let mut cursor = 0usize;

        for span in merged {
            if span.start > cursor {
                if let Some(r) = self.range_for(source, cursor, span.start) {
                    ranges.push(r);
                    spans.push(cursor..span.start);
                }
            }
            cursor = cursor.max(span.end);
        }
        if cursor < source.len() {
            if let Some(r) = self.range_for(source, cursor, source.len()) {
                ranges.push(r);
                spans.push(cursor..source.len());
            }
        }

        if ranges.is_empty() {
            ranges.push(Self::empty_origin_range());
        }
        (ranges, spans)
    }
}

/// Validates and normalizes `ranges` so they are guaranteed sorted, non-overlapping, non-empty,
/// and aligned to UTF-8 character boundaries before calling `Parser::set_included_ranges`.
pub(crate) fn sanitize_included_ranges(source: &str, ranges: &[TsRange]) -> Vec<TsRange> {
    let mut valid: Vec<TsRange> = ranges
        .iter()
        .copied()
        .filter(|r| {
            r.start_byte < r.end_byte
                && r.end_byte <= source.len()
                && source.is_char_boundary(r.start_byte)
                && source.is_char_boundary(r.end_byte)
        })
        .collect();
    valid.sort_by_key(|r| (r.start_byte, r.end_byte));

    let mut out: Vec<TsRange> = Vec::with_capacity(valid.len());
    for range in valid {
        if let Some(prev) = out.last() {
            if range.start_byte < prev.end_byte {
                continue;
            }
        }
        out.push(range);
    }
    out
}

/// Runs lexical pre-scans (`MarkdownFences`, `RazorBlocks`) before the host Tree-sitter parser runs.
pub(crate) fn pre_scan_host(source: &str, specs: &[SubLanguageSpec]) -> HostPreScan {
    if specs.contains(&SubLanguageSpec::MarkdownFences) {
        return scan_markdown(source);
    }
    if specs.contains(&SubLanguageSpec::RazorBlocks) {
        return scan_razor(source);
    }
    HostPreScan::default()
}

/// Extracts AST-driven embedded regions (such as HTML/Vue/Svelte `<script>` and `<style>` blocks)
/// from an already-parsed host Tree-sitter syntax tree.
pub(crate) fn extract_ast_regions(
    source: &str,
    root: Node<'_>,
    specs: &[SubLanguageSpec],
) -> Vec<EmbeddedRegion> {
    let html_specs: Vec<HtmlElementSpec> = specs
        .iter()
        .filter_map(|spec| match *spec {
            SubLanguageSpec::HtmlElement {
                element_kind,
                default_language,
                default_dialect_ext,
                lang_attribute,
                type_attribute,
            } => Some(HtmlElementSpec {
                element_kind,
                default_language,
                default_dialect_ext,
                lang_attribute,
                type_attribute,
            }),
            SubLanguageSpec::RazorBlocks | SubLanguageSpec::MarkdownFences => None,
        })
        .collect();

    if html_specs.is_empty() {
        return Vec::new();
    }

    let mut regions = Vec::new();
    let mut stack = vec![root];

    while let Some(node) = stack.pop() {
        if regions.len() >= MAX_EMBEDDED_REGIONS {
            break;
        }

        let kind = node.kind();
        if let Some(spec) = html_specs.iter().find(|s| s.element_kind == kind) {
            if let Some(region) = extract_html_element_region(source, node, *spec) {
                regions.push(region);
                continue;
            }
        }

        let child_count = u32::try_from(node.child_count()).unwrap_or(0);
        for idx in (0..child_count).rev() {
            if let Some(child) = node.child(idx) {
                if child.is_named() {
                    stack.push(child);
                }
            }
        }
    }

    regions
}

#[derive(Debug, Clone, Copy)]
struct HtmlElementSpec {
    element_kind: &'static str,
    default_language: &'static str,
    default_dialect_ext: Option<&'static str>,
    lang_attribute: Option<&'static str>,
    type_attribute: Option<&'static str>,
}

fn extract_html_element_region(
    source: &str,
    element: Node<'_>,
    spec: HtmlElementSpec,
) -> Option<EmbeddedRegion> {
    let mut lang_val: Option<String> = None;
    let mut type_val: Option<String> = None;
    let mut raw_text_node: Option<Node<'_>> = None;

    let mut cursor = element.walk();
    for child in element.named_children(&mut cursor) {
        match child.kind() {
            "start_tag" => {
                collect_start_tag_attributes(
                    source,
                    child,
                    spec.lang_attribute,
                    spec.type_attribute,
                    &mut lang_val,
                    &mut type_val,
                );
            }
            "raw_text" => {
                raw_text_node = Some(child);
            }
            _ => {}
        }
    }

    let raw_text = raw_text_node?;
    let body = source.get(raw_text.start_byte()..raw_text.end_byte())?;
    if body.trim().is_empty() {
        return None;
    }

    let (language_hint, dialect_ext) =
        resolve_html_element_language(spec, lang_val.as_deref(), type_val.as_deref())?;

    let range = raw_text.range();
    if range.start_byte >= range.end_byte {
        return None;
    }

    Some(EmbeddedRegion {
        language_hint,
        dialect_ext,
        ranges: vec![range],
        wrap_kind: EmbeddedWrapKind::None,
        run_semantic_analysis: true,
    })
}

fn collect_start_tag_attributes(
    source: &str,
    start_tag: Node<'_>,
    lang_attr: Option<&str>,
    type_attr: Option<&str>,
    lang_out: &mut Option<String>,
    type_out: &mut Option<String>,
) {
    let mut cursor = start_tag.walk();
    for child in start_tag.named_children(&mut cursor) {
        if child.kind() != "attribute" {
            continue;
        }
        let mut attr_name: Option<&str> = None;
        let mut attr_val: Option<&str> = None;
        let mut acur = child.walk();
        for attr_child in child.named_children(&mut acur) {
            match attr_child.kind() {
                "attribute_name" => {
                    attr_name = source
                        .get(attr_child.start_byte()..attr_child.end_byte())
                        .map(str::trim);
                }
                "attribute_value" => {
                    attr_val = source
                        .get(attr_child.start_byte()..attr_child.end_byte())
                        .map(str::trim);
                }
                "quoted_attribute_value" => {
                    attr_val = source
                        .get(attr_child.start_byte()..attr_child.end_byte())
                        .map(unquote_html_attr);
                }
                _ => {}
            }
        }
        let Some(name) = attr_name else {
            continue;
        };
        if lang_attr.is_some_and(|want| name.eq_ignore_ascii_case(want)) {
            if let Some(val) = attr_val.filter(|v| !v.is_empty()) {
                *lang_out = Some(val.to_owned());
            }
        }
        if type_attr.is_some_and(|want| name.eq_ignore_ascii_case(want)) {
            if let Some(val) = attr_val.filter(|v| !v.is_empty()) {
                *type_out = Some(val.to_owned());
            }
        }
    }
}

fn unquote_html_attr(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed)
        .trim()
}

fn resolve_html_element_language(
    spec: HtmlElementSpec,
    lang_attr: Option<&str>,
    type_attr: Option<&str>,
) -> Option<(String, Option<String>)> {
    if let Some(lang) = lang_attr {
        let normalized = lang.trim().to_ascii_lowercase();
        if !normalized.is_empty() {
            return Some(normalize_language_token(&normalized));
        }
    }

    if let Some(mime_raw) = type_attr {
        let mime = mime_raw
            .split(';')
            .next()
            .unwrap_or(mime_raw)
            .trim()
            .to_ascii_lowercase();
        if !mime.is_empty() {
            return resolve_mime_type_language(spec.default_language, &mime);
        }
    }

    Some((
        spec.default_language.to_owned(),
        spec.default_dialect_ext.map(str::to_owned),
    ))
}

fn resolve_mime_type_language(
    default_language: &str,
    mime: &str,
) -> Option<(String, Option<String>)> {
    match default_language {
        "typescript" => match mime {
            "module"
            | "text/javascript"
            | "application/javascript"
            | "text/ecmascript"
            | "application/ecmascript"
            | "javascript"
            | "js" => Some(("typescript".to_owned(), Some("js".to_owned()))),
            "text/typescript" | "application/typescript" | "typescript" | "ts" => {
                Some(("typescript".to_owned(), Some("ts".to_owned())))
            }
            "text/tsx" | "tsx" => Some(("typescript".to_owned(), Some("tsx".to_owned()))),
            "text/jsx" | "text/babel" | "jsx" => {
                Some(("typescript".to_owned(), Some("jsx".to_owned())))
            }
            "application/json"
            | "application/ld+json"
            | "importmap"
            | "speculationrules"
            | "json" => Some(("json".to_owned(), Some("json".to_owned()))),
            _ => None,
        },
        "css" => match mime {
            "text/css" | "css" => Some(("css".to_owned(), Some("css".to_owned()))),
            _ => None,
        },
        _ => Some(normalize_language_token(mime)),
    }
}

const LANGUAGE_TOKEN_ALIASES: &[(&[&str], &str, &str)] = &[
    (&["ts", "typescript", "mts", "cts"], "typescript", "ts"),
    (&["tsx"], "typescript", "tsx"),
    (&["js", "javascript", "mjs", "cjs"], "typescript", "js"),
    (&["jsx"], "typescript", "jsx"),
    (&["rs", "rust"], "rust", "rs"),
    (&["cs", "csharp", "c#"], "csharp", "cs"),
    (&["py", "python", "py3", "python3"], "python", "py"),
    (&["go", "golang"], "go", "go"),
    (&["sh", "bash", "zsh", "shell", "shellscript"], "bash", "sh"),
    (&["c"], "cpp", "c"),
    (&["cpp", "c++", "cc", "cxx", "hpp"], "cpp", "cpp"),
    (&["fs", "fsharp", "f#"], "fsharp", "fs"),
    (&["fsi"], "fsharp", "fsi"),
    (&["rb", "ruby"], "ruby", "rb"),
    (&["kt", "kts", "kotlin"], "kotlin", "kt"),
    (&["ex", "exs", "elixir"], "elixir", "ex"),
    (&["yml", "yaml"], "yaml", "yaml"),
    (&["tf", "tfvars", "terraform", "hcl"], "hcl", "tf"),
    (&["htm", "html"], "html", "html"),
    (&["md", "markdown"], "markdown", "md"),
    (&["cshtml", "razor"], "razor", "razor"),
    (&["jsonc", "json"], "json", "json"),
    (&["css"], "css", "css"),
];

/// Normalizes a fenced code block info-string token or HTML `lang` attribute value into a
/// `(language_hint, dialect_ext)` pair for registry dispatch.
#[must_use]
pub fn normalize_language_token(raw: &str) -> (String, Option<String>) {
    let lower = raw.trim().to_ascii_lowercase();
    for &(aliases, lang_id, dialect) in LANGUAGE_TOKEN_ALIASES {
        if aliases.contains(&lower.as_str()) {
            return (lang_id.to_owned(), Some(dialect.to_owned()));
        }
    }
    (lower.clone(), Some(lower))
}

// ---------------------------------------------------------------------------
// Razor / CSHTML scanner
// ---------------------------------------------------------------------------

const RAZOR_LINE_DIRECTIVES: &[&str] = &[
    "using",
    "namespace",
    "inject",
    "model",
    "inherits",
    "implements",
    "page",
    "layout",
    "attribute",
    "typeparam",
    "addTagHelper",
    "removeTagHelper",
    "tagHelperPrefix",
    "preservewhitespace",
    "rendermode",
];

struct RazorScanState {
    excluded: Vec<ByteRange<usize>>,
    regions: Vec<EmbeddedRegion>,
    host_highlights: Vec<HighlightSpan>,
    host_comment_spans: Vec<ByteRange<usize>>,
}

impl RazorScanState {
    fn new() -> Self {
        Self {
            excluded: Vec::new(),
            regions: Vec::new(),
            host_highlights: Vec::new(),
            host_comment_spans: Vec::new(),
        }
    }

    fn push_csharp_block(
        &mut self,
        source: &str,
        index: &LineIndex,
        start: usize,
        kw_end: usize,
        open_brace: usize,
        wrap_kind: EmbeddedWrapKind,
    ) -> usize {
        let (close_brace, block_end) = scan_csharp_brace_block(source.as_bytes(), open_brace);
        self.excluded.push(start..block_end);
        self.host_highlights.push(HighlightSpan {
            start_byte: start,
            end_byte: kw_end,
            kind: HighlightKind::Keyword,
        });
        let body_start = open_brace.saturating_add(1);
        let body_end = close_brace.unwrap_or(block_end);
        if self.regions.len() < MAX_EMBEDDED_REGIONS
            && body_start < body_end
            && source
                .get(body_start..body_end)
                .is_some_and(|s| !s.trim().is_empty())
        {
            if let Some(range) = index.range_for(source, body_start, body_end) {
                self.regions.push(EmbeddedRegion {
                    language_hint: "csharp".to_owned(),
                    dialect_ext: Some("cs".to_owned()),
                    ranges: vec![range],
                    wrap_kind,
                    run_semantic_analysis: true,
                });
            }
        }
        block_end
    }
}

fn scan_razor(source: &str) -> HostPreScan {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let index = LineIndex::new(source);
    let mut state = RazorScanState::new();

    let mut pos = 0usize;
    let mut line_has_non_ws = false;

    while pos < len {
        let b = bytes[pos];
        if b == b'\n' {
            line_has_non_ws = false;
            pos += 1;
            continue;
        }
        if matches!(b, b' ' | b'\t' | b'\r') {
            pos += 1;
            continue;
        }

        if let Some(next_pos) = try_skip_razor_html_construct(source, bytes, pos) {
            line_has_non_ws = true;
            pos = next_pos;
            continue;
        }

        if b == b'@' {
            if let Some(next_pos) =
                try_scan_razor_at(source, bytes, &index, pos, line_has_non_ws, &mut state)
            {
                line_has_non_ws = true;
                pos = next_pos;
                continue;
            }
        }

        line_has_non_ws = true;
        pos = next_char_boundary(source, pos);
    }

    let (host_included_ranges, host_covered_spans) =
        index.complement_ranges(source, &state.excluded);

    HostPreScan {
        host_included_ranges: Some(host_included_ranges),
        host_covered_spans: Some(host_covered_spans),
        regions: state.regions,
        host_highlights: state.host_highlights,
        host_comment_spans: state.host_comment_spans,
        preserve_uncovered_blank_lines: false,
    }
}

fn try_skip_razor_html_construct(source: &str, bytes: &[u8], pos: usize) -> Option<usize> {
    if bytes[pos..].starts_with(b"<!--") {
        return Some(find_bytes(bytes, pos + 4, b"-->").map_or(bytes.len(), |i| i + 3));
    }
    if bytes[pos] == b'<' {
        return try_skip_html_raw_element(source, pos)
            .or_else(|| try_skip_html_tag(bytes, pos))
            .or(Some(pos + 1));
    }
    None
}

fn try_scan_razor_at(
    source: &str,
    bytes: &[u8],
    index: &LineIndex,
    pos: usize,
    line_has_non_ws: bool,
    state: &mut RazorScanState,
) -> Option<usize> {
    let len = bytes.len();
    // Escaped `@@` literal or identifier/email (`foo@bar.com`).
    if pos + 1 < len && bytes[pos + 1] == b'@' {
        return Some(pos + 2);
    }
    if pos > 0 && is_ident_byte(bytes[pos - 1]) {
        return Some(pos + 1);
    }

    // 1. Razor comment `@* ... *@`
    if pos + 1 < len && bytes[pos + 1] == b'*' {
        let end = find_bytes(bytes, pos + 2, b"*@").map_or(len, |i| i + 2);
        state.excluded.push(pos..end);
        state.host_comment_spans.push(pos..end);
        state.host_highlights.push(HighlightSpan {
            start_byte: pos,
            end_byte: end,
            kind: HighlightKind::Comment,
        });
        return Some(end);
    }

    // 2. Razor statement block `@{ ... }`
    if pos + 1 < len && bytes[pos + 1] == b'{' {
        return Some(state.push_csharp_block(
            source,
            index,
            pos,
            pos + 1,
            pos + 1,
            EmbeddedWrapKind::None,
        ));
    }

    // 3. `@code { ... }` and `@functions { ... }`
    if let Some((kw_end, open_brace)) = try_match_razor_code_block(bytes, pos) {
        return Some(state.push_csharp_block(
            source,
            index,
            pos,
            kw_end,
            open_brace,
            EmbeddedWrapKind::CSharpMemberBlock,
        ));
    }

    // 4. Line-leading Razor directives (`@using`, `@inject`, `@model`, `@page`, etc.)
    if !line_has_non_ws {
        if let Some((directive, kw_end)) = match_razor_line_directive(source, pos) {
            let line_end = find_line_content_end(bytes, kw_end);
            state.excluded.push(pos..line_end);
            state.host_highlights.push(HighlightSpan {
                start_byte: pos,
                end_byte: kw_end,
                kind: HighlightKind::Keyword,
            });
            highlight_razor_directive_tail(
                source,
                directive,
                kw_end,
                line_end,
                &mut state.host_highlights,
            );
            return Some(line_end);
        }
    }

    None
}

fn try_match_razor_code_block(bytes: &[u8], at_pos: usize) -> Option<(usize, usize)> {
    let rest = bytes.get(at_pos + 1..)?;
    let kw_len = if rest.starts_with(b"code") {
        4
    } else if rest.starts_with(b"functions") {
        9
    } else {
        return None;
    };
    let kw_end = at_pos + 1 + kw_len;
    if bytes.get(kw_end).is_some_and(|&b| is_ident_byte(b)) {
        return None;
    }

    let mut scan = kw_end;
    while scan < bytes.len() && bytes[scan].is_ascii_whitespace() {
        scan += 1;
    }
    if bytes.get(scan) == Some(&b'{') {
        Some((kw_end, scan))
    } else {
        None
    }
}

fn match_razor_line_directive(source: &str, at_pos: usize) -> Option<(&'static str, usize)> {
    let rest = source.get(at_pos + 1..)?;
    for &directive in RAZOR_LINE_DIRECTIVES {
        if rest.starts_with(directive) {
            let kw_end = at_pos + 1 + directive.len();
            let next_byte = source.as_bytes().get(kw_end).copied();
            if next_byte.is_none_or(|b| !is_ident_byte(b)) {
                return Some((directive, kw_end));
            }
        }
    }
    None
}

fn highlight_razor_directive_tail(
    source: &str,
    directive: &str,
    tail_start: usize,
    line_end: usize,
    out: &mut Vec<HighlightSpan>,
) {
    let Some(tail) = source.get(tail_start..line_end) else {
        return;
    };
    let bytes = tail.as_bytes();
    let mut i = 0usize;
    let mut first_type_seen = false;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'"' {
            let end = scan_regular_csharp_string(bytes, i + 1);
            out.push(HighlightSpan {
                start_byte: tail_start + i,
                end_byte: tail_start + end,
                kind: HighlightKind::String,
            });
            i = end;
            continue;
        }
        if bytes[i..].starts_with(b"//") {
            out.push(HighlightSpan {
                start_byte: tail_start + i,
                end_byte: line_end,
                kind: HighlightKind::Comment,
            });
            break;
        }
        if is_ident_start_byte(b) {
            i = highlight_razor_directive_ident(
                tail,
                directive,
                tail_start,
                i,
                &mut first_type_seen,
                out,
            );
            continue;
        }
        if matches!(b, b'=' | b'<' | b'>') {
            out.push(HighlightSpan {
                start_byte: tail_start + i,
                end_byte: tail_start + i + 1,
                kind: HighlightKind::Operator,
            });
        }
        i += 1;
    }
}

fn highlight_razor_directive_ident(
    tail: &str,
    directive: &str,
    tail_start: usize,
    start: usize,
    first_type_seen: &mut bool,
    out: &mut Vec<HighlightSpan>,
) -> usize {
    let bytes = tail.as_bytes();
    let mut end = start + 1;
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    let word = &tail[start..end];
    if let Some(kind) =
        classify_razor_directive_word(directive, word, bytes.get(end).copied(), first_type_seen)
    {
        out.push(HighlightSpan {
            start_byte: tail_start + start,
            end_byte: tail_start + end,
            kind,
        });
    }
    end
}

fn classify_razor_directive_word(
    directive: &str,
    word: &str,
    next_byte: Option<u8>,
    first_type_seen: &mut bool,
) -> Option<HighlightKind> {
    if directive == "using" && matches!(word, "static" | "global") {
        return Some(HighlightKind::Keyword);
    }
    let is_type_directive = matches!(
        directive,
        "using" | "namespace" | "model" | "inherits" | "implements" | "layout" | "typeparam"
    );
    if is_type_directive {
        return Some(HighlightKind::Type);
    }
    if directive == "inject" && !*first_type_seen {
        if !matches!(next_byte, Some(b'<' | b'.')) {
            *first_type_seen = true;
        }
        return Some(HighlightKind::Type);
    }
    if directive == "attribute" && word.chars().next().is_some_and(char::is_uppercase) {
        return Some(HighlightKind::Type);
    }
    None
}

/// Maximum nested C# string-interpolation depth guarded in `scan_csharp_brace_block`.
const MAX_CSHARP_INTERP_DEPTH: usize = 32;

/// Scans a brace-balanced C# block starting at `open_brace` (`bytes[open_brace] == b'{'`),
/// respecting C# regular, verbatim, raw, and interpolated string literals (including nested
/// strings inside `{...}` interpolation holes), char literals, and `//` / `/* */` comments.
///
/// Returns `(Some(close_brace_pos), close_brace_pos + 1)` when matched, or `(None, bytes.len())`
/// when unclosed.
fn scan_csharp_brace_block(bytes: &[u8], open_brace: usize) -> (Option<usize>, usize) {
    scan_csharp_brace_block_inner(bytes, open_brace, 0)
}

fn scan_csharp_brace_block_inner(
    bytes: &[u8],
    open_brace: usize,
    interp_depth: usize,
) -> (Option<usize>, usize) {
    let len = bytes.len();
    let mut depth = 0usize;
    let mut i = open_brace;

    while i < len {
        if let Some(next) = try_skip_csharp_comment_or_literal(bytes, i, interp_depth) {
            i = next;
            continue;
        }
        let b = bytes[i];
        if b == b'{' {
            depth = depth.saturating_add(1);
        } else if b == b'}' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return (Some(i), i + 1);
            }
        }
        i += 1;
    }

    (None, len)
}

fn try_skip_csharp_comment_or_literal(
    bytes: &[u8],
    i: usize,
    interp_depth: usize,
) -> Option<usize> {
    match *bytes.get(i)? {
        b'/' => try_skip_csharp_comment(bytes, i),
        b'$' => try_skip_csharp_dollar_string(bytes, i, interp_depth),
        b'@' => try_skip_csharp_at_string(bytes, i, interp_depth),
        b'"' => Some(if bytes[i..].starts_with(b"\"\"\"") {
            scan_csharp_raw_string(bytes, i, 0, interp_depth)
        } else {
            scan_regular_csharp_string(bytes, i + 1)
        }),
        b'\'' => Some(scan_csharp_char_literal(bytes, i + 1)),
        _ => None,
    }
}

fn try_skip_csharp_comment(bytes: &[u8], i: usize) -> Option<usize> {
    match bytes.get(i + 1).copied() {
        Some(b'/') => Some(find_bytes(bytes, i + 2, b"\n").unwrap_or(bytes.len())),
        Some(b'*') => Some(find_bytes(bytes, i + 2, b"*/").map_or(bytes.len(), |end| end + 2)),
        _ => None,
    }
}

fn try_skip_csharp_dollar_string(bytes: &[u8], i: usize, interp_depth: usize) -> Option<usize> {
    let dollars = bytes[i..].iter().take_while(|&&c| c == b'$').count();
    let after = i + dollars;
    if bytes.get(after..).is_some_and(|s| s.starts_with(b"\"\"\"")) {
        return Some(scan_csharp_raw_string(bytes, after, dollars, interp_depth));
    }
    if dollars != 1 {
        return None;
    }
    if bytes.get(after) == Some(&b'@') && bytes.get(after + 1) == Some(&b'"') {
        return Some(scan_csharp_interpolated_string(
            bytes,
            after + 2,
            true,
            interp_depth,
        ));
    }
    if bytes.get(after) == Some(&b'"') {
        return Some(scan_csharp_interpolated_string(
            bytes,
            after + 1,
            false,
            interp_depth,
        ));
    }
    None
}

fn try_skip_csharp_at_string(bytes: &[u8], i: usize, interp_depth: usize) -> Option<usize> {
    if bytes.get(i + 1) == Some(&b'$') && bytes.get(i + 2) == Some(&b'"') {
        return Some(scan_csharp_interpolated_string(
            bytes,
            i + 3,
            true,
            interp_depth,
        ));
    }
    if bytes.get(i + 1) == Some(&b'"') {
        return Some(scan_verbatim_csharp_string(bytes, i + 2));
    }
    None
}

fn scan_csharp_char_literal(bytes: &[u8], mut cur: usize) -> usize {
    let len = bytes.len();
    while cur < len {
        if bytes[cur] == b'\\' && cur + 1 < len {
            cur += 2;
            continue;
        }
        if bytes[cur] == b'\'' || bytes[cur] == b'\n' {
            return cur + 1;
        }
        cur += 1;
    }
    len
}

fn scan_regular_csharp_string(bytes: &[u8], mut i: usize) -> usize {
    let len = bytes.len();
    while i < len {
        if bytes[i] == b'\\' && i + 1 < len {
            i += 2;
            continue;
        }
        if bytes[i] == b'"' {
            return i + 1;
        }
        i += 1;
    }
    len
}

fn scan_csharp_interpolated_string(
    bytes: &[u8],
    mut i: usize,
    verbatim: bool,
    interp_depth: usize,
) -> usize {
    while i < bytes.len() {
        match step_interpolated_quote_or_escape(bytes, i, verbatim) {
            InterpQuoteStep::Closed(end) => return end,
            InterpQuoteStep::Escaped(next) => {
                i = next;
                continue;
            }
            InterpQuoteStep::Other => {}
        }
        i = step_interpolated_brace(bytes, i, interp_depth);
    }
    bytes.len()
}

enum InterpQuoteStep {
    Closed(usize),
    Escaped(usize),
    Other,
}

fn step_interpolated_quote_or_escape(bytes: &[u8], i: usize, verbatim: bool) -> InterpQuoteStep {
    let b = bytes[i];
    if verbatim {
        if b == b'"' {
            return if bytes.get(i + 1) == Some(&b'"') {
                InterpQuoteStep::Escaped(i + 2)
            } else {
                InterpQuoteStep::Closed(i + 1)
            };
        }
        return InterpQuoteStep::Other;
    }
    if b == b'\\' && i + 1 < bytes.len() {
        return InterpQuoteStep::Escaped(i + 2);
    }
    if b == b'"' {
        return InterpQuoteStep::Closed(i + 1);
    }
    InterpQuoteStep::Other
}

fn step_interpolated_brace(bytes: &[u8], i: usize, interp_depth: usize) -> usize {
    let b = bytes[i];
    if b == b'{' {
        if bytes.get(i + 1) == Some(&b'{') {
            return i + 2;
        }
        if interp_depth < MAX_CSHARP_INTERP_DEPTH {
            return scan_csharp_brace_block_inner(bytes, i, interp_depth.saturating_add(1)).1;
        }
    } else if b == b'}' && bytes.get(i + 1) == Some(&b'}') {
        return i + 2;
    }
    i + 1
}

fn scan_csharp_raw_string(
    bytes: &[u8],
    quote_start: usize,
    dollar_count: usize,
    interp_depth: usize,
) -> usize {
    let len = bytes.len();
    let quotes = bytes[quote_start..]
        .iter()
        .take_while(|&&c| c == b'"')
        .count();
    let mut i = quote_start + quotes;

    while i < len {
        if bytes[i] == b'"' {
            let run = bytes[i..].iter().take_while(|&&c| c == b'"').count();
            i += run;
            if run >= quotes {
                return i;
            }
            continue;
        }
        if dollar_count > 0 && bytes[i] == b'{' && interp_depth < MAX_CSHARP_INTERP_DEPTH {
            let open_run = bytes[i..].iter().take_while(|&&c| c == b'{').count();
            if open_run >= dollar_count {
                // Step into the innermost `{` of the interpolation delimiter and balance to `}`.
                let hole_open = i + open_run - 1;
                let (_, after_hole) =
                    scan_csharp_brace_block_inner(bytes, hole_open, interp_depth.saturating_add(1));
                i = after_hole;
                // Consume any remaining closing braces of multi-dollar delimiters (e.g. `}}`).
                let extra_closes = dollar_count.saturating_sub(1);
                let mut consumed = 0usize;
                while consumed < extra_closes && i < len && bytes[i] == b'}' {
                    i += 1;
                    consumed += 1;
                }
                continue;
            }
            i += open_run;
            continue;
        }
        i += 1;
    }
    len
}

fn scan_verbatim_csharp_string(bytes: &[u8], mut i: usize) -> usize {
    let len = bytes.len();
    while i < len {
        if bytes[i] == b'"' {
            if i + 1 < len && bytes[i + 1] == b'"' {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    len
}

fn try_skip_html_raw_element(source: &str, start: usize) -> Option<usize> {
    let rest = source.get(start..)?;
    let (tag_name, close_pat) = if starts_with_html_tag(rest, "script") {
        ("script", "</script")
    } else if starts_with_html_tag(rest, "style") {
        ("style", "</style")
    } else {
        return None;
    };
    let open_end = try_skip_html_tag(source.as_bytes(), start)?;
    // Self-closing tag `<script ... />`
    if source
        .get(start..open_end)
        .is_some_and(|tag| tag.trim_end().ends_with("/>"))
    {
        return Some(open_end);
    }
    let _ = tag_name;
    let search_slice = source.get(open_end..)?;
    let mut offset = 0usize;
    while offset < search_slice.len() {
        let candidate = &search_slice[offset..];
        if candidate.len() >= close_pat.len()
            && candidate
                .get(..close_pat.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(close_pat))
        {
            let after_name = open_end + offset + close_pat.len();
            if source
                .as_bytes()
                .get(after_name)
                .is_some_and(|&b| b == b'>' || b.is_ascii_whitespace())
            {
                let close_end =
                    find_bytes(source.as_bytes(), after_name, b">").map_or(source.len(), |i| i + 1);
                return Some(close_end);
            }
        }
        offset = next_char_boundary(search_slice, offset);
    }
    Some(source.len())
}

fn starts_with_html_tag(rest: &str, tag: &str) -> bool {
    let Some(after_lt) = rest.strip_prefix('<') else {
        return false;
    };
    if after_lt.len() < tag.len() {
        return false;
    }
    let Some(prefix) = after_lt.get(..tag.len()) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case(tag) {
        return false;
    }
    after_lt
        .as_bytes()
        .get(tag.len())
        .is_some_and(|&b| b == b'>' || b == b'/' || b.is_ascii_whitespace())
}

fn try_skip_html_tag(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'<') {
        return None;
    }
    let next = *bytes.get(start + 1)?;
    if !(next.is_ascii_alphabetic() || next == b'/' || next == b'!') {
        return None;
    }
    let mut i = start + 1;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' => quote = Some(b),
                b'>' => return Some(i + 1),
                _ => {}
            }
        }
        i += 1;
    }
    None
}

// ---------------------------------------------------------------------------
// Markdown fenced code block scanner & lightweight host highlighter
// ---------------------------------------------------------------------------

struct OpenFence {
    fence_char: u8,
    fence_len: usize,
    info_token: Option<String>,
    body_start: usize,
}

fn scan_markdown(source: &str) -> HostPreScan {
    let index = LineIndex::new(source);
    let mut regions: Vec<EmbeddedRegion> = Vec::new();
    let mut host_highlights: Vec<HighlightSpan> = Vec::new();
    let mut open_fence: Option<OpenFence> = None;

    let bytes = source.as_bytes();
    let mut line_start = 0usize;

    while line_start < bytes.len() {
        let (line_content_end, next_line_start) = next_line_bounds(bytes, line_start);
        let line = &source[line_start..line_content_end];

        if let Some(ref fence) = open_fence {
            if is_closing_fence(line, fence.fence_char, fence.fence_len) {
                push_fenced_region(source, &index, fence, line_start, &mut regions);
                highlight_fence_line(line_start, line, &mut host_highlights);
                open_fence = None;
            }
        } else if let Some(parsed_open) = parse_opening_fence(line) {
            highlight_fence_line(line_start, line, &mut host_highlights);
            open_fence = Some(OpenFence {
                fence_char: parsed_open.fence_char,
                fence_len: parsed_open.fence_len,
                info_token: parsed_open.info_token,
                body_start: next_line_start,
            });
        } else {
            highlight_markdown_prose_line(line_start, line, &mut host_highlights);
        }

        line_start = next_line_start;
    }

    // Unclosed fence runs to EOF per CommonMark.
    if let Some(ref fence) = open_fence {
        push_fenced_region(source, &index, fence, source.len(), &mut regions);
    }

    HostPreScan {
        host_included_ranges: Some(vec![LineIndex::empty_origin_range()]),
        host_covered_spans: Some(Vec::new()),
        regions,
        host_highlights,
        host_comment_spans: Vec::new(),
        preserve_uncovered_blank_lines: true,
    }
}

fn push_fenced_region(
    source: &str,
    index: &LineIndex,
    fence: &OpenFence,
    body_end: usize,
    regions: &mut Vec<EmbeddedRegion>,
) {
    let Some(info_token) = fence.info_token.as_deref() else {
        return;
    };
    if regions.len() >= MAX_EMBEDDED_REGIONS || fence.body_start >= body_end {
        return;
    }
    if source
        .get(fence.body_start..body_end)
        .is_none_or(|s| s.trim().is_empty())
    {
        return;
    }
    let Some(range) = index.range_for(source, fence.body_start, body_end) else {
        return;
    };
    let (language_hint, dialect_ext) = normalize_language_token(info_token);
    regions.push(EmbeddedRegion {
        language_hint,
        dialect_ext,
        ranges: vec![range],
        wrap_kind: EmbeddedWrapKind::None,
        run_semantic_analysis: false,
    });
}

struct ParsedOpeningFence {
    fence_char: u8,
    fence_len: usize,
    info_token: Option<String>,
}

fn parse_opening_fence(line: &str) -> Option<ParsedOpeningFence> {
    let bytes = line.as_bytes();
    let indent = count_leading_spaces(bytes, 3);
    if bytes.get(indent).copied() == Some(b' ') {
        // 4+ leading spaces is an indented code block, not a fenced block.
        return None;
    }
    let fence_char = *bytes.get(indent)?;
    if fence_char != b'`' && fence_char != b'~' {
        return None;
    }
    let mut fence_len = 0usize;
    while bytes.get(indent + fence_len) == Some(&fence_char) {
        fence_len += 1;
    }
    if fence_len < 3 {
        return None;
    }

    let info_rest = line.get(indent + fence_len..)?;
    // CommonMark: backtick fence info strings cannot contain backticks.
    if fence_char == b'`' && info_rest.contains('`') {
        return None;
    }

    let trimmed = info_rest.trim_start();
    let token = trimmed
        .split(|c: char| c.is_ascii_whitespace() || matches!(c, ',' | '{' | ';'))
        .next()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Some(ParsedOpeningFence {
        fence_char,
        fence_len,
        info_token: token,
    })
}

fn is_closing_fence(line: &str, fence_char: u8, min_len: usize) -> bool {
    let bytes = line.as_bytes();
    let indent = count_leading_spaces(bytes, 3);
    if bytes.get(indent).copied() == Some(b' ') {
        return false;
    }
    let mut count = 0usize;
    while bytes.get(indent + count) == Some(&fence_char) {
        count += 1;
    }
    if count < min_len {
        return false;
    }
    bytes[indent + count..]
        .iter()
        .all(|&b| b == b' ' || b == b'\t')
}

fn highlight_fence_line(line_start: usize, line: &str, out: &mut Vec<HighlightSpan>) {
    let bytes = line.as_bytes();
    let indent = count_leading_spaces(bytes, 3);
    let Some(&fence_char) = bytes.get(indent) else {
        return;
    };
    let mut fence_len = 0usize;
    while bytes.get(indent + fence_len) == Some(&fence_char) {
        fence_len += 1;
    }
    if fence_len > 0 {
        out.push(HighlightSpan {
            start_byte: line_start + indent,
            end_byte: line_start + indent + fence_len,
            kind: HighlightKind::Operator,
        });
    }
    let after_fence = indent + fence_len;
    if let Some(rest) = line.get(after_fence..) {
        let ws = rest.len() - rest.trim_start().len();
        let trimmed = &rest[ws..];
        let trimmed_end = trimmed.trim_end().len();
        if trimmed_end > 0 {
            out.push(HighlightSpan {
                start_byte: line_start + after_fence + ws,
                end_byte: line_start + after_fence + ws + trimmed_end,
                kind: HighlightKind::Keyword,
            });
        }
    }
}

fn highlight_markdown_prose_line(line_start: usize, line: &str, out: &mut Vec<HighlightSpan>) {
    let bytes = line.as_bytes();
    let indent = count_leading_spaces(bytes, 3);
    let trimmed = &line[indent..];
    if trimmed.is_empty() {
        return;
    }

    if try_highlight_atx_heading(line_start, line, indent, trimmed, out) {
        return;
    }

    if trimmed.starts_with('>') {
        highlight_blockquote_markers(line_start, bytes, indent, out);
    }

    if is_thematic_break(trimmed) {
        out.push(HighlightSpan {
            start_byte: line_start + indent,
            end_byte: line_start + line.len(),
            kind: HighlightKind::Operator,
        });
        return;
    }

    highlight_markdown_inline_tokens(line_start, bytes, indent, out);
}

fn try_highlight_atx_heading(
    line_start: usize,
    line: &str,
    indent: usize,
    trimmed: &str,
    out: &mut Vec<HighlightSpan>,
) -> bool {
    if !trimmed.starts_with('#') {
        return false;
    }
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes)
        || !trimmed
            .as_bytes()
            .get(hashes)
            .is_none_or(|&b| b == b' ' || b == b'\t')
    {
        return false;
    }
    out.push(HighlightSpan {
        start_byte: line_start + indent,
        end_byte: line_start + indent + hashes,
        kind: HighlightKind::Keyword,
    });
    let text_start = indent + hashes;
    let text_trimmed = line[text_start..].trim();
    if !text_trimmed.is_empty() {
        let ws = line[text_start..].len() - line[text_start..].trim_start().len();
        out.push(HighlightSpan {
            start_byte: line_start + text_start + ws,
            end_byte: line_start + text_start + ws + text_trimmed.len(),
            kind: HighlightKind::Type,
        });
    }
    true
}

fn highlight_blockquote_markers(
    line_start: usize,
    bytes: &[u8],
    indent: usize,
    out: &mut Vec<HighlightSpan>,
) {
    let mut q = indent;
    while q < bytes.len() && (bytes[q] == b'>' || bytes[q] == b' ') {
        if bytes[q] == b'>' {
            out.push(HighlightSpan {
                start_byte: line_start + q,
                end_byte: line_start + q + 1,
                kind: HighlightKind::Comment,
            });
        }
        q += 1;
    }
}

fn highlight_markdown_inline_tokens(
    line_start: usize,
    bytes: &[u8],
    indent: usize,
    out: &mut Vec<HighlightSpan>,
) {
    let mut i = indent;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"<!--") {
            if let Some(end_rel) = find_bytes(bytes, i + 4, b"-->") {
                let end = end_rel + 3;
                out.push(HighlightSpan {
                    start_byte: line_start + i,
                    end_byte: line_start + end,
                    kind: HighlightKind::Comment,
                });
                i = end;
                continue;
            }
        }
        if bytes[i] == b'`' {
            let start = i;
            let ticks = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            if let Some(end) = find_matching_backticks(bytes, i + ticks, ticks) {
                out.push(HighlightSpan {
                    start_byte: line_start + start,
                    end_byte: line_start + end,
                    kind: HighlightKind::String,
                });
                i = end;
                continue;
            }
            i += ticks;
            continue;
        }
        i += 1;
    }
}

fn find_matching_backticks(bytes: &[u8], mut scan: usize, ticks: usize) -> Option<usize> {
    while scan < bytes.len() {
        if bytes[scan] == b'`' {
            let run = bytes[scan..].iter().take_while(|&&b| b == b'`').count();
            if run == ticks {
                return Some(scan + run);
            }
            scan += run;
        } else {
            scan += 1;
        }
    }
    None
}

fn is_thematic_break(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    let Some(&marker) = bytes.first() else {
        return false;
    };
    if !matches!(marker, b'-' | b'*' | b'_') {
        return false;
    }
    let mut count = 0usize;
    for &b in bytes {
        if b == marker {
            count += 1;
        } else if b != b' ' && b != b'\t' {
            return false;
        }
    }
    count >= 3
}

/// Extracts fenced code block regions from a Markdown document without requiring a host grammar.
///
/// Useful for tooling and tests that inspect Markdown fenced blocks directly.
#[must_use]
pub fn extract_markdown_fenced_blocks(source: &str) -> Vec<EmbeddedRegion> {
    scan_markdown(source).regions
}

// ---------------------------------------------------------------------------
// Utility helpers
// ---------------------------------------------------------------------------

fn count_leading_spaces(bytes: &[u8], max_spaces: usize) -> usize {
    let mut count = 0usize;
    while count < max_spaces && bytes.get(count) == Some(&b' ') {
        count += 1;
    }
    count
}

fn next_line_bounds(bytes: &[u8], line_start: usize) -> (usize, usize) {
    let mut i = line_start;
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    let content_end = if i > line_start && bytes[i - 1] == b'\r' {
        i - 1
    } else {
        i
    };
    let next_start = if i < bytes.len() { i + 1 } else { bytes.len() };
    (content_end, next_start)
}

fn find_line_content_end(bytes: &[u8], from: usize) -> usize {
    let mut i = from;
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    if i > from && bytes[i - 1] == b'\r' {
        i - 1
    } else {
        i
    }
}

fn find_bytes(haystack: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || from >= haystack.len() || needle.len() > haystack.len() - from {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|rel| from + rel)
}

const fn is_ident_start_byte(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

const fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn next_char_boundary(s: &str, pos: usize) -> usize {
    let mut next = pos.saturating_add(1);
    while next < s.len() && !s.is_char_boundary(next) {
        next += 1;
    }
    next.min(s.len())
}

pub(crate) fn merge_byte_ranges(
    ranges: &[ByteRange<usize>],
    max_len: usize,
) -> Vec<ByteRange<usize>> {
    let mut normalized: Vec<ByteRange<usize>> = ranges
        .iter()
        .filter_map(|r| {
            let start = r.start.min(max_len);
            let end = r.end.min(max_len);
            (start < end).then_some(start..end)
        })
        .collect();
    normalized.sort_by_key(|r| (r.start, r.end));

    let mut merged: Vec<ByteRange<usize>> = Vec::with_capacity(normalized.len());
    for span in normalized {
        if let Some(last) = merged.last_mut() {
            if span.start <= last.end {
                last.end = last.end.max(span.end);
                continue;
            }
        }
        merged.push(span);
    }
    merged
}

fn usize_to_u32_saturating(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::{LineIndex, extract_markdown_fenced_blocks, normalize_language_token, scan_razor};

    #[test]
    fn normalizes_common_language_aliases() {
        assert_eq!(
            normalize_language_token("TS"),
            ("typescript".to_owned(), Some("ts".to_owned()))
        );
        assert_eq!(
            normalize_language_token("javascript"),
            ("typescript".to_owned(), Some("js".to_owned()))
        );
        assert_eq!(
            normalize_language_token("c#"),
            ("csharp".to_owned(), Some("cs".to_owned()))
        );
        assert_eq!(
            normalize_language_token("rs"),
            ("rust".to_owned(), Some("rs".to_owned()))
        );
        assert_eq!(
            normalize_language_token("scss"),
            ("scss".to_owned(), Some("scss".to_owned()))
        );
    }

    #[test]
    fn extracts_markdown_fenced_blocks_including_tildes_modifiers_and_unclosed() {
        let md = concat!(
            "# Title\n",
            "\n",
            "```rust,no_run\n",
            "fn hi() {}\n",
            "```\n",
            "\n",
            "~~~ts title=\"demo.ts\"\n",
            "const x: number = 1;\n",
            "~~~\n",
            "\n",
            "```python\n",
            "def unclosed():\n",
            "    return 42\n",
        );
        let blocks = extract_markdown_fenced_blocks(md);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].language_hint, "rust");
        assert_eq!(
            &md[blocks[0].ranges[0].start_byte..blocks[0].ranges[0].end_byte],
            "fn hi() {}\n"
        );
        assert_eq!(blocks[1].language_hint, "typescript");
        assert_eq!(blocks[1].dialect_ext.as_deref(), Some("ts"));
        assert_eq!(
            &md[blocks[1].ranges[0].start_byte..blocks[1].ranges[0].end_byte],
            "const x: number = 1;\n"
        );
        assert_eq!(blocks[2].language_hint, "python");
        assert_eq!(
            &md[blocks[2].ranges[0].start_byte..blocks[2].ranges[0].end_byte],
            "def unclosed():\n    return 42\n"
        );
    }

    #[test]
    fn scans_razor_code_blocks_directives_and_comments_while_preserving_strings_and_style() {
        let razor = concat!(
            "@page \"/counter\"\n",
            "@using System.Collections.Generic\n",
            "@* Counter comment *@\n",
            "<style>@media (min-width: 600px) { .a { color: red; } }</style>\n",
            "<p>Contact user@example.com</p>\n",
            "@code {\n",
            "    private string braces = \"}}}}\";\n",
            "    public void Run() { if (1 < 2) { } }\n",
            "}\n",
        );
        let scan = scan_razor(razor);
        assert_eq!(scan.regions.len(), 1);
        assert_eq!(scan.regions[0].language_hint, "csharp");
        let body = &razor[scan.regions[0].ranges[0].start_byte..scan.regions[0].ranges[0].end_byte];
        assert!(body.contains("private string braces = \"}}}}\";"));
        assert!(body.contains("public void Run()"));
        assert_eq!(scan.host_comment_spans.len(), 1);
        assert_eq!(
            &razor[scan.host_comment_spans[0].clone()],
            "@* Counter comment *@"
        );
    }

    #[test]
    fn line_index_handles_multibyte_utf8_and_complement_ranges() {
        let src = "héllo 🌍\n@code { int x = 1; }\n<p>日本語</p>\n";
        let idx = LineIndex::new(src);
        let code_start = src.find("@code").unwrap();
        let code_end = src.find('}').unwrap() + 1;
        let (ranges, _) = idx.complement_ranges(src, std::slice::from_ref(&(code_start..code_end)));
        assert_eq!(ranges.len(), 2);
        assert_eq!(&src[ranges[0].start_byte..ranges[0].end_byte], "héllo 🌍\n");
        assert_eq!(
            &src[ranges[1].start_byte..ranges[1].end_byte],
            "\n<p>日本語</p>\n"
        );
    }

    #[cfg(feature = "lang-csharp")]
    #[test]
    fn probes_csharp_parsing_of_razor_member_blocks() {
        let src = "@code {\n    private int count = 0;\n    public void Inc() { try { count++; } catch (Exception) { } }\n}\n";
        let start = src.find('{').unwrap() + 1;
        let end = src.rfind('}').unwrap();
        let idx = LineIndex::new(src);
        let range = idx.range_for(src, start, end).unwrap();

        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter::Language::new(tree_sitter_c_sharp::LANGUAGE))
            .unwrap();
        parser.set_included_ranges(&[range]).unwrap();
        let tree = parser.parse(src, None).unwrap();
        // Verify whether direct parsing or synthetic class wrapping is needed.
        let direct_has_error = tree.root_node().has_error();
        let wrapped = format!("class __Razor {{\n{}\n}}\n", &src[start..end]);
        let mut parser2 = tree_sitter::Parser::new();
        parser2
            .set_language(&tree_sitter::Language::new(tree_sitter_c_sharp::LANGUAGE))
            .unwrap();
        let wrapped_tree = parser2.parse(&wrapped, None).unwrap();
        assert!(
            !wrapped_tree.root_node().has_error(),
            "wrapped C# member block must parse cleanly; direct_has_error={direct_has_error}, direct_sexp={}",
            tree.root_node().to_sexp()
        );
    }

    #[cfg(feature = "lang-html")]
    #[test]
    fn probes_html_parsing_of_razor_and_empty_range() {
        let html_lang = tree_sitter::Language::new(tree_sitter_html::LANGUAGE);
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&html_lang).unwrap();
        parser
            .set_included_ranges(&[LineIndex::empty_origin_range()])
            .unwrap();
        let empty_tree = parser.parse("# Markdown heading\n", None).unwrap();
        assert!(!empty_tree.root_node().has_error());

        let razor = "<button @onclick=\"Inc\" class=\"btn\">@count</button>\n";
        let mut parser2 = tree_sitter::Parser::new();
        parser2.set_language(&html_lang).unwrap();
        let razor_tree = parser2.parse(razor, None).unwrap();
        assert!(
            !razor_tree.root_node().has_error(),
            "razor html sexp: {}",
            razor_tree.root_node().to_sexp()
        );
    }
}
