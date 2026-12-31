//! Integration tests for embedded sub-language parsing, highlighting, AST diff equivalence,
//! enclosing symbols, Tier 2 semantic capture extraction, safety guards, and graceful feature
//! degradation across HTML, Vue, Svelte, Razor/CSHTML, and Markdown.

#[cfg(feature = "lang-html")]
mod html_host_tests {
    use std::path::Path;

    use diffvet_langs::{
        HighlightKind, HunkAstKind, HunkLineSpan, LanguageRegistry, MAX_EMBEDDED_REGIONS,
    };

    fn assert_spans_valid(source: &str, spans: &[diffvet_langs::HighlightSpan]) {
        let mut prev_end = 0usize;
        for span in spans {
            assert!(
                span.start_byte < span.end_byte && span.end_byte <= source.len(),
                "span out of bounds: {span:?}"
            );
            assert!(
                span.start_byte >= prev_end,
                "spans must be sorted and non-overlapping: prev_end={prev_end}, span={span:?}"
            );
            assert!(
                span.slice(source).is_some(),
                "span must align to UTF-8 char boundaries: {span:?}"
            );
            prev_end = span.end_byte;
        }
    }

    #[test]
    fn minimal_html_only_registry_degrades_gracefully_across_all_embedded_hosts() {
        // Construct a registry with ONLY the HTML-hosted packs (zero JS/TS/CSS/C#/Rust packs),
        // exercising graceful degradation even under `--all-features` AND `--features lang-html`.
        let mut registry = LanguageRegistry::new();
        registry
            .register(Box::new(diffvet_langs::packs::html::HtmlLanguage))
            .expect("register html");
        registry
            .register(Box::new(diffvet_langs::packs::vue::VueLanguage))
            .expect("register vue");
        registry
            .register(Box::new(diffvet_langs::packs::svelte::SvelteLanguage))
            .expect("register svelte");
        registry
            .register(Box::new(diffvet_langs::packs::razor::RazorLanguage))
            .expect("register razor");
        registry
            .register(Box::new(diffvet_langs::packs::markdown::MarkdownLanguage))
            .expect("register markdown");

        let fixtures: &[(&str, &str)] = &[
            (
                "index.html",
                "<!DOCTYPE html>\n<html><head><style>.btn { color: red; }</style></head>\n<body><script lang=\"ts\">const x: number = 1;</script></body></html>\n",
            ),
            (
                "App.vue",
                "<template><div class=\"card\">{{ msg }}</div></template>\n<script setup lang=\"ts\">const msg: string = \"hi\";</script>\n<style scoped>.card { padding: 4px; }</style>\n",
            ),
            (
                "Counter.svelte",
                "<script lang=\"ts\">let count: number = 0;</script>\n<button>{count}</button>\n<style>button { color: blue; }</style>\n",
            ),
            (
                "Counter.razor",
                "@page \"/counter\"\n@using System.Collections.Generic\n@* note *@\n<div class=\"box\">@count</div>\n@code {\n    private int count = 0;\n    public void Inc() { if (count < 10) count++; }\n}\n",
            ),
            (
                "README.md",
                "# Guide\n\n```rust\nfn main() { println!(\"hi\"); }\n```\n\n```unknownlang\nfoo bar\n```\n",
            ),
        ];

        for &(path, src) in fixtures {
            let parsed = registry
                .parse_for_path(Path::new(path), src)
                .expect("parse must not fail when sub-language packs are absent")
                .expect("host pack must resolve");
            assert!(
                !parsed.has_syntax_errors(),
                "host `{path}` should parse cleanly without syntax errors even when sub-languages are disabled"
            );
            assert!(
                parsed.embedded_sections().is_empty(),
                "no embedded sections should be parsed when sub-language packs are absent for `{path}`"
            );

            let spans = parsed.highlight_spans();
            assert_spans_valid(src, &spans);
            assert!(
                !spans.is_empty(),
                "host highlights must still render for `{path}`"
            );

            let line_count = u32::try_from(src.lines().count().max(1)).unwrap_or(u32::MAX);
            let line_map = parsed.highlight_line_ranges(&[(1, line_count)]);
            assert!(
                !line_map.is_empty(),
                "line highlights non-empty for `{path}`"
            );

            // Tier 2 analysis degrades to empty cleanly without errors or panics.
            let analysis = parsed.analyze(diffvet_langs::AstAnalysisOptions::default());
            assert_eq!(analysis.catch_blocks, Vec::new());
            assert_eq!(analysis.function_metrics, Vec::new());
        }
    }

    #[test]
    fn default_registry_with_current_features_parses_all_embedded_hosts_without_panicking() {
        // Runs under both `--all-features` and minimal `--no-default-features --features lang-html`.
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let html = "<!DOCTYPE html>\n<html><script type=\"text/plain\">not js {{{</script><script>const x = 1;</script></html>\n";
        let parsed = registry
            .parse_for_path(Path::new("page.html"), html)
            .expect("parse html")
            .expect("html supported");
        assert!(!parsed.has_syntax_errors());
        assert_spans_valid(html, &parsed.highlight_spans());

        // `type="text/plain"` must never be parsed as JS.
        assert!(
            parsed
                .embedded_sections()
                .iter()
                .all(|s| s.span.slice(html).is_none_or(|t| !t.contains("not js")))
        );
    }

