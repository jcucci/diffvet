; Enclosing DDL and CTE scopes for SQL (`lang-sql`).
; Exposes: @symbol.type, @symbol.function, @symbol.name

(create_table
  (object_reference
    name: (identifier) @symbol.name)) @symbol.type

(create_view
  (object_reference
    name: (identifier) @symbol.name)) @symbol.type

(create_materialized_view
  (object_reference
    name: (identifier) @symbol.name)) @symbol.type

(create_index
  (object_reference
    name: (identifier) @symbol.name)) @symbol.type

(create_function
  (object_reference
    name: (identifier) @symbol.name)) @symbol.function

(create_procedure
  (object_reference
    name: (identifier) @symbol.name)) @symbol.function

(cte
  (identifier) @symbol.name) @symbol.type
