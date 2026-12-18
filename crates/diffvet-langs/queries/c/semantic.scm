; Standardized semantic captures for C (`lang-cpp` C dialect).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block (MSVC/Clang SEH `__except`)
; ---------------------------------------------------------------------------
(seh_except_clause) @catch_block

; ---------------------------------------------------------------------------
; @test_fn (`test_*` / `Test*` / Unity / Check test functions)
; ---------------------------------------------------------------------------
(function_definition
  declarator: (function_declarator
    declarator: (identifier) @_test_name)
  (#match? @_test_name "^(test_[A-Za-z0-9_]+|Test[A-Z][A-Za-z0-9_]*|TEST|TEST_F)$")) @test_fn

; ---------------------------------------------------------------------------
; @assertion (C `assert`, Unity `TEST_ASSERT*`, Check `ck_assert*`)
; ---------------------------------------------------------------------------
(call_expression
  function: (identifier) @_assert_fn
  (#match? @_assert_fn "^(assert|static_assert|_Static_assert|ck_assert[A-Za-z0-9_]*|TEST_ASSERT[A-Z0-9_]*|ASSERT_[A-Z0-9_]+|EXPECT_[A-Z0-9_]+)$")) @assertion

; ---------------------------------------------------------------------------
; @log_call (printf/puts/perror/syslog)
; ---------------------------------------------------------------------------
(call_expression
  function: (identifier) @_c_log_fn
  (#match? @_c_log_fn "^(printf|vprintf|puts|perror|syslog|LOG_INFO|LOG_WARN|LOG_ERROR|LOG_DEBUG|LOG_TRACE)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility
; ---------------------------------------------------------------------------
((storage_class_specifier) @visibility
  (#match? @visibility "^(static|extern)$"))

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(function_definition) @function_def

; ---------------------------------------------------------------------------
; @suppression (NOLINT*, #pragma GCC/clang diagnostic ignored, #pragma warning disable)
; ---------------------------------------------------------------------------
((comment) @suppression
  (#match? @suppression "(?i)(NOLINT|NOLINTNEXTLINE|NOLINTBEGIN|NOSONAR)"))

((preproc_call) @suppression
  (#match? @suppression "(?i)#\\s*pragma\\s+((GCC|clang)\\s+diagnostic\\s+ignored|warning\\s*(\\(|\\s+disable))"))
