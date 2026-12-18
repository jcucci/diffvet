; Enclosing function and type scopes for F# signature files (`lang-fsharp`, `.fsi`).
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

(value_definition
  (value_declaration_left
    . (identifier_pattern
        (long_identifier_or_op
          (_) @symbol.name)))) @symbol.function

(member_defn
  (member_signature
    (identifier) @symbol.name)) @symbol.function
