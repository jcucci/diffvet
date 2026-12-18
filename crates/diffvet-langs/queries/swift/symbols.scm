; Enclosing function and type scopes for Swift (`lang-swift`).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(function_declaration
  name: (simple_identifier) @symbol.name) @symbol.function

(init_declaration) @symbol.function

(deinit_declaration) @symbol.function

(class_declaration
  name: (type_identifier) @symbol.name) @symbol.type

(protocol_declaration
  name: (type_identifier) @symbol.name) @symbol.type
