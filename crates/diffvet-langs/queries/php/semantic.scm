; Standardized semantic captures for PHP (`lang-php`).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block
; ---------------------------------------------------------------------------
(catch_clause) @catch_block

; ---------------------------------------------------------------------------
; @test_fn (PHPUnit `test*` methods, `#[Test]` attribute, Pest `it`/`test`)
; ---------------------------------------------------------------------------
(method_declaration
  name: (name) @_test_name
  (#match? @_test_name "^test[A-Z_]")) @test_fn

(method_declaration
  attributes: (attribute_list
    (attribute_group
      (attribute
        [(name) @_test_attr
         (qualified_name (name) @_test_attr)])))
  (#match? @_test_attr "^(Test|TestWith)$")) @test_fn

(function_call_expression
  function: (name) @_pest_test
  (#match? @_pest_test "^(it|test)$")) @test_fn

; ---------------------------------------------------------------------------
; @assertion (PHPUnit `$this->assert*`, `self::assert*`, `Assert::assert*`, PHP `assert`, Pest `expect`)
; ---------------------------------------------------------------------------
(member_call_expression
  name: (name) @_assert_method
  (#match? @_assert_method "^(assert[A-Z].*|expectException.*|fail)$")) @assertion

(scoped_call_expression
  scope: (_) @_assert_scope
  name: (name) @_scoped_assert
  (#match? @_assert_scope "(?i)(^|\\\\)(self|static|parent|Assert)$")
  (#match? @_scoped_assert "^(assert[A-Z].*|fail)$")) @assertion

(function_call_expression
  function: (name) @_assert_fn
  (#match? @_assert_fn "^(assert|expect)$")) @assertion

; ---------------------------------------------------------------------------
; @log_call (var_dump/dd/print_r/dump, PSR-3 Logger, Laravel Log::*)
; ---------------------------------------------------------------------------
(function_call_expression
  function: (name) @_debug_fn
  (#match? @_debug_fn "^(var_dump|dd|print_r|dump|error_log|syslog)$")) @log_call

(member_call_expression
  object: (_) @_log_obj
  name: (name) @_log_method
  (#match? @_log_obj "(?i)(^|\\$|->|_)(log|logger)$")
  (#match? @_log_method "^(emergency|alert|critical|error|warning|notice|info|debug|log)$")) @log_call

(scoped_call_expression
  scope: (_) @_log_class
  name: (name) @_static_log
  (#match? @_log_class "(?i)(^|\\\\)(Log|Logger)$")
  (#match? @_static_log "^(emergency|alert|critical|error|warning|notice|info|debug|log)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility
; ---------------------------------------------------------------------------
(visibility_modifier) @visibility

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(function_definition) @function_def
(method_declaration) @function_def

; ---------------------------------------------------------------------------
; @suppression (@phpstan-ignore, @psalm-suppress, phpcs:ignore/disable, NOSONAR)
; ---------------------------------------------------------------------------
((comment) @suppression
  (#match? @suppression "(?i)(@phpstan-ignore|@psalm-suppress|phpcs:(ignore|disable)|NOSONAR)"))
