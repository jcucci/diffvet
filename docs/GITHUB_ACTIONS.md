# GitHub Actions & SARIF 2.1.0 CI Integration

`diffvet check` runs offline, deterministically, and in milliseconds on pull request diffs (`origin/<base>...HEAD`). It supports two first-class CI output formats alongside `human`, `json`, and `markdown`:

- **`--format github`** — emits properly escaped GitHub Actions workflow annotation commands (`::error`, `::warning`, `::notice`) rendered inline on the pull request **Files changed** tab.
- **`--format sarif`** — emits schema-valid **SARIF 2.1.0** JSON with tool/driver metadata, rule descriptors (`shortDescription`, `fullDescription`, Markdown remediation `help`, `defaultConfiguration`, tags, and `security-severity`), severity level mapping, and `%SRCROOT%`-relative file & line regions compatible with **GitHub Code Scanning**.

---

## 1. Quick-Start: PR Inline Annotations (Copy-Paste)

Drop this workflow into `.github/workflows/diffvet.yml` to run `diffvet check` on every pull request with inline PR diff annotations and a Markdown job summary:

```yaml
name: diffvet

on:
  pull_request:
    branches:
      - main

permissions:
  contents: read

concurrency:
  group: ${{ github.workflow }}-${{ github.ref }}
  cancel-in-progress: true

jobs:
  diffvet:
    name: diffvet check
    runs-on: ubuntu-latest
    timeout-minutes: 10
    steps:
      - name: Checkout repository
        uses: actions/checkout@v4
        with:
          fetch-depth: 0

      - name: Run diffvet check
        uses: jcucci/diffvet@main
        with:
          fail-on: error
          annotations: "true"
          summary: "true"
```

> **Tip:** Replace `jcucci/diffvet@main` with a pinned release tag (e.g., `jcucci/diffvet@v0.2.0`) or commit SHA for production repositories.

---

## 2. PR Annotations + GitHub Code Scanning (SARIF 2.1.0)

To upload findings into the repository **Security → Code scanning alerts** tab as well as PR check annotations, enable `upload-sarif: "true"` and grant `security-events: write`:

```yaml
name: diffvet Code Scanning

on:
  pull_request:
    branches:
      - main

permissions:
  contents: read
  security-events: write

concurrency:
  group: ${{ github.workflow }}-${{ github.ref }}
  cancel-in-progress: true

jobs:
  diffvet:
    name: diffvet (SARIF + annotations)
    runs-on: ubuntu-latest
    timeout-minutes: 10
    steps:
      - name: Checkout repository
        uses: actions/checkout@v4
        with:
          fetch-depth: 0

      - name: Run diffvet check and upload SARIF
        uses: jcucci/diffvet@main
        with:
          fail-on: error
          annotations: "true"
          sarif: "true"
          sarif-file: diffvet.sarif
          upload-sarif: "true"
          sarif-category: diffvet
          summary: "true"
```

The action uploads `diffvet.sarif` to GitHub Code Scanning **before** enforcing `--fail-on`, so alerts still appear in the Security tab even when the check fails the PR.

> **Fork pull requests:** GitHub restricts `security-events: write` on pull requests originating from public forks. For open-source repos accepting external fork PRs, guard SARIF upload on non-fork PRs (`upload-sarif: ${{ github.event.pull_request.head.repo.full_name == github.repository }}`) while keeping inline `annotations: "true"` enabled for all PRs.

---

## 3. Reusable Workflow (`workflow_call`)

If you prefer calling the prebuilt reusable workflow in [`.github/workflows/diffvet-pr.yml`](../.github/workflows/diffvet-pr.yml):

```yaml
name: diffvet

on:
  pull_request:
    branches:
      - main

permissions:
  contents: read
  security-events: write

jobs:
  diffvet:
    uses: jcucci/diffvet/.github/workflows/diffvet-pr.yml@main
    with:
      fail-on: error
      annotations: true
      upload-sarif: true
```

If you only need inline PR annotations (`upload-sarif: false`), you only need `permissions: { contents: read }`.

---

