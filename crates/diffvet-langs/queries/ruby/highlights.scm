; Syntax highlighting captures for Ruby (`lang-ruby`).
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Comments
(comment) @comment

; Strings, symbols, regexes
[
  (string)
  (bare_string)
  (subshell)
  (heredoc_body)
  (heredoc_beginning)
  (simple_symbol)
  (delimited_symbol)
  (hash_key_symbol)
  (bare_symbol)
  (regex)
] @string
(escape_sequence) @string.escape

; Numbers, booleans, nil
[
  (integer)
  (float)
  (nil)
  (true)
  (false)
] @number

; Types & constants
(constant) @type

; Functions & methods
(method name: [(identifier) (constant)] @function.method)
(singleton_method name: [(identifier) (constant)] @function.method)
(call method: [(identifier) (constant)] @function.method)

; Keywords
[
  "alias"
  "and"
  "begin"
  "break"
  "case"
  "class"
  "def"
  "do"
  "else"
  "elsif"
  "end"
  "ensure"
  "for"
  "if"
  "in"
  "module"
  "next"
  "or"
  "rescue"
  "retry"
  "return"
  "then"
  "unless"
  "until"
  "when"
  "while"
  "yield"
  (self)
  (super)
] @keyword

((identifier) @keyword
  (#match? @keyword "^(private|protected|public)$"))

; Operators
[
  "="
  "=>"
  "->"
  "+"
  "-"
  "*"
  "/"
  "%"
  "**"
  "=="
  "!="
  "<"
  "<="
  ">"
  ">="
  "<=>"
  "&&"
  "||"
  "!"
  "<<"
  ">>"
  "=~"
  "!~"
] @operator