    #[test]
    fn guards_against_pathological_region_counts_and_multibyte_utf8() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");

        // Build > MAX_EMBEDDED_REGIONS tiny Markdown fenced blocks with multi-byte UTF-8 prose.
        let mut md = String::from("# 日本語 🚀\n\n");
        for i in 0..(MAX_EMBEDDED_REGIONS + 64) {
            md.push_str("```html\n<div>");
            md.push_str(&i.to_string());
            md.push_str("</div>\n```\n");
        }
        let parsed = registry
            .parse_for_path(Path::new("huge.md"), &md)
            .expect("parse huge markdown")
            .expect("markdown supported");
        assert!(parsed.embedded_sections().len() <= MAX_EMBEDDED_REGIONS);
        assert_spans_valid(&md, &parsed.highlight_spans());

        // Self-nested Markdown inside Markdown must terminate cleanly without infinite recursion.
        let nested_md = "````markdown\n```markdown\n# inner\n```\n````\n";
        let parsed_nested = registry
            .parse_for_path(Path::new("nested.md"), nested_md)
            .expect("parse nested md")
            .expect("markdown supported");
        assert_eq!(parsed_nested.embedded_sections(), Vec::new());
        assert_spans_valid(nested_md, &parsed_nested.highlight_spans());
    }

    #[test]
    fn markdown_prose_edits_never_misclassify_as_formatting_only() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let before = "# Overview\n\nDeploy to staging.\n";
        let after = "# Overview\n\nDeploy to production.\n";
        let p_before = registry
            .parse_for_path(Path::new("README.md"), before)
            .unwrap()
            .unwrap();
        let p_after = registry
            .parse_for_path(Path::new("README.md"), after)
            .unwrap()
            .unwrap();
        let hunk = HunkLineSpan::from_counts(1, 3, 1, 3);
        assert_eq!(
            p_before.classify_hunks_against(&p_after, &[hunk]),
            vec![HunkAstKind::SemanticChange]
        );

        // Removing a blank line between two Markdown paragraphs changes block structure and must
        // remain SemanticChange rather than FormattingOnly.
        let para_before = "Paragraph one.\n\nParagraph two.\n";
        let para_after = "Paragraph one.\nParagraph two.\n";
        let blank_before = registry
            .parse_for_path(Path::new("README.md"), para_before)
            .unwrap()
            .unwrap();
        let blank_after = registry
            .parse_for_path(Path::new("README.md"), para_after)
            .unwrap()
            .unwrap();
        assert_eq!(
            blank_before
                .classify_hunks_against(&blank_after, &[HunkLineSpan::from_counts(1, 3, 1, 2)]),
            vec![HunkAstKind::SemanticChange]
        );
    }

    #[test]
    fn razor_directives_and_comments_classify_accurately_even_without_csharp_pack() {
        let mut registry = LanguageRegistry::new();
        registry
            .register(Box::new(diffvet_langs::packs::razor::RazorLanguage))
            .unwrap();

        let before = "@page \"/old\"\n@* original comment *@\n<div>Hi</div>\n";
        let comment_after = "@page \"/old\"\n@* updated comment *@\n<div>Hi</div>\n";
        let directive_after = "@page \"/new\"\n@* original comment *@\n<div>Hi</div>\n";

        let p_before = registry
            .parse_for_path(Path::new("Page.razor"), before)
            .unwrap()
            .unwrap();
        let p_comment = registry
            .parse_for_path(Path::new("Page.razor"), comment_after)
            .unwrap()
            .unwrap();
        let p_directive = registry
            .parse_for_path(Path::new("Page.razor"), directive_after)
            .unwrap()
            .unwrap();

        assert_eq!(
            p_before.classify_hunks_against(&p_comment, &[HunkLineSpan::from_counts(2, 1, 2, 1)]),
            vec![HunkAstKind::CommentOnly]
        );
        assert_eq!(
            p_before.classify_hunks_against(&p_directive, &[HunkLineSpan::from_counts(1, 1, 1, 1)]),
            vec![HunkAstKind::SemanticChange]
        );

        let spans = p_before.highlight_spans();
        assert_spans_valid(before, &spans);
        assert!(
            spans
                .iter()
                .any(|s| { s.kind == HighlightKind::Keyword && s.slice(before) == Some("@page") })
        );
        assert!(
            spans.iter().any(|s| {
                s.kind == HighlightKind::String && s.slice(before) == Some("\"/old\"")
            })
        );
        assert!(spans.iter().any(|s| {
            s.kind == HighlightKind::Comment && s.slice(before) == Some("@* original comment *@")
        }));
    }
}

#[cfg(all(
    feature = "lang-html",
    feature = "lang-typescript",
    feature = "lang-css"
))]
mod html_vue_svelte_tests {
    use std::path::Path;

    use diffvet_langs::{
        AstAnalysisOptions, CaptureKind, HighlightKind, HunkAstKind, HunkLineSpan, LanguageRegistry,
    };

    fn has_span(
        source: &str,
        spans: &[diffvet_langs::HighlightSpan],
        needle: &str,
        kind: HighlightKind,
    ) -> bool {
        spans
            .iter()
            .any(|s| s.kind == kind && s.slice(source) == Some(needle))
    }

