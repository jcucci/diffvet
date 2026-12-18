; Syntax highlighting captures for TOML (`lang-toml`).
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Comments
(comment) @comment

; Strings & temporal literals
(string) @string
(escape_sequence) @escape

[
  (offset_date_time)
  (local_date_time)
  (local_date)
  (local_time)
] @string.special

; Numbers & booleans
[
  (integer)
  (float)
] @number

(boolean) @boolean

; Table and array-of-tables headers
(table
  [
    (bare_key)
    (dotted_key)
    (quoted_key)
  ] @type)

(table_array_element
  [
    (bare_key)
    (dotted_key)
    (quoted_key)
  ] @type)

; Key-value pair keys
(pair
  [
    (bare_key)
    (dotted_key)
    (quoted_key)
  ] @attribute)

; Assignment operator
"=" @operator
