//! Conformance, `LanguageTier`, and shebang/content-sniffing integration tests for `diffvet-langs`.

#[macro_use]
mod common;

use diffvet_langs::extract_shebang_interpreter;

#[test]
fn extracts_shebang_interpreters_across_common_forms() {
    assert_eq!(
        extract_shebang_interpreter("#!/usr/bin/python3\nprint('hi')\n"),
        Some("python3")
    );
    assert_eq!(
        extract_shebang_interpreter("#!/usr/bin/env python3\nprint('hi')\n"),
        Some("python3")
    );
    assert_eq!(
        extract_shebang_interpreter("#!/usr/bin/env -S python3.12 -u\nprint('hi')\n"),
        Some("python3.12")
    );
    assert_eq!(
        extract_shebang_interpreter(
            "#!/usr/bin/env -S NODE_ENV=production node --no-warnings\nconsole.log(1)\n"
        ),
        Some("node")
    );
    assert_eq!(
        extract_shebang_interpreter("#!/usr/bin/env -u FOO -C /tmp deno run\n"),
        Some("deno")
    );
    assert_eq!(
        extract_shebang_interpreter("\u{feff}#! /usr/local/bin/tsx\r\nconst x = 1;\r\n"),
        Some("tsx")
    );
    assert_eq!(
        extract_shebang_interpreter("#!/c/Python311/python.exe\n"),
        Some("python.exe")
    );
    assert_eq!(
        extract_shebang_interpreter("#!/usr/bin/env -S \"python3 -u\"\n"),
        Some("python3")
    );
    assert_eq!(
        extract_shebang_interpreter("#!/usr/bin/env -S 'node --no-warnings'\n"),
        Some("node")
    );
    assert_eq!(
        extract_shebang_interpreter("#!/usr/bin/env -Spython3 -u\n"),
        Some("python3")
    );
    assert_eq!(
        extract_shebang_interpreter("#!/usr/bin/env --split-string=\"python3 -u\"\n"),
        Some("python3")
    );
    assert_eq!(
        extract_shebang_interpreter("#!/usr/bin/env -- python3\n"),
        Some("python3")
    );

    // Negative cases
    assert_eq!(extract_shebang_interpreter(""), None);
    assert_eq!(extract_shebang_interpreter("# plain comment\n"), None);
    assert_eq!(extract_shebang_interpreter("#!\n"), None);
    assert_eq!(extract_shebang_interpreter("#!/usr/bin/env\n"), None);
    assert_eq!(extract_shebang_interpreter("#!/usr/bin/env -S\n"), None);
    assert_eq!(extract_shebang_interpreter("#!/\n"), None);
}

#[cfg(feature = "lang-python")]
mod python_conformance {
    use std::path::Path;

    use diffvet_langs::{CaptureKind, HighlightKind, LanguageRegistry};

    use crate::common::ProgrammingPackConformance;

    programming_pack_conformance_test!(
        python_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "python",
            sample_path: "app/service.py",
            sample_source: r#"import logging

# Compute total
class Service:
    def compute(self, x: int) -> int:
        try:
            logging.info("start")
            return x + 1
        except Exception:
            return 0

def test_compute():
    assert Service().compute(1) == 2
"#,
            expected_captures: &[
                CaptureKind::CatchBlock,
                CaptureKind::TestFn,
                CaptureKind::Assertion,
                CaptureKind::LogCall,
                CaptureKind::FunctionDef,
            ],
            symbol_line: 7,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "def add(a, b):\n    return a + b\n",
            format_after: "def add(\n    a,\n    b,\n):\n    return a + b\n",
            semantic_after: "def add(a, b):\n    return a - b\n",
        }
    );

    #[test]
    fn sniffs_extensionless_python_scripts_including_versioned_shebangs() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let scripts = [
            "#!/usr/bin/env python3\ndef run():\n    return 1\n",
            "#!/usr/bin/python3.12\ndef run():\n    return 1\n",
            "#!/usr/bin/env -S PYTHONUNBUFFERED=1 python -u\ndef run():\n    return 1\n",
            "#!/c/Python311/python.exe\ndef run():\n    return 1\n",
        ];

        for src in scripts {
            let path = Path::new("bin/deploy");
            let pack = registry
                .for_path_and_content(path, src)
                .expect("shebang should match python");
            assert_eq!(pack.id(), "python");

            let parsed = registry
                .parse_for_path(path, src)
                .expect("parse should succeed")
                .expect("extensionless python script should resolve");
            assert_eq!(parsed.language_id(), "python");
            assert!(!parsed.has_syntax_errors());
            assert!(
                parsed
                    .enclosing_function(3)
                    .is_some_and(|sym| sym.name.as_deref() == Some("run"))
            );
            assert!(
                !parsed.highlight_spans().is_empty(),
                "expected non-empty syntax highlight spans for shebang script"
            );
        }
    }
}

#[cfg(feature = "lang-typescript")]
mod typescript_conformance {
    use std::path::Path;

    use diffvet_langs::{CaptureKind, HighlightKind, LanguageRegistry};

    use crate::common::ProgrammingPackConformance;

