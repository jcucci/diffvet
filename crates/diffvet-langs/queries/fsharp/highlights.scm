; Syntax highlighting captures for F# (`lang-fsharp`, `.fs` / `.fsx`).

; Comments
[
  (line_comment)
  (block_comment)
] @comment

(xml_doc) @comment.documentation

; Strings and characters
[
  (string)
  (triple_quoted_string)
  (verbatim_string)
  (char)
  (format_string)
  (format_triple_quoted_string)
] @string

; Numbers and built-in constants
[
  (xint)
  (int)
  (int16)
  (uint16)
  (int32)
  (uint32)
  (int64)
  (uint64)
  (nativeint)
  (unativeint)
] @number

[
  (ieee32)
  (ieee64)
  (float)
  (decimal)
] @float

(bool) @boolean

"null" @constant.builtin

(const
  (unit) @constant.builtin)

; Directives and attributes
(compiler_directive_decl) @keyword
(preproc_line "#line" @keyword)
(preproc_if
  [
    "#if"
    "#endif"
  ] @keyword)
(preproc_else "#else" @keyword)
(preproc_inactive) @comment

(attribute
  target: (identifier)? @keyword
  (_type) @attribute)

; Types & modules
(type_name type_name: (_) @type)
(exception_definition exception_name: (_) @type)
(simple_type (long_identifier (identifier) @type))
(type_argument) @type
(union_type_case (identifier) @constructor)
(enum_type_case (identifier) @constructor)

(named_module name: (_) @module)
(namespace name: (_) @module)
(module_defn (identifier) @module)
(import_decl (long_identifier (identifier) @module))

; Functions and methods
(function_declaration_left
  (identifier) @function)

(member_defn
  (method_or_prop_defn
    (property_or_ident
      . (identifier) @function .)))

(member_defn
  (method_or_prop_defn
    (property_or_ident
      method: (identifier) @function.method)))

(application_expression
  .
  (long_identifier_or_op
    (identifier) @function.call)
  .
  (_))

(application_expression
  .
  (long_identifier_or_op
    (long_identifier
      (identifier) @function.call .))
  .
  (_))

; Operators
[
  "|"
  "="
  ">"
  "<"
  "-"
  "~"
  "->"
  "<-"
  "&"
  "&&"
  "||"
  ":>"
  ":?>"
  ".."
  (infix_op)
  (prefix_op)
  (op_identifier)
] @operator

; Keywords
[
  "if"
  "then"
  "else"
  "elif"
  "when"
  "match"
  "match!"
  "and"
  "or"
  "not"
  "upcast"
  "downcast"
  "return"
  "return!"
  "yield"
  "yield!"
  "for"
  "while"
  "downto"
  "to"
  "open"
  "#r"
  "#load"
  "abstract"
  "delegate"
  "extern"
  "static"
  "inline"
  "mutable"
  "override"
  "rec"
  "global"
  "let"
  "let!"
  "use"
  "use!"
  "and!"
  "member"
  "enum"
  "type"
  "exception"
  "inherit"
  "interface"
  "class"
  "struct"
  "as"
  "assert"
  "begin"
  "end"
  "done"
  "default"
  "in"
  "do"
  "do!"
  "fun"
  "function"
  "get"
  "set"
  "lazy"
  "new"
  "of"
  "val"
  "module"
  "namespace"
  "with"
  "try"
  "finally"
  (access_modifier)
] @keyword
