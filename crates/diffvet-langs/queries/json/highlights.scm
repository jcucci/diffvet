; Syntax highlighting captures for JSON / JSONC (`lang-json`).
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Comments (JSONC)
(comment) @comment

; Strings & escapes
(string) @string
(escape_sequence) @escape

; Object keys stand out cleanly from string values
(pair
  key: (string) @attribute)

; Numbers, booleans, and null
(number) @number

[
  (true)
  (false)
] @boolean

(null) @constant.builtin
