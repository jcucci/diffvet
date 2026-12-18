; Enclosing function and type scopes for F# (`lang-fsharp`, `.fs` / `.fsx`).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(named_module
  name: (_) @symbol.name) @symbol.type

(module_defn
  (identifier) @symbol.name) @symbol.type

(namespace
  name: (_) @symbol.name) @symbol.type

(type_definition
  [
    (delegate_type_defn
      (type_name
        type_name: (_) @symbol.name))
    (record_type_defn
      (type_name
        type_name: (_) @symbol.name))
    (union_type_defn
      (type_name
        type_name: (_) @symbol.name))
    (interface_type_defn
      (type_name
        type_name: (_) @symbol.name))
    (anon_type_defn
      (type_name
        type_name: (_) @symbol.name))
    (enum_type_defn
      (type_name
        type_name: (_) @symbol.name))
    (type_abbrev_defn
      (type_name
        type_name: (_) @symbol.name))
    (type_extension
      (type_name
        type_name: (_) @symbol.name))
    (type_declaration
      (type_name
        type_name: (_) @symbol.name))
  ]) @symbol.type

(exception_definition
  exception_name: (_) @symbol.name) @symbol.type

(declaration_expression
  (function_or_value_defn
    (function_declaration_left
      (identifier) @symbol.name))) @symbol.function

(value_declaration
  (function_or_value_defn
    (function_declaration_left
      (identifier) @symbol.name))) @symbol.function

(member_defn
  (method_or_prop_defn
    name: (property_or_ident
      method: (identifier) @symbol.name))) @symbol.function

(member_defn
  (method_or_prop_defn
    name: (property_or_ident
      . (identifier) @symbol.name .))) @symbol.function
