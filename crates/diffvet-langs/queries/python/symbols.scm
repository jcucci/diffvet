; Enclosing function and type scopes for Python (`lang-python`).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(function_definition
  name: (identifier) @symbol.name) @symbol.function

(class_definition
  name: (identifier) @symbol.name) @symbol.type
