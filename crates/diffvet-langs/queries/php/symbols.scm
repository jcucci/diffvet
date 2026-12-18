; Enclosing function and type scopes for PHP (`lang-php`).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(function_definition
  name: (name) @symbol.name) @symbol.function

(method_declaration
  name: (name) @symbol.name) @symbol.function

(class_declaration
  name: (name) @symbol.name) @symbol.type

(interface_declaration
  name: (name) @symbol.name) @symbol.type

(trait_declaration
  name: (name) @symbol.name) @symbol.type

(enum_declaration
  name: (name) @symbol.name) @symbol.type
