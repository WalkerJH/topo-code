(class
  name: (constant) @name
  body: (body_statement)? @body) @symbol.class

(class
  name: (scope_resolution) @name
  body: (body_statement)? @body) @symbol.class

(module
  name: (constant) @name
  body: (body_statement)? @body) @symbol.module

(module
  name: (scope_resolution) @name
  body: (body_statement)? @body) @symbol.module

(method
  name: (_) @name
  body: (body_statement)? @body) @symbol.function

(singleton_method
  name: (_) @name
  body: (body_statement)? @body) @symbol.function

(assignment
  left: (constant) @name
  right: (_) @body) @symbol.const
