; Syntax highlighting captures for Elixir (`lang-elixir`).

; Comments
(comment) @comment

; Strings, charlists, atoms, and escapes
[
  (string)
  (charlist)
  (atom)
  (quoted_atom)
  (keyword)
  (quoted_keyword)
] @string

(escape_sequence) @escape

(sigil
  quoted_start: _ @string
  quoted_end: _ @string) @string

; Numbers and built-in constants
[
  (integer)
  (float)
] @number

[
  (boolean)
  (nil)
  (char)
] @constant.builtin

((identifier) @constant.builtin
  (#any-of? @constant.builtin "__MODULE__" "__DIR__" "__ENV__" "__CALLER__" "__STACKTRACE__"))

; Modules
(alias) @module

; Module attributes
(unary_operator
  operator: "@" @attribute
  operand: [
    (identifier) @attribute
    (call
      target: (identifier) @attribute)
  ])

; Functions and calls
(call
  target: (identifier) @function)

(call
  target: (dot
    right: (identifier) @function))

(binary_operator
  operator: "|>"
  right: (identifier) @function)

(binary_operator
  operator: "|>"
  right: (call
    target: (dot
      right: (identifier) @function)))

; Definition keywords & special forms (override generic call capture via later precedence)
(call
  target: (identifier) @keyword
  (#any-of? @keyword "def" "defdelegate" "defexception" "defguard" "defguardp" "defimpl" "defmacro" "defmacrop" "defmodule" "defn" "defnp" "defoverridable" "defp" "defprotocol" "defstruct" "alias" "case" "cond" "for" "if" "import" "quote" "raise" "receive" "require" "reraise" "super" "throw" "try" "unless" "unquote" "unquote_splicing" "use" "with"))

(call
  target: (identifier) @keyword
  (arguments
    [
      (identifier) @function
      (binary_operator
        left: (identifier) @function
        operator: "when")
    ])
  (#any-of? @keyword "def" "defdelegate" "defguard" "defguardp" "defmacro" "defmacrop" "defn" "defnp" "defp"))

; Operators
(operator_identifier) @operator
(unary_operator operator: _ @operator)
(binary_operator operator: _ @operator)
(stab_clause operator: _ @operator)

; Reserved keywords
[
  "when"
  "and"
  "or"
  "not"
  "in"
  "not in"
  "fn"
  "do"
  "end"
  "catch"
  "rescue"
  "after"
  "else"
] @keyword
