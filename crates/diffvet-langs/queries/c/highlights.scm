; Syntax highlighting captures for C (`lang-cpp` C dialect).
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Comments
(comment) @comment

; Strings & characters
[
  (string_literal)
  (system_lib_string)
  (char_literal)
] @string
(escape_sequence) @string.escape

; Numbers & constants
[
  (number_literal)
  (true)
  (false)
  (null)
] @number

; Types
[
  (primitive_type)
  (sized_type_specifier)
] @type.builtin
(type_identifier) @type

; Functions
(function_declarator
  declarator: (identifier) @function)
(call_expression
  function: (identifier) @function)
(call_expression
  function: (field_expression
    field: (field_identifier) @function.method))
(preproc_function_def name: (identifier) @function.macro)

; Preprocessor & Keywords
[
  (preproc_directive)
  (storage_class_specifier)
  (type_qualifier)
  "#define"
  "#elif"
  "#else"
  "#endif"
  "#if"
  "#ifdef"
  "#ifndef"
  "#include"
  "break"
  "case"
  "const"
  "continue"
  "default"
  "do"
  "else"
  "enum"
  "extern"
  "for"
  "if"
  "inline"
  "return"
  "sizeof"
  "static"
  "struct"
  "switch"
  "typedef"
  "union"
  "volatile"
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
  "<"
  "<="
  ">"
  ">="
  "&&"
  "||"
  "!"
  "&"
  "|"
  "^"
  "~"
  "<<"
  ">>"
  "->"
  "?"
] @operator
