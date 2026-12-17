//! Tier 1 rule `sec.env-or-secret`: detects `.env*` edits and added secret/token patterns.

use std::path::Path;

use crate::config::RuleId;
use crate::diff::{DiffLineKind, FileStatus};
use crate::rules::helpers::{first_hunk_anchor, is_ident_byte};
use crate::rules::{AnalysisContext, Finding, Rule, RuleCategory};

const REMEDIATION_HINT: &str = "Remove sensitive values and environment files from the diff, load secrets from environment variables or a secret manager, and rotate any exposed credentials.";

/// Detects edits to `.env*` files and newly added lines matching common secret, token,
/// private-key, or hardcoded credential patterns.
#[derive(Debug, Default, Clone, Copy)]
pub struct SecEnvOrSecretRule;

impl Rule for SecEnvOrSecretRule {
    fn id(&self) -> RuleId {
        RuleId::SecEnvOrSecret
    }

    fn category(&self) -> RuleCategory {
        RuleCategory::Security
    }

    fn default_remediation_hint(&self) -> &'static str {
        REMEDIATION_HINT
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Vec<Finding> {
        let mut findings = Vec::new();
        let severity = self.default_severity();

        for file in ctx.files_for_rule(self.id()) {
            if file.status == FileStatus::Deleted {
                continue;
            }

            if is_sensitive_env_file(&file.path) {
                let (line_start, line_end, hunk_id) = first_hunk_anchor(file);
                let file_name = file.path.file_name().map_or_else(
                    || file.path.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                findings.push(Finding {
                    rule_id: self.id().into(),
                    severity,
                    path: file.path.clone(),
                    line_start,
                    line_end,
                    title: format!("Sensitive environment file `{file_name}` modified"),
                    explanation: format!(
                        "Environment file `{}` was added or modified in the diff and may contain local secrets or credentials.",
                        file.path.display()
                    ),
                    remediation_hint: REMEDIATION_HINT.to_owned(),
                    hunk_id,
                    analyzer: None,
                    category: None,
                });
                continue;
            }

            let allow_unquoted_rhs = is_key_value_config_file(&file.path);

            for hunk in &file.hunks {
                for line in &hunk.lines {
                    if line.kind != DiffLineKind::Added {
                        continue;
                    }
                    let Some(kind) = detect_secret_in_line(&line.content, allow_unquoted_rhs)
                    else {
                        continue;
                    };
                    let line_no = line.new_line_no.unwrap_or_else(|| hunk.new_start.max(1));
                    findings.push(Finding {
                        rule_id: self.id().into(),
                        severity,
                        path: file.path.clone(),
                        line_start: line_no,
                        line_end: line_no,
                        title: format!("Potential {kind} detected"),
                        explanation: format!(
                            "Added line {line_no} in `{}` matches a {kind} pattern.",
                            file.path.display()
                        ),
                        remediation_hint: REMEDIATION_HINT.to_owned(),
                        hunk_id: Some(hunk.id.clone()),
                        analyzer: None,
                        category: None,
                    });
                }
            }
        }

        findings
    }
}

/// Returns `true` if `path` is a `.env*` file (excluding safe committed templates like `.env.example`).
pub(crate) fn is_sensitive_env_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    if lower == ".env" || lower == ".envrc" {
        return true;
    }
    let suffix = lower
        .strip_prefix(".env.")
        .or_else(|| lower.strip_prefix(".env-"));
    let Some(suffix) = suffix else {
        return false;
    };
    !matches!(
        suffix,
        "example" | "sample" | "template" | "dist" | "defaults" | "default" | "schema"
    )
}

/// Returns `true` for key-value configuration formats where secret values are commonly unquoted.
fn is_key_value_config_file(path: &Path) -> bool {
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let lower = name.to_ascii_lowercase();
        if lower.starts_with(".env.") || lower.starts_with(".env-") {
            return true;
        }
    }
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "yml" | "yaml" | "properties" | "ini" | "conf" | "cfg" | "env"
            )
        })
}