    programming_pack_conformance_test!(
        typescript_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "typescript",
            sample_path: "src/service.ts",
            sample_source: r#"// Service logic
export function compute(x: number): number {
    try {
        console.info("start");
        return x + 1;
    } catch (err) {
        return 0;
    }
}

test("computes value", () => {
    expect(compute(1)).toBe(2);
});
"#,
            expected_captures: &[
                CaptureKind::CatchBlock,
                CaptureKind::TestFn,
                CaptureKind::Assertion,
                CaptureKind::LogCall,
                CaptureKind::Visibility,
                CaptureKind::FunctionDef,
            ],
            symbol_line: 4,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "export function add(a: number, b: number): number { return a + b; }\n",
            format_after: "export function add(\n  a: number,\n  b: number,\n): number {\n  return a + b;\n}\n",
            semantic_after: "export function add(a: number, b: number): number { return a - b; }\n",
        }
    );

    #[test]
    fn sniffs_extensionless_node_and_deno_scripts() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        for shebang in [
            "#!/usr/bin/env node",
            "#!/usr/bin/env -S NODE_ENV=test deno",
            "#!/usr/bin/env bun",
            "#!/usr/bin/env tsx",
        ] {
            let src = format!("{shebang}\nfunction greet(name) {{\n  return \"hi \" + name;\n}}\n");
            let path = Path::new("bin/cli-tool");
            let pack = registry
                .for_path_and_content(path, &src)
                .expect("shebang should match typescript pack");
            assert_eq!(pack.id(), "typescript");

            let parsed = registry
                .parse_for_path(path, &src)
                .expect("parse should succeed")
                .expect("script should resolve");
            assert_eq!(parsed.language_id(), "typescript");
            assert!(!parsed.has_syntax_errors());
            assert!(
                parsed
                    .enclosing_function(3)
                    .is_some_and(|sym| sym.name.as_deref() == Some("greet"))
            );
        }
    }
}

#[cfg(feature = "lang-rust")]
mod rust_conformance {
    use std::path::Path;

    use diffvet_langs::packs::rust::RustLanguage;
    use diffvet_langs::{
        CaptureKind, HighlightKind, LangError, LanguageRegistry, LanguageSupport, LanguageTier,
        QueryPack,
    };

    use crate::common::{
        ProgrammingPackConformance, StructuredDataPackConformance,
        assert_structured_data_pack_conformance,
    };

    programming_pack_conformance_test!(
        rust_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "rust",
            sample_path: "src/service.rs",
            sample_source: r#"// Service logic
#[allow(dead_code)]
pub fn compute(x: i32) -> i32 {
    println!("compute");
    x + 1
}

#[test]
fn tests_compute() {
    assert_eq!(compute(1), 2);
}
"#,
            expected_captures: &[
                CaptureKind::TestFn,
                CaptureKind::Assertion,
                CaptureKind::LogCall,
                CaptureKind::Visibility,
                CaptureKind::FunctionDef,
                CaptureKind::Suppression,
            ],
            symbol_line: 4,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
            format_after: "pub fn add(\n    a: i32,\n    b: i32,\n) -> i32 {\n    a + b\n}\n",
            semantic_after: "pub fn add(a: i32, b: i32) -> i32 { a - b }\n",
        }
    );

    #[derive(Debug)]
    struct SyntheticStructuredDataPack {
        with_symbols: bool,
    }

    impl LanguageSupport for SyntheticStructuredDataPack {
        fn id(&self) -> &'static str {
            if self.with_symbols {
                "structured-with-symbols"
            } else {
                "structured-minimal"
            }
        }

        fn display_name(&self) -> &'static str {
            "Synthetic Structured Data"
        }

        fn tier(&self) -> LanguageTier {
            LanguageTier::StructuredData
        }

        fn extensions(&self) -> &'static [&'static str] {
            if self.with_symbols {
                &["sdata"]
            } else {
                &["smin"]
            }
        }

        fn filenames(&self) -> &'static [&'static str] {
            if self.with_symbols {
                &["Structuredfile"]
            } else {
                &[]
            }
        }

        fn matches_content(&self, first_line: &str, _content: &str) -> bool {
            !self.with_symbols && first_line.starts_with("// MAGIC_STRUCTURED_DATA")
        }

        fn language(&self) -> tree_sitter::Language {
            RustLanguage.language()
        }

        fn queries(&self) -> QueryPack {
            let base = QueryPack::structured_data(
                r#"
                (line_comment) @comment
                (string_literal) @string
                (integer_literal) @number
                "struct" @keyword
                (type_identifier) @type
                "#,
            );
            if self.with_symbols {
                base.with_symbols("(struct_item name: (type_identifier) @symbol.name) @symbol.type")
            } else {
                base
            }
        }
    }

    #[test]
    fn structured_data_packs_compile_without_semantic_queries_and_pass_conformance() {
        let mut registry = LanguageRegistry::new();
        registry
            .register(Box::new(SyntheticStructuredDataPack { with_symbols: true }))
            .expect("structured-data pack with symbols should register without semantic.scm");
        registry
            .register(Box::new(SyntheticStructuredDataPack {
                with_symbols: false,
            }))
            .expect("minimal structured-data pack should register without semantic or symbols");

        let sample = "// Config schema\nstruct AppConfig { port: u16 }\n";
        let format_before = "struct AppConfig { port: u16 }\n";
        let format_after = "struct AppConfig {\n    port: u16,\n}\n";
        let semantic_after = "struct AppConfig { host: u16 }\n";

        assert_structured_data_pack_conformance(
            &registry,
            &StructuredDataPackConformance {
                id: "structured-with-symbols",
                sample_path: "config/app.sdata",
                sample_source: sample,
                expected_highlights: &[
                    HighlightKind::Comment,
                    HighlightKind::Keyword,
                    HighlightKind::Type,
                ],
                expected_symbol: Some((2, "AppConfig")),
                format_before,
                format_after,
                semantic_after,
            },
        );

        assert_structured_data_pack_conformance(
            &registry,
            &StructuredDataPackConformance {
                id: "structured-minimal",
                sample_path: "config/app.smin",
                sample_source: sample,
                expected_highlights: &[
                    HighlightKind::Comment,
                    HighlightKind::Keyword,
                    HighlightKind::Type,
                ],
                expected_symbol: None,
                format_before,
                format_after,
                semantic_after,
            },
        );

        // Content-sniffing hook resolves extensionless files without a shebang.
        let magic_src = "// MAGIC_STRUCTURED_DATA\nstruct Magic { id: u32 }\n";
        let sniffed = registry
            .for_path_and_content(Path::new("config/MagicNoExt"), magic_src)
            .expect("matches_content hook should resolve");
        assert_eq!(sniffed.id(), "structured-minimal");
    }

    #[test]
    fn programming_pack_missing_semantic_or_symbols_query_is_rejected() {
        #[derive(Debug)]
        struct MissingSemanticPack;

        impl LanguageSupport for MissingSemanticPack {
            fn id(&self) -> &'static str {
                "missing-semantic"
            }

            fn display_name(&self) -> &'static str {
                "Missing Semantic"
            }

            fn extensions(&self) -> &'static [&'static str] {
                &["msem"]
            }

            fn language(&self) -> tree_sitter::Language {
                RustLanguage.language()
            }

            fn queries(&self) -> QueryPack {
                QueryPack::empty().with_symbols("")
            }
        }

        #[derive(Debug)]
        struct MissingSymbolsPack;

        impl LanguageSupport for MissingSymbolsPack {
            fn id(&self) -> &'static str {
                "missing-symbols"
            }

            fn display_name(&self) -> &'static str {
                "Missing Symbols"
            }

            fn extensions(&self) -> &'static [&'static str] {
                &["msym"]
            }

            fn language(&self) -> tree_sitter::Language {
                RustLanguage.language()
            }

            fn queries(&self) -> QueryPack {
                QueryPack::empty().with_semantic("")
            }
        }

        let mut registry = LanguageRegistry::new();
        let semantic_err = registry
            .register(Box::new(MissingSemanticPack))
            .unwrap_err();
        assert!(matches!(
            semantic_err,
            LangError::MissingQuery {
                language_id: "missing-semantic",
                query_name: "semantic",
            }
        ));

        let symbols_err = registry.register(Box::new(MissingSymbolsPack)).unwrap_err();
        assert!(matches!(
            symbols_err,
            LangError::MissingQuery {
                language_id: "missing-symbols",
                query_name: "symbols",
            }
        ));
    }

    #[cfg(feature = "lang-python")]
    #[test]
    fn extension_match_takes_precedence_over_shebang_sniffing() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        // A `.rs` file with a python shebang in a comment/header must still resolve to Rust.
        let src = "#!/usr/bin/env python3\nfn main() {}\n";
        let pack = registry
            .for_path_and_content(Path::new("src/main.rs"), src)
            .expect("path should resolve");
        assert_eq!(pack.id(), "rust");
    }
}

