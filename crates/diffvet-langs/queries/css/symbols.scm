; Enclosing rule and at-rule scopes for CSS (`lang-css`).
; Exposes: @symbol.type, @symbol.name

(rule_set
  (selectors) @symbol.name) @symbol.type

(keyframes_statement
  (keyframes_name) @symbol.name) @symbol.type

(media_statement) @symbol.type
