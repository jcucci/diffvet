; Enclosing function and type scopes for Lua (`lang-lua`).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(function_declaration
  name: [
    (identifier) @symbol.name
    (dot_index_expression
      field: (identifier) @symbol.name)
    (method_index_expression
      method: (identifier) @symbol.name)
  ]) @symbol.function

(assignment_statement
  (variable_list
    .
    name: [
      (identifier) @symbol.name
      (dot_index_expression
        field: (identifier) @symbol.name)
    ])
  (expression_list
    .
    value: (function_definition))) @symbol.function

(table_constructor
  (field
    name: (identifier) @symbol.name
    value: (function_definition))) @symbol.function

(variable_declaration
  (assignment_statement
    (variable_list
      .
      name: (identifier) @symbol.name)
    (expression_list
      .
      value: (table_constructor)))) @symbol.type
