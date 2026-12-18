; Enclosing function and type scopes for Elixir (`lang-elixir`).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(call
  target: (identifier) @_mod_kw
  (arguments
    (alias) @symbol.name)
  (#any-of? @_mod_kw "defmodule" "defprotocol" "defimpl")) @symbol.type

(call
  target: (identifier) @_def_kw
  (arguments
    [
      (identifier) @symbol.name
      (call
        target: (identifier) @symbol.name)
      (binary_operator
        left: (call
          target: (identifier) @symbol.name)
        operator: "when")
      (binary_operator
        left: (identifier) @symbol.name
        operator: "when")
    ])
  (#any-of? @_def_kw "def" "defp" "defdelegate" "defguard" "defguardp" "defmacro" "defmacrop" "defn" "defnp")) @symbol.function
