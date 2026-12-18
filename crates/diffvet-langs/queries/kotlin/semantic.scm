; Standardized semantic captures for Kotlin (`lang-kotlin`).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block
; ---------------------------------------------------------------------------
(catch_block) @catch_block

; ---------------------------------------------------------------------------
; @test_fn (kotlin.test / JUnit 4/5 annotated test functions)
; ---------------------------------------------------------------------------
(function_declaration
  (modifiers
    (annotation
      (user_type
        (identifier) @_test_attr)))
  (#match? @_test_attr "^(Test|ParameterizedTest|RepeatedTest|TestFactory|TestTemplate)$")) @test_fn

(function_declaration
  (modifiers
    (annotation
      (constructor_invocation
        (user_type
          (identifier) @_test_attr))))
  (#match? @_test_attr "^(Test|ParameterizedTest|RepeatedTest|TestFactory|TestTemplate)$")) @test_fn

; ---------------------------------------------------------------------------
; @assertion (kotlin.test, JUnit, AssertJ, Kotest, MockK)
; ---------------------------------------------------------------------------
; Direct assertion calls: `assertEquals(...)`, `assertTrue(...)`, `assertFailsWith(...)`, `assertThat(...)`
(call_expression
  .
  (identifier) @_assert_fn
  (#match? @_assert_fn "^(assert|assertEquals|assertNotEquals|assertContentEquals|assertTrue|assertFalse|assertNull|assertNotNull|assertSame|assertNotSame|assertIs|assertIsNot|assertContains|assertFails|assertFailsWith|assertThrows|assertDoesNotThrow|assertThat|assertAll|expect|fail|verify)$")) @assertion

; Qualified assertion calls: `Assertions.assertEquals(...)`, `Assert.assertTrue(...)`
(call_expression
  .
  (navigation_expression
    (_) @_assert_recv
    (identifier) @_assert_method)
  (#match? @_assert_recv "^(.*\\.)?(Assertions|Assert|Assumptions|MatcherAssert|Mockito)$")
  (#match? @_assert_method "^(assert[A-Z].*|assume[A-Z].*|fail|verify)$")) @assertion

; Kotest / infix assertions: `actual shouldBe expected`, `result shouldNotBe null`
(infix_expression
  (identifier) @_kotest_op
  (#match? @_kotest_op "^(shouldBe|shouldNotBe|shouldEqual|shouldContain|shouldNotContain|shouldHave|shouldMatch|shouldStartWith|shouldEndWith)$")) @assertion

; ---------------------------------------------------------------------------
; @log_call (println/print debug calls, SLF4J/Log4j/kotlin-logging/Android Log)
; ---------------------------------------------------------------------------
(call_expression
  .
  (identifier) @_print_fn
  (#match? @_print_fn "^(print|println)$")) @log_call

(call_expression
  .
  (navigation_expression
    (_) @_log_recv
    (identifier) @_log_method)
  (#match? @_log_recv "(?i)(^|\\.)(log|logger|logging)$")
  (#match? @_log_method "^(trace|debug|info|warn|error|fatal|log|v|d|i|w|e|wtf)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility
; ---------------------------------------------------------------------------
(visibility_modifier) @visibility

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(function_declaration) @function_def
(secondary_constructor) @function_def

; ---------------------------------------------------------------------------
; @suppression (@Suppress, @SuppressWarnings, @file:Suppress, detekt/ktlint comments)
; ---------------------------------------------------------------------------
(annotation
  (constructor_invocation
    (user_type
      (identifier) @_suppress_attr))
  (#match? @_suppress_attr "^(Suppress|SuppressWarnings)$")) @suppression

(file_annotation
  (constructor_invocation
    (user_type
      (identifier) @_file_suppress))
  (#match? @_file_suppress "^(Suppress|SuppressWarnings)$")) @suppression

((line_comment) @suppression
  (#match? @suppression "(?i)(NOSONAR|noinspection|ktlint-disable)"))

((block_comment) @suppression
  (#match? @suppression "(?i)(NOSONAR|noinspection|ktlint-disable)"))
