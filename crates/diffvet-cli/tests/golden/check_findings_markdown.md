# diffvet Check Report

- **Scope:** `working tree`
- **Files:** 4 (2 Flagged, 1 Core Logic, 0 Tests, 1 Mechanical) · **LOC:** +13 / -3 (12.5% mechanical)
- **Findings:** 3 total (1 error, 2 warn, 0 info)

## Findings

### `src/service.rs`

| Severity | Location | Rule | Summary |
| :--- | :--- | :--- | :--- |
| `error` | `src/service.rs:L1-L1` | `sec.env-or-secret` | Potential Stripe API key detected |
| `warn` | `src/service.rs:L4-L4` | `code.stub-or-sleep` | Stub or placeholder `TODO` added |

#### Remediation Guidance
- `src/service.rs:L1-L1` (`sec.env-or-secret`): Remove sensitive values and environment files from the diff, load secrets from environment variables or a secret manager, and rotate any exposed credentials.
- `src/service.rs:L4-L4` (`code.stub-or-sleep`): Complete the stubbed implementation or track deferred work in an issue rather than leaving placeholder code in the diff.

### `src/worker.ts`

| Severity | Location | Rule | Summary |
| :--- | :--- | :--- | :--- |
| `warn` | `src/worker.ts:L4-L5` | `err.swallowed-catch` | Empty error handler swallows exceptions silently |

#### Remediation Guidance
- `src/worker.ts:L4-L5` (`err.swallowed-catch`): Log the error with context, handle a specific expected failure case, or rethrow/propagate the error instead of swallowing it silently.
