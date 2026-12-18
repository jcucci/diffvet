; Enclosing function and type scopes for Scala (`lang-scala`).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(function_definition
  name: (identifier) @symbol.name) @symbol.function

(function_declaration
  name: (identifier) @symbol.name) @symbol.function

(class_definition
  name: (identifier) @symbol.name) @symbol.type

(trait_definition
  name: (identifier) @symbol.name) @symbol.type

(object_definition
  name: (identifier) @symbol.name) @symbol.type

(enum_definition
  name: (identifier) @symbol.name) @symbol.type

(type_definition
  name: (type_identifier) @symbol.name) @symbol.type
