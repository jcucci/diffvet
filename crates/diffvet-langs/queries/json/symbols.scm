; Enclosing object/array section scopes for JSON / JSONC (`lang-json`).
; Exposes: @symbol.type, @symbol.name

(pair
  key: (string
    (string_content) @symbol.name)
  value: [
    (object)
    (array)
  ]) @symbol.type
