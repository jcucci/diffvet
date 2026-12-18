; Syntax highlighting captures for Dart (`lang-dart`).

; Comments
(comment) @comment
(block_comment) @comment
(documentation_comment) @comment.documentation
(documentation_block_comment) @comment.documentation

; Numbers and built-in constants
(decimal_integer_literal) @number
(hex_integer_literal) @number
(decimal_floating_point_literal) @float
(true) @boolean
(false) @boolean
(null_literal) @constant.builtin

; Strings and escapes
(string_literal) @string
(escape_sequence) @escape
(symbol_literal) @string

; Types
(type_identifier) @type
(void_type) @type.builtin
"Function" @type.builtin
(class_declaration name: (identifier) @type)
(mixin_declaration (identifier) @type)
(extension_declaration name: (identifier) @type)
(extension_type_declaration name: (extension_type_name (identifier) @type))
(enum_declaration name: (identifier) @type)
(type_alias (type_identifier) @type)

; Annotations
(annotation
  "@" @attribute
  name: (identifier) @attribute)

(annotation
  "@" @attribute
  name: (qualified_name
    (type_identifier) @attribute
    (identifier) @attribute))

; Functions and methods
(function_signature name: (identifier) @function)
(getter_signature name: (identifier) @function)
(setter_signature name: (identifier) @function)
(constructor_signature name: (identifier) @constructor)
(constant_constructor_signature name: (identifier) @constructor)
(factory_constructor_signature name: (identifier) @constructor)
(primary_constructor name: (identifier) @constructor)

(call_expression
  function: (identifier) @function.call)

(call_expression
  function: [
    (member_expression property: (identifier) @function.method)
    (null_aware_member_expression property: (identifier) @function.method)
  ])

(cascade_call_expression
  property: (identifier) @function.method)

; Operators
(relational_operator) @operator
(prefix_operator) @operator
(negation_operator) @operator
(is_operator) @keyword
(type_cast "as" @keyword)
(cast_pattern "as" @keyword)
(binary_operator) @operator
(additive_operator) @operator
(multiplicative_operator) @operator
(shift_operator) @operator
(equality_operator) @operator
(bitwise_operator) @operator
(increment_operator) @operator

[
  "="
  "+="
  "-="
  "*="
  "/="
  "%="
  "~/="
  "<<="
  ">>="
  ">>>="
  "&="
  "^="
  "|="
  "??="
  "=="
  "+"
  "-"
  "*"
  "/"
  "%"
  "~/"
  "<<"
  ">>"
  ">>>"
  "&"
  "^"
  "|"
  "&&"
  "||"
  "??"
  "!"
  "~"
  ".."
  "?.."
  "..."
  "...?"
  "=>"
] @operator

; Keywords
[
  "abstract"
  "assert"
  "async"
  "async*"
  "augment"
  "base"
  "break"
  "case"
  "catch"
  "class"
  "const"
  "continue"
  "covariant"
  "default"
  "deferred"
  "do"
  "else"
  "enum"
  "export"
  "extends"
  "extension"
  "external"
  "factory"
  "final"
  "finally"
  "for"
  "get"
  "hide"
  "if"
  "implements"
  "import"
  "in"
  "inline"
  "interface"
  "late"
  "library"
  "mixin"
  "native"
  "new"
  "on"
  "operator"
  "part"
  "required"
  "rethrow"
  "return"
  "sealed"
  "set"
  "show"
  "static"
  "super"
  "switch"
  "sync*"
  "this"
  "throw"
  "try"
  "type"
  "typedef"
  "var"
  "when"
  "while"
  "with"
] @keyword

(await_expression "await" @keyword)
(yield_statement "yield" @keyword)
(yield_each_statement "yield" @keyword)
(import_specification "as" @keyword)