#[cfg(feature = "lang-csharp")]
mod csharp_conformance {
    use diffvet_langs::{CaptureKind, HighlightKind};

    use crate::common::ProgrammingPackConformance;

    programming_pack_conformance_test!(
        csharp_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "csharp",
            sample_path: "src/Service.cs",
            sample_source: r#"using System;
// Service logic
public class Service
{
    public int Compute(int x)
    {
        try
        {
            Console.WriteLine("start");
            return x + 1;
        }
        catch (Exception)
        {
            return 0;
        }
    }
}
"#,
            expected_captures: &[
                CaptureKind::CatchBlock,
                CaptureKind::LogCall,
                CaptureKind::Visibility,
                CaptureKind::FunctionDef,
            ],
            symbol_line: 9,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "public class C { public int Add(int a, int b) { return a + b; } }\n",
            format_after: "public class C\n{\n    public int Add(\n        int a,\n        int b)\n    {\n        return a + b;\n    }\n}\n",
            semantic_after: "public class C { public int Add(int a, int b) { return a - b; } }\n",
        }
    );
}

#[cfg(feature = "lang-go")]
mod go_conformance {
    use diffvet_langs::{CaptureKind, HighlightKind};

    use crate::common::ProgrammingPackConformance;

    programming_pack_conformance_test!(
        go_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "go",
            sample_path: "pkg/service.go",
            sample_source: r#"package svc

import "fmt"

// Compute adds one.
func Compute(x int) int {
	fmt.Println("start")
	return x + 1
}

func TestCompute(t *testing.T) {
	if Compute(1) != 2 {
		t.Fatalf("unexpected")
	}
}
"#,
            expected_captures: &[
                CaptureKind::TestFn,
                CaptureKind::Assertion,
                CaptureKind::LogCall,
                CaptureKind::FunctionDef,
            ],
            symbol_line: 7,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "package p\nfunc Add(a int, b int) int { return a + b }\n",
            format_after: "package p\n\nfunc Add(\n\ta int,\n\tb int,\n) int {\n\treturn a + b\n}\n",
            semantic_after: "package p\nfunc Add(a int, b int) int { return a - b }\n",
        }
    );
}

#[cfg(feature = "lang-bash")]
mod bash_conformance {
    use std::path::Path;

    use diffvet_langs::{CaptureKind, HighlightKind, LanguageRegistry};

    use crate::common::ProgrammingPackConformance;

    programming_pack_conformance_test!(
        bash_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "bash",
            sample_path: "scripts/deploy.sh",
            sample_source: r#"#!/usr/bin/env bash
# Deploy helper
export APP_ENV="prod"

deploy_service() {
  # shellcheck disable=SC2086
  echo "starting $1" >&2
  local retries=3
  if [[ "$retries" -gt 0 ]]; then
    run_cmd || true
  fi
}

test_deploy_service() {
  assert_equal "prod" "$APP_ENV"
}
"#,
            expected_captures: &[
                CaptureKind::CatchBlock,
                CaptureKind::TestFn,
                CaptureKind::Assertion,
                CaptureKind::LogCall,
                CaptureKind::Visibility,
                CaptureKind::FunctionDef,
                CaptureKind::Suppression,
            ],
            symbol_line: 7,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "deploy() {\n  echo \"ok\" && return 0\n}\n",
            format_after: "deploy() {\n    echo   \"ok\" &&\n        return   0\n}\n",
            semantic_after: "deploy() {\n  echo \"fail\" && return 1\n}\n",
        }
    );

    #[test]
    fn sniffs_extensionless_shell_scripts_for_sh_bash_and_zsh() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let path = Path::new("bin/release-tool");
        for shebang in [
            "#!/bin/sh",
            "#!/usr/bin/env bash",
            "#!/usr/bin/env -S zsh -e",
        ] {
            let src = format!("{shebang}\nrun_job() {{\n  echo \"hi\"\n}}\n");
            let parsed = registry
                .parse_for_path(path, &src)
                .expect("parse should succeed")
                .expect("shell shebang should resolve");
            assert_eq!(parsed.language_id(), "bash");
            assert!(!parsed.has_syntax_errors());
            assert_eq!(
                parsed
                    .enclosing_function(3)
                    .and_then(|sym| sym.name.as_deref().map(str::to_owned)),
                Some("run_job".to_owned())
            );
        }
    }
}

