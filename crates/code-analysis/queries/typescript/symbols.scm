(function_declaration
  name: (identifier) @name
  body: (statement_block) @body) @symbol.function

(lexical_declaration
  (variable_declarator
    name: (identifier) @name
    value: (arrow_function
      body: (_) @body))) @symbol.function

(lexical_declaration
  "const"
  (variable_declarator
    name: (identifier) @name
    value: (_)? @body)) @symbol.const

(lexical_declaration
  "let"
  (variable_declarator
    name: (identifier) @name
    value: (_)? @body)) @symbol.let

(class_declaration
  name: (type_identifier) @name
  body: (class_body) @body) @symbol.class

(method_definition
  name: (property_identifier) @name
  body: (statement_block) @body) @symbol.method

(interface_declaration
  name: (type_identifier) @name
  body: (interface_body) @body) @symbol.interface

(type_alias_declaration
  name: (type_identifier) @name
  value: (_) @body) @symbol.type_alias

(enum_declaration
  name: (identifier) @name
  body: (enum_body) @body) @symbol.enum
