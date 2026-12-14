; Standardized semantic captures for Go (`lang-go`).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block (`if err != nil { ... }` error-handling blocks)
; ---------------------------------------------------------------------------
(if_statement
  condition: (binary_expression
    left: (identifier) @_err_var
    operator: "!="
    right: (nil))
  (#match? @_err_var "(?i)(^err$|_err$|Err$)")) @catch_block

; ---------------------------------------------------------------------------
; @test_fn (Test*, Benchmark*, Fuzz*, Example*, and t.Run/b.Run subtests)
; ---------------------------------------------------------------------------
(function_declaration
  name: (identifier) @_test_name
  (#match? @_test_name "^(Test|Benchmark|Fuzz|Example)[A-Z_]")) @test_fn

(call_expression
  function: (selector_expression
    operand: (identifier) @_t_recv
    field: (field_identifier) @_run_method)
  (#match? @_t_recv "^[tbf]$")
  (#eq? @_run_method "Run")) @test_fn

; ---------------------------------------------------------------------------
; @assertion (testing.T Error/Fatal/Fail and testify assert/require)
; ---------------------------------------------------------------------------
(call_expression
  function: (selector_expression
    operand: (identifier) @_testing_recv
    field: (field_identifier) @_testing_method)
  (#match? @_testing_recv "^[tbf]$")
  (#match? @_testing_method "^(Error|Errorf|Fatal|Fatalf|Fail|FailNow)$")) @assertion

(call_expression
  function: (selector_expression
    operand: (identifier) @_testify_pkg
    field: (field_identifier) @_testify_fn)
  (#match? @_testify_pkg "^(assert|require)$")) @assertion

; ---------------------------------------------------------------------------
; @log_call (fmt.Print*, log.*, slog.*, logger.*)
; ---------------------------------------------------------------------------
(call_expression
  function: (selector_expression
    operand: (identifier) @_fmt_pkg
    field: (field_identifier) @_fmt_fn)
  (#eq? @_fmt_pkg "fmt")
  (#match? @_fmt_fn "^(Print|Printf|Println)$")) @log_call

(call_expression
  function: (selector_expression
    operand: (identifier) @_log_pkg
    field: (field_identifier) @_log_fn)
  (#match? @_log_pkg "^(log|slog|logger|zap|zerolog)$")
  (#match? @_log_fn "^(Print|Printf|Println|Debug|DebugContext|Info|InfoContext|Warn|WarnContext|Error|ErrorContext|Log|LogAttrs|Fatal|Fatalf|Fatalln|Panic|Panicf|Panicln)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility (Go exported identifiers start with an uppercase ASCII letter)
; ---------------------------------------------------------------------------
(function_declaration
  name: (identifier) @visibility
  (#match? @visibility "^[A-Z]"))

(method_declaration
  name: (field_identifier) @visibility
  (#match? @visibility "^[A-Z]"))

(type_spec
  name: (type_identifier) @visibility
  (#match? @visibility "^[A-Z]"))

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(function_declaration) @function_def
(method_declaration) @function_def
(func_literal) @function_def

; ---------------------------------------------------------------------------
; @suppression (//nolint, //lint:ignore, //gosec, //noinspection)
; ---------------------------------------------------------------------------
((comment) @suppression
  (#match? @suppression "(?i)(//|/\\*)\\s*(nolint|lint:ignore|noinspection|#?gosec)"))