#[cfg(feature = "lang-json")]
mod json_conformance {
    use diffvet_langs::{HighlightKind, LanguageRegistry};

    use crate::common::StructuredDataPackConformance;

    structured_data_pack_conformance_test!(
        json_pack_meets_conformance,
        LanguageRegistry::shared_defaults().expect("default registry"),
        StructuredDataPackConformance {
            id: "json",
            sample_path: "config/settings.jsonc",
            sample_source: r#"{
  // App settings
  "service": {
    "name": "diffvet",
    "port": 8080,
    "enabled": true,
    "extra": null
  }
}
"#,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::String,
                HighlightKind::Number,
            ],
            expected_symbol: Some((4, "service")),
            format_before: r#"{"service":{"name":"diffvet","port":8080,"tags":["a","b"]}}"#,
            format_after: "{\n  \"service\": {\n    \"name\": \"diffvet\",\n    \"port\": 8080,\n    \"tags\": [\n      \"a\",\n      \"b\"\n    ]\n  }\n}\n",
            semantic_after: r#"{"service":{"name":"diffvet","port":9090,"tags":["a","b"]}}"#,
        }
    );
}

#[cfg(feature = "lang-yaml")]
mod yaml_conformance {
    use diffvet_langs::{HighlightKind, LanguageRegistry};

    use crate::common::StructuredDataPackConformance;

    structured_data_pack_conformance_test!(
        yaml_pack_meets_conformance,
        LanguageRegistry::shared_defaults().expect("default registry"),
        StructuredDataPackConformance {
            id: "yaml",
            sample_path: ".github/workflows/ci.yml",
            sample_source: r#"---
# CI workflow
defaults: &base
  retries: 3
  enabled: true
jobs:
  build:
    name: "Build workspace"
    config: *base
"#,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            expected_symbol: Some((8, "build")),
            format_before: "jobs:\n  build:\n    name: \"Build\"\n    retries: 3\n",
            format_after: "jobs:\n    build:\n        name:   \"Build\"\n        retries:   3\n",
            semantic_after: "jobs:\n  build:\n    name: \"Test\"\n    retries: 3\n",
        }
    );
}

#[cfg(feature = "lang-toml")]
mod toml_conformance {
    use diffvet_langs::{HighlightKind, LanguageRegistry};

    use crate::common::StructuredDataPackConformance;

    structured_data_pack_conformance_test!(
        toml_pack_meets_conformance,
        LanguageRegistry::shared_defaults().expect("default registry"),
        StructuredDataPackConformance {
            id: "toml",
            sample_path: "Cargo.toml",
            sample_source: r#"# Package metadata
[package]
name = "diffvet"
edition = "2024"
publish = true
workers = 4
"#,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            expected_symbol: Some((4, "package")),
            format_before: "[package]\nname=\"diffvet\"\ntags=[\"a\",\"b\"]\n",
            format_after: "[package]\nname = \"diffvet\"\ntags = [\n  \"a\",\n  \"b\",\n]\n",
            semantic_after: "[package]\nname=\"other\"\ntags=[\"a\",\"b\"]\n",
        }
    );
}

#[cfg(feature = "lang-hcl")]
mod hcl_conformance {
    use diffvet_langs::{HighlightKind, LanguageRegistry};

    use crate::common::StructuredDataPackConformance;

    structured_data_pack_conformance_test!(
        hcl_pack_meets_conformance,
        LanguageRegistry::shared_defaults().expect("default registry"),
        StructuredDataPackConformance {
            id: "hcl",
            sample_path: "infra/main.tf",
            sample_source: r#"# Storage bucket
resource "aws_s3_bucket" "logs" {
  bucket = lower("APP-LOGS")
  force_destroy = false
  retention_days = 30
}
"#,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Type,
                HighlightKind::Function,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            expected_symbol: Some((4, "resource")),
            format_before: "resource \"aws_s3_bucket\" \"logs\" { bucket = \"app-logs\"\n  tags = { env = \"prod\" } }\n",
            format_after: "resource \"aws_s3_bucket\" \"logs\" {\n  bucket = \"app-logs\"\n  tags = {\n    env = \"prod\"\n  }\n}\n",
            semantic_after: "resource \"aws_s3_bucket\" \"logs\" { bucket = \"other-logs\"\n  tags = { env = \"prod\" } }\n",
        }
    );
}

#[cfg(feature = "lang-sql")]
mod sql_conformance {
    use diffvet_langs::{HighlightKind, LanguageRegistry};

    use crate::common::StructuredDataPackConformance;

    structured_data_pack_conformance_test!(
        sql_pack_meets_conformance,
        LanguageRegistry::shared_defaults().expect("default registry"),
        StructuredDataPackConformance {
            id: "sql",
            sample_path: "migrations/001_init.sql",
            sample_source: r"-- Create orders table
CREATE TABLE orders (
  id BIGINT PRIMARY KEY,
  status VARCHAR(32) NOT NULL DEFAULT 'pending',
  total INTEGER NOT NULL
);

SELECT COUNT(id) FROM orders WHERE total >= 100 AND status != 'cancelled';
",
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Type,
                HighlightKind::Function,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            expected_symbol: Some((4, "orders")),
            format_before: "SELECT id, status FROM orders WHERE total >= 100;\n",
            format_after: "SELECT\n  id,\n  status\nFROM orders\nWHERE\n  total >= 100;\n",
            semantic_after: "SELECT id, status FROM orders WHERE total >= 200;\n",
        }
    );
}

