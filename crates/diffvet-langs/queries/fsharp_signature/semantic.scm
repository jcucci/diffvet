; Standardized semantic captures for F# signature files (`lang-fsharp`, `.fsi`).
; Signature files declare module/type/member contracts without executable bodies.

; @visibility
(access_modifier) @visibility

; @function_def (signature declarations)
(value_definition) @function_def
(member_defn
  (member_signature)) @function_def

; @suppression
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
