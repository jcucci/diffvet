; Enclosing function and type scopes for TypeScript, TSX, JavaScript, and JSX (`lang-typescript`).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(function_declaration
  name: (identifier) @symbol.name) @symbol.function

(generator_function_declaration
  name: (identifier) @symbol.name) @symbol.function

(method_definition
  name: (_) @symbol.name) @symbol.function

(variable_declarator
  name: (identifier) @symbol.name
  value: [(arrow_function) (function_expression)]) @symbol.function

(pair
  key: (_) @symbol.name
  value: [(arrow_function) (function_expression)]) @symbol.function

(class_declaration
  name: (type_identifier) @symbol.name) @symbol.type

(abstract_class_declaration
  name: (type_identifier) @symbol.name) @symbol.type

(interface_declaration
  name: (type_identifier) @symbol.name) @symbol.type

(enum_declaration
  name: (identifier) @symbol.name) @symbol.type

(type_alias_declaration
  name: (type_identifier) @symbol.name) @symbol.type
