; Enclosing function and type scopes for Kotlin (`lang-kotlin`).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(function_declaration
  name: (identifier) @symbol.name) @symbol.function

(secondary_constructor) @symbol.function

(class_declaration
  name: (identifier) @symbol.name) @symbol.type

(object_declaration
  name: (identifier) @symbol.name) @symbol.type

(companion_object
  name: (identifier)? @symbol.name) @symbol.type

(type_alias
  type: (identifier) @symbol.name) @symbol.type
