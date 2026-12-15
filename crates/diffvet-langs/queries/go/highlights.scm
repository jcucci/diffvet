; Syntax highlighting captures for Go (`lang-go`).
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Comments
(comment) @comment

; Strings & runes
[
  (interpreted_string_literal)
  (raw_string_literal)
  (rune_literal)
  (escape_sequence)
] @string

; Numbers & built-in constants
[
  (int_literal)
  (float_literal)
  (imaginary_literal)
  (true)
  (false)
  (nil)
  (iota)
] @number

; Types
(type_identifier) @type
(package_identifier) @type

; Functions & methods
(function_declaration
  name: (identifier) @function)

(method_declaration
  name: (field_identifier) @function.method)

(call_expression
  function: (identifier) @function)

(call_expression
  function: (selector_expression
    field: (field_identifier) @function.method))

; Keywords
[
  "break"
  "case"
  "chan"
  "const"
  "continue"
  "default"
  "defer"
  "else"
  "fallthrough"
  "for"
  "func"
  "go"
  "goto"
  "if"
  "import"
  "interface"
  "map"
  "package"
  "range"
  "return"
  "select"
  "struct"
  "switch"
  "type"
  "var"
] @keyword

; Operators
[
  "--"
  "-"
  "-="
  ":="
  "!"
  "!="
  "..."
  "*"
  "*="
  "/"
  "/="
  "&"
  "&&"
  "&="
  "%"
  "%="
  "^"
  "^="
  "+"
  "++"
  "+="
  "<-"
  "<"
  "<<"
  "<<="
  "<="
  "="
  "=="
  ">"
  ">="
  ">>"
  ">>="
  "|"
  "|="
  "||"
  "~"
] @operator