    #[test]
    fn html_highlights_script_js_ts_module_json_and_style_css() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let html = concat!(
            "<!DOCTYPE html>\n",
            "<html>\n",
            "<head>\n",
            "  <style>\n",
            "    /* button theme */\n",
            "    .btn { color: #3366ff; margin: 8px; }\n",
            "  </style>\n",
            "</head>\n",
            "<body>\n",
            "  <script type=\"module\">\n",
            "    export function greet(name) {\n",
            "      return \"hello \" + name;\n",
            "    }\n",
            "  </script>\n",
            "  <script lang=\"ts\">\n",
            "    interface User { id: number; }\n",
            "    const count: number = 42;\n",
            "  </script>\n",
            "  <script type=\"text/plain\">\n",
            "    not parsed as js\n",
            "  </script>\n",
            "</body>\n",
            "</html>\n",
        );

        let parsed = registry
            .parse_for_path(Path::new("web/index.html"), html)
            .expect("parse html")
            .expect("html supported");
        assert!(!parsed.has_syntax_errors());

        let sections = parsed.embedded_sections();
        assert_eq!(sections.len(), 3);
        assert_eq!(sections[0].language_id, "css");
        assert_eq!(sections[1].language_id, "typescript");
        assert_eq!(sections[2].language_id, "typescript");
        assert!(sections.iter().all(|s| !s.has_syntax_errors));

        let spans = parsed.highlight_spans();
        // Host HTML
        assert!(has_span(
            html,
            &spans,
            "<!DOCTYPE html>",
            HighlightKind::Keyword
        ));
        assert!(has_span(html, &spans, "script", HighlightKind::Type));
        // Embedded CSS
        assert!(has_span(
            html,
            &spans,
            "/* button theme */",
            HighlightKind::Comment
        ));
        assert!(has_span(html, &spans, "#3366ff", HighlightKind::String));
        assert!(has_span(html, &spans, "8", HighlightKind::Number));
        // Embedded JS module
        assert!(has_span(html, &spans, "export", HighlightKind::Keyword));
        assert!(has_span(html, &spans, "greet", HighlightKind::Function));
        assert!(has_span(html, &spans, "\"hello \"", HighlightKind::String));
        // Embedded TS (`lang="ts"`)
        assert!(has_span(html, &spans, "interface", HighlightKind::Keyword));
        assert!(has_span(html, &spans, "User", HighlightKind::Type));
        assert!(has_span(html, &spans, "42", HighlightKind::Number));

