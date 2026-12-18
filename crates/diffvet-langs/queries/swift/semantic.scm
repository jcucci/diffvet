; Standardized semantic captures for Swift (`lang-swift`).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block
; ---------------------------------------------------------------------------
(catch_block) @catch_block

; ---------------------------------------------------------------------------
; @test_fn (XCTest `func test*()` and Swift Testing `@Test func ...()`)
; ---------------------------------------------------------------------------
(function_declaration
  name: (simple_identifier) @_test_name
  (#match? @_test_name "^test[A-Z_]")) @test_fn

(function_declaration
  (modifiers
    (attribute
      (user_type
        (type_identifier) @_test_attr)))
  (#eq? @_test_attr "Test")) @test_fn

; ---------------------------------------------------------------------------
; @assertion (XCTest `XCTAssert*`/`XCTFail`/`XCTUnwrap`, Swift Testing `#expect`/`#require`, `assert`)
; ---------------------------------------------------------------------------
(call_expression
  (simple_identifier) @_assert_fn
  (#match? @_assert_fn "^(XCTAssert[A-Za-z0-9_]*|XCTFail|XCTUnwrap|assert|assertionFailure)$")) @assertion

(macro_invocation
  (simple_identifier) @_test_macro
  (#match? @_test_macro "^(expect|require)$")) @assertion

; ---------------------------------------------------------------------------
; @log_call (print/debugPrint/dump/NSLog/os_log, os.Logger / swift-log)
; ---------------------------------------------------------------------------
(call_expression
  (simple_identifier) @_print_fn
  (#match? @_print_fn "^(print|debugPrint|dump|NSLog|os_log)$")) @log_call

(call_expression
  (navigation_expression
    (_) @_log_recv
    (navigation_suffix
      (simple_identifier) @_log_method))
  (#match? @_log_recv "(?i)(^|\\.)(log|logger)$")
  (#match? @_log_method "^(trace|debug|info|notice|warning|error|critical|fault|log)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility (`open`, `public`, `package`, `internal`, `fileprivate`, `private`)
; ---------------------------------------------------------------------------
(visibility_modifier) @visibility

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(function_declaration) @function_def
(init_declaration) @function_def
(deinit_declaration) @function_def

; ---------------------------------------------------------------------------
; @suppression (swiftlint:disable, NOSONAR)
; ---------------------------------------------------------------------------
((comment) @suppression
  (#match? @suppression "(?i)(swiftlint:disable|NOSONAR)"))

((multiline_comment) @suppression
  (#match? @suppression "(?i)(swiftlint:disable|NOSONAR)"))
