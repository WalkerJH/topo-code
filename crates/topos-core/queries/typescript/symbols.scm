(function_declaration
  name: (identifier) @name
  body: (statement_block) @body) @symbol.function

(lexical_declaration
  (variable_declarator
    name: (identifier) @name
    value: (arrow_function
      body: (_) @body))) @symbol.function

(class_declaration
  name: (type_identifier) @name) @symbol.class

(method_definition
  name: (property_identifier) @name
  body: (statement_block) @body) @symbol.method

(interface_declaration
  name: (type_identifier) @name) @symbol.interface

(type_alias_declaration
  name: (type_identifier) @name) @symbol.type_alias

(enum_declaration
  name: (identifier) @name) @symbol.enum