        // Verify line-range projection matches exact line numbers.
        let line_map = parsed.highlight_line_ranges(&[(6, 6), (11, 11), (16, 17)]);
        assert!(line_map.get(&6).is_some_and(|v| !v.is_empty()));
        assert!(line_map.get(&11).is_some_and(|v| !v.is_empty()));
        assert!(line_map.get(&16).is_some_and(|v| !v.is_empty()));
        assert!(line_map.get(&17).is_some_and(|v| !v.is_empty()));
    }

    const VUE_BEFORE_FIXTURE: &str = concat!(
        "<template>\n",
        "  <div class=\"card\">{{ label }}</div>\n",
        "</template>\n",
        "\n",
        "<script setup lang=\"ts\">\n",
        "import { ref } from 'vue';\n",
        "const label = ref('Hello');\n",
        "function handleClick(x: number): number {\n",
        "  try {\n",
        "    return x + 1;\n",
        "  } catch (err) {\n",
        "  }\n",
        "}\n",
        "</script>\n",
        "\n",
        "<style scoped>\n",
        ".card { color: #112233; }\n",
        "</style>\n",
    );

    const VUE_REFORMATTED_FIXTURE: &str = concat!(
        "<template>\n",
        "  <div class='card'>{{ label }}</div>\n",
        "</template>\n",
        "\n",
        "<script setup lang=\"ts\">\n",
        "import { ref } from \"vue\"\n",
        "const label = ref(\"Hello\")\n",
        "function handleClick(\n",
        "  x: number,\n",
        "): number {\n",
        "  try {\n",
        "    return x + 1\n",
        "  } catch (err) {\n",
        "  }\n",
        "}\n",
        "</script>\n",
        "\n",
        "<style scoped>\n",
        ".card {\n",
        "  color: #112233;\n",
        "}\n",
        "</style>\n",
    );

    #[test]
    fn vue_sfc_supports_highlighting_symbols_tier2_smells_and_ast_diff() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let vue_before = VUE_BEFORE_FIXTURE;
        let vue_reformatted = VUE_REFORMATTED_FIXTURE;

        let vue_semantic = vue_before.replace("return x + 1;", "return x + 2;");

        let p_before = registry
            .parse_for_path(Path::new("components/Card.vue"), vue_before)
            .unwrap()
            .unwrap();
        assert_eq!(p_before.language_id(), "vue");
        assert!(!p_before.has_syntax_errors());

        // Highlight spans cover template, TS script, and CSS style.
        let spans = p_before.highlight_spans();
        assert!(has_span(
            vue_before,
            &spans,
            "template",
            HighlightKind::Type
        ));
        assert!(has_span(
            vue_before,
            &spans,
            "import",
            HighlightKind::Keyword
        ));
        assert!(has_span(
            vue_before,
            &spans,
            "handleClick",
            HighlightKind::Function
        ));
        assert!(has_span(
            vue_before,
            &spans,
            "#112233",
            HighlightKind::String
        ));

        // Enclosing symbol inside embedded `<script setup lang="ts">` resolves `handleClick`!
        let enc_fn = p_before
            .enclosing_function(10)
            .expect("enclosing TS function inside Vue script");
        assert_eq!(enc_fn.name.as_deref(), Some("handleClick"));

        // Tier 2 analysis detects the empty `catch (err) {}` inside Vue `<script>`!
        let analysis = p_before.analyze(AstAnalysisOptions::default());
        assert_eq!(analysis.catch_blocks.len(), 1);
        assert!(analysis.catch_blocks[0].is_swallowed());
        assert_eq!(analysis.catch_blocks[0].span.start_line, 11);
        assert!(
            p_before
                .captures_of(CaptureKind::FunctionDef)
                .iter()
                .any(|c| c.span.start_line == 8)
        );

        // AST equivalence classifies quote/semicolon/wrapping reformat inside `<script>` and
        // `<style>` as FormattingOnly, while changing `+ 1` -> `+ 2` is SemanticChange!
        let p_fmt = registry
            .parse_for_path(Path::new("components/Card.vue"), vue_reformatted)
            .unwrap()
            .unwrap();
        let p_sem = registry
            .parse_for_path(Path::new("components/Card.vue"), &vue_semantic)
            .unwrap()
            .unwrap();
        assert_eq!(
            p_before.classify_hunks_against(&p_fmt, &[HunkLineSpan::from_counts(1, 18, 1, 22)]),
            vec![HunkAstKind::FormattingOnly]
        );
        assert_eq!(
            p_before.classify_hunks_against(&p_sem, &[HunkLineSpan::from_counts(10, 1, 10, 1)]),
            vec![HunkAstKind::SemanticChange]
        );
    }

    #[test]
    fn svelte_sfc_supports_module_script_instance_script_and_style() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        // Svelte SFC with `context="module" lang="ts"`, reactive block, and `<style>`.
        let svelte = concat!(
            "<script context=\"module\" lang=\"ts\">\n",
            "export const title: string = \"Counter\";\n",
            "</script>\n",
            "<script lang=\"ts\">\n",
            "let count: number = 0;\n",
            "function bump() { count += 1; }\n",
            "</script>\n",
            "<button on:click={bump}>{title}: {count}</button>\n",
            "<style>\n",
            "button { font-weight: bold; }\n",
            "</style>\n",
        );
        let p_svelte = registry
            .parse_for_path(Path::new("src/Counter.svelte"), svelte)
            .unwrap()
            .unwrap();
        assert_eq!(p_svelte.language_id(), "svelte");
        assert!(!p_svelte.has_syntax_errors());
        assert_eq!(p_svelte.embedded_sections().len(), 3);
        let sv_spans = p_svelte.highlight_spans();
        assert!(has_span(
            svelte,
            &sv_spans,
            "export",
            HighlightKind::Keyword
        ));
        assert!(has_span(svelte, &sv_spans, "bump", HighlightKind::Function));
        assert!(has_span(svelte, &sv_spans, "button", HighlightKind::Type));
    }

    #[test]
    fn vue_unknown_style_preprocessor_degrades_gracefully_without_breaking_script() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let vue = concat!(
            "<template><p>Hi</p></template>\n",
            "<script lang=\"ts\">const ok: boolean = true;</script>\n",
            "<style lang=\"scss\">$primary: #fff; .x { color: $primary; }</style>\n",
        );
        let parsed = registry
            .parse_for_path(Path::new("Card.vue"), vue)
            .unwrap()
            .unwrap();
        assert!(!parsed.has_syntax_errors());
        // `<script lang="ts">` parses; unknown `lang="scss"` skips gracefully.
        assert_eq!(parsed.embedded_sections().len(), 1);
        assert_eq!(parsed.embedded_sections()[0].language_id, "typescript");
    }

    #[test]
    fn broken_embedded_script_degrades_gracefully_without_impacting_valid_siblings() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let html = concat!(
            "<html>\n",
            "  <script>function broken( {{{</script>\n",
            "  <script lang=\"ts\">\n",
            "    function healthy(x: number): number {\n",
            "      try { return x; } catch (e) {}\n",
            "    }\n",
            "  </script>\n",
            "  <style>.ok { color: #ff00ff; }</style>\n",
            "</html>\n",
        );

        let parsed = registry
            .parse_for_path(Path::new("broken_sibling.html"), html)
            .expect("parse must succeed")
            .expect("html supported");
        assert!(!parsed.has_syntax_errors());

        let sections = parsed.embedded_sections();
        assert_eq!(sections.len(), 3);
        assert!(sections[0].has_syntax_errors);
        assert!(!sections[1].has_syntax_errors);
        assert!(!sections[2].has_syntax_errors);

        // Valid sibling TS catch block and CSS highlights still work cleanly!
        let analysis = parsed.analyze(AstAnalysisOptions::default());
        assert_eq!(analysis.catch_blocks.len(), 1);
        assert!(analysis.catch_blocks[0].is_swallowed());

        let spans = parsed.highlight_spans();
        assert!(has_span(html, &spans, "healthy", HighlightKind::Function));
        assert!(has_span(html, &spans, "#ff00ff", HighlightKind::String));
    }
}

