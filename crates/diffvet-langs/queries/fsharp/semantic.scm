; Standardized semantic captures for F# (`lang-fsharp`, `.fs` / `.fsx`).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block (`try ... with | pattern -> ...`)
; ---------------------------------------------------------------------------
(try_expression
  (rules
    (rule) @catch_block))

; ---------------------------------------------------------------------------
; @test_fn (xUnit/NUnit `[<Fact>]`/`[<Theory>]`/`[<Test>]` and Expecto `testCase`/`test`)
; ---------------------------------------------------------------------------
(declaration_expression
  (attributes
    (attribute
      (simple_type
        (long_identifier
          (identifier) @_test_attr))))
  (function_or_value_defn
    (function_declaration_left))
  (#match? @_test_attr "^(Fact|Theory|Test|TestCase|TestMethod|Property|FsCheckProperty)$")) @test_fn

(value_declaration
  (attributes
    (attribute
      (simple_type
        (long_identifier
          (identifier) @_test_attr))))
  (function_or_value_defn
    (function_declaration_left))
  (#match? @_test_attr "^(Fact|Theory|Test|TestCase|TestMethod|Property|FsCheckProperty)$")) @test_fn

(member_defn
  (attributes
    (attribute
      (simple_type
        (long_identifier
          (identifier) @_test_attr))))
  (method_or_prop_defn)
  (#match? @_test_attr "^(Fact|Theory|Test|TestCase|TestMethod|Property|FsCheckProperty)$")) @test_fn

(application_expression
  .
  (long_identifier_or_op
    (identifier) @_expecto_fn)
  (#match? @_expecto_fn "^(testCase|testCaseAsync|testCaseTask|ptestCase|ptestCaseAsync|ptestCaseTask|ftestCase|testProperty)$")) @test_fn

; ---------------------------------------------------------------------------
; @assertion (xUnit/NUnit `Assert.*`, Expecto `Expect.*`, FsUnit `should`, `assert`)
; ---------------------------------------------------------------------------
(application_expression
  .
  (long_identifier_or_op
    (long_identifier
      (identifier) @_assert_mod
      (identifier) @_assert_fn .))
  (#match? @_assert_mod "^(Assert|Expect|CollectionAssert|StringAssert|ClassicAssert)$")
  (#match? @_assert_fn "^[A-Za-z_][A-Za-z0-9_]*$")) @assertion

(application_expression
  .
  (long_identifier_or_op
    (identifier) @_assert_bare)
  (#match? @_assert_bare "^(should|shouldEqual|shouldNotEqual)$")) @assertion

(prefixed_expression
  "assert") @assertion

; ---------------------------------------------------------------------------
; @log_call (printfn/printf/eprintfn, Console.WriteLine, Debug.WriteLine, ILogger.Log*)
; ---------------------------------------------------------------------------
(application_expression
  .
  (long_identifier_or_op
    (identifier) @_print_fn)
  (#match? @_print_fn "^(printfn|printf|eprintfn|eprintf)$")) @log_call

(application_expression
  .
  (long_identifier_or_op
    (long_identifier
      (identifier) @_console_mod
      (identifier) @_console_fn .))
  (#match? @_console_mod "^(Console|Debug|Trace)$")
  (#match? @_console_fn "^(Write|WriteLine)$")) @log_call

(application_expression
  .
  (long_identifier_or_op
    (long_identifier
      (identifier) @_log_recv
      (identifier) @_log_method .))
  (#match? @_log_recv "(?i)(log|logger|logging)$")
  (#match? @_log_method "^(LogTrace|LogDebug|LogInformation|LogWarning|LogError|LogCritical|Log|Trace|Debug|Info|Information|Warn|Warning|Error|Fatal|Critical|trace|debug|info|warn|warning|error|fatal)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility (`public`, `internal`, `private`)
; ---------------------------------------------------------------------------
(access_modifier) @visibility

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(declaration_expression
  (function_or_value_defn
    (function_declaration_left))) @function_def

(value_declaration
  (function_or_value_defn
    (function_declaration_left))) @function_def

(member_defn
  (method_or_prop_defn)) @function_def

; ---------------------------------------------------------------------------
; @suppression (`#nowarn`, `[<SuppressMessage(...)>]`, `#pragma warning disable`)
; ---------------------------------------------------------------------------
((compiler_directive_decl) @suppression
  (#match? @suppression "(?i)^#nowarn"))

(attribute
  (simple_type
    (long_identifier
      (identifier) @_suppress_attr))
  (#match? @_suppress_attr "^SuppressMessage(Attribute)?$")) @suppression

((line_comment) @suppression
  (#match? @suppression "(?i)(fsharplint:disable|NOSONAR)"))

((block_comment) @suppression
  (#match? @suppression "(?i)(fsharplint:disable|NOSONAR)"))