#[cfg(feature = "lang-html")]
mod html_conformance {
    use std::path::Path;

    use diffvet_langs::{HighlightKind, LanguageRegistry};

    use crate::common::StructuredDataPackConformance;

    structured_data_pack_conformance_test!(
        html_pack_meets_conformance,
        LanguageRegistry::shared_defaults().expect("default registry"),
        StructuredDataPackConformance {
            id: "html",
            sample_path: "web/index.html",
            sample_source: r#"<!DOCTYPE html>
<!-- Page shell -->
<html lang="en">
  <body>
    <main class="container">Hello &amp; welcome</main>
  </body>
</html>
"#,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            expected_symbol: Some((5, "main")),
            format_before: "<div class=\"card\"><p id=\"title\">Hello</p></div>\n",
            format_after: "<div\n  class=\"card\"\n>\n  <p id=\"title\">\n    Hello\n  </p>\n</div>\n",
            semantic_after: "<div class=\"card\"><p id=\"title\">Goodbye</p></div>\n",
        }
    );

    #[test]
    fn sniffs_extensionless_html_by_doctype() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let src = "<!DOCTYPE html>\n<html><body>Hi</body></html>\n";
        let pack = registry
            .for_path_and_content(Path::new("templates/landing"), src)
            .expect("doctype should match html");
        assert_eq!(pack.id(), "html");

        // Ensure multi-byte UTF-8 prefix never panics in matches_content.
        let utf8_src = "🎉🚀✨こんにちは\n";
        assert!(
            registry
                .for_path_and_content(Path::new("templates/plain"), utf8_src)
                .is_none()
        );
    }
}

#[cfg(feature = "lang-css")]
mod css_conformance {
    use diffvet_langs::{HighlightKind, LanguageRegistry};

    use crate::common::StructuredDataPackConformance;

    structured_data_pack_conformance_test!(
        css_pack_meets_conformance,
        LanguageRegistry::shared_defaults().expect("default registry"),
        StructuredDataPackConformance {
            id: "css",
            sample_path: "web/styles.css",
            sample_source: r#"/* Card styles */
@media (min-width: 768px) {
  .card > h1:hover {
    color: #ff00aa;
    padding: calc(1rem + 4px);
    font-family: "Inter", sans-serif;
  }
}
"#,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Type,
                HighlightKind::Function,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            expected_symbol: Some((4, ".card > h1:hover")),
            format_before: ".card { color: #fff; padding: 8px; }\n",
            format_after: ".card {\n  color: #fff;\n  padding: 8px;\n}\n",
            semantic_after: ".card { color: #000; padding: 8px; }\n",
        }
    );
}

#[cfg(feature = "lang-java")]
mod java_conformance {
    use diffvet_langs::{CaptureKind, HighlightKind};

    use crate::common::ProgrammingPackConformance;

    programming_pack_conformance_test!(
        java_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "java",
            sample_path: "src/Service.java",
            sample_source: r#"import java.util.List;

// Service logic
public class Service {
    @SuppressWarnings("unchecked")
    public int compute(int x) {
        try {
            System.out.println("start");
            return x + 1;
        } catch (Exception e) {
            return 0;
        }
    }

    @Test
    void computesValue() {
        Assertions.assertEquals(2, compute(1));
    }
}
"#,
            expected_captures: &[
                CaptureKind::CatchBlock,
                CaptureKind::TestFn,
                CaptureKind::Assertion,
                CaptureKind::LogCall,
                CaptureKind::Visibility,
                CaptureKind::FunctionDef,
                CaptureKind::Suppression,
            ],
            symbol_line: 9,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "public class C { public int add(int a, int b) { return a + b; } }\n",
            format_after: "public class C {\n    public int add(\n        int a,\n        int b\n    ) {\n        return a + b;\n    }\n}\n",
            semantic_after: "public class C { public int add(int a, int b) { return a - b; } }\n",
        }
    );
}

#[cfg(feature = "lang-kotlin")]
mod kotlin_conformance {
    use diffvet_langs::{CaptureKind, HighlightKind};

    use crate::common::ProgrammingPackConformance;

    programming_pack_conformance_test!(
        kotlin_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "kotlin",
            sample_path: "src/Service.kt",
            sample_source: r#"import kotlin.test.Test

// Service logic
class Service {
    @Suppress("UNUSED_PARAMETER")
    public fun compute(x: Int): Int {
        try {
            println("start")
            return x + 1
        } catch (e: Exception) {
            return 0
        }
    }

    @Test
    fun computesValue() {
        assertEquals(2, compute(1))
    }
}
"#,
            expected_captures: &[
                CaptureKind::CatchBlock,
                CaptureKind::TestFn,
                CaptureKind::Assertion,
                CaptureKind::LogCall,
                CaptureKind::Visibility,
                CaptureKind::FunctionDef,
                CaptureKind::Suppression,
            ],
            symbol_line: 8,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "class C { fun add(a: Int, b: Int): Int { return a + b } }\n",
            format_after: "class C {\n    fun add(\n        a: Int,\n        b: Int\n    ): Int {\n        return a + b\n    }\n}\n",
            semantic_after: "class C { fun add(a: Int, b: Int): Int { return a - b } }\n",
        }
    );
}

#[cfg(feature = "lang-cpp")]
mod cpp_conformance {
    use std::path::Path;

    use diffvet_langs::{CaptureKind, HighlightKind, LanguageRegistry};

    use crate::common::ProgrammingPackConformance;

