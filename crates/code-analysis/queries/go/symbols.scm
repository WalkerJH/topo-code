(function_declaration
  name: (identifier) @name
  body: (block)? @body) @symbol.function

(method_declaration
  name: (field_identifier) @name
  body: (block)? @body) @symbol.method

(type_spec
  name: (type_identifier) @name
  type: (struct_type) @body) @symbol.struct

(type_spec
  name: (type_identifier) @name
  type: (interface_type) @body) @symbol.interface

(type_spec
  name: (type_identifier) @name
  type: (_) @body) @symbol.type_alias

(type_alias
  name: (type_identifier) @name
  type: (_) @body) @symbol.type_alias

(const_spec
  (identifier) @name
  value: (expression_list)? @body) @symbol.const

(var_spec
  (identifier) @name
  value: (expression_list)? @body) @symbol.var
