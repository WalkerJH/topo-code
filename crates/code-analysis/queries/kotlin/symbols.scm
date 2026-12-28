(class_declaration
  "interface"
  name: (identifier) @name
  (class_body)? @body) @symbol.interface

(class_declaration
  (modifiers
    (class_modifier "annotation"))
  "class"
  name: (identifier) @name
  (class_body)? @body) @symbol.interface

(class_declaration
  (modifiers
    (class_modifier "enum"))
  "class"
  name: (identifier) @name
  (enum_class_body)? @body) @symbol.enum

(class_declaration
  "class"
  name: (identifier) @name
  (class_body)? @body) @symbol.class

(object_declaration
  name: (identifier) @name
  (class_body)? @body) @symbol.class

(type_alias
  type: (identifier) @name) @symbol.type_alias

(function_declaration
  name: (identifier) @name
  (function_body)? @body) @symbol.function

(property_declaration
  "val"
  (variable_declaration
    (identifier) @name)) @symbol.let

(property_declaration
  (modifiers
    (property_modifier "const"))
  "val"
  (variable_declaration
    (identifier) @name)) @symbol.const

(property_declaration
  "var"
  (variable_declaration
    (identifier) @name)) @symbol.var
