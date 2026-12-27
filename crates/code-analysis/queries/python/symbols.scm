(class_definition
  name: (identifier) @name
  body: (block) @body) @symbol.class

(function_definition
  name: (identifier) @name
  body: (block) @body) @symbol.function

(expression_statement
  (assignment
    left: (identifier) @name
    right: (_) @body)) @symbol.var
