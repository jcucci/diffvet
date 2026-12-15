Please address the following code review findings from diffvet:

**Scope:** `working tree` (2 files changed, +24 / -6)

## Confirmed Automated Findings

### `src/auth.rs`
- `src/auth.rs:L12-L12` **[error]** (`sec.env-or-secret`): Potential API key detected
  - Remediation: Remove hardcoded credentials and load keys from Vault.
- `src/auth.rs:L24-L31` **[warn]** (`err.swallowed-catch`): Empty catch block swallows errors
  - Remediation: Handle, log, or rethrow the error instead of swallowing it silently.

### `tests/auth_test.rs`
- `tests/auth_test.rs:L40-L42` **[error]** (`test.skipped-or-disabled`): Test marked as ignored
  - Remediation: Remove the skip/ignore marker and fix the underlying test failure.

## Reviewer Feedback

### Overall
- Please run the full integration test suite before requesting re-review.

### `src/auth.rs`
- `src/auth.rs` (file): Keep token parsing independent of HTTP framework types.
- `src/auth.rs:L18-L22`: Reject expired tokens before verifying the signature.
  Also add a unit test covering clock skew.
  ````
  // Example markdown fence inside snippet: ```rust
  if token.is_expired(now) {
      return Err(AuthError::Expired);
  }
  ````
- `src/auth.rs:L50-L62`: Split retry backoff logic into a pure helper so it is easy to test.

Fix each item cleanly, ensure builds and tests pass, and leave unrelated files untouched.