#[cfg(all(feature = "lang-html", feature = "lang-json"))]
#[test]
fn html_script_importmap_and_json_ld_dispatch_to_json_pack() {
    use std::path::Path;

    use diffvet_langs::{
        DiffEquivalenceOptions, HighlightKind, HunkAstKind, HunkLineSpan, LanguageRegistry,
    };

    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    let before = "<html><script type=\"importmap\">{\"imports\": {\"a\": \"/a.js\", \"b\": \"/b.js\"}}</script></html>\n";
    let reordered = "<html><script type=\"importmap\">{\"imports\": {\"b\": \"/b.js\", \"a\": \"/a.js\"}}</script></html>\n";

    let p_before = registry
        .parse_for_path(Path::new("index.html"), before)
        .unwrap()
        .unwrap();
    let p_reordered = registry
        .parse_for_path(Path::new("index.html"), reordered)
        .unwrap()
        .unwrap();

    let sections = p_before.embedded_sections();
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0].language_id, "json");

    let spans = p_before.highlight_spans();
    assert!(
        spans
            .iter()
            .any(|s| { s.kind == HighlightKind::String && s.slice(before) == Some("\"/a.js\"") })
    );

    assert_eq!(
        p_before.classify_hunks_against_with_options(
            &p_reordered,
            &[HunkLineSpan::from_counts(1, 1, 1, 1)],
            DiffEquivalenceOptions {
                ignore_structured_data_key_order: true,
            },
        ),
        vec![HunkAstKind::FormattingOnly]
    );
}

#[cfg(all(
    feature = "lang-html",
    feature = "lang-csharp",
    feature = "lang-typescript",
    feature = "lang-css"
))]
#[test]
fn cshtml_combines_razor_statement_blocks_code_blocks_script_and_style() {
    use std::path::Path;

    use diffvet_langs::{HighlightKind, LanguageRegistry};

    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    let cshtml = concat!(
        "@{\n",
        "    var title = \"Dashboard\";\n",
        "}\n",
        "<style>@media (min-width: 768px) { .hdr { color: #00aa00; } }</style>\n",
        "<h1 class=\"hdr\">@title</h1>\n",
        "<script type=\"module\">export const ready = true;</script>\n",
    );

    let parsed = registry
        .parse_for_path(Path::new("Views/Index.cshtml"), cshtml)
        .unwrap()
        .unwrap();
    assert!(!parsed.has_syntax_errors());

    let ids: Vec<&str> = parsed
        .embedded_sections()
        .into_iter()
        .map(|s| s.language_id)
        .collect();
    assert_eq!(ids, vec!["csharp", "css", "typescript"]);

    let spans = parsed.highlight_spans();
    let has = |needle: &str, kind: HighlightKind| {
        spans
            .iter()
            .any(|s| s.kind == kind && s.slice(cshtml) == Some(needle))
    };
    assert!(has("\"Dashboard\"", HighlightKind::String));
    assert!(has("@media", HighlightKind::Keyword));
    assert!(has("#00aa00", HighlightKind::String));
    assert!(has("export", HighlightKind::Keyword));
    assert!(has("true", HighlightKind::Number));
}

#[cfg(all(feature = "lang-html", feature = "lang-typescript"))]
mod custom_sub_language_tests {
    use std::path::Path;

    use diffvet_langs::{
        HighlightKind, Language, LanguageRegistry, LanguageSupport, LanguageTier, QueryPack,
        SubLanguageSpec,
    };

    #[derive(Debug)]
    struct PlainCustomHtml;

    impl LanguageSupport for PlainCustomHtml {
        fn id(&self) -> &'static str {
            "plain_custom_html"
        }
        fn display_name(&self) -> &'static str {
            "Plain Custom HTML"
        }
        fn tier(&self) -> LanguageTier {
            LanguageTier::StructuredData
        }
        fn extensions(&self) -> &'static [&'static str] {
            &["phtml"]
        }
        fn language(&self) -> Language {
            diffvet_langs::packs::html::HtmlLanguage.language()
        }
        fn queries(&self) -> QueryPack {
            diffvet_langs::packs::html::HtmlLanguage.queries()
        }
    }

    #[derive(Debug)]
    struct EmbeddedCustomTemplate;

    const CUSTOM_SUBS: &[SubLanguageSpec] = &[SubLanguageSpec::html_script()];

    impl LanguageSupport for EmbeddedCustomTemplate {
        fn id(&self) -> &'static str {
            "custom_tpl"
        }
        fn display_name(&self) -> &'static str {
            "Custom Template"
        }
        fn tier(&self) -> LanguageTier {
            LanguageTier::StructuredData
        }
        fn extensions(&self) -> &'static [&'static str] {
            &["ctpl"]
        }
        fn language(&self) -> Language {
            diffvet_langs::packs::html::HtmlLanguage.language()
        }
        fn queries(&self) -> QueryPack {
            diffvet_langs::packs::html::HtmlLanguage.queries()
        }
        fn sub_languages(&self) -> &'static [SubLanguageSpec] {
            CUSTOM_SUBS
        }
    }

    #[test]
    fn custom_language_support_defaults_to_empty_and_can_declare_sub_languages() {
        let mut registry = LanguageRegistry::new();
        registry
            .register(Box::new(
                diffvet_langs::packs::typescript::TypeScriptLanguage,
            ))
            .unwrap();
        registry.register(Box::new(PlainCustomHtml)).unwrap();
        registry.register(Box::new(EmbeddedCustomTemplate)).unwrap();

        let src = "<script>const magic = 7;</script>\n";

        assert_eq!(PlainCustomHtml.sub_languages(), []);
        let plain = registry
            .parse_for_path(Path::new("a.phtml"), src)
            .unwrap()
            .unwrap();
        assert_eq!(plain.embedded_sections(), Vec::new());

        let custom = registry
            .parse_for_path(Path::new("a.ctpl"), src)
            .unwrap()
            .unwrap();
        assert_eq!(custom.embedded_sections().len(), 1);
        assert!(
            custom
                .highlight_spans()
                .iter()
                .any(|s| { s.kind == HighlightKind::Number && s.slice(src) == Some("7") })
        );
    }
}

