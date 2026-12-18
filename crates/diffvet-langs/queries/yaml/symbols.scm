; Enclosing section scopes for YAML (`lang-yaml`).
; Exposes: @symbol.type, @symbol.name

(block_mapping_pair
  key: (flow_node
    (plain_scalar
      (string_scalar) @symbol.name))
  value: (block_node)) @symbol.type

(block_mapping_pair
  key: (flow_node
    [
      (double_quote_scalar)
      (single_quote_scalar)
    ] @symbol.name)
  value: (block_node)) @symbol.type
