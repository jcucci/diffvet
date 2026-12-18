; Standardized semantic captures for Java (`lang-java`).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block
; ---------------------------------------------------------------------------
(catch_clause) @catch_block

; ---------------------------------------------------------------------------
; @test_fn (JUnit 4/5 & TestNG annotated test methods)
; ---------------------------------------------------------------------------
(method_declaration
  (modifiers
    (marker_annotation
      name: (_) @_test_attr))
  (#match? @_test_attr "^(.*\\.)?(Test|ParameterizedTest|RepeatedTest|TestFactory|TestTemplate)$")) @test_fn

(method_declaration
  (modifiers
    (annotation
      name: (_) @_test_attr))
  (#match? @_test_attr "^(.*\\.)?(Test|ParameterizedTest|RepeatedTest|TestFactory|TestTemplate)$")) @test_fn

; ---------------------------------------------------------------------------
; @assertion (Java `assert`, JUnit, TestNG, AssertJ, Hamcrest, Mockito)
; ---------------------------------------------------------------------------
(assert_statement) @assertion

; Qualified JUnit/TestNG/AssertJ/Hamcrest/Mockito calls: `Assertions.assertEquals(...)`, `Assert.assertTrue(...)`
(method_invocation
  object: (_) @_assert_recv
  name: (identifier) @_assert_method
  (#match? @_assert_recv "^(.*\\.)?(Assertions|Assert|Assumptions|MatcherAssert|Mockito|BDDMockito|SoftAssertions)$")
  (#match? @_assert_method "^(assert[A-Z].*|assume[A-Z].*|fail|verify|verifyNoInteractions|verifyNoMoreInteractions)$")) @assertion

; Statically imported JUnit/TestNG/AssertJ/Hamcrest assertions: `assertEquals(...)`, `assertThat(...)`
(method_invocation
  !object
  name: (identifier) @_static_assert
  (#match? @_static_assert "^(assertEquals|assertNotEquals|assertTrue|assertFalse|assertNull|assertNotNull|assertSame|assertNotSame|assertArrayEquals|assertIterableEquals|assertLinesMatch|assertThrows|assertThrowsExactly|assertDoesNotThrow|assertTimeout|assertTimeoutPreemptively|assertInstanceOf|assertAll|assertThat|assertThatThrownBy|assertThatCode|assertThatExceptionOfType|assertThatNoException|fail|verify)$")) @assertion

; ---------------------------------------------------------------------------
; @log_call (SLF4J, Log4j, java.util.logging, System.out/err prints)
; ---------------------------------------------------------------------------
; `System.out.println(...)`, `System.err.printf(...)`
(method_invocation
  object: (field_access
    object: (identifier) @_sys_obj
    field: (identifier) @_sys_stream)
  name: (identifier) @_sys_method
  (#eq? @_sys_obj "System")
  (#match? @_sys_stream "^(out|err)$")
  (#match? @_sys_method "^(print|println|printf|write)$")) @log_call

; SLF4J / Log4j / JUL logger receivers: `logger.info(...)`, `log.error(...)`, `LOG.severe(...)`
(method_invocation
  object: (_) @_log_recv
  name: (identifier) @_log_method
  (#match? @_log_recv "(?i)(^|\\.)(log|logger|logging)$")
  (#match? @_log_method "^(trace|debug|info|warn|error|fatal|log|severe|warning|fine|finer|finest|config|entering|exiting|throwing)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility
; ---------------------------------------------------------------------------
(modifiers
  ["public" "protected" "private"] @visibility)

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(method_declaration) @function_def
(constructor_declaration) @function_def
(compact_constructor_declaration) @function_def

; ---------------------------------------------------------------------------
; @suppression (@SuppressWarnings, SpotBugs/PMD/Checkstyle/Sonar comments)
; ---------------------------------------------------------------------------
(annotation
  name: (_) @_suppress_attr
  (#match? @_suppress_attr "^(.*\\.)?(SuppressWarnings|SuppressFBWarnings)$")) @suppression

(marker_annotation
  name: (_) @_suppress_attr
  (#match? @_suppress_attr "^(.*\\.)?(SuppressWarnings|SuppressFBWarnings)$")) @suppression

((line_comment) @suppression
  (#match? @suppression "(?i)(NOSONAR|NOPMD|CHECKSTYLE:OFF|noinspection)"))

((block_comment) @suppression
  (#match? @suppression "(?i)(NOSONAR|NOPMD|CHECKSTYLE:OFF|noinspection)"))
