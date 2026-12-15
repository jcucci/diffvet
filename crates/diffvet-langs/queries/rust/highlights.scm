; Syntax highlighting captures for Rust (`lang-rust`).
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Comments
(line_comment) @comment
(block_comment) @comment

; Strings & characters
[
  (string_literal)
  (raw_string_literal)
  (char_literal)
  (escape_sequence)
] @string

; Numbers & booleans
[
  (integer_literal)
  (float_literal)
  (boolean_literal)
] @number

; Types & constructors
(type_identifier) @type
(primitive_type) @type.builtin

((identifier) @type
  (#match? @type "^[A-Z][A-Za-z0-9_]*$"))

((identifier) @number
  (#match? @number "^[A-Z][A-Z0-9_]+$"))

(struct_pattern
  type: (scoped_type_identifier
    name: (type_identifier) @type))

; Functions & macros
(function_item
  name: (identifier) @function)

(function_signature_item
  name: (identifier) @function)

(call_expression
  function: (identifier) @function)

(call_expression
  function: (field_expression
    field: (field_identifier) @function.method))

(call_expression
  function: (scoped_identifier
    name: (identifier) @function))

(generic_function
  function: (identifier) @function)

(generic_function
  function: (scoped_identifier
    name: (identifier) @function))

(generic_function
  function: (field_expression
    field: (field_identifier) @function.method))

; Keywords & lifetimes
[
  "as"
  "async"
  "await"
  "break"
  "const"
  "continue"
  "default"
  "dyn"
  "else"
  "enum"
  "extern"
  "fn"
  "for"
  "gen"
  "if"
  "impl"
  "in"
  "let"
  "loop"
  "macro_rules!"
  "match"
  "mod"
  "move"
  "pub"
  "raw"
  "ref"
  "return"
  "static"
  "struct"
  "trait"
  "type"
  "union"
  "unsafe"
  "use"
  "where"
  "while"
  "yield"
  (crate)
  (mutable_specifier)
  (super)
  (self)
] @keyword

(lifetime) @keyword

; Operators
[
  "+"
  "-"
  "*"
  "/"
  "%"
  "="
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
  "<<"
  ">>"
  "+="
  "-="
  "*="
  "/="
  "%="
  "&="
  "|="
  "^="
  "<<="
  ">>="
  "->"
  "=>"
  ".."
  "..="
  "?"
] @operator

; Macro invocations (placed after operators so `!` stays part of `@function.macro`)
(macro_invocation
  macro: (identifier) @function.macro
  "!" @function.macro)

(macro_invocation
  macro: (scoped_identifier
    name: (identifier) @function.macro)
  "!" @function.macro)
