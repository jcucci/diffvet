; Syntax highlighting captures for HCL / Terraform (`lang-hcl`).
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Comments
(comment) @comment

; Strings & heredocs (capture delimiters and literal fragments so `${...}` stays highlighted)
[
  (quoted_template_start)
  (quoted_template_end)
  (template_literal)
  (heredoc_start)
  (heredoc_identifier)
] @string

; Numbers, booleans, and null
(numeric_lit) @number
(bool_lit) @boolean
(null_lit) @constant.builtin

; Block types (resource, variable, module, provider, data, output, locals, etc.)
(block
  .
  (identifier) @keyword)

; Block string labels (e.g. "aws_s3_bucket" "logs")
(block
  (string_lit
    [
      (quoted_template_start)
      (quoted_template_end)
      (template_literal)
    ] @type))

; Function calls
(function_call
  (identifier) @function)

; Control-flow and template keywords
[
  "for"
  "in"
  "if"
  "else"
  "endif"
  "endfor"
] @keyword

[
  (template_interpolation_start)
  (template_interpolation_end)
  (template_directive_start)
  (template_directive_end)
  (strip_marker)
] @operator

; Operators
[
  "="
  "=>"
  "=="
  "!="
  "<"
  "<="
  ">"
  ">="
  "+"
  "-"
  "*"
  "/"
  "%"
  "!"
  "&&"
  "||"
  "?"
  ":"
  "<<"
  "<<-"
  ".*"
  "[*]"
] @operator