## 4. Action Inputs & Outputs ([`action.yml`](../action.yml))

### Inputs

| Input | Default | Description |
| :--- | :--- | :--- |
| `range` | `""` | Explicit git revision range (e.g., `origin/main...HEAD`). Auto-detects `origin/<base_ref>...HEAD` on PRs when empty. |
| `fail-on` | `"error"` | Fail when findings meet or exceed `info`, `warn`, or `error`. Set to `""` to report without failing. |
| `annotations` | `"true"` | Emit GitHub Actions inline PR annotations (`--format github`). |
| `sarif` | `"false"` | Write a SARIF 2.1.0 report file (`--format sarif`). Automatically enabled when `upload-sarif` is `"true"`. |
| `sarif-file` | `"diffvet.sarif"` | Output path for the SARIF 2.1.0 file. |
| `upload-sarif` | `"false"` | Upload the SARIF file via `github/codeql-action/upload-sarif@v3` (requires `security-events: write`). |
| `sarif-category` | `"diffvet"` | Code Scanning category string for multi-job/monorepo uploads. |
| `summary` | `"true"` | Append `--format markdown` output to `$GITHUB_STEP_SUMMARY`. |
| `working-directory` | `"."` | Repository directory in which to run `diffvet`. |
| `version` | `"latest"` | Release tag to download & verify via `SHA256SUMS` (`latest`, `v0.2.0`, or `path` to reuse a pre-installed `diffvet`). |
| `github-token` | `${{ github.token }}` | Token used when querying `jcucci/diffvet` releases. |

### Outputs

| Output | Description |
| :--- | :--- |
| `exit-code` | Exit code from `diffvet check` (`0` = passed, `1` = findings met/exceeded `fail-on`, `2` = error). |
| `range` | Resolved git revision range analyzed by `diffvet`. |
| `sarif-file` | Resolved path to the generated SARIF 2.1.0 file (empty if SARIF generation was disabled). |

---

## 5. Manual CLI Usage in Any CI Pipeline

If you install `diffvet` directly (via GitHub Releases, `cargo-binstall`, or `cargo install --locked diffvet`), you can invoke the CI formatters directly:

```bash
# Inline GitHub Actions PR annotations (fails on error findings)
diffvet check "origin/${GITHUB_BASE_REF}...HEAD" --format github --fail-on error

# SARIF 2.1.0 output for GitHub Code Scanning or any SARIF consumer
diffvet check "origin/${GITHUB_BASE_REF}...HEAD" --format sarif > diffvet.sarif

# Single-pass CI execution: annotations to stdout + SARIF and Markdown files
diffvet check "origin/${GITHUB_BASE_REF}...HEAD" \
  --format github \
  --sarif-out diffvet.sarif \
  --markdown-out summary.md \
  --fail-on error
```

### Severity Mapping

| `diffvet` Severity | `--format sarif` (`level`) | `--format github` Command |
| :--- | :--- | :--- |
| `error` | `error` | `::error` |
| `warn` | `warning` | `::warning` |
| `info` | `note` | `::notice` |
| `off` | `none` *(not emitted)* | *(skipped)* |

### Exit Codes

- `0` — Analysis succeeded and no findings met or exceeded `--fail-on` (or `--fail-on` was omitted).
- `1` — One or more findings met or exceeded `--fail-on`.
- `2` — Configuration error (e.g., invalid `.diffvet.toml`), invalid git range, or runtime error.

---

## 6. Tuning CI Signal with `.diffvet.toml`

Commit a repo-level [`.diffvet.toml`](../PRD.md#example-repo-config-diffvettoml) (or scaffold one with `diffvet init`) so local agent checks, local `diffvet review` sessions, and CI pull request gates enforce identical severities and path suppressions:

```toml
[rules]
"sec.env-or-secret" = "error"
"test.skipped-or-disabled" = "error"
"test.assertion-drop" = "error"
"lint.suppression-added" = { severity = "warn", ignore = ["generated/**"] }
"code.complexity-spike" = { severity = "info", max_lines = 80, max_nesting = 4 }
```
