; Standardized semantic captures for C# (`lang-csharp`).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block
; ---------------------------------------------------------------------------
(catch_clause) @catch_block

; ---------------------------------------------------------------------------
; @test_fn (xUnit, NUnit, MSTest attributed test methods)
; ---------------------------------------------------------------------------
(method_declaration
  (attribute_list
    (attribute
      name: (_) @_attr_name))
  (#match? @_attr_name "^(.*\\.)?(Fact|Theory|Test|TestMethod|DataTestMethod|TestCase|TestCaseSource|StaFact|SkippableFact|SkippableTheory)(Attribute)?$")) @test_fn

; ---------------------------------------------------------------------------
; @assertion (xUnit/NUnit/MSTest Assert.*, Debug/Trace.Assert, FluentAssertions/Shouldly)
; ---------------------------------------------------------------------------
(invocation_expression
  function: (member_access_expression
    expression: (identifier) @_assert_recv
    name: [(identifier) @_assert_method
           (generic_name
             (identifier) @_assert_method)])
  (#match? @_assert_recv "^(Assert|CollectionAssert|StringAssert|ClassicAssert|Debug|Trace|Contract)$")
  (#match? @_assert_method "^(Assert|True|False|Equal|NotEqual|StrictEqual|NotStrictEqual|Same|NotSame|Null|NotNull|Empty|NotEmpty|Single|Contains|DoesNotContain|Throws|ThrowsAsync|ThrowsAny|ThrowsAnyAsync|IsType|IsNotType|IsAssignableFrom|Fail|Pass|That|IsTrue|IsFalse|AreEqual|AreNotEqual|AreSame|AreNotSame|IsNull|IsNotNull|IsInstanceOfType|IsNotInstanceOfType|InRange|NotInRange|Matches|DoesNotMatch|StartsWith|EndsWith|Equivalent|Multiple|All)$")) @assertion

(invocation_expression
  function: (member_access_expression
    name: [(identifier) @_fluent_method
           (generic_name
             (identifier) @_fluent_method)])
  (#match? @_fluent_method "^(Should|ShouldBe|ShouldNotBe|ShouldBeTrue|ShouldBeFalse|ShouldBeNull|ShouldNotBeNull|ShouldContain|ShouldNotContain|ShouldThrow|ShouldThrowAsync)$")) @assertion

; ---------------------------------------------------------------------------
; @log_call (Console/Debug/Trace writes, ILogger, Serilog, NLog)
; ---------------------------------------------------------------------------
(invocation_expression
  function: (member_access_expression
    expression: (identifier) @_log_recv
    name: [(identifier) @_log_method
           (generic_name
             (identifier) @_log_method)])
  (#match? @_log_recv "^(Console|Debug|Trace|Log)$")
  (#match? @_log_method "^(Write|WriteLine|WriteIf|WriteLineIf|Print|TraceInformation|TraceWarning|TraceError|Verbose|Debug|Information|Warning|Error|Fatal)$")) @log_call

(invocation_expression
  function: (member_access_expression
    name: [(identifier) @_ilogger_method
           (generic_name
             (identifier) @_ilogger_method)])
  (#match? @_ilogger_method "^(Log|LogTrace|LogDebug|LogInformation|LogWarning|LogError|LogCritical)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility
; ---------------------------------------------------------------------------
((modifier) @visibility
  (#match? @visibility "^(public|private|protected|internal|file)$"))

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(method_declaration) @function_def
(constructor_declaration) @function_def
(local_function_statement) @function_def
(operator_declaration) @function_def
(destructor_declaration) @function_def

; ---------------------------------------------------------------------------
; @suppression (#pragma warning disable, [SuppressMessage], ReSharper/NOSONAR)
; ---------------------------------------------------------------------------
((preproc_pragma) @suppression
  (#match? @suppression "(?i)warning\\s+disable"))

(attribute
  name: (_) @_suppress_attr
  (#match? @_suppress_attr "(^|\\.)SuppressMessage(Attribute)?$")) @suppression

((comment) @suppression
  (#match? @suppression "(?i)(ReSharper\\s+disable|NOSONAR|pragma\\s+warning\\s+disable)"))
