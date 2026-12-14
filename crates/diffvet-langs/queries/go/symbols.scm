; Enclosing function and type scopes for Go (`lang-go`).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(function_declaration
  name: (identifier) @symbol.name) @symbol.function

(method_declaration
  name: (field_identifier) @symbol.name) @symbol.function

(type_spec
  name: (type_identifier) @symbol.name) @symbol.type
