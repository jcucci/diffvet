; Syntax highlighting captures for Kotlin (`lang-kotlin`).
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Comments
[
  (line_comment)
  (block_comment)
  (shebang)
] @comment

; Strings & characters
[
  (string_literal)
  (multiline_string_literal)
  (character_literal)
] @string
(escape_sequence) @string.escape

; Numbers & built-in literal identifiers
[
  (number_literal)
  (float_literal)
] @number

((identifier) @constant.builtin
  (#match? @constant.builtin "^(true|false|null)$"))

; Types
(user_type (identifier) @type)
(class_declaration name: (identifier) @type)
(object_declaration name: (identifier) @type)
(type_alias type: (identifier) @type)

; Annotations
(annotation) @attribute
(file_annotation) @attribute

; Functions & methods
(function_declaration name: (identifier) @function)
(call_expression . (identifier) @function)
(call_expression
  .
  (navigation_expression
    (_)
    (identifier) @function.method))

; Keywords & modifiers
[
  (visibility_modifier)
  (class_modifier)
  (function_modifier)
  (inheritance_modifier)
  (member_modifier)
  (parameter_modifier)
  (platform_modifier)
  (property_modifier)
  (variance_modifier)
  (reification_modifier)
  (this_expression)
  (super_expression)
  "as"
  "as?"
  "by"
  "catch"
  "class"
  "companion"
  "constructor"
  "do"
  "else"
  "finally"
  "for"
  "fun"
  "if"
  "import"
  "in"
  "!in"
  "init"
  "interface"
  "is"
  "!is"
  "object"
  "package"
  "return"
  "throw"
  "try"
  "typealias"
  "val"
  "var"
  "when"
  "where"
  "while"
] @keyword

; Operators
[
  "+"
  "-"
  "*"
  "/"
  "%"
  "++"
  "--"
  "="
  "+="
  "-="
  "*="
  "/="
  "%="
  "=="
  "!="
  "==="
  "!=="
  "<"
  "<="
  ">"
  ">="
  "&&"
  "||"
  "!"
  "!!"
  "?"
  "?."
  "?:"
  "->"
  "::"
  ".."
  "..<"
] @operator
