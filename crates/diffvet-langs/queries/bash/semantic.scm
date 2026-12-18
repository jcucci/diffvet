; Standardized semantic captures for Bash / Shell (`lang-bash`).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block (`cmd || { ... }`, `cmd || true`, `cmd || :`, `trap '' ERR`)
; ---------------------------------------------------------------------------
(list
  "||"
  (compound_statement)) @catch_block

(list
  "||"
  (command
    name: (command_name
      (word) @_noop_fallback))
  (#match? @_noop_fallback "^(true|:)$")) @catch_block

(command
  name: (command_name
    (word) @_trap_cmd)
  argument: [
    (raw_string) @_trap_action
    (string) @_trap_action
  ]
  argument: (word) @_trap_sig
  (#eq? @_trap_cmd "trap")
  (#match? @_trap_action "^(''|\"\")$")
  (#match? @_trap_sig "^(ERR|EXIT)$")) @catch_block

; ---------------------------------------------------------------------------
; @test_fn (`test_*` shell test functions)
; ---------------------------------------------------------------------------
(function_definition
  name: (word) @_test_name
  (#match? @_test_name "^test_")) @test_fn

; ---------------------------------------------------------------------------
; @assertion (`assert`, `assert_*` helper commands)
; ---------------------------------------------------------------------------
(command
  name: (command_name
    (word) @_assert_cmd)
  (#match? @_assert_cmd "^assert(_|$)")) @assertion

; ---------------------------------------------------------------------------
; @log_call (`echo`, `printf`, `logger`)
; ---------------------------------------------------------------------------
(command
  name: (command_name
    (word) @_log_cmd)
  (#match? @_log_cmd "^(echo|printf|logger)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility (`export` declarations and public non-underscore functions)
; ---------------------------------------------------------------------------
(declaration_command
  "export") @visibility

(function_definition
  name: (word) @visibility
  (#match? @visibility "^[A-Za-z]"))

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(function_definition) @function_def

; ---------------------------------------------------------------------------
; @suppression (`# shellcheck disable=...`, `set +e`, `set +o errexit`)
; ---------------------------------------------------------------------------
((comment) @suppression
  (#match? @suppression "(?i)^#\\s*shellcheck\\b.*\\bdisable="))

(command
  name: (command_name
    (word) @_set_cmd)
  argument: (word) @_set_flag
  (#eq? @_set_cmd "set")
  (#match? @_set_flag "^\\+[A-Za-z]*e[A-Za-z]*$")) @suppression

(command
  name: (command_name
    (word) @_set_opt_cmd)
  argument: (word) @_set_opt_flag
  .
  argument: (word) @_set_opt_name
  (#eq? @_set_opt_cmd "set")
  (#eq? @_set_opt_flag "+o")
  (#eq? @_set_opt_name "errexit")) @suppression
