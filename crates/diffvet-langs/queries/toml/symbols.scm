; Enclosing table scopes for TOML (`lang-toml`).
; Exposes: @symbol.type, @symbol.name

(table
  [
    (bare_key)
    (dotted_key)
    (quoted_key)
  ] @symbol.name) @symbol.type

(table_array_element
  [
    (bare_key)
    (dotted_key)
    (quoted_key)
  ] @symbol.name) @symbol.type
