; Enclosing function and type scopes for Ruby (`lang-ruby`).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(method
  name: (_) @symbol.name) @symbol.function

(singleton_method
  name: (_) @symbol.name) @symbol.function

(class
  name: (_) @symbol.name) @symbol.type

(module
  name: (_) @symbol.name) @symbol.type
