; Standardized semantic captures for Python (`lang-python`).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block
; ---------------------------------------------------------------------------
(except_clause) @catch_block

; ---------------------------------------------------------------------------
; @test_fn (pytest / unittest `def test_*` functions and methods)
; ---------------------------------------------------------------------------
(function_definition
  name: (identifier) @_test_name
  (#match? @_test_name "^test_")) @test_fn

; ---------------------------------------------------------------------------
; @assertion (`assert ...`, unittest `self.assert*`, `pytest.raises` / `pytest.warns`)
; ---------------------------------------------------------------------------
(assert_statement) @assertion

(call
  function: (attribute
    object: (identifier) @_self_obj
    attribute: (identifier) @_unittest_assert)
  (#eq? @_self_obj "self")
  (#match? @_unittest_assert "^assert")) @assertion

(call
  function: (attribute
    object: (identifier) @_pytest_obj
    attribute: (identifier) @_pytest_assert)
  (#eq? @_pytest_obj "pytest")
  (#match? @_pytest_assert "^(raises|warns|fail|approx)$")) @assertion

; ---------------------------------------------------------------------------
; @log_call (`print(...)`, `pprint(...)`, `logging.*`, `logger.*`, `log.*`)
; ---------------------------------------------------------------------------
(call
  function: (identifier) @_print_fn
  (#match? @_print_fn "^(print|pprint)$")) @log_call

(call
  function: (attribute
    object: (identifier) @_log_obj
    attribute: (identifier) @_log_method)
  (#match? @_log_obj "^(logging|logger|log)$")
  (#match? @_log_method "^(debug|info|warning|warn|error|critical|exception|log|fatal)$")) @log_call

(call
  function: (attribute
    object: (attribute
      attribute: (identifier) @_member_log_obj)
    attribute: (identifier) @_member_log_method)
  (#match? @_member_log_obj "^_?(logging|logger|log)$")
  (#match? @_member_log_method "^(debug|info|warning|warn|error|critical|exception|log|fatal)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility (public non-underscore-prefixed definitions and `__all__` exports)
; ---------------------------------------------------------------------------
(function_definition
  name: (identifier) @visibility
  (#match? @visibility "^[A-Za-z]"))

(class_definition
  name: (identifier) @visibility
  (#match? @visibility "^[A-Za-z]"))

(assignment
  left: (identifier) @_all_var
  (#eq? @_all_var "__all__")) @visibility

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(function_definition) @function_def

; ---------------------------------------------------------------------------
; @suppression (# noqa, # type: ignore, # pylint: disable, # pyright: ignore, # nosec)
; ---------------------------------------------------------------------------
((comment) @suppression
  (#match? @suppression "(?i)#\\s*(noqa|type:\\s*ignore|pylint:\\s*disable|pyright:\\s*ignore|mypy:\\s*ignore|ruff:\\s*noqa|nosec|fmt:\\s*off|pragma:\\s*no\\s*cover)"))
