; Standardized semantic captures for Dart (`lang-dart`).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block (`catch (e) { ... }`, `on Exception catch (e) { ... }`, `on Exception { ... }`)
; ---------------------------------------------------------------------------
(try_statement
  (catch_clause)
  .
  (block) @catch_block)

(try_statement
  type: (type)
  .
  (block) @catch_block)

; ---------------------------------------------------------------------------
; @test_fn (`package:test` `test(...)`, Flutter `testWidgets(...)`)
; ---------------------------------------------------------------------------
(call_expression
  function: (identifier) @_test_fn
  (#match? @_test_fn "^(test|testWidgets)$")) @test_fn

; ---------------------------------------------------------------------------
; @assertion (`expect`, `expectLater`, `assert`, `fail`, `verify`)
; ---------------------------------------------------------------------------
(assert_statement) @assertion

(call_expression
  function: (identifier) @_assert_fn
  (#match? @_assert_fn "^(expect|expectLater|fail|verify|verifyNever|verifyInOrder)$")) @assertion

; ---------------------------------------------------------------------------
; @log_call (`print`, `debugPrint`, `developer.log`, `logger.*` / `log.*`)
; ---------------------------------------------------------------------------
(call_expression
  function: (identifier) @_print_fn
  (#match? @_print_fn "^(print|debugPrint)$")) @log_call

(call_expression
  function: (member_expression
    object: (_) @_dev_recv
    property: (identifier) @_dev_method)
  (#match? @_dev_recv "(^|\\.)developer$")
  (#eq? @_dev_method "log")) @log_call

(call_expression
  function: (member_expression
    object: (_) @_log_recv
    property: (identifier) @_log_method)
  (#match? @_log_recv "(?i)(^|\\.)(log|logger|logging)$")
  (#match? @_log_method "^(t|d|i|w|e|f|v|trace|debug|info|warning|warn|error|severe|shout|fine|finer|finest|config|wtf|fatal|log)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility (public non-underscore-prefixed declarations)
; ---------------------------------------------------------------------------
(class_declaration
  name: (identifier) @visibility
  (#match? @visibility "^[A-Za-z]"))

(mixin_declaration
  (identifier) @visibility
  (#match? @visibility "^[A-Za-z]"))

(enum_declaration
  name: (identifier) @visibility
  (#match? @visibility "^[A-Za-z]"))

(function_declaration
  signature: (function_signature
    name: (identifier) @visibility)
  (#match? @visibility "^[A-Za-z]"))

(method_declaration
  signature: (method_signature
    (function_signature
      name: (identifier) @visibility))
  (#match? @visibility "^[A-Za-z]"))

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(function_declaration) @function_def
(method_declaration) @function_def
(getter_declaration) @function_def
(setter_declaration) @function_def
(local_function_declaration) @function_def

; ---------------------------------------------------------------------------
; @suppression (`// ignore:`, `// ignore_for_file:`, `NOSONAR`)
; ---------------------------------------------------------------------------
((comment) @suppression
  (#match? @suppression "(?i)(ignore:|ignore_for_file:|NOSONAR)"))

((block_comment) @suppression
  (#match? @suppression "(?i)(ignore:|ignore_for_file:|NOSONAR)"))
