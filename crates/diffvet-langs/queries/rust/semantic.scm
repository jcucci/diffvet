; Standardized semantic captures for Rust (`lang-rust`).
; Exposes: @catch_block, @test_fn, @assertion, @log_call, @visibility, @function_def, @suppression

; ---------------------------------------------------------------------------
; @catch_block (Err(...) match arms and `if let Err(...)` blocks)
; ---------------------------------------------------------------------------
(match_arm
  pattern: (match_pattern
    (tuple_struct_pattern
      type: (identifier) @_err_ctor))
  (#eq? @_err_ctor "Err")) @catch_block

(match_arm
  pattern: (match_pattern
    (tuple_struct_pattern
      type: (scoped_identifier
        name: (identifier) @_scoped_err_ctor)))
  (#eq? @_scoped_err_ctor "Err")) @catch_block

(if_expression
  condition: (let_condition
    pattern: (tuple_struct_pattern
      type: (identifier) @_if_err_ctor))
  (#eq? @_if_err_ctor "Err")) @catch_block

(if_expression
  condition: (let_condition
    pattern: (tuple_struct_pattern
      type: (scoped_identifier
        name: (identifier) @_if_scoped_err_ctor)))
  (#eq? @_if_scoped_err_ctor "Err")) @catch_block

; ---------------------------------------------------------------------------
; @test_fn (#[test], #[tokio::test], #[async_std::test], #[rstest], etc.)
; ---------------------------------------------------------------------------
(
  (attribute_item
    (attribute
      [(identifier) @_test_attr
       (scoped_identifier
         name: (identifier) @_test_attr)]))
  .
  [(attribute_item) (line_comment) (block_comment)]*
  .
  (function_item) @test_fn
  (#match? @_test_attr "^(test|rstest|wasm_bindgen_test|proptest)$")
)

; ---------------------------------------------------------------------------
; @assertion (assert!, assert_eq!, assert_ne!, debug_assert*, assert_matches!)
; ---------------------------------------------------------------------------
(macro_invocation
  macro: (identifier) @_assert_macro
  (#match? @_assert_macro "^(debug_)?assert(_eq|_ne|_matches|_snapshot|_debug_snapshot|_json_snapshot|_yaml_snapshot)?$")) @assertion

(macro_invocation
  macro: (scoped_identifier
    name: (identifier) @_scoped_assert_macro)
  (#match? @_scoped_assert_macro "^(debug_)?assert(_eq|_ne|_matches|_snapshot|_debug_snapshot|_json_snapshot|_yaml_snapshot)?$")) @assertion

; ---------------------------------------------------------------------------
; @log_call (println!, eprintln!, print!, eprint!, dbg!, log/tracing macros)
; ---------------------------------------------------------------------------
(macro_invocation
  macro: (identifier) @_log_macro
  (#match? @_log_macro "^(println|eprintln|print|eprint|dbg|trace|debug|info|warn|error)$")) @log_call

(macro_invocation
  macro: (scoped_identifier
    path: (_) @_log_path
    name: (identifier) @_scoped_log_macro)
  (#match? @_log_path "(^|::)(log|tracing|std)$")
  (#match? @_scoped_log_macro "^(println|eprintln|print|eprint|dbg|trace|debug|info|warn|error|event)$")) @log_call

; ---------------------------------------------------------------------------
; @visibility
; ---------------------------------------------------------------------------
(visibility_modifier) @visibility

; ---------------------------------------------------------------------------
; @function_def
; ---------------------------------------------------------------------------
(function_item) @function_def

; ---------------------------------------------------------------------------
; @suppression (#[allow(...)], #![allow(...)], #[expect(...)], #[rustfmt::skip])
; ---------------------------------------------------------------------------
(attribute_item
  (attribute
    (identifier) @_allow_attr
    (#match? @_allow_attr "^(allow|expect)$"))) @suppression

(inner_attribute_item
  (attribute
    (identifier) @_inner_allow_attr
    (#match? @_inner_allow_attr "^(allow|expect)$"))) @suppression

(attribute_item
  (attribute
    (scoped_identifier) @_skip_attr
    (#eq? @_skip_attr "rustfmt::skip"))) @suppression
