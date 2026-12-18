; Syntax highlighting captures for Swift (`lang-swift`).
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Comments
[
  (comment)
  (multiline_comment)
] @comment

; Strings & regexes
[
  (line_str_text)
  (multi_line_str_text)
  (raw_str_part)
  (raw_str_end_part)
  (regex_literal)
  "\""
  "\"\"\""
] @string
(str_escaped_char) @string.escape

; Numbers, booleans, nil
[
  (integer_literal)
  (hex_literal)
  (oct_literal)
  (bin_literal)
  (real_literal)
  (boolean_literal)
  (nil_literal)
] @number

; Types
(type_identifier) @type
(init_declaration "init" @constructor)

; Attributes
(modifiers
  (attribute
    "@" @attribute
    (user_type
      (type_identifier) @attribute)))

; Functions & methods
(function_declaration name: (simple_identifier) @function.method)
(protocol_function_declaration name: (simple_identifier) @function.method)
(call_expression (simple_identifier) @function)
(call_expression
  (navigation_expression
    (navigation_suffix
      (simple_identifier) @function.method)))
(macro_invocation (simple_identifier) @function.macro)

; Keywords & modifiers
[
  (visibility_modifier)
  (member_modifier)
  (function_modifier)
  (property_modifier)
  (parameter_modifier)
  (inheritance_modifier)
  (mutation_modifier)
  (self_expression)
  (super_expression)
  (throws)
  (throw_keyword)
  (catch_keyword)
  (try_operator)
  (where_keyword)
  (else)
  (as_operator)
  (default_keyword)
  "func"
  "deinit"
  "class"
  "struct"
  "enum"
  "protocol"
  "extension"
  "typealias"
  "let"
  "var"
  "import"
  "if"
  "guard"
  "switch"
  "case"
  "fallthrough"
  "for"
  "in"
  "while"
  "repeat"
  "do"
  "return"
  "break"
  "continue"
  "async"
  "await"
  "override"
  "some"
  "any"
  "weak"
  "unowned"
  "subscript"
] @keyword

; Operators
[
  "+"
  "-"
  "*"
  "/"
  "%"
  "="
  "+="
  "-="
  "*="
  "/="
  "%="
  "=="
  "==="
  "!="
  "!=="
  "<"
  "<="
  ">"
  ">="
  "&&"
  "||"
  "&"
  "|"
  "^"
  "~"
  "<<"
  ">>"
  "?"
  "??"
  "->"
  "..<"
  "..."
  (bang)
] @operator
