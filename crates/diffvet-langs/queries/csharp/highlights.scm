; Syntax highlighting captures for C# (`lang-csharp`).
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Comments
(comment) @comment

; Strings & characters (interpolated text parts keep inner expressions highlighted)
[
  (string_literal)
  (raw_string_literal)
  (verbatim_string_literal)
  (character_literal)
  (string_content)
  (interpolation_start)
  (interpolation_quote)
  (escape_sequence)
] @string

; Numbers, booleans, null
[
  (integer_literal)
  (real_literal)
  (boolean_literal)
  (null_literal)
] @number

; Types
(predefined_type) @type.builtin
(class_declaration name: (identifier) @type)
(interface_declaration name: (identifier) @type)
(struct_declaration name: (identifier) @type)
(record_declaration name: (identifier) @type)
(enum_declaration name: (identifier) @type)
(delegate_declaration name: (identifier) @type)
(namespace_declaration name: (identifier) @type)
(generic_name (identifier) @type)
(parameter type: (identifier) @type)
(type_argument_list (identifier) @type)
(as_expression right: (identifier) @type)
(is_expression right: (identifier) @type)
(base_list (identifier) @type)
(_ type: (identifier) @type)
(constructor_declaration name: (identifier) @constructor)
(destructor_declaration name: (identifier) @constructor)
(attribute name: (identifier) @type)

; Functions & methods
(method_declaration name: (identifier) @function)
(local_function_statement name: (identifier) @function)
(invocation_expression
  function: (identifier) @function)
(invocation_expression
  function: (member_access_expression
    name: (identifier) @function.method))
(invocation_expression
  function: (generic_name
    (identifier) @function))
(invocation_expression
  function: (member_access_expression
    name: (generic_name
      (identifier) @function.method)))

; Keywords & modifiers
[
  (modifier)
  (implicit_type)
  "this"
  "add"
  "alias"
  "as"
  "await"
  "base"
  "break"
  "case"
  "catch"
  "checked"
  "class"
  "continue"
  "default"
  "delegate"
  "do"
  "else"
  "enum"
  "event"
  "explicit"
  "extern"
  "finally"
  "for"
  "foreach"
  "from"
  "get"
  "global"
  "goto"
  "if"
  "implicit"
  "in"
  "init"
  "interface"
  "is"
  "let"
  "lock"
  "namespace"
  "new"
  "notnull"
  "operator"
  "out"
  "params"
  "record"
  "ref"
  "remove"
  "return"
  "select"
  "set"
  "sizeof"
  "stackalloc"
  "static"
  "struct"
  "switch"
  "throw"
  "try"
  "typeof"
  "unchecked"
  "using"
  "when"
  "where"
  "while"
  "with"
  "yield"
] @keyword

; Operators
[
  "--"
  "-"
  "-="
  "&"
  "&="
  "&&"
  "+"
  "++"
  "+="
  "<"
  "<="
  "<<"
  "<<="
  "="
  "=="
  "!"
  "!="
  "=>"
  ">"
  ">="
  ">>"
  ">>="
  ">>>"
  ">>>="
  "|"
  "|="
  "||"
  "?"
  "??"
  "??="
  "^"
  "^="
  "~"
  "*"
  "*="
  "/"
  "/="
  "%"
  "%="
  ".."
] @operator
