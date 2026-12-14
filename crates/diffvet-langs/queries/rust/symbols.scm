; Enclosing function and type scopes for Rust (`lang-rust`).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(function_item
  name: (identifier) @symbol.name) @symbol.function

(struct_item
  name: (type_identifier) @symbol.name) @symbol.type

(enum_item
  name: (type_identifier) @symbol.name) @symbol.type

(trait_item
  name: (type_identifier) @symbol.name) @symbol.type

(union_item
  name: (type_identifier) @symbol.name) @symbol.type

(impl_item
  type: (_) @symbol.name) @symbol.type
