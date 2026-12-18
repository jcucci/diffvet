; Enclosing element scopes for HTML (`lang-html`).
; Exposes: @symbol.type, @symbol.name

(element
  (start_tag
    (tag_name) @symbol.name)) @symbol.type

(script_element
  (start_tag
    (tag_name) @symbol.name)) @symbol.type

(style_element
  (start_tag
    (tag_name) @symbol.name)) @symbol.type
