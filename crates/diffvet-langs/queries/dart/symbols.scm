; Enclosing function and type scopes for Dart (`lang-dart`).
; Exposes: @symbol.function, @symbol.type, @symbol.name

(class_declaration
  name: (identifier) @symbol.name) @symbol.type

(mixin_declaration
  (identifier) @symbol.name) @symbol.type

(extension_declaration
  name: (identifier) @symbol.name) @symbol.type

(extension_type_declaration
  name: (extension_type_name
    (identifier) @symbol.name)) @symbol.type

(enum_declaration
  name: (identifier) @symbol.name) @symbol.type

(type_alias
  (type_identifier) @symbol.name) @symbol.type

(function_declaration
  signature: (function_signature
    name: (identifier) @symbol.name)) @symbol.function

(getter_declaration
  signature: (getter_signature
    name: (identifier) @symbol.name)) @symbol.function

(setter_declaration
  signature: (setter_signature
    name: (identifier) @symbol.name)) @symbol.function

(local_function_declaration
  (function_signature
    name: (identifier) @symbol.name)) @symbol.function

(method_declaration
  signature: (method_signature
    (function_signature
      name: (identifier) @symbol.name))) @symbol.function

(method_declaration
  signature: (method_signature
    (getter_signature
      name: (identifier) @symbol.name))) @symbol.function

(method_declaration
  signature: (method_signature
    (setter_signature
      name: (identifier) @symbol.name))) @symbol.function

(method_declaration
  signature: (method_signature
    (constructor_signature
      name: (identifier) @symbol.name))) @symbol.function

(method_declaration
  signature: (method_signature
    (factory_constructor_signature
      name: (identifier) @symbol.name))) @symbol.function
