; Syntax highlighting captures for PHP (`lang-php`).
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Tags
[
  (php_tag)
  (php_end_tag)
] @tag

; Comments
(comment) @comment

; Strings
[
  (string)
  (encapsed_string)
  (heredoc)
  (nowdoc)
] @string
(escape_sequence) @string.escape

; Numbers, booleans, null
[
  (integer)
  (float)
  (boolean)
  (null)
] @number

; Types & namespaces
(primitive_type) @type.builtin
(cast_type) @type.builtin
(named_type (name) @type)
(named_type (qualified_name (name) @type))
(class_declaration name: (name) @type)
(interface_declaration name: (name) @type)
(trait_declaration name: (name) @type)
(enum_declaration name: (name) @type)
(namespace_definition name: (namespace_name (name) @module))
(object_creation_expression (name) @constructor)
(object_creation_expression (qualified_name (name) @constructor))

; Functions & methods
(function_definition name: (name) @function)
(method_declaration name: (name) @function.method)
(function_call_expression function: (name) @function)
(function_call_expression function: (qualified_name (name) @function))
(member_call_expression name: (name) @function.method)
(nullsafe_member_call_expression name: (name) @function.method)
(scoped_call_expression name: (name) @function)

; Keywords & modifiers
[
  (abstract_modifier)
  (final_modifier)
  (readonly_modifier)
  (static_modifier)
  (visibility_modifier)
  "and"
  "as"
  "break"
  "case"
  "catch"
  "class"
  "clone"
  "const"
  "continue"
  "declare"
  "default"
  "do"
  "echo"
  "else"
  "elseif"
  "enum"
  "extends"
  "finally"
  "fn"
  "for"
  "foreach"
  "function"
  "global"
  "goto"
  "if"
  "implements"
  "include"
  "include_once"
  "instanceof"
  "insteadof"
  "interface"
  "match"
  "namespace"
  "new"
  "or"
  "print"
  "require"
  "require_once"
  "return"
  "switch"
  "throw"
  "trait"
  "try"
  "use"
  "while"
  "xor"
  "yield"
] @keyword

; Operators
[
  "$"
  "+"
  "-"
  "*"
  "/"
  "%"
  "**"
  "."
  "="
  "+="
  "-="
  "*="
  "/="
  ".="
  "=="
  "==="
  "!="
  "!=="
  "<"
  "<="
  ">"
  ">="
  "<=>"
  "&&"
  "||"
  "!"
  "??"
  "?"
  "->"
  "?->"
  "::"
  "=>"
] @operator
