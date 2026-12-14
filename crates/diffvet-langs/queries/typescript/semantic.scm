; Standardized semantic captures for TypeScript, TSX, JavaScript, and JSX (`lang-typescript`).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block
; ---------------------------------------------------------------------------
(catch_clause) @catch_block

; ---------------------------------------------------------------------------
; @test_fn (Jest, Vitest, Mocha, Playwright, Node test runner)
; ---------------------------------------------------------------------------
(call_expression
  function: (identifier) @_test_callee
  (#match? @_test_callee "^(test|it|fit|xit|xtest)$")) @test_fn

(call_expression
  function: (member_expression
    object: (identifier) @_test_obj
    property: (property_identifier) @_test_mod)
  (#match? @_test_obj "^(test|it)$")
  (#match? @_test_mod "^(only|skip|todo|concurrent|sequential|fails|fixme|slow|fail)$")) @test_fn

(call_expression
  function: (call_expression
    function: (member_expression
      object: (identifier) @_each_obj
      property: (property_identifier) @_each_mod))
  (#match? @_each_obj "^(test|it)$")
  (#eq? @_each_mod "each")) @test_fn

; ---------------------------------------------------------------------------
; @assertion (expect(...), assert(...), assert.*(...), expect.*(...))
; ---------------------------------------------------------------------------
(call_expression
  function: (identifier) @_assert_fn
  (#match? @_assert_fn "^(expect|assert)$")) @assertion

(call_expression
  function: (member_expression
    object: (identifier) @_assert_obj
    property: (property_identifier) @_assert_prop)
  (#match? @_assert_obj "^(assert|expect)$")
  (#match? @_assert_prop "^(ok|equal|notEqual|strictEqual|notStrictEqual|deepEqual|deepStrictEqual|notDeepEqual|notDeepStrictEqual|throws|doesNotThrow|rejects|doesNotReject|match|doesNotMatch|fail|ifError|isTrue|isFalse|isNull|isNotNull|isDefined|isUndefined|include|notInclude|soft|poll|assertions|hasAssertions|unreachable)$")) @assertion

; ---------------------------------------------------------------------------
; @log_call (console.*, logger.*, log.*)
; ---------------------------------------------------------------------------
(call_expression
  function: (member_expression
    object: (identifier) @_console_obj
    property: (property_identifier) @_console_method)
  (#eq? @_console_obj "console")
  (#match? @_console_method "^(log|debug|info|warn|error|trace|dir|table)$")) @log_call

(call_expression
  function: (member_expression
    object: (identifier) @_logger_obj
    property: (property_identifier) @_logger_method)
  (#match? @_logger_obj "^(logger|log|pino|winston)$")
  (#match? @_logger_method "^(trace|debug|info|warn|error|fatal|log)$")) @log_call

(call_expression
  function: (member_expression
    object: (member_expression
      property: (property_identifier) @_this_logger)
    property: (property_identifier) @_this_log_method)
  (#match? @_this_logger "^(logger|log)$")
  (#match? @_this_log_method "^(trace|debug|info|warn|error|fatal|log)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility (export statements and TypeScript class accessibility modifiers)
; ---------------------------------------------------------------------------
(accessibility_modifier) @visibility

(export_statement
  "export" @visibility)

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(function_declaration) @function_def
(generator_function_declaration) @function_def
(method_definition) @function_def
(arrow_function) @function_def
(function_expression) @function_def

; ---------------------------------------------------------------------------
; @suppression (@ts-ignore, @ts-expect-error, eslint-disable, biome-ignore, etc.)
; ---------------------------------------------------------------------------
((comment) @suppression
  (#match? @suppression "(@ts-ignore|@ts-expect-error|@ts-nocheck|eslint-disable|biome-ignore|oxlint-disable|prettier-ignore|istanbul\\s+ignore|c8\\s+ignore|v8\\s+ignore)"))
