; Syntax highlighting captures for F# signature files (`lang-fsharp`, `.fsi`).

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
  (simple_type) @attribute)

; Types & modules
(type_name type_name: (_) @type)
(exception_definition exception_name: (_) @type)
(simple_type (long_identifier (identifier) @type))
(union_type_case (identifier) @constructor)

(named_module name: (_) @module)
(namespace name: (_) @module)
(module_defn (identifier) @module)
(import_decl (long_identifier (identifier) @module))

; Signatures
(member_signature
  .
  (identifier) @function)

(value_definition
  (value_declaration_left
    . (identifier_pattern
        (long_identifier_or_op
          (_) @function))))

; Operators
[
  "|"
  "="
  "->"
  "*"
  (op_identifier)
] @operator

; Keywords
[
  "when"
  "then"
  "and"
  "or"
  "not"
  "open"
  "abstract"
  "delegate"
  "static"
  "inline"
  "mutable"
  "override"
  "rec"
  "global"
  "member"
  "enum"
  "type"
  "exception"
  "inherit"
  "interface"
  "class"
  "struct"
  "as"
  "begin"
  "end"
  "default"
  "get"
  "set"
  "new"
  "of"
  "val"
  "module"
  "namespace"
  "with"
  (access_modifier)
] @keyword