/// Scans a single added line for high-confidence secret, token, private-key, or credential patterns.
pub(crate) fn detect_secret_in_line(line: &str, allow_unquoted_rhs: bool) -> Option<&'static str> {
    if contains_private_key_header(line) {
        return Some("private key block");
    }
    if let Some(kind) = detect_known_token_prefix(line) {
        return Some(kind);
    }
    if contains_credentialed_connection_uri(line) {
        return Some("connection string with embedded credentials");
    }
    if detect_hardcoded_secret_assignment(line, allow_unquoted_rhs) {
        return Some("hardcoded secret or credential");
    }
    None
}

fn contains_private_key_header(line: &str) -> bool {
    let Some(start) = line.find("-----BEGIN ") else {
        return false;
    };
    let rest = &line[start + "-----BEGIN ".len()..];
    rest.contains("PRIVATE KEY-----") || rest.contains("PGP PRIVATE KEY BLOCK-----")
}

fn detect_known_token_prefix(line: &str) -> Option<&'static str> {
    // AWS access key IDs: AKIA or ASIA followed by 16 uppercase alphanumeric chars.
    for prefix in ["AKIA", "ASIA"] {
        if has_prefixed_token(
            line,
            prefix,
            16,
            16,
            |b| b.is_ascii_uppercase() || b.is_ascii_digit(),
            false,
        ) {
            return Some("AWS access key");
        }
    }

    // GitHub personal/OAuth/fine-grained tokens.
    for prefix in ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"] {
        if has_prefixed_token(
            line,
            prefix,
            20,
            usize::MAX,
            |b| b.is_ascii_alphanumeric() || b == b'_',
            false,
        ) {
            return Some("GitHub access token");
        }
    }

    // GitLab personal access token.
    if has_prefixed_token(line, "glpat-", 16, usize::MAX, is_token_char, false) {
        return Some("GitLab access token");
    }

    // Stripe / OpenAI / Anthropic secret keys.
    for prefix in ["sk_live_", "rk_live_", "pk_live_"] {
        if has_prefixed_token(line, prefix, 16, usize::MAX, is_token_char, false) {
            return Some("Stripe API key");
        }
    }
    for prefix in ["sk-proj-", "sk-ant-"] {
        if has_prefixed_token(line, prefix, 16, usize::MAX, is_token_char, false) {
            return Some("AI provider API key");
        }
    }
    // Require mixed character classes on bare `sk-` tokens to avoid matching lowercase slugs
    // like `sk-localization-provider-config`.
    if has_prefixed_token(line, "sk-", 20, usize::MAX, is_token_char, true) {
        return Some("API secret key");
    }

    // Slack tokens.
    for prefix in ["xoxb-", "xoxp-", "xoxa-", "xoxr-", "xoxs-"] {
        if has_prefixed_token(line, prefix, 10, usize::MAX, is_token_char, false) {
            return Some("Slack token");
        }
    }

    // Google API keys (AIza + 35 base64url chars).
    if has_prefixed_token(line, "AIza", 35, 35, is_token_char, false) {
        return Some("Google API key");
    }

    // SendGrid keys: SG.<part1>.<part2>
    if has_sendgrid_key(line) {
        return Some("SendGrid API key");
    }

    // npm, PyPI, HuggingFace tokens.
    for (prefix, label) in [
        ("npm_", "npm access token"),
        ("pypi-", "PyPI API token"),
        ("hf_", "Hugging Face token"),
    ] {
        if has_prefixed_token(line, prefix, 20, usize::MAX, is_token_char, false) {
            return Some(label);
        }
    }

    // Hardcoded JWT bearer token.
    if let Some(idx) = line.find("Bearer eyJ") {
        let rest = &line[idx + "Bearer ".len()..];
        let token_len = rest
            .bytes()
            .take_while(|&b| is_token_char(b) || b == b'.')
            .count();
        let token = &rest[..token_len];
        if token.len() >= 24 && token.matches('.').count() >= 2 {
            return Some("hardcoded Bearer JWT");
        }
    }

    None
}

const fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn has_mixed_token_classes(candidate: &str) -> bool {
    let has_lower = candidate.bytes().any(|b| b.is_ascii_lowercase());
    let has_upper = candidate.bytes().any(|b| b.is_ascii_uppercase());
    let has_digit = candidate.bytes().any(|b| b.is_ascii_digit());
    (usize::from(has_lower) + usize::from(has_upper) + usize::from(has_digit)) >= 2
}

fn has_prefixed_token<F>(
    line: &str,
    prefix: &str,
    min_rest: usize,
    max_rest: usize,
    valid_char: F,
    require_mixed_classes: bool,
) -> bool
where
    F: Fn(u8) -> bool,
{
    let bytes = line.as_bytes();
    let mut start = 0;
    while let Some(rel) = line[start..].find(prefix) {
        let idx = start + rel;
        let before_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        if before_ok {
            let after_prefix = &bytes[idx + prefix.len()..];
            let rest_len = after_prefix.iter().take_while(|&&b| valid_char(b)).count();
            let boundary_after = after_prefix
                .get(rest_len)
                .is_none_or(|&b| !is_ident_byte(b));
            if rest_len >= min_rest && rest_len <= max_rest && boundary_after {
                let candidate = &line[idx + prefix.len()..idx + prefix.len() + rest_len];
                if !is_placeholder_value(candidate)
                    && (!require_mixed_classes || has_mixed_token_classes(candidate))
                {
                    return true;
                }
            }
        }
        start = idx + 1;
    }
    false
}

fn has_sendgrid_key(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut start = 0;
    while let Some(rel) = line[start..].find("SG.") {
        let idx = start + rel;
        let before_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        if before_ok {
            let rest = &line[idx + 3..];
            let len = rest
                .bytes()
                .take_while(|&b| is_token_char(b) || b == b'.')
                .count();
            let token = &rest[..len];
            if len >= 20 && token.contains('.') && !is_placeholder_value(token) {
                return true;
            }
        }
        start = idx + 1;
    }
    false
}

fn contains_credentialed_connection_uri(line: &str) -> bool {
    const SCHEMES: &[&str] = &[
        "postgres://",
        "postgresql://",
        "mysql://",
        "mongodb://",
        "mongodb+srv://",
        "redis://",
        "rediss://",
        "amqp://",
        "amqps://",
    ];

    if !line.contains("://") {
        return false;
    }

    let lower = line.to_ascii_lowercase();
    for scheme in SCHEMES {
        let mut start = 0;
        while let Some(rel) = lower[start..].find(scheme) {
            let idx = start + rel + scheme.len();
            let rest = &line[idx..];
            let uri_end = rest
                .bytes()
                .position(|b| {
                    b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b'`' | b')' | b'>')
                })
                .unwrap_or(rest.len());
            let authority_and_path = &rest[..uri_end];
            if let Some((userinfo, host_part)) = authority_and_path.split_once('@') {
                if !host_part.is_empty() {
                    if let Some((user, pass)) = userinfo.split_once(':') {
                        if !user.is_empty()
                            && pass.len() >= 4
                            && !is_placeholder_value(pass)
                            && !pass.contains("${")
                            && !pass.starts_with('$')
                        {
                            return true;
                        }
                    }
                }
            }
            start = idx;
        }
    }
    false
}

fn detect_hardcoded_secret_assignment(line: &str, allow_unquoted_rhs: bool) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.starts_with("/*")
    {
        return false;
    }

    // Look for `key = "value"` / `key: "value"` (and unquoted config values in `.env.*`/YAML/INI).
    let bytes = trimmed.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b != b'=' && b != b':' {
            continue;
        }
        // Ignore `==`, `!=`, `<=`, `>=`, `=>`, `::`.
        if b == b'=' {
            let prev = idx.checked_sub(1).and_then(|i| bytes.get(i)).copied();
            let next = bytes.get(idx + 1).copied();
            if matches!(prev, Some(b'=' | b'!' | b'<' | b'>')) || matches!(next, Some(b'=' | b'>'))
            {
                continue;
            }
        } else if b == b':' {
            let prev = idx.checked_sub(1).and_then(|i| bytes.get(i)).copied();
            let next = bytes.get(idx + 1).copied();
            if prev == Some(b':') || next == Some(b':') || next == Some(b'=') {
                continue;
            }
        }

        let lhs = trimmed[..idx].trim();
        let rhs = trimmed[idx + 1..].trim();

        // Check RHS first to skip non-literal code assignments without allocating/normalizing LHS.
        let value = extract_quoted_string_value(rhs).or_else(|| {
            if allow_unquoted_rhs {
                extract_unquoted_config_value(rhs)
            } else {
                None
            }
        });
        let Some(value) = value else {
            continue;
        };
        let Some(key_ident) = extract_lhs_key(lhs, b == b'=') else {
            continue;
        };
        if !is_sensitive_key_name(key_ident) {
            continue;
        }
        if looks_like_real_secret_value(value) {
            return true;
        }
    }

    false
}

