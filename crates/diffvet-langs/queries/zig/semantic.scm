; Standardized semantic captures for Zig (`lang-zig`).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block (`expr catch ...`, `expr catch |err| { ... }`)
; ---------------------------------------------------------------------------
(catch_expression) @catch_block

; ---------------------------------------------------------------------------
; @test_fn (native `test "name" { ... }` and `test decl { ... }` declarations)
; ---------------------------------------------------------------------------
(test_declaration) @test_fn

; ---------------------------------------------------------------------------
; @assertion (`std.testing.expect*`, `testing.expect*`, `std.debug.assert`)
; ---------------------------------------------------------------------------
(call_expression
  function: (field_expression
    (_) @_assert_recv
    member: (identifier) @_assert_fn)
  (#match? @_assert_recv "(^|\\.)testing$")
  (#match? @_assert_fn "^(expect|expectEqual|expectEqualStrings|expectEqualSlices|expectEqualDeep|expectEqualSentinel|expectError|expectApproxEqAbs|expectApproxEqRel|expectFmt)$")) @assertion

(call_expression
  function: (field_expression
    (_) @_debug_recv
    member: (identifier) @_debug_fn)
  (#match? @_debug_recv "(^|\\.)debug$")
  (#eq? @_debug_fn "assert")) @assertion

; ---------------------------------------------------------------------------
; @log_call (`std.debug.print`, `std.log.*`, `log.*`)
; ---------------------------------------------------------------------------
(call_expression
  function: (field_expression
    (_) @_dbg_recv
    member: (identifier) @_dbg_fn)
  (#match? @_dbg_recv "(^|\\.)debug$")
  (#eq? @_dbg_fn "print")) @log_call

(call_expression
  function: (field_expression
    (_) @_log_recv
    member: (identifier) @_log_fn)
  (#match? @_log_recv "(?i)(^|\\.)(log|logger|scoped_log)$")
  (#match? @_log_fn "^(debug|info|warn|err|default|log)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility (`pub` on functions and top-level declarations)
; ---------------------------------------------------------------------------
(function_declaration
  "pub" @visibility)

(variable_declaration
  "pub" @visibility)

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(function_declaration) @function_def

; ---------------------------------------------------------------------------
; @suppression (linter/review suppression comments)
; ---------------------------------------------------------------------------
((comment) @suppression
  (#match? @suppression "(?i)(zig-lint:disable|nolint|NOSONAR)"))
