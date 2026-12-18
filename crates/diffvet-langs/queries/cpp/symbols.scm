; Enclosing function and type scopes for C++ (`lang-cpp` primary dialect).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(function_definition
  declarator: (function_declarator
    declarator: [(identifier)
                 (field_identifier)
                 (destructor_name)
                 (qualified_identifier
                   name: [(identifier) (destructor_name)])] @symbol.name)) @symbol.function

(function_definition
  declarator: (pointer_declarator
    declarator: (function_declarator
      declarator: [(identifier)
                   (field_identifier)
                   (qualified_identifier
                     name: (identifier))] @symbol.name))) @symbol.function

(function_definition
  declarator: (reference_declarator
    (function_declarator
      declarator: [(identifier)
                   (field_identifier)
                   (qualified_identifier
                     name: (identifier))] @symbol.name))) @symbol.function

(class_specifier
  name: (type_identifier) @symbol.name
  body: (field_declaration_list)) @symbol.type

(struct_specifier
  name: (type_identifier) @symbol.name
  body: (field_declaration_list)) @symbol.type

(enum_specifier
  name: (type_identifier) @symbol.name
  body: (enumerator_list)) @symbol.type

(union_specifier
  name: (type_identifier) @symbol.name
  body: (field_declaration_list)) @symbol.type

(namespace_definition
  name: (namespace_identifier) @symbol.name) @symbol.type