fn extract_lhs_key(lhs: &str, allow_type_annotation: bool) -> Option<&str> {
    // Isolate the final statement when multiple statements share one line.
    let final_stmt = lhs.rsplit(';').next().unwrap_or(lhs).trim();

    // Handle single-colon type annotations like `const API_KEY: &str` or `apiSecret: string`
    // WITHOUT splitting on `::` path separators like `Config::api_key`.
    let candidate = if allow_type_annotation {
        find_single_colon(final_stmt)
            .map_or(final_stmt, |colon_idx| final_stmt[..colon_idx].trim_end())
    } else {
        final_stmt
    };

    let cleaned = candidate.trim_end_matches(['"', '\'', '`']);
    let token = cleaned
        .rsplit(|c: char| {
            c.is_ascii_whitespace()
                || matches!(
                    c,
                    '.' | ':' | '"' | '\'' | '`' | '(' | '[' | '{' | ',' | ';'
                )
        })
        .next()?;
    (!token.is_empty()).then_some(token)
}

fn find_single_colon(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b':' {
            let prev_is_colon = idx > 0 && bytes[idx - 1] == b':';
            let next_is_colon = bytes.get(idx + 1) == Some(&b':');
            if !prev_is_colon && !next_is_colon {
                return Some(idx);
            }
        }
    }
    None
}

fn is_sensitive_key_name(raw_key: &str) -> bool {
    const EXCLUDED_SUFFIXES: &[&str] = &[
        "_error",
        "_err",
        "_msg",
        "_message",
        "_label",
        "_hint",
        "_placeholder",
        "_prompt",
        "_header",
        "_name",
        "_field",
        "_type",
        "_kind",
        "_mode",
        "_path",
        "_file",
        "_url",
        "_uri",
        "_env",
        "_var",
        "_length",
        "_len",
        "_min",
        "_max",
        "_regex",
        "_pattern",
        "_format",
        "_policy",
    ];
    const SENSITIVE_KEYS: &[&str] = &[
        "api_key",
        "apikey",
        "api_secret",
        "apisecret",
        "secret_key",
        "secretkey",
        "access_token",
        "accesstoken",
        "auth_token",
        "authtoken",
        "refresh_token",
        "bearer_token",
        "private_key",
        "privatekey",
        "client_secret",
        "clientsecret",
        "db_password",
        "database_password",
        "password",
        "passwd",
        "jwt_secret",
        "signing_key",
        "encryption_key",
        "webhook_secret",
        "master_key",
        "app_secret",
        "token_secret",
    ];

    let normalized = normalize_key(raw_key);

    // Exclude obvious non-secret UI/error/metadata identifiers.
    if EXCLUDED_SUFFIXES
        .iter()
        .any(|suffix| normalized.ends_with(suffix))
    {
        return false;
    }

    SENSITIVE_KEYS
        .iter()
        .any(|&sensitive| matches_sensitive_suffix(&normalized, sensitive))
}

fn matches_sensitive_suffix(normalized: &str, sensitive: &str) -> bool {
    if normalized == sensitive {
        return true;
    }
    normalized.len() > sensitive.len()
        && normalized.ends_with(sensitive)
        && normalized.as_bytes()[normalized.len() - sensitive.len() - 1] == b'_'
}

