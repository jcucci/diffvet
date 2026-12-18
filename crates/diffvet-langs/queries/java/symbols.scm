; Enclosing function and type scopes for Java (`lang-java`).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(method_declaration
  name: (identifier) @symbol.name) @symbol.function

(constructor_declaration
  name: (identifier) @symbol.name) @symbol.function

(compact_constructor_declaration
  name: (identifier) @symbol.name) @symbol.function

(class_declaration
  name: (identifier) @symbol.name) @symbol.type

(interface_declaration
  name: (identifier) @symbol.name) @symbol.type

(enum_declaration
  name: (identifier) @symbol.name) @symbol.type

(record_declaration
  name: (identifier) @symbol.name) @symbol.type

(annotation_type_declaration
  name: (identifier) @symbol.name) @symbol.type
