; Syntax highlighting captures for Lua (`lang-lua`).

; Comments & shebang
(comment) @comment
(hash_bang_line) @comment

; Strings and escapes
(string) @string
(escape_sequence) @escape

; Numbers and built-in constants
(number) @number
(nil) @constant.builtin
(vararg_expression) @constant

[
  (false)
  (true)
] @boolean

((identifier) @constant
  (#match? @constant "^[A-Z][A-Z_0-9]+$"))

; Labels and attributes
(label_statement) @label
(attribute
  (identifier) @attribute)

; Functions and calls
(function_declaration
  name: [
    (identifier) @function
    (dot_index_expression
      field: (identifier) @function)
    (method_index_expression
      method: (identifier) @function.method)
  ])

(assignment_statement
  (variable_list
    .
    name: [
      (identifier) @function
      (dot_index_expression
        field: (identifier) @function)
    ])
  (expression_list
    .
    value: (function_definition)))

(table_constructor
  (field
    name: (identifier) @function
    value: (function_definition)))

(function_call
  name: [
    (identifier) @function.call
    (dot_index_expression
      field: (identifier) @function.call)
    (method_index_expression
      method: (identifier) @function.method)
  ])

(function_call
  (identifier) @function.builtin
  (#any-of? @function.builtin
    "assert" "collectgarbage" "dofile" "error" "getfenv" "getmetatable" "ipairs" "load" "loadfile"
    "loadstring" "module" "next" "pairs" "pcall" "print" "rawequal" "rawget" "rawset" "require"
    "select" "setfenv" "setmetatable" "tonumber" "tostring" "type" "unpack" "xpcall"))

; Operators
(binary_expression operator: _ @operator)
(unary_expression operator: _ @operator)
"=" @operator

; Keywords
[
  "return"
  "goto"
  "in"
  "local"
  "global"
  "and"
  "not"
  "or"
  "do"
  "end"
  "while"
  "repeat"
  "until"
  "if"
  "elseif"
  "else"
  "then"
  "for"
  "function"
] @keyword

(break_statement) @keyword
