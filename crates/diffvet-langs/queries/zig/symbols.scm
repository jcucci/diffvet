; Enclosing function and type scopes for Zig (`lang-zig`).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(function_declaration
  name: (identifier) @symbol.name) @symbol.function

(test_declaration
  (string) @symbol.name) @symbol.function

(variable_declaration
  (identifier) @symbol.name
  "="
  [
    (struct_declaration)
    (enum_declaration)
    (union_declaration)
    (opaque_declaration)
  ]) @symbol.type
