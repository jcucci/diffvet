; Standardized semantic captures for Scala (`lang-scala`).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block (Scala 2/3 `catch { case ... => ... }` and indented `catch case ... => ...`)
; ---------------------------------------------------------------------------
(catch_clause
  (case_block
    (case_clause) @catch_block))

(catch_clause
  (indented_cases
    (case_clause) @catch_block))

; ---------------------------------------------------------------------------
; @test_fn (ScalaTest `test(...)`/`ignore(...)`, MUnit `test(...)`, JUnit `@Test`)
; ---------------------------------------------------------------------------
; Curried `test("name") { ... }` / `test("name"): ...` (outer call wraps the test body)
(call_expression
  function: (call_expression
    function: (identifier) @_test_fn)
  (#match? @_test_fn "^(test|ignore)$")) @test_fn

; Uncurried `test("name", body)` with >= 2 arguments
(call_expression
  function: (identifier) @_test_fn
  arguments: (arguments
    (string)
    (_))
  (#match? @_test_fn "^(test|ignore)$")) @test_fn

(infix_expression
  left: (string)
  operator: (identifier) @_bdd_op
  (#eq? @_bdd_op "in")) @test_fn

(function_definition
  (annotation
    name: (type_identifier) @_test_attr)
  (#match? @_test_attr "^(Test|ParameterizedTest|RepeatedTest)$")) @test_fn

; ---------------------------------------------------------------------------
; @assertion (ScalaTest `assert*`/`should`, MUnit `assertEquals`, Predef `assert`/`require`)
; ---------------------------------------------------------------------------
(call_expression
  function: (identifier) @_assert_fn
  (#match? @_assert_fn "^(assert|assertResult|assertThrows|assertEquals|assertNotEquals|assertNoDiff|assertSame|intercept|fail)$")) @assertion

(call_expression
  function: (field_expression
    field: (identifier) @_assert_method)
  (#match? @_assert_method "^(assert[A-Z].*|assertEquals|assertNotEquals|fail)$")) @assertion

(infix_expression
  operator: (identifier) @_match_op
  (#match? @_match_op "^(shouldEqual|shouldBe|mustEqual|mustBe)$")) @assertion

; ---------------------------------------------------------------------------
; @log_call (println/print/Console.println/System.out.println, SLF4J/scala-logging/scribe)
; ---------------------------------------------------------------------------
(call_expression
  function: (identifier) @_print_fn
  (#match? @_print_fn "^(print|println)$")) @log_call

(call_expression
  function: (field_expression
    value: (_) @_console_recv
    field: (identifier) @_console_method)
  (#match? @_console_recv "(^|\\.)(Console|System\\.out|System\\.err)$")
  (#match? @_console_method "^(print|println|printf)$")) @log_call

(call_expression
  function: (field_expression
    value: (_) @_log_recv
    field: (identifier) @_log_method)
  (#match? @_log_recv "(?i)(^|\\.)(log|logger|logging)$")
  (#match? @_log_method "^(trace|debug|info|warn|error|fatal|log)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility (`private`, `private[scope]`, `protected`, `protected[scope]`)
; ---------------------------------------------------------------------------
(access_modifier) @visibility

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(function_definition) @function_def

; ---------------------------------------------------------------------------
; @suppression (`@nowarn`, `@SuppressWarnings`, `@Suppress`, `scalafix:off`, `wartremover:Suppress`)
; ---------------------------------------------------------------------------
(annotation
  name: (type_identifier) @_suppress_attr
  (#match? @_suppress_attr "^(nowarn|SuppressWarnings|Suppress)$")) @suppression

((comment) @suppression
  (#match? @suppression "(?i)(scalafix:off|scalastyle:off|wartremover:Suppress|NOSONAR|noinspection)"))

((block_comment) @suppression
  (#match? @suppression "(?i)(scalafix:off|scalastyle:off|wartremover:Suppress|NOSONAR|noinspection)"))
