//! Lightweight glob pattern syntax validation shared across config sections.

use super::error::{ConfigError, ConfigSource};

/// Validates that a glob pattern is non-empty and has balanced character classes and braces.
pub(crate) fn validate_glob_pattern(
    pattern: &str,
    source: &ConfigSource,
    field: &str,
) -> Result<(), ConfigError> {
    if pattern.trim().is_empty() {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: "glob pattern cannot be empty".to_owned(),
        });
    }

    if pattern.contains('\0') {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: "glob pattern cannot contain NUL bytes".to_owned(),
        });
    }

    let mut chars = pattern.chars().peekable();
    let mut in_class = false;
    let mut class_start = false;
    let mut brace_depth: usize = 0;

    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if chars.next().is_none() {
                return Err(ConfigError::InvalidValue {
                    origin: source.clone(),
                    field: field.to_owned(),
                    message: format!("glob pattern `{pattern}` has a trailing escape `\\`"),
                });
            }
            class_start = false;
            continue;
        }

        if in_class {
            if ch == ']' && !class_start {
                in_class = false;
            } else if class_start && (ch == '!' || ch == '^') {
                // Negation prefix right after `[` still allows a literal `]` next.
                continue;
            } else {
                class_start = false;
            }
            continue;
        }

        match ch {
            '[' => {
                in_class = true;
                class_start = true;
            }
            '{' => {
                brace_depth += 1;
            }
            '}' => {
                let Some(next_depth) = brace_depth.checked_sub(1) else {
                    return Err(ConfigError::InvalidValue {
                        origin: source.clone(),
                        field: field.to_owned(),
                        message: format!("glob pattern `{pattern}` has an unmatched `}}`"),
                    });
                };
                brace_depth = next_depth;
            }
            _ => {}
        }
    }

    if in_class {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!("glob pattern `{pattern}` has an unclosed `[` character class"),
        });
    }

    if brace_depth > 0 {
        return Err(ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message: format!("glob pattern `{pattern}` has an unclosed `{{` alternation"),
        });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::validate_glob_pattern;
    use crate::config::ConfigSource;

    #[test]
    fn accepts_common_glob_patterns() {
        for pat in [
            "*.csproj",
            "**/*.g.cs",
            "src/{a,b}/[0-9]*.rs",
            "tests/[]a]*.txt",
            "tests/[!a-z]*.txt",
            r"foo\[bar\].txt",
        ] {
            assert!(
                validate_glob_pattern(pat, &ConfigSource::Defaults, "test").is_ok(),
                "expected `{pat}` to be valid"
            );
        }
    }

    #[test]
    fn rejects_invalid_glob_patterns() {
        for pat in ["", "   ", "foo[bar", "foo{a,b", "foo}bar", "foo\\", "a\0b"] {
            assert!(
                validate_glob_pattern(pat, &ConfigSource::Defaults, "test").is_err(),
                "expected `{pat}` to be invalid"
            );
        }
    }
}