    programming_pack_conformance_test!(
        cpp_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "cpp",
            sample_path: "src/service.cpp",
            sample_source: r#"#include <iostream>
#include <stdexcept>

// Service logic
class Service {
public:
    int compute(int x) {
        try {
            // NOLINT(bugprone-branch-clone)
            std::cout << "start" << "\n";
            return x + 1;
        } catch (const std::exception&) {
            return 0;
        }
    }
};

TEST(ServiceTest, ComputesValue) {
    EXPECT_EQ(2, Service().compute(1));
}
"#,
            expected_captures: &[
                CaptureKind::CatchBlock,
                CaptureKind::TestFn,
                CaptureKind::Assertion,
                CaptureKind::LogCall,
                CaptureKind::Visibility,
                CaptureKind::FunctionDef,
                CaptureKind::Suppression,
            ],
            symbol_line: 10,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "int add(int a, int b) { return a + b; }\n",
            format_after: "int add(\n    int a,\n    int b\n) {\n    return a + b;\n}\n",
            semantic_after: "int add(int a, int b) { return a - b; }\n",
        }
    );

    #[test]
    fn c_dialect_parses_captures_symbols_and_highlights_cleanly() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let src = r#"#include <stdio.h>
#include <assert.h>

// Helper function
static int compute(int x) {
    // NOLINT
    printf("val=%d\n", x);
    return x + 1;
}

void test_compute(void) {
    assert(compute(1) == 2);
}
"#;
        let parsed = registry
            .parse_for_path(Path::new("src/service.c"), src)
            .expect("parse succeeds")
            .expect("c resolves to cpp pack");
        assert_eq!(parsed.language_id(), "cpp");
        assert!(!parsed.has_syntax_errors());

        let captures = parsed.semantic_captures();
        for expected in [
            CaptureKind::TestFn,
            CaptureKind::Assertion,
            CaptureKind::LogCall,
            CaptureKind::Visibility,
            CaptureKind::FunctionDef,
            CaptureKind::Suppression,
        ] {
            assert!(
                captures.iter().any(|c| c.kind == expected),
                "C dialect missing capture {expected}"
            );
        }
        assert_eq!(
            parsed
                .enclosing_function(7)
                .and_then(|s| s.name.as_deref().map(str::to_owned)),
            Some("compute".to_owned())
        );
        assert!(
            !parsed.highlight_spans().is_empty(),
            "expected non-empty C highlight spans"
        );
    }
}

#[cfg(feature = "lang-ruby")]
mod ruby_conformance {
    use std::path::Path;

    use diffvet_langs::{CaptureKind, HighlightKind, LanguageRegistry};

    use crate::common::ProgrammingPackConformance;

    programming_pack_conformance_test!(
        ruby_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "ruby",
            sample_path: "app/service.rb",
            sample_source: r#"# Service logic
class Service
  def compute(x)
    # rubocop:disable Metrics/AbcSize
    puts "start"
    x + 1
  rescue StandardError
    0
  end

  private

  def helper
    42
  end
end

it "computes value" do
  expect(Service.new.compute(1)).to eq(2)
end
"#,
            expected_captures: &[
                CaptureKind::CatchBlock,
                CaptureKind::TestFn,
                CaptureKind::Assertion,
                CaptureKind::LogCall,
                CaptureKind::Visibility,
                CaptureKind::FunctionDef,
                CaptureKind::Suppression,
            ],
            symbol_line: 6,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "def add(a, b)\n  a + b\nend\n",
            format_after: "def add(\n  a,\n  b\n)\n  a + b\nend\n",
            semantic_after: "def add(a, b)\n  a - b\nend\n",
        }
    );

    #[test]
    fn sniffs_extensionless_ruby_scripts_and_exact_filenames() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let src = "#!/usr/bin/env ruby\ndef greet(name)\n  puts \"hi #{name}\"\nend\n";
        let parsed = registry
            .parse_for_path(Path::new("bin/release"), src)
            .expect("parse succeeds")
            .expect("ruby shebang resolves");
        assert_eq!(parsed.language_id(), "ruby");
        assert!(!parsed.has_syntax_errors());
        assert_eq!(
            parsed
                .enclosing_function(3)
                .and_then(|s| s.name.as_deref().map(str::to_owned)),
            Some("greet".to_owned())
        );

        for name in ["Gemfile", "Rakefile", "tasks/build.rake"] {
            let pack = registry.for_path(Path::new(name)).expect("matches ruby");
            assert_eq!(pack.id(), "ruby", "{name}");
        }
    }
}

#[cfg(feature = "lang-php")]
mod php_conformance {
    use std::path::Path;

    use diffvet_langs::{CaptureKind, HighlightKind, LanguageRegistry};

    use crate::common::ProgrammingPackConformance;

    programming_pack_conformance_test!(
        php_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "php",
            sample_path: "src/Service.php",
            sample_source: r"<?php
namespace App;

use Psr\Log\LoggerInterface;

// Service logic
class Service {
    public function compute(int $x): int {
        try {
            // @phpstan-ignore-next-line
            var_dump($x);
            return $x + 1;
        } catch (\Throwable $e) {
            return 0;
        }
    }

    public function testCompute(): void {
        $this->assertSame(2, $this->compute(1));
    }
}
",
            expected_captures: &[
                CaptureKind::CatchBlock,
                CaptureKind::TestFn,
                CaptureKind::Assertion,
                CaptureKind::LogCall,
                CaptureKind::Visibility,
                CaptureKind::FunctionDef,
                CaptureKind::Suppression,
            ],
            symbol_line: 12,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::Type,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "<?php\nfunction add(int $a, int $b): int { return $a + $b; }\n",
            format_after: "<?php\nfunction add(\n    int $a,\n    int $b\n): int {\n    return $a + $b;\n}\n",
            semantic_after: "<?php\nfunction add(int $a, int $b): int { return $a - $b; }\n",
        }
    );

    #[test]
    fn sniffs_extensionless_php_scripts() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let src = "#!/usr/bin/env php\n<?php\nfunction run(): int { return 1; }\n";
        let parsed = registry
            .parse_for_path(Path::new("bin/worker"), src)
            .expect("parse succeeds")
            .expect("php shebang resolves");
        assert_eq!(parsed.language_id(), "php");
        assert!(!parsed.has_syntax_errors());
        assert_eq!(
            parsed
                .enclosing_function(3)
                .and_then(|s| s.name.as_deref().map(str::to_owned)),
            Some("run".to_owned())
        );
    }
}

