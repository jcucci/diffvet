; Enclosing function and type scopes for C (`lang-cpp` C dialect).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(function_definition
  declarator: (function_declarator
    declarator: (identifier) @symbol.name)) @symbol.function

(function_definition
  declarator: (pointer_declarator
    declarator: (function_declarator
      declarator: (identifier) @symbol.name))) @symbol.function

(struct_specifier
  name: (type_identifier) @symbol.name
  body: (field_declaration_list)) @symbol.type

(enum_specifier
  name: (type_identifier) @symbol.name
  body: (enumerator_list)) @symbol.type

(union_specifier
  name: (type_identifier) @symbol.name
  body: (field_declaration_list)) @symbol.type
