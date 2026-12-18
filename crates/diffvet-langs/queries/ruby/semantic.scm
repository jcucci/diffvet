; Standardized semantic captures for Ruby (`lang-ruby`).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block
; ---------------------------------------------------------------------------
(rescue) @catch_block

; ---------------------------------------------------------------------------
; @test_fn (RSpec `it`/`specify`/`example`/`scenario`, Minitest `def test_*`, Rails `test "..."`)
; ---------------------------------------------------------------------------
(method
  name: (identifier) @_test_name
  (#match? @_test_name "^test_")) @test_fn

(call
  method: (identifier) @_rspec_test
  block: [(do_block) (block)]
  (#match? @_rspec_test "^(it|specify|example|scenario|xit|xspecify|xexample|fit|fspecify|test)$")) @test_fn

; ---------------------------------------------------------------------------
; @assertion (RSpec `expect`, Minitest `assert*`/`refute*`/`flunk`)
; ---------------------------------------------------------------------------
(call
  !receiver
  method: (identifier) @_assert_fn
  (#match? @_assert_fn "^(expect|assert|assert_[a-z0-9_]+|refute|refute_[a-z0-9_]+|flunk)$")) @assertion

; ---------------------------------------------------------------------------
; @log_call (puts/p/pp/print/byebug/binding.pry, Logger/Rails.logger)
; ---------------------------------------------------------------------------
(call
  !receiver
  method: (identifier) @_debug_fn
  (#match? @_debug_fn "^(puts|p|pp|print|byebug|debugger)$")) @log_call

(body_statement
  (identifier) @log_call
  (#match? @log_call "^(byebug|debugger)$"))

(program
  (identifier) @log_call
  (#match? @log_call "^(byebug|debugger)$"))

(then
  (identifier) @log_call
  (#match? @log_call "^(byebug|debugger)$"))

(else
  (identifier) @log_call
  (#match? @log_call "^(byebug|debugger)$"))

(call
  receiver: (identifier) @_binding_recv
  method: (identifier) @_binding_method
  (#eq? @_binding_recv "binding")
  (#match? @_binding_method "^(pry|irb)$")) @log_call

(call
  receiver: (_) @_log_recv
  method: (identifier) @_log_method
  (#match? @_log_recv "(?i)(^|\\.)(log|logger)$")
  (#match? @_log_method "^(debug|info|warn|error|fatal|unknown|add|log)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility (`private`, `protected`, `public` section markers & inline modifiers)
; ---------------------------------------------------------------------------
(body_statement
  (identifier) @visibility
  (#match? @visibility "^(private|protected|public)$"))

(program
  (identifier) @visibility
  (#match? @visibility "^(private|protected|public)$"))

(call
  !receiver
  method: (identifier) @visibility
  (#match? @visibility "^(private|protected|public)$"))

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(method) @function_def
(singleton_method) @function_def

; ---------------------------------------------------------------------------
; @suppression (rubocop:disable, standard:disable, NOSONAR)
; ---------------------------------------------------------------------------
((comment) @suppression
  (#match? @suppression "(?i)(rubocop:disable|standard:disable|NOSONAR)"))
