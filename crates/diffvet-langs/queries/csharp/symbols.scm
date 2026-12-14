; Enclosing function and type scopes for C# (`lang-csharp`).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(method_declaration
  name: (identifier) @symbol.name) @symbol.function

(constructor_declaration
  name: (identifier) @symbol.name) @symbol.function

(local_function_statement
  name: (identifier) @symbol.name) @symbol.function

(destructor_declaration
  name: (identifier) @symbol.name) @symbol.function

(operator_declaration) @symbol.function

(class_declaration
  name: (identifier) @symbol.name) @symbol.type

(struct_declaration
  name: (identifier) @symbol.name) @symbol.type

(record_declaration
  name: (identifier) @symbol.name) @symbol.type

(interface_declaration
  name: (identifier) @symbol.name) @symbol.type

(enum_declaration
  name: (identifier) @symbol.name) @symbol.type
