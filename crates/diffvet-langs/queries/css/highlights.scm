; Syntax highlighting captures for CSS (`lang-css`).
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Comments
[
  (comment)
  (js_comment)
] @comment

; Selectors & units
[
  (tag_name)
  (nesting_selector)
  (universal_selector)
  (class_name)
  (id_name)
  (unit)
] @type

; Pseudo-classes, pseudo-elements, and attribute selectors
(pseudo_element_selector
  (tag_name) @attribute)

(pseudo_class_selector
  (class_name) @attribute)

(attribute_name) @attribute

; Functions (e.g. calc(), var(), rgb())
(function_name) @function

; At-rules and keywords
[
  "@media"
  "@import"
  "@charset"
  "@namespace"
  "@supports"
  "@keyframes"
  (at_keyword)
  (to)
  (from)
  (important)
] @keyword

; Strings & color values
(string_value) @string
(color_value) @string.special
(attribute_selector
  (plain_value) @string)

; Numeric literals
[
  (integer_value)
  (float_value)
] @number

; Combinators & operators
[
  "~"
  ">"
  "+"
  "-"
  "*"
  "/"
  "="
  "^="
  "|="
  "~="
  "$="
  "*="
  "and"
  "or"
  "not"
  "only"
] @operator
