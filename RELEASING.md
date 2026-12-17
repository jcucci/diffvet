# Releasing `diffvet`

This document describes the repeatable process for versioning, tagging, building cross-platform binaries, publishing GitHub Releases, and publishing workspace crates to `crates.io`.

## Workspace Crates & Publish Order

All four workspace crates are versioned in lockstep via `[workspace.package].version` in [`Cargo.toml`](./Cargo.toml) and published to `crates.io` in strict dependency order:

| Order | Package Name (`crates.io`) | Directory | Artifact |
| ---: | :--- | :--- | :--- |
| 1 | `diffvet-langs` | `crates/diffvet-langs` | Tree-sitter language registry & `.scm` query packs |
| 2 | `diffvet-core` | `crates/diffvet-core` | Diff model, smell engine, config, checkpoints, prompt compiler |
| 3 | `diffvet-tui` | `crates/diffvet-tui` | Interactive Ratatui review interface |
| 4 | `diffvet` | `crates/diffvet-cli` | CLI binary (`diffvet`) with `[package.metadata.binstall]` |

> Keeping the CLI package name as `diffvet` (inside `crates/diffvet-cli/`) allows users to install directly with `cargo install diffvet` and `cargo binstall diffvet`.

## Automated Release Guards

Pushing a `v*` tag triggers [`.github/workflows/release.yml`](./.github/workflows/release.yml). Before building or publishing anything, the `validate` job enforces:

1. **Valid SemVer tag:** Matches `vX.Y.Z` (stable) or `vX.Y.Z-<pre>` (pre-release, e.g., `v0.1.0-alpha.1` or `v0.1.0-rc.1`).
2. **Workspace version sync:** `[workspace.package].version`, all four crate versions, and the internal `[workspace.dependencies]` versions (`diffvet-langs`, `diffvet-core`, `diffvet-tui`) in [`Cargo.toml`](./Cargo.toml) all match the tag version without the leading `v`.
3. **Commit on `main`:** The tagged commit must be an ancestor of `origin/main`.
4. **Green CI on `main`:** The [`CI`](./.github/workflows/ci.yml) workflow must have completed successfully on `main` for the exact tagged commit, with `fmt`, `clippy`, `test (ubuntu-latest)`, and `test (macos-latest)` all passing.
5. **Changelog entry:** Stable releases (`vX.Y.Z`) require a non-empty `## [X.Y.Z] - YYYY-MM-DD` section in [`CHANGELOG.md`](./CHANGELOG.md) (verified with [`scripts/extract-changelog.sh`](./scripts/extract-changelog.sh)). Pre-releases fall back to `## [Unreleased]` or GitHub-generated release notes if no explicit version heading is present.

## Release Target Matrix

The `build` job produces stripped release binaries (`[profile.release]` uses `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`, preserving default panic unwinding for clean TUI terminal restoration):

| Target Triple | Runner | Archive |
| :--- | :--- | :--- |
| `x86_64-unknown-linux-gnu` | `ubuntu-22.04` | `diffvet-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz` |
| `x86_64-unknown-linux-musl` | `ubuntu-22.04` (`musl-tools`) | `diffvet-vX.Y.Z-x86_64-unknown-linux-musl.tar.gz` |
| `aarch64-unknown-linux-gnu` | `ubuntu-24.04-arm` | `diffvet-vX.Y.Z-aarch64-unknown-linux-gnu.tar.gz` |
| `aarch64-unknown-linux-musl` | `ubuntu-24.04-arm` (`musl-tools`) | `diffvet-vX.Y.Z-aarch64-unknown-linux-musl.tar.gz` |
| `x86_64-apple-darwin` | `macos-latest` (cross) | `diffvet-vX.Y.Z-x86_64-apple-darwin.tar.gz` |
| `aarch64-apple-darwin` | `macos-latest` | `diffvet-vX.Y.Z-aarch64-apple-darwin.tar.gz` |
| `x86_64-pc-windows-msvc` | `windows-latest` | `diffvet-vX.Y.Z-x86_64-pc-windows-msvc.zip` |
| `aarch64-pc-windows-msvc` | `windows-11-arm` | `diffvet-vX.Y.Z-aarch64-pc-windows-msvc.zip` |

All archives are checksummed into `SHA256SUMS` and attached to the GitHub Release before `publish-crates` runs, so `cargo binstall diffvet` resolves pre-built binaries as soon as `diffvet` is published on `crates.io`.

---

## One-Time `crates.io` Setup (OIDC Trusted Publishing)

`publish-crates` supports **OIDC Trusted Publishing** (`rust-lang/crates-io-auth-action`) with an automatic fallback to a `CARGO_REGISTRY_TOKEN` secret for initial crate bootstrapping.

Because `crates.io` requires a crate to exist before Trusted Publishing can be configured on it:

1. **GitHub Environment:** Create a GitHub repository environment named `release` (Settings -> Environments -> `release`), optionally restricting deployment branches/tags to `v*` tags and/or requiring maintainer approval.
2. **Initial bootstrap (`v0.1.0`):** Either:
   - Temporarily store a `publish-new` + `publish-update` token in the `release` environment secret `CARGO_REGISTRY_TOKEN` for the first tag push, **or**
   - Publish the first `0.1.0` versions once manually in order (`diffvet-langs` -> `diffvet-core` -> `diffvet-tui` -> `diffvet`).
3. **Enable Trusted Publishing on `crates.io`:** For **each** of the four crates (`diffvet-langs`, `diffvet-core`, `diffvet-tui`, `diffvet`), open **Settings -> Trusted Publishing** on `crates.io` and add:
   - **Repository owner:** `jcucci`
   - **Repository name:** `diffvet`
   - **Workflow filename:** `release.yml`
   - **Environment name:** `release`
4. **Remove bootstrap secret:** Delete `CARGO_REGISTRY_TOKEN` from GitHub once Trusted Publishing is configured on all four crates so all subsequent releases use short-lived OIDC credentials.

---

## Step-by-Step Release Checklist

### 1. Prepare the Release PR

Create a release branch (never commit directly to `main`):

```bash
git checkout main
git pull --ff-only origin main
git checkout -b chore/release-vX.Y.Z
```

1. **Bump workspace versions** in [`Cargo.toml`](./Cargo.toml):
   - Update `[workspace.package].version = "X.Y.Z"`
   - Update all three internal `[workspace.dependencies]` entries (`diffvet-langs`, `diffvet-core`, `diffvet-tui`) to `version = "X.Y.Z"`
2. **Sync `Cargo.lock`**:
   ```bash
   cargo check --workspace
   ```
3. **Update [`CHANGELOG.md`](./CHANGELOG.md)**:
   - Move items from `## [Unreleased]` under a new `## [X.Y.Z] - YYYY-MM-DD` heading.
   - Leave an empty `## [Unreleased]` section at the top.
   - Verify extraction locally:
     ```bash
     bash scripts/extract-changelog.sh X.Y.Z
     ```
4. **Run local pre-flight checks**:
   ```bash
   cargo fmt --all -- --check
   cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
   cargo test --locked --workspace --all-features
   cargo package --locked -p diffvet-langs
   cargo publish --dry-run --locked -p diffvet-langs
   cargo package --workspace --locked --no-verify
   ```
5. **Commit, push, and merge the PR** to `main`:
   ```bash
   git commit -am "chore(release): prepare vX.Y.Z"
   git push -u origin chore/release-vX.Y.Z
   ```

### 2. Wait for CI on `main` (and Optional Dry-Run)

1. Wait until all required CI jobs (`fmt`, `clippy`, `test (ubuntu-latest)`, `test (macos-latest)`) finish green on `main` for the merge commit.
2. *(Optional, recommended before major/first releases)* Trigger a **dry-run** from GitHub Actions -> **Release** -> **Run workflow** (or via CLI):
   ```bash
   gh workflow run release.yml --ref main -f tag=vX.Y.Z
   ```
   A `workflow_dispatch` run always executes in dry-run mode: it validates versions, packages crates, builds all 8 cross-platform binaries, generates and verifies `SHA256SUMS`, and uploads `release-bundle-vX.Y.Z` without creating a GitHub Release or publishing to `crates.io`.

### 3. Tag and Publish

Pull the passing `main` commit and push an **annotated** tag:

```bash
git checkout main
git pull --ff-only origin main
git tag -a vX.Y.Z -m "Release vX.Y.Z"
git push origin vX.Y.Z
```

For pre-releases (for example `v0.1.0-alpha.1`), use the same flow with `version = "0.1.0-alpha.1"` in `Cargo.toml` and tag `v0.1.0-alpha.1`. The workflow automatically marks the GitHub Release as a pre-release.

### 4. Post-Release Verification

Once `.github/workflows/release.yml` finishes:

1. **Inspect GitHub Release & checksums:**
   ```bash
   gh release view vX.Y.Z
   ```
   Confirm all 8 target archives plus `SHA256SUMS` are attached and the release notes rendered cleanly.
2. **Verify `crates.io` publication:**
   Confirm `diffvet-langs`, `diffvet-core`, `diffvet-tui`, and `diffvet` are live at version `X.Y.Z`.
3. **Verify user install paths:**
   ```bash
   cargo binstall --dry-run diffvet
   cargo install --locked diffvet --version X.Y.Z
   diffvet --version
   ```

---

## Recovery & Rollback

- **Partial `crates.io` publish failure:** Re-running the failed `Release` workflow job is safe and idempotent. `release` updates assets with `--clobber`, and `publish-crates` skips any crate version already present on `crates.io` before continuing in dependency order.
- **Broken release on `crates.io`:** Published versions on `crates.io` are immutable and cannot be overwritten. Yank the affected crate versions and cut a patch release (`vX.Y.(Z+1)`):
  ```bash
  cargo yank --version X.Y.Z diffvet
  cargo yank --version X.Y.Z diffvet-tui
  cargo yank --version X.Y.Z diffvet-core
  cargo yank --version X.Y.Z diffvet-langs
  ```