#[cfg(all(feature = "lang-html", feature = "lang-csharp"))]
mod razor_csharp_tests {
    use std::path::Path;

    use diffvet_langs::{
        AstAnalysisOptions, HighlightKind, HunkAstKind, HunkLineSpan, LanguageRegistry,
    };

    const RAZOR_COUNTER_FIXTURE: &str = concat!(
        "@page \"/counter\"\n",
        "@using System.Collections.Generic\n",
        "@inject ILogger<Counter> Logger\n",
        "@* Counter component *@\n",
        "\n",
        "<div class=\"counter\">\n",
        "    <h1>Counter</h1>\n",
        "    <button @onclick=\"IncrementCount\">Click</button>\n",
        "</div>\n",
        "\n",
        "@code {\n",
        "    private int currentCount = 0;\n",
        "\n",
        "    public void IncrementCount()\n",
        "    {\n",
        "        try\n",
        "        {\n",
        "            if (currentCount < 100)\n",
        "            {\n",
        "                currentCount++;\n",
        "            }\n",
        "        }\n",
        "        catch (Exception)\n",
        "        {\n",
        "        }\n",
        "    }\n",
        "}\n",
        "\n",
        "@functions {\n",
        "    public string FormatValue(int value)\n",
        "    {\n",
        "        return $\"Count: {value}\";\n",
        "    }\n",
        "}\n",
    );

    #[test]
    fn razor_and_cshtml_parse_code_functions_directives_and_run_tier2_csharp_analysis() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let razor = RAZOR_COUNTER_FIXTURE;

