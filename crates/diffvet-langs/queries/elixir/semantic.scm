; Standardized semantic captures for Elixir (`lang-elixir`).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block (`rescue` / `catch` clauses inside `try` or function `do` blocks)
; ---------------------------------------------------------------------------
(rescue_block
  (stab_clause) @catch_block)

(catch_block
  (stab_clause) @catch_block)

; ---------------------------------------------------------------------------
; @test_fn (ExUnit `test "..." do ... end` and `property "..." do ... end`)
; ---------------------------------------------------------------------------
(call
  target: (identifier) @_test_macro
  (do_block)
  (#match? @_test_macro "^(test|property)$")) @test_fn

; ---------------------------------------------------------------------------
; @assertion (ExUnit `assert`, `refute`, `assert_*`, `refute_*`, `flunk`)
; ---------------------------------------------------------------------------
(call
  target: (identifier) @_assert_fn
  (#match? @_assert_fn "^(assert|assert_raise|assert_receive|assert_received|assert_in_delta|assert_in_Delta|refute|refute_receive|refute_received|refute_in_delta|refute_in_Delta|flunk)$")) @assertion

; ---------------------------------------------------------------------------
; @log_call (`Logger.*`, `IO.puts`, `IO.inspect`, `dbg`, `IEx.pry`)
; ---------------------------------------------------------------------------
(call
  target: (identifier) @_dbg_fn
  (#eq? @_dbg_fn "dbg")) @log_call

(call
  target: (dot
    left: (alias) @_io_mod
    right: (identifier) @_io_fn)
  (#eq? @_io_mod "IO")
  (#match? @_io_fn "^(puts|inspect)$")) @log_call

(call
  target: (dot
    left: (alias) @_iex_mod
    right: (identifier) @_iex_fn)
  (#eq? @_iex_mod "IEx")
  (#eq? @_iex_fn "pry")) @log_call

(call
  target: (dot
    left: (alias) @_log_mod
    right: (identifier) @_log_fn)
  (#match? @_log_mod "(^|\\.)Logger$")
  (#match? @_log_fn "^(debug|info|notice|warning|warn|error|critical|alert|emergency|log)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility (`def`/`defmacro`/`defguard`/`defn` public vs `defp`/`defmacrop`/`defguardp`/`defnp` private)
; ---------------------------------------------------------------------------
(call
  target: (identifier) @visibility
  (#match? @visibility "^(def|defp|defmacro|defmacrop|defguard|defguardp|defn|defnp|defdelegate)$"))

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(call
  target: (identifier) @_def_kw
  (#match? @_def_kw "^(def|defp|defmacro|defmacrop|defguard|defguardp|defn|defnp|defdelegate)$")) @function_def

; ---------------------------------------------------------------------------
; @suppression (`# credo:disable*`, `@dialyzer {:nowarn_function, ...}`)
; ---------------------------------------------------------------------------
((comment) @suppression
  (#match? @suppression "(?i)(credo:disable|NOSONAR)"))

((unary_operator
  operator: "@"
  operand: (call
    target: (identifier) @_attr_name)) @suppression
  (#eq? @_attr_name "dialyzer")
  (#match? @suppression "nowarn"))