#[cfg(feature = "lang-swift")]
mod swift_conformance {
    use diffvet_langs::{CaptureKind, HighlightKind};

    use crate::common::ProgrammingPackConformance;

    programming_pack_conformance_test!(
        swift_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "swift",
            sample_path: "Sources/Service.swift",
            sample_source: r#"import Foundation

// Service logic
public class Service {
    public func compute(_ x: Int) -> Int {
        // swiftlint:disable force_try
        do {
            print("start")
            return x + 1
        } catch {
            return 0
        }
    }

    func testCompute() {
        XCTAssertEqual(compute(1), 2)
    }
}
"#,
            expected_captures: &[
                CaptureKind::CatchBlock,
                CaptureKind::TestFn,
                CaptureKind::Assertion,
                CaptureKind::LogCall,
                CaptureKind::Visibility,
                CaptureKind::FunctionDef,
                CaptureKind::Suppression,
            ],
            symbol_line: 9,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "func add(_ a: Int, _ b: Int) -> Int { return a + b }\n",
            format_after: "func add(\n    _ a: Int,\n    _ b: Int\n) -> Int {\n    return a + b\n}\n",
            semantic_after: "func add(_ a: Int, _ b: Int) -> Int { return a - b }\n",
        }
    );
}

#[cfg(feature = "lang-fsharp")]
mod fsharp_conformance {
    use std::path::Path;

    use diffvet_langs::{CaptureKind, HighlightKind, LanguageRegistry};

    use crate::common::ProgrammingPackConformance;

    programming_pack_conformance_test!(
        fsharp_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "fsharp",
            sample_path: "src/Service.fs",
            sample_source: r#"module App.Service

open System

// Service logic
#nowarn "0044"

type Billing() =
    member this.Compute(x: int) =
        try
            printfn "start %d" x
            x + 1
        with
        | :? Exception -> 0

let private helper x = x + 1

[<Fact>]
let computesValue () =
    Assert.Equal(2, helper 1)
"#,
            expected_captures: &[
                CaptureKind::CatchBlock,
                CaptureKind::TestFn,
                CaptureKind::Assertion,
                CaptureKind::LogCall,
                CaptureKind::Visibility,
                CaptureKind::FunctionDef,
                CaptureKind::Suppression,
            ],
            symbol_line: 11,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "module M\nlet add a b = a + b\n",
            format_after: "module M\n\nlet add a b =\n    a + b\n",
            semantic_after: "module M\nlet add a b = a - b\n",
        }
    );

    #[test]
    fn fsi_signature_dialect_parses_symbols_visibility_and_highlights_cleanly() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let src = r#"module App.Service

open System

// Public contract
#nowarn "0044"

type Billing =
    new: unit -> Billing
    member Compute: x: int -> int

val private helper: int -> int
"#;
        let parsed = registry
            .parse_for_path(Path::new("src/Service.fsi"), src)
            .expect("parse succeeds")
            .expect("fsi resolves to fsharp pack");
        assert_eq!(parsed.language_id(), "fsharp");
        assert!(!parsed.has_syntax_errors());

        let captures = parsed.semantic_captures();
        for expected in [
            CaptureKind::Visibility,
            CaptureKind::FunctionDef,
            CaptureKind::Suppression,
        ] {
            assert!(
                captures.iter().any(|c| c.kind == expected),
                "F# signature dialect missing capture {expected}"
            );
        }
        assert_eq!(
            parsed
                .enclosing_type(10)
                .and_then(|s| s.name.as_deref().map(str::to_owned)),
            Some("Billing".to_owned())
        );
        assert!(
            !parsed.highlight_spans().is_empty(),
            "expected non-empty F# signature highlight spans"
        );
    }
}

#[cfg(feature = "lang-scala")]
mod scala_conformance {
    use diffvet_langs::{CaptureKind, HighlightKind};

    use crate::common::ProgrammingPackConformance;

    programming_pack_conformance_test!(
        scala_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "scala",
            sample_path: "src/Service.scala",
            sample_source: r#"import scala.util.Try

// Service logic
class Service {
  @nowarn
  private def helper(x: Int): Int = x + 1

  def compute(x: Int): Int = {
    try {
      println("start")
      helper(x)
    } catch {
      case _: Exception => 0
    }
  }
}

class ServiceSpec {
  test("computes value") {
    assertEquals(2, new Service().compute(1))
  }
}
"#,
            expected_captures: &[
                CaptureKind::CatchBlock,
                CaptureKind::TestFn,
                CaptureKind::Assertion,
                CaptureKind::LogCall,
                CaptureKind::Visibility,
                CaptureKind::FunctionDef,
                CaptureKind::Suppression,
            ],
            symbol_line: 10,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "object M { def add(a: Int, b: Int): Int = { a + b } }\n",
            format_after: "object M {\n  def add(\n    a: Int,\n    b: Int\n  ): Int = {\n    a + b\n  }\n}\n",
            semantic_after: "object M { def add(a: Int, b: Int): Int = { a - b } }\n",
        }
    );
}

#[cfg(feature = "lang-elixir")]
mod elixir_conformance {
    use diffvet_langs::{CaptureKind, HighlightKind};

    use crate::common::ProgrammingPackConformance;

