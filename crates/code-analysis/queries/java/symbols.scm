(class_declaration
  name: (identifier) @name
  body: (class_body) @body) @symbol.class

(interface_declaration
  name: (identifier) @name
  body: (interface_body) @body) @symbol.interface

(enum_declaration
  name: (identifier) @name
  body: (enum_body) @body) @symbol.enum

(record_declaration
  name: (identifier) @name
  body: (class_body) @body) @symbol.class

(annotation_type_declaration
  name: (identifier) @name
  body: (annotation_type_body) @body) @symbol.interface

(method_declaration
  name: (identifier) @name
  body: (block)? @body) @symbol.method

(constructor_declaration
  name: (identifier) @name
  body: (constructor_body) @body) @symbol.method

(compact_constructor_declaration
  name: (identifier) @name
  body: (block) @body) @symbol.method

(constant_declaration
  declarator: (variable_declarator
    name: (identifier) @name
    value: (_)? @body)) @symbol.const

(field_declaration
  declarator: (variable_declarator
    name: (identifier) @name
    value: (_)? @body)) @symbol.const