        for path in ["Pages/Counter.razor", "Views/Counter.cshtml"] {
            let parsed = registry
                .parse_for_path(Path::new(path), razor)
                .expect("parse razor")
                .expect("razor supported");
            assert_eq!(parsed.language_id(), "razor");
            assert!(
                !parsed.has_syntax_errors(),
                "Razor host HTML must not choke on C# generics (`ILogger<Counter>`) or `<` comparisons"
            );

            let sections = parsed.embedded_sections();
            assert_eq!(sections.len(), 2, "expected @code and @functions C# blocks");
            assert!(
                sections
                    .iter()
                    .all(|s| s.language_id == "csharp" && !s.has_syntax_errors)
            );

            let spans = parsed.highlight_spans();
            let has = |needle: &str, kind: HighlightKind| {
                spans
                    .iter()
                    .any(|s| s.kind == kind && s.slice(razor) == Some(needle))
            };
            assert!(has("@page", HighlightKind::Keyword));
            assert!(has("\"/counter\"", HighlightKind::String));
            assert!(has("@using", HighlightKind::Keyword));
            assert!(has("@* Counter component *@", HighlightKind::Comment));
            assert!(has("div", HighlightKind::Type));
            assert!(has("@code", HighlightKind::Keyword));
            assert!(has("private", HighlightKind::Keyword));
            assert!(has("IncrementCount", HighlightKind::Function));
            assert!(has("100", HighlightKind::Number));
            assert!(has("FormatValue", HighlightKind::Function));

            let line_map = parsed.highlight_line_ranges(&[(12, 12), (14, 14), (30, 30)]);
            let line14 = line_map.get(&14).expect("line 14 highlights");
            let line14_raw = razor.lines().nth(13).unwrap();
            assert!(line14.iter().any(|s| {
                s.kind == HighlightKind::Function
                    && line14_raw.get(s.start_byte..s.end_byte) == Some("IncrementCount")
            }));

            let enc = parsed
                .enclosing_symbols(20)
                .into_iter()
                .filter_map(|s| s.name)
                .collect::<Vec<_>>();
            assert!(enc.contains(&"IncrementCount".to_owned()));
            assert!(!enc.iter().any(|name| name.contains("DiffvetRazorCode")));

            let analysis = parsed.analyze(AstAnalysisOptions::default());
            assert_eq!(analysis.catch_blocks.len(), 1);
            assert!(analysis.catch_blocks[0].is_swallowed());
            assert_eq!(analysis.catch_blocks[0].span.start_line, 23);
            assert!(
                analysis
                    .function_metrics
                    .iter()
                    .any(|f| f.name.as_deref() == Some("IncrementCount"))
            );
            assert!(
                analysis
                    .function_metrics
                    .iter()
                    .any(|f| f.name.as_deref() == Some("FormatValue"))
            );
        }
    }

    #[test]
    fn razor_ast_equivalence_distinguishes_csharp_formatting_from_semantic_edits() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let razor = RAZOR_COUNTER_FIXTURE;
        let razor_formatted = razor.replace(
            "            if (currentCount < 100)\n            {\n                currentCount++;\n            }",
            "            if (currentCount < 100)\n                currentCount++;",
        );
        let razor_semantic = razor.replace("currentCount < 100", "currentCount < 200");

        let p_before = registry
            .parse_for_path(Path::new("Pages/Counter.razor"), razor)
            .unwrap()
            .unwrap();
        let p_fmt = registry
            .parse_for_path(Path::new("Pages/Counter.razor"), &razor_formatted)
            .unwrap()
            .unwrap();
        let p_sem = registry
            .parse_for_path(Path::new("Pages/Counter.razor"), &razor_semantic)
            .unwrap()
            .unwrap();

        assert_eq!(
            p_before.classify_hunks_against(&p_fmt, &[HunkLineSpan::from_counts(18, 4, 18, 2)]),
            vec![HunkAstKind::FormattingOnly]
        );
        assert_eq!(
            p_before.classify_hunks_against(&p_sem, &[HunkLineSpan::from_counts(18, 1, 18, 1)]),
            vec![HunkAstKind::SemanticChange]
        );
    }

    #[test]
    fn razor_interpolated_strings_with_nested_quotes_and_braces_balance_accurately() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let razor = concat!(
            "<p>Top</p>\n",
            "@code {\n",
            "    public string Describe(bool ok) => $\"Status: {(ok ? \"yes}\" : \"no{\")}\";\n",
            "    public string Verbatim(string name) => $@\"Hi {name ?? \"guest\"}\"\"!\";\n",
            "    public string Raw(int n) => $$\"\"\"{\"val\": {{n}}}\"\"\";\n",
            "    public void After() { }\n",
            "}\n",
            "<footer>Done</footer>\n",
        );

        let parsed = registry
            .parse_for_path(Path::new("Pages/Interp.razor"), razor)
            .expect("parse razor")
            .expect("razor supported");
        assert!(!parsed.has_syntax_errors());

        let sections = parsed.embedded_sections();
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].language_id, "csharp");
        assert!(!sections[0].has_syntax_errors);

        // Ensure `After` inside `@code` was parsed and `<footer>` after `@code` stayed HTML.
        let fns: Vec<Option<String>> = parsed
            .function_metrics()
            .into_iter()
            .map(|m| m.name)
            .collect();
        assert!(fns.contains(&Some("Describe".to_owned())));
        assert!(fns.contains(&Some("After".to_owned())));

        let spans = parsed.highlight_spans();
        assert!(
            spans
                .iter()
                .any(|s| { s.kind == HighlightKind::Type && s.slice(razor) == Some("footer") })
        );
    }

    #[test]
    fn razor_member_block_consistent_wrapping_tracks_visibility_and_multi_hunk_isolation() {
        use diffvet_langs::VisibilityLevel;

        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let before = concat!(
            "<div>Header</div>\n",
            "@code {\n",
            "    void Helper(bool ok)\n",
            "    {\n",
            "        if (ok)\n",
            "        {\n",
            "            Run();\n",
            "        }\n",
            "    }\n",
            "}\n",
            "<footer>Old Footer</footer>\n",
        );
        // Hunk 1 (lines 5-8 -> 5-6): formatting-only optional brace removal inside `@code`.
        // Hunk 2 (line 11 -> 9): semantic text edit in HTML footer after `@code`.
        let after_multi = concat!(
            "<div>Header</div>\n",
            "@code {\n",
            "    void Helper(bool ok)\n",
            "    {\n",
            "        if (ok)\n",
            "            Run();\n",
            "    }\n",
            "}\n",
            "<footer>New Footer</footer>\n",
        );
        let after_public = before.replace(
            "    void Helper(bool ok)",
            "    public void Helper(bool ok)",
        );

        let p_before = registry
            .parse_for_path(Path::new("Pages/Multi.razor"), before)
            .unwrap()
            .unwrap();
        let p_multi = registry
            .parse_for_path(Path::new("Pages/Multi.razor"), after_multi)
            .unwrap()
            .unwrap();
        let p_public = registry
            .parse_for_path(Path::new("Pages/Multi.razor"), &after_public)
            .unwrap()
            .unwrap();

        // Multi-hunk isolation: formatting hunk inside `@code` is NOT polluted by semantic HTML hunk.
        assert_eq!(
            p_before.classify_hunks_against(
                &p_multi,
                &[
                    HunkLineSpan::from_counts(5, 4, 5, 2),
                    HunkLineSpan::from_counts(11, 1, 9, 1),
                ],
            ),
            vec![HunkAstKind::FormattingOnly, HunkAstKind::SemanticChange]
        );

        // Modifier-less `void Helper` is consistently wrapped as a Private class member, and adding
        // `public` widens visibility cleanly to Public.
        let before_vis = p_before
            .symbol_visibilities()
            .into_iter()
            .find(|v| v.name == "Helper")
            .expect("before Helper visibility");
        let after_vis = p_public
            .symbol_visibilities()
            .into_iter()
            .find(|v| v.name == "Helper")
            .expect("after Helper visibility");
        assert_eq!(before_vis.visibility, VisibilityLevel::Private);
        assert_eq!(after_vis.visibility, VisibilityLevel::Public);
    }
}

