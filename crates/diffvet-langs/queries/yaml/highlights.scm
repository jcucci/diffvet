; Syntax highlighting captures for YAML (`lang-yaml`).
; Maps onto HighlightKind: @keyword, @string, @comment, @function, @type, @number, @operator

; Comments
(comment) @comment

; Strings & timestamps
[
  (double_quote_scalar)
  (single_quote_scalar)
  (block_scalar)
  (string_scalar)
  (timestamp_scalar)
] @string

(escape_sequence) @escape

; Numbers, booleans, and null
[
  (integer_scalar)
  (float_scalar)
] @number

(boolean_scalar) @boolean
(null_scalar) @constant.builtin

; Directives, anchors, aliases, and tags
[
  (yaml_directive)
  (tag_directive)
  (reserved_directive)
] @attribute

[
  (anchor_name)
  (alias_name)
] @label

(tag) @type

; Mapping keys (placed after scalar rules so keys override generic string highlighting)
(block_mapping_pair
  key: (flow_node
    [
      (double_quote_scalar)
      (single_quote_scalar)
    ] @attribute))

(block_mapping_pair
  key: (flow_node
    (plain_scalar
      (string_scalar) @attribute)))

(flow_pair
  key: (flow_node
    [
      (double_quote_scalar)
      (single_quote_scalar)
    ] @attribute))

(flow_pair
  key: (flow_node
    (plain_scalar
      (string_scalar) @attribute)))

; Anchor/alias and document markers
[
  "*"
  "&"
  "---"
  "..."
] @operator