/// Converts `camelCase` / `PascalCase` / `kebab-case` / `snake_case` identifiers into lowercase `snake_case`.
fn normalize_key(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    let mut prev_lower = false;
    for ch in raw.chars() {
        if ch == '-' || ch == '_' {
            if !out.ends_with('_') {
                out.push('_');
            }
            prev_lower = false;
        } else if ch.is_ascii_uppercase() {
            if prev_lower && !out.ends_with('_') {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
            prev_lower = false;
        } else {
            out.push(ch.to_ascii_lowercase());
            prev_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        }
    }
    out
}

fn extract_quoted_string_value(rhs: &str) -> Option<&str> {
    let bytes = rhs.as_bytes();
    let quote = *bytes.first()?;
    if !matches!(quote, b'"' | b'\'' | b'`') {
        return None;
    }

    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' && quote != b'`' {
            i += 2;
            continue;
        }
        if bytes[i] == quote {
            return Some(&rhs[1..i]);
        }
        i += 1;
    }
    None
}

fn extract_unquoted_config_value(rhs: &str) -> Option<&str> {
    if rhs.is_empty() || rhs.starts_with(['"', '\'', '`', '[', '{']) {
        return None;
    }
    let end = rhs
        .bytes()
        .position(|b| b.is_ascii_whitespace() || matches!(b, b'#' | b',' | b';'))
        .unwrap_or(rhs.len());
    let token = rhs[..end].trim();
    if token.is_empty()
        || token.starts_with("http://")
        || token.starts_with("https://")
        || token.starts_with('/')
    {
        return None;
    }
    Some(token)
}

fn looks_like_real_secret_value(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.len() < 8 {
        return false;
    }
    if trimmed.contains(' ') {
        // Prose messages like "Password is required" are not hardcoded credentials.
        return false;
    }
    if is_placeholder_value(trimmed) {
        return false;
    }

    // Require at least two character classes (e.g., upper+lower, alpha+digit, or alpha+symbol)
    // OR length >= 16 to filter out simple lowercase config identifiers.
    let has_lower = trimmed.bytes().any(|b| b.is_ascii_lowercase());
    let has_upper = trimmed.bytes().any(|b| b.is_ascii_uppercase());
    let has_digit = trimmed.bytes().any(|b| b.is_ascii_digit());
    let has_symbol = trimmed
        .bytes()
        .any(|b| b.is_ascii_punctuation() && b != b'_' && b != b'-');
    let class_count = usize::from(has_lower)
        + usize::from(has_upper)
        + usize::from(has_digit)
        + usize::from(has_symbol);

    // Reject values composed of a single repeated character (e.g. "aaaaaaaaaaaa").
    if let Some(first) = trimmed.bytes().next() {
        if trimmed.bytes().all(|b| b == first) {
            return false;
        }
    }

    class_count >= 2 || trimmed.len() >= 16
}

fn is_placeholder_value(value: &str) -> bool {
    const PLACEHOLDER_MARKERS: &[&str] = &[
        "example",
        "placeholder",
        "changeme",
        "change_me",
        "change-me",
        "your_",
        "your-",
        "replace_me",
        "replace-me",
        "insert_",
        "insert-",
        "dummy",
        "fake",
        "sample",
        "redacted",
        "todo",
        "fixme",
        "xxxx",
        "****",
        "test_only",
        "not_a_secret",
        "not-a-secret",
        "password123",
    ];

    let lower = value.to_ascii_lowercase();
    if lower.starts_with('$')
        || lower.starts_with("{{")
        || lower.starts_with('<')
        || lower.starts_with("env:")
        || lower.starts_with("vault:")
        || lower.starts_with("kms:")
        || lower.starts_with("ssm:")
        || lower.starts_with("secret:")
        || lower.contains("${")
    {
        return true;
    }

    if PLACEHOLDER_MARKERS.iter().any(|m| lower.contains(m)) {
        return true;
    }

    matches!(
        lower.as_str(),
        "password" | "passwd" | "secret" | "token" | "apikey" | "api_key" | "localhost" | "none"
    )
}
