; Syntax highlighting captures for Bash / Shell (`lang-bash`).
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Comments (including shebang)
(comment) @comment

; Strings & heredocs
[
  (string)
  (raw_string)
  (ansi_c_string)
  (heredoc_body)
  (heredoc_start)
  (heredoc_end)
] @string

; Numbers & file descriptors
[
  (number)
  (file_descriptor)
] @number

; Variables & special parameters
[
  (variable_name)
  (special_variable_name)
] @type

; Function definitions & command invocations
(function_definition
  name: (word) @function)

(command_name
  (word) @function)

; Keywords & shell builtins
[
  "case"
  "declare"
  "do"
  "done"
  "elif"
  "else"
  "esac"
  "export"
  "fi"
  "for"
  "function"
  "if"
  "in"
  "local"
  "readonly"
  "select"
  "then"
  "typeset"
  "unset"
  "until"
  "while"
] @keyword

; Operators & redirections
[
  "$"
  "!"
  "&&"
  "||"
  "|"
  "|&"
  ">"
  ">>"
  "<"
  "<<"
  "<<-"
  "<<<"
  ">&"
  "&>"
  "&>>"
  "="
  "=="
  "!="
  "=~"
  "+="
  ";;"
] @operator

(test_operator) @operator
