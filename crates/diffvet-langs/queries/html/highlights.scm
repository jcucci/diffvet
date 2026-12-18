; Syntax highlighting captures for HTML (`lang-html`).
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Comments
(comment) @comment

; Document type & HTML tags
(doctype) @keyword
(tag_name) @tag
(erroneous_end_tag_name) @tag.error

; Attributes & values
(attribute_name) @attribute

[
  (attribute_value)
  (quoted_attribute_value)
] @string

; Character entities
(entity) @constant.builtin

; Attribute assignment operator
"=" @operator
