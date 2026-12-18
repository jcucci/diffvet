; Syntax highlighting captures for C++ (`lang-cpp` primary dialect).
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Comments
(comment) @comment

; Strings & characters
[
  (string_literal)
  (raw_string_literal)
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
  (auto)
] @type.builtin
(type_identifier) @type
(namespace_identifier) @module

; Functions & methods
(function_declarator
  declarator: (identifier) @function)
(function_declarator
  declarator: (field_identifier) @function.method)
(function_declarator
  declarator: (qualified_identifier
    name: (identifier) @function))
(call_expression
  function: (identifier) @function)
(call_expression
  function: (field_expression
    field: (field_identifier) @function.method))
(call_expression
  function: (qualified_identifier
    name: (identifier) @function))
(template_function name: (identifier) @function)
(template_method name: (field_identifier) @function.method)
(preproc_function_def name: (identifier) @function.macro)

; Preprocessor & Keywords
[
  (preproc_directive)
  (storage_class_specifier)
  (type_qualifier)
  (access_specifier)
  (virtual_specifier)
  (this)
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
  "catch"
  "class"
  "co_await"
  "co_return"
  "co_yield"
  "concept"
  "const"
  "constexpr"
  "constinit"
  "consteval"
  "continue"
  "default"
  "delete"
  "do"
  "else"
  "enum"
  "explicit"
  "extern"
  "final"
  "for"
  "friend"
  "if"
  "inline"
  "mutable"
  "namespace"
  "new"
  "noexcept"
  "override"
  "private"
  "protected"
  "public"
  "requires"
  "return"
  "sizeof"
  "static"
  "struct"
  "switch"
  "template"
  "throw"
  "try"
  "typedef"
  "typename"
  "union"
  "using"
  "virtual"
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
  "<=>"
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
  "::"
  "?"
] @operator
