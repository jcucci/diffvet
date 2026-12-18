; Standardized semantic captures for C++ (`lang-cpp` primary dialect).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block
; ---------------------------------------------------------------------------
(catch_clause) @catch_block
(seh_except_clause) @catch_block

; ---------------------------------------------------------------------------
; @test_fn (GoogleTest, Catch2, doctest, and `test_*` functions)
; ---------------------------------------------------------------------------
(function_definition
  declarator: (function_declarator
    declarator: (identifier) @_test_name)
  (#match? @_test_name "^(TEST|TEST_F|TEST_P|TYPED_TEST|TYPED_TEST_P|TEST_CASE|SCENARIO|test_[A-Za-z0-9_]+|Test[A-Z][A-Za-z0-9_]*)$")) @test_fn

; ---------------------------------------------------------------------------
; @assertion (C/C++ assert, GoogleTest ASSERT_*/EXPECT_*, Catch2/doctest REQUIRE*/CHECK*)
; ---------------------------------------------------------------------------
(call_expression
  function: (identifier) @_assert_fn
  (#match? @_assert_fn "^(assert|static_assert|ASSERT_[A-Z0-9_]+|EXPECT_[A-Z0-9_]+|REQUIRE|REQUIRE_FALSE|REQUIRE_THROWS|REQUIRE_THROWS_AS|REQUIRE_NOTHROW|CHECK|CHECK_FALSE|CHECK_EQ|CHECK_NE|CHECK_THROWS|TEST_ASSERT[A-Z0-9_]*)$")) @assertion

; ---------------------------------------------------------------------------
; @log_call (printf/puts/syslog, spdlog, glog, std::cout/std::cerr streams)
; ---------------------------------------------------------------------------
(call_expression
  function: (identifier) @_c_log_fn
  (#match? @_c_log_fn "^(printf|vprintf|puts|perror|syslog|SPDLOG_TRACE|SPDLOG_DEBUG|SPDLOG_INFO|SPDLOG_WARN|SPDLOG_ERROR|SPDLOG_CRITICAL|LOG|DLOG|VLOG)$")) @log_call

(call_expression
  function: (qualified_identifier
    scope: (_) @_log_ns
    name: (identifier) @_log_fn)
  (#match? @_log_ns "(?i)(^|::)(spdlog|log|logger|std)$")
  (#match? @_log_fn "^(trace|debug|info|warn|error|critical|printf|puts)$")) @log_call

(call_expression
  function: (field_expression
    argument: (_) @_log_recv
    field: (field_identifier) @_log_method)
  (#match? @_log_recv "(?i)(^|\\.|->)(log|logger)$")
  (#match? @_log_method "^(trace|debug|info|warn|error|critical|log)$")) @log_call

; `std::cout << ...` / `std::cerr << ...`
(binary_expression
  left: (qualified_identifier) @_stream
  operator: "<<"
  (#match? @_stream "^(::)?std::(cout|cerr|clog)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility
; ---------------------------------------------------------------------------
(access_specifier) @visibility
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
