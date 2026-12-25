# Hunk Boundary Regression Fixtures

Each subdirectory in this folder is a self-contained before/after diff fixture automatically verified by `cargo test -p diffvet-core --test hunk_boundaries` and `cargo run -p diffvet-core --example hunk_audit -- --fixtures crates/diffvet-core/tests/fixtures/hunk_boundaries`.

## Fixture Layout

```text
<case_name>/
  case.toml
  before.<ext>
  after.<ext>
```

### `case.toml` Fields

- `description`: Short summary of the edit shape and why it matters.
- `status`: `"fixed"` (hard regression assertion in `cargo test`) or `"known_bad"` (tracked open issue; `cargo test` fails with a promotion reminder as soon as a fix cures it).
- `category`: Root-cause bucket (e.g. `slider_closing_brace`, `unrecognized_closing_line`, `adjacent_opposite_kind`).
- `file_name` (optional): Virtual filename passed to Tree-sitter language detection (defaults to `sample.<ext>`).
- `algorithm` (optional): `histogram` (default), `patience`, or `myers`.
- `expected_first_changed_contains` (optional): Substring expected in the first changed non-blank line after slider refinement.

## Iteration Workflow

1. Mine real commits in `diffvet` or any other repository:
   ```bash
   cargo run -p diffvet-core --example hunk_audit -- --repo /path/to/repo --commits 100 --slidable-only
   ```
2. Export interesting cases as starter fixtures:
   ```bash
   cargo run -p diffvet-core --example hunk_audit -- --repo /path/to/repo --commits 100 --slidable-only --export-dir /tmp/hunk-exports
   ```
3. Minimize an exported case into a directory here with `status = "known_bad"`.
4. Implement the fix in `diffvet-langs` / `diffvet-core`, run `cargo test -p diffvet-core --test hunk_boundaries`, promote cured cases to `status = "fixed"`, and re-run `hunk_audit` against the repo to confirm improvement with zero regressions.