#[cfg(all(
    feature = "lang-html",
    feature = "lang-rust",
    feature = "lang-typescript",
    feature = "lang-python"
))]
mod markdown_fenced_tests {
    use std::path::Path;

    use diffvet_langs::{
        AstAnalysisOptions, HighlightKind, HunkAstKind, HunkLineSpan, LanguageRegistry,
    };

    const MARKDOWN_SAMPLE: &str = concat!(
        "# API Guide — 日本語 🚀\n",
        "\n",
        "Use `cargo test` to verify.\n",
        "\n",
        "```rust\n",
        "pub fn add(a: i32, b: i32) -> i32 {\n",
        "    a + b\n",
        "}\n",
        "```\n",
        "\n",
        "~~~ts title=\"example.ts\"\n",
        "try { run(); } catch (e) {}\n",
        "~~~\n",
        "\n",
        "```python\n",
        "def greet(name: str) -> str:\n",
        "    return \"hi \" + name\n",
        "```\n",
        "\n",
        "```nonexistent_lang\n",
        "opaque content\n",
        "```\n",
    );

    #[test]
    fn markdown_dispatches_fenced_blocks_and_highlights_without_doc_smell_noise() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let md = MARKDOWN_SAMPLE;

        for path in ["docs/README.md", "docs/guide.markdown"] {
            let parsed = registry
                .parse_for_path(Path::new(path), md)
                .expect("parse md")
                .expect("markdown supported");
            assert_eq!(parsed.language_id(), "markdown");
            assert!(!parsed.has_syntax_errors());

            let sections = parsed.embedded_sections();
            assert_eq!(sections.len(), 3);
            assert_eq!(sections[0].language_id, "rust");
            assert_eq!(sections[1].language_id, "typescript");
            assert_eq!(sections[2].language_id, "python");

            let spans = parsed.highlight_spans();
            let has = |needle: &str, kind: HighlightKind| {
                spans
                    .iter()
                    .any(|s| s.kind == kind && s.slice(md) == Some(needle))
            };
            assert!(has("#", HighlightKind::Keyword));
            assert!(has("API Guide — 日本語 🚀", HighlightKind::Type));
            assert!(has("`cargo test`", HighlightKind::String));
            assert!(has("```", HighlightKind::Operator));
            assert!(has("rust", HighlightKind::Keyword));
            assert!(has("pub", HighlightKind::Keyword));
            assert!(has("add", HighlightKind::Function));
            assert!(has("try", HighlightKind::Keyword));
            assert!(has("catch", HighlightKind::Keyword));
            assert!(has("def", HighlightKind::Keyword));
            assert!(has("greet", HighlightKind::Function));
            assert!(has("\"hi \"", HighlightKind::String));

            let analysis = parsed.analyze(AstAnalysisOptions::default());
            assert_eq!(analysis.catch_blocks, Vec::new());
            assert_eq!(analysis.function_metrics, Vec::new());
        }
    }

    #[test]
    fn markdown_fenced_blocks_distinguish_formatting_from_semantic_and_unknown_edits() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let md = MARKDOWN_SAMPLE;
        let md_fmt = md.replace(
            "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}",
            "pub fn add(\n    a: i32,\n    b: i32,\n) -> i32 {\n    a + b\n}",
        );
        let md_sem = md.replace("a + b", "a - b");
        let md_unknown_edit = md.replace("opaque content", "changed opaque content");

        let p_before = registry
            .parse_for_path(Path::new("README.md"), md)
            .unwrap()
            .unwrap();
        let p_fmt = registry
            .parse_for_path(Path::new("README.md"), &md_fmt)
            .unwrap()
            .unwrap();
        let p_sem = registry
            .parse_for_path(Path::new("README.md"), &md_sem)
            .unwrap()
            .unwrap();
        let p_unknown = registry
            .parse_for_path(Path::new("README.md"), &md_unknown_edit)
            .unwrap()
            .unwrap();

        assert_eq!(
            p_before.classify_hunks_against(&p_fmt, &[HunkLineSpan::from_counts(6, 3, 6, 5)]),
            vec![HunkAstKind::FormattingOnly]
        );
        assert_eq!(
            p_before.classify_hunks_against(&p_sem, &[HunkLineSpan::from_counts(7, 1, 7, 1)]),
            vec![HunkAstKind::SemanticChange]
        );
        assert_eq!(
            p_before.classify_hunks_against(&p_unknown, &[HunkLineSpan::from_counts(21, 1, 21, 1)]),
            vec![HunkAstKind::SemanticChange]
        );
    }

    #[test]
    fn markdown_with_nested_html_and_script_respects_bounded_depth() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let md = "```html\n<script>const nestedVal = 99;</script>\n```\n";
        let parsed = registry
            .parse_for_path(Path::new("demo.md"), md)
            .unwrap()
            .unwrap();
        let sections = parsed.embedded_sections();
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].language_id, "html");
        assert_eq!(sections[1].language_id, "typescript");

        let spans = parsed.highlight_spans();
        assert!(
            spans
                .iter()
                .any(|s| { s.kind == HighlightKind::Keyword && s.slice(md) == Some("const") })
        );
        assert!(
            spans
                .iter()
                .any(|s| { s.kind == HighlightKind::Number && s.slice(md) == Some("99") })
        );
    }
}
