; Syntax highlighting captures for Zig (`lang-zig`).

; Comments
(comment) @comment

; Strings and characters
(character) @character
(string) @string
(multiline_string) @string
(escape_sequence) @escape

; Numbers and built-in constants
(integer) @number
(float) @float
(boolean) @boolean

[
  "null"
  "unreachable"
  "undefined"
] @constant.builtin

; Types
[
  (builtin_type)
  "anyframe"
] @type.builtin

(parameter
  type: (identifier) @type)

(variable_declaration
  (identifier) @type
  "="
  [
    (struct_declaration)
    (enum_declaration)
    (union_declaration)
    (opaque_declaration)
  ])

((identifier) @type
  (#match? @type "^[A-Z][a-zA-Z0-9_]*$"))

; Labels
(block_label (identifier) @label)
(break_label (identifier) @label)

; Functions and builtins
(builtin_identifier) @function.builtin

(function_declaration
  name: (identifier) @function)

(call_expression
  function: (identifier) @function.call)

(call_expression
  function: (field_expression
    member: (identifier) @function.call))

(variable_declaration
  (identifier) @module
  (builtin_function
    (builtin_identifier) @keyword
    (#any-of? @keyword "@import" "@cImport")))

; Operators
[
  "="
  "*="
  "*%="
  "*|="
  "/="
  "%="
  "+="
  "+%="
  "+|="
  "-="
  "-%="
  "-|="
  "<<="
  "<<|="
  ">>="
  "&="
  "^="
  "|="
  "!"
  "~"
  "-"
  "-%"
  "&"
  "=="
  "!="
  ">"
  ">="
  "<="
  "<"
  "^"
  "|"
  "<<"
  ">>"
  "<<|"
  "+"
  "++"
  "+%"
  "+|"
  "-|"
  "*"
  "/"
  "%"
  "**"
  "*%"
  "*|"
  "||"
  ".*"
  ".?"
  "?"
  ".."
] @operator

; Keywords
[
  "asm"
  "defer"
  "errdefer"
  "test"
  "error"
  "const"
  "var"
  "struct"
  "union"
  "enum"
  "opaque"
  "async"
  "await"
  "suspend"
  "nosuspend"
  "resume"
  "fn"
  "and"
  "or"
  "orelse"
  "return"
  "if"
  "else"
  "switch"
  "for"
  "while"
  "break"
  "continue"
  "usingnamespace"
  "export"
  "try"
  "catch"
  "volatile"
  "allowzero"
  "noalias"
  "addrspace"
  "align"
  "callconv"
  "linksection"
  "pub"
  "inline"
  "noinline"
  "extern"
  "comptime"
  "packed"
  "threadlocal"
] @keyword
