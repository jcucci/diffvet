; Syntax highlighting captures for TypeScript, TSX, JavaScript, and JSX (`lang-typescript`).
; Compatible with both `LANGUAGE_TYPESCRIPT` and `LANGUAGE_TSX` dialects.
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Comments
(comment) @comment

; Strings, templates & regex literals
[
  (string)
  (string_fragment)
  (regex)
  (escape_sequence)
] @string

(template_string
  "`" @string)

; Numbers, booleans, null & undefined
[
  (number)
  (true)
  (false)
  (null)
  (undefined)
] @number

; Types
(type_identifier) @type
(predefined_type) @type.builtin
(class_declaration name: (type_identifier) @type)
(interface_declaration name: (type_identifier) @type)
(type_alias_declaration name: (type_identifier) @type)
(enum_declaration name: (identifier) @type)

((identifier) @type
  (#match? @type "^[A-Z][A-Za-z0-9_]*$"))

((identifier) @number
  (#match? @number "^[A-Z][A-Z0-9_]+$"))

; Functions & methods
(function_declaration
  name: (identifier) @function)

(generator_function_declaration
  name: (identifier) @function)

(method_definition
  name: (property_identifier) @function.method)

(variable_declarator
  name: (identifier) @function
  value: [(arrow_function) (function_expression)])

(call_expression
  function: (identifier) @function)

(call_expression
  function: (member_expression
    property: (property_identifier) @function.method))

(new_expression
  constructor: (identifier) @type)

; Keywords & modifiers
[
  "abstract"
  "as"
  "async"
  "await"
  "break"
  "case"
  "catch"
  "class"
  "const"
  "continue"
  "debugger"
  "declare"
  "default"
  "delete"
  "do"
  "else"
  "enum"
  "export"
  "extends"
  "finally"
  "for"
  "from"
  "function"
  "get"
  "if"
  "implements"
  "import"
  "in"
  "instanceof"
  "interface"
  "keyof"
  "let"
  "namespace"
  "new"
  "of"
  "override"
  "private"
  "protected"
  "public"
  "readonly"
  "return"
  "satisfies"
  "set"
  "static"
  "switch"
  "throw"
  "try"
  "type"
  "typeof"
  "var"
  "void"
  "while"
  "with"
  "yield"
  (this)
  (super)
] @keyword

; Operators
[
  "+"
  "-"
  "*"
  "/"
  "%"
  "**"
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
  "??"
  "!"
  "&"
  "|"
  "^"
  "~"
  "<<"
  ">>"
  ">>>"
  "=>"
  "..."
  "?."
  "++"
  "--"
] @operator
