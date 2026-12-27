(function_declaration
  name: (identifier) @name
  body: (statement_block) @body) @symbol.function

(generator_function_declaration
  name: (identifier) @name
  body: (statement_block) @body) @symbol.function

(lexical_declaration
  (variable_declarator
    name: (identifier) @name
    value: (arrow_function
      body: (_) @body))) @symbol.function

(lexical_declaration
  (variable_declarator
    name: (identifier) @name
    value: (function_expression
      body: (statement_block) @body))) @symbol.function

(lexical_declaration
  (variable_declarator
    name: (identifier) @name
    value: (generator_function
      body: (statement_block) @body))) @symbol.function

(variable_declaration
  (variable_declarator
    name: (identifier) @name
    value: (arrow_function
      body: (_) @body))) @symbol.function

(variable_declaration
  (variable_declarator
    name: (identifier) @name
    value: (function_expression
      body: (statement_block) @body))) @symbol.function

(variable_declaration
  (variable_declarator
    name: (identifier) @name
    value: (generator_function
      body: (statement_block) @body))) @symbol.function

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

(variable_declaration
  "var"
  (variable_declarator
    name: (identifier) @name
    value: (_)? @body)) @symbol.var

(class_declaration
  name: (identifier) @name
  body: (class_body) @body) @symbol.class

(method_definition
  name: [(property_identifier) (private_property_identifier)] @name
  body: (statement_block) @body) @symbol.method
