# Security Policy

## Supported Versions

Security fixes are backported to the latest `1.x` release line of `diffvet` (`diffvet-langs`, `diffvet-core`, `diffvet-tui`, and `diffvet`):

| Version | Supported |
| :--- | :--- |
| `1.x` (latest) | Yes |
| `< 1.0` | No |

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for suspected security vulnerabilities.

Instead, report vulnerabilities privately via **[GitHub Private Vulnerability Reporting](https://github.com/jcucci/diffvet/security/advisories/new)**.

Please include:
- A clear description of the issue and potential impact
- Steps to reproduce or a minimal proof-of-concept
- Affected `diffvet` version (and sidecar analyzer version, if applicable)

We aim to acknowledge reports within **72 hours** and coordinate disclosure and a fix as quickly as possible.

## Security Boundaries & Threat Model

`diffvet` is designed to inspect untrusted repositories safely:
- **No arbitrary code execution from repository config by default:**
  - `[aidlc].command_hook` is rejected in repository `.diffvet.toml` files and honored only from user-level configuration.
  - Repository-defined `[[analyzers]]` commands require explicit user trust (`--trust-analyzers` or user-level configuration) before execution.
  - Custom `[[custom_rules]]` `query_file` paths in repository configuration are strictly confined within the repository root (rejecting absolute paths, `..` traversal, and escaping symlinks).
- **Memory & terminal safety:**
  - `unsafe_code = "forbid"` is enforced across all core workspace crates.
  - Untrusted diff content is sanitized before rendering to prevent terminal escape injection.
