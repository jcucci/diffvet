; Syntax highlighting captures for Python (`lang-python`).
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Comments
(comment) @comment

; Strings (capture start/content/end separately so f-string `{...}` expressions stay highlighted)
[
  (string_start)
  (string_content)
  (string_end)
  (escape_sequence)
] @string

; Numbers, booleans, None
[
  (integer)
  (float)
  (true)
  (false)
  (none)
] @number

; Types & classes
(class_definition
  name: (identifier) @type)

(type
  (identifier) @type)

((identifier) @type
  (#match? @type "^[A-Z][A-Za-z0-9_]*$"))

((identifier) @number
  (#match? @number "^[A-Z][A-Z0-9_]+$"))

; Functions, methods & decorators
(function_definition
  name: (identifier) @function)

(call
  function: (identifier) @function)

(call
  function: (attribute
    attribute: (identifier) @function.method))

(decorator
  "@" @keyword)

(decorator
  (identifier) @function)

(decorator
  (attribute
    attribute: (identifier) @function.method))

; Keywords
[
  "as"
  "assert"
  "async"
  "await"
  "break"
  "class"
  "continue"
  "def"
  "del"
  "elif"
  "else"
  "except"
  "exec"
  "finally"
  "for"
  "from"
  "global"
  "if"
  "import"
  "lambda"
  "nonlocal"
  "pass"
  "raise"
  "return"
  "try"
  "while"
  "with"
  "yield"
  "match"
  "case"
] @keyword

; Operators
[
  "-"
  "-="
  "!="
  "*"
  "**"
  "**="
  "*="
  "/"
  "//"
  "//="
  "/="
  "&"
  "&="
  "%"
  "%="
  "^"
  "^="
  "+"
  "->"
  "+="
  "<"
  "<<"
  "<<="
  "<="
  "="
  ":="
  "=="
  ">"
  ">="
  ">>"
  ">>="
  "|"
  "|="
  "~"
  "@="
  "and"
  "in"
  "is"
  "not"
  "or"
  "is not"
  "not in"
] @operator
