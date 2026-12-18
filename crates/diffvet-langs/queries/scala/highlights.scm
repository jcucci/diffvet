; Syntax highlighting captures for Scala (`lang-scala`).

; Comments
(comment) @comment
(block_comment) @comment

; Strings and characters
[
  (string)
  (character_literal)
  (interpolated_string_expression)
] @string

; Numbers and built-in constants
(integer_literal) @number
(floating_point_literal) @float
(boolean_literal) @boolean
(null_literal) @constant.builtin

; Annotations
(annotation) @attribute

; Types & packages
(type_identifier) @type
(class_definition name: (identifier) @type)
(trait_definition name: (identifier) @type)
(object_definition name: (identifier) @type)
(enum_definition name: (identifier) @type)
(full_enum_case name: (identifier) @type)
(simple_enum_case name: (identifier) @type)
(type_definition name: (type_identifier) @type)

(import_declaration path: (identifier) @namespace)
(export_declaration path: (identifier) @namespace)

; Functions and methods
(function_definition name: (identifier) @function)
(function_declaration name: (identifier) @function)

(call_expression
  function: (identifier) @function.call)

(call_expression
  function: (field_expression
    field: (identifier) @function.method))

(generic_function
  function: (identifier) @function.call)

; Operators
(infix_expression operator: (operator_identifier) @operator)
(infix_type operator: (operator_identifier) @operator)
(operator_identifier) @operator

[
  "=>"
  "<-"
  "@"
] @operator

; Keywords
[
  "abstract"
  "case"
  "catch"
  "class"
  "def"
  "derives"
  "do"
  "else"
  "enum"
  "export"
  "extends"
  "final"
  "finally"
  "for"
  "forSome"
  "given"
  "if"
  "implicit"
  "import"
  "lazy"
  "match"
  "new"
  "object"
  "override"
  "package"
  "private"
  "protected"
  "return"
  "sealed"
  "then"
  "throw"
  "trait"
  "try"
  "type"
  "using"
  "val"
  "var"
  "while"
  "with"
  "yield"
] @keyword

(end_marker) @keyword
(extension_definition "extension" @keyword)
(inline_modifier) @keyword
(opaque_modifier) @keyword
(infix_modifier) @keyword
(transparent_modifier) @keyword
(open_modifier) @keyword