    programming_pack_conformance_test!(
        elixir_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "elixir",
            sample_path: "lib/service.ex",
            sample_source: r#"defmodule App.Service do
  require Logger

  # Service logic
  # credo:disable-for-next-line
  def compute(x) do
    try do
      Logger.info("start")
      helper(x)
    rescue
      _ -> 0
    end
  end

  defp helper(x), do: x + 1

  test "computes value" do
    assert compute(1) == 2
  end
end
"#,
            expected_captures: &[
                CaptureKind::CatchBlock,
                CaptureKind::TestFn,
                CaptureKind::Assertion,
                CaptureKind::LogCall,
                CaptureKind::Visibility,
                CaptureKind::FunctionDef,
                CaptureKind::Suppression,
            ],
            symbol_line: 8,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "defmodule M do\n  def add(a, b) do\n    a + b\n  end\nend\n",
            format_after: "defmodule M do\n  def add(\n        a,\n        b\n      ) do\n    a + b\n  end\nend\n",
            semantic_after: "defmodule M do\n  def add(a, b) do\n    a - b\n  end\nend\n",
        }
    );
}

#[cfg(feature = "lang-dart")]
mod dart_conformance {
    use diffvet_langs::{CaptureKind, HighlightKind};

    use crate::common::ProgrammingPackConformance;

    programming_pack_conformance_test!(
        dart_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "dart",
            sample_path: "lib/service.dart",
            sample_source: r"import 'dart:developer' as developer;

// Service logic
class Service {
  int compute(int x) {
    // ignore: avoid_print
    try {
      print('start');
      return x + 1;
    } catch (e) {
      return 0;
    }
  }
}

void main() {
  test('computes value', () {
    expect(Service().compute(1), 2);
  });
}
",
            expected_captures: &[
                CaptureKind::CatchBlock,
                CaptureKind::TestFn,
                CaptureKind::Assertion,
                CaptureKind::LogCall,
                CaptureKind::Visibility,
                CaptureKind::FunctionDef,
                CaptureKind::Suppression,
            ],
            symbol_line: 8,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "int add(int a, int b) { return a + b; }\n",
            format_after: "int add(\n  int a,\n  int b,\n) {\n  return a + b;\n}\n",
            semantic_after: "int add(int a, int b) { return a - b; }\n",
        }
    );
}

#[cfg(feature = "lang-zig")]
mod zig_conformance {
    use diffvet_langs::{CaptureKind, HighlightKind};

    use crate::common::ProgrammingPackConformance;

    programming_pack_conformance_test!(
        zig_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "zig",
            sample_path: "src/service.zig",
            sample_source: r#"const std = @import("std");

// Service logic
pub const Service = struct {
    pub fn compute(x: i32) i32 {
        // zig-lint:disable
        std.debug.print("start {d}\n", .{x});
        const v = parse(x) catch 0;
        return v + 1;
    }
};

fn parse(x: i32) !i32 {
    return x;
}

test "computes value" {
    try std.testing.expectEqual(@as(i32, 2), Service.compute(1));
}
"#,
            expected_captures: &[
                CaptureKind::CatchBlock,
                CaptureKind::TestFn,
                CaptureKind::Assertion,
                CaptureKind::LogCall,
                CaptureKind::Visibility,
                CaptureKind::FunctionDef,
                CaptureKind::Suppression,
            ],
            symbol_line: 7,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::Type,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "pub fn add(a: i32, b: i32) i32 { return a + b; }\n",
            format_after: "pub fn add(\n    a: i32,\n    b: i32,\n) i32 {\n    return a + b;\n}\n",
            semantic_after: "pub fn add(a: i32, b: i32) i32 { return a - b; }\n",
        }
    );
}

#[cfg(feature = "lang-lua")]
mod lua_conformance {
    use std::path::Path;

    use diffvet_langs::{CaptureKind, HighlightKind, LanguageRegistry};

    use crate::common::ProgrammingPackConformance;

    programming_pack_conformance_test!(
        lua_pack_meets_conformance,
        ProgrammingPackConformance {
            id: "lua",
            sample_path: "lua/service.lua",
            sample_source: r#"local M = {}

-- Service logic
---@diagnostic disable-next-line: unused-local
local function helper(x)
  return x + 1
end

function M.compute(x)
  print("start")
  local ok, result = pcall(helper, x)
  if not ok then
    return 0
  end
  return result
end

it("computes value", function()
  assert.are.equal(2, M.compute(1))
end)

return M
"#,
            expected_captures: &[
                CaptureKind::CatchBlock,
                CaptureKind::TestFn,
                CaptureKind::Assertion,
                CaptureKind::LogCall,
                CaptureKind::Visibility,
                CaptureKind::FunctionDef,
                CaptureKind::Suppression,
            ],
            symbol_line: 10,
            expected_highlights: &[
                HighlightKind::Comment,
                HighlightKind::Keyword,
                HighlightKind::Function,
                HighlightKind::String,
                HighlightKind::Number,
                HighlightKind::Operator,
            ],
            format_before: "local function add(a, b) return a + b end\n",
            format_after: "local function add(\n  a,\n  b\n)\n  return a + b\nend\n",
            semantic_after: "local function add(a, b) return a - b end\n",
        }
    );

    #[test]
    fn sniffs_extensionless_lua_and_luajit_scripts() {
        let registry = LanguageRegistry::shared_defaults().expect("default registry");
        let path = Path::new("bin/script");
        for shebang in [
            "#!/usr/bin/env lua",
            "#!/usr/bin/env lua5.4",
            "#!/usr/bin/env luajit",
        ] {
            let src = format!("{shebang}\nlocal function run()\n  return 1\nend\n");
            let parsed = registry
                .parse_for_path(path, &src)
                .expect("parse succeeds")
                .expect("lua shebang resolves");
            assert_eq!(parsed.language_id(), "lua");
            assert!(!parsed.has_syntax_errors());
            assert_eq!(
                parsed
                    .enclosing_function(3)
                    .and_then(|s| s.name.as_deref().map(str::to_owned)),
                Some("run".to_owned())
            );
        }
    }
}
