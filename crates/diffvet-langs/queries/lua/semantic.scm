; Standardized semantic captures for Lua (`lang-lua`).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block (`if not ok then ... end` error-check branches following `pcall`/`xpcall`)
; ---------------------------------------------------------------------------
(if_statement
  condition: (unary_expression
    operator: "not"
    operand: (identifier) @_ok_var)
  (#match? @_ok_var "^(ok|status|success|succeeded)$")) @catch_block

; ---------------------------------------------------------------------------
; @test_fn (Busted/Plenary `it`/`test`, LuaUnit `test_*`/`Test*:test*`)
; ---------------------------------------------------------------------------
(function_call
  name: (identifier) @_test_fn
  arguments: (arguments
    (string)
    (function_definition))
  (#match? @_test_fn "^(it|test|pending)$")) @test_fn

(function_declaration
  name: (identifier) @_test_name
  (#match? @_test_name "^test[_A-Z]")) @test_fn

(function_declaration
  name: (dot_index_expression
    field: (identifier) @_test_field)
  (#match? @_test_field "^test[_A-Z]")) @test_fn

(function_declaration
  name: (method_index_expression
    method: (identifier) @_test_method)
  (#match? @_test_method "^test[_A-Z]")) @test_fn

; ---------------------------------------------------------------------------
; @assertion (Lua `assert`, Busted `assert.*`, LuaUnit `assertEquals`/`lu.assert*`)
; ---------------------------------------------------------------------------
(function_call
  name: (identifier) @_assert_fn
  (#match? @_assert_fn "^(assert|assertEquals|assertNotEquals|assertTrue|assertFalse|assertNil|assertNotNil|assertError|assertErrorMsgContains|expect)$")) @assertion

(function_call
  name: (dot_index_expression
    table: (_) @_assert_tbl
    field: (identifier) @_assert_field)
  (#match? @_assert_tbl "^(assert|assert\\.[a-z_]+|lu|luaunit)$")
  (#match? @_assert_field "^(equal|equals|same|not_same|truthy|falsy|is_true|is_false|is_nil|is_not_nil|has_error|no_error|matches|near|assert[A-Z].*)$")) @assertion

; ---------------------------------------------------------------------------
; @log_call (`print`, `vim.notify`, `ngx.log`, `log.*`/`logger.*`)
; ---------------------------------------------------------------------------
(function_call
  name: (identifier) @_print_fn
  (#eq? @_print_fn "print")) @log_call

(function_call
  name: (dot_index_expression
    table: (_) @_log_tbl
    field: (identifier) @_log_field)
  (#match? @_log_tbl "(?i)(^|\\.)(log|logger|logging|ngx|vim)$")
  (#match? @_log_field "^(trace|debug|info|warn|warning|error|fatal|log|notify)$")) @log_call

(function_call
  name: (method_index_expression
    table: (_) @_log_obj
    method: (identifier) @_log_method)
  (#match? @_log_obj "(?i)(^|\\.)(log|logger|logging)$")
  (#match? @_log_method "^(trace|debug|info|warn|warning|error|fatal|log)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility (`local` file-scoped vs global/module-exported functions)
; ---------------------------------------------------------------------------
(function_declaration
  "local" @visibility)

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(function_declaration) @function_def

(assignment_statement
  (expression_list
    .
    value: (function_definition) @function_def))

(table_constructor
  (field
    value: (function_definition) @function_def))

; ---------------------------------------------------------------------------
; @suppression (LuaLS `---@diagnostic disable`, `luacheck: ignore`, `selene: allow`)
; ---------------------------------------------------------------------------
((comment) @suppression
  (#match? @suppression "(?i)(@diagnostic\\s+disable|luacheck:\\s*(ignore|no)|selene:\\s*allow|NOSONAR)"))
