(function_item
  name: (identifier) @name
  body: (block) @body) @symbol.function

(struct_item
  name: (type_identifier) @name
  body: (_)? @body) @symbol.struct

(enum_item
  name: (type_identifier) @name
  body: (enum_variant_list)? @body) @symbol.enum

(trait_item
  name: (type_identifier) @name
  body: (declaration_list)? @body) @symbol.trait

(type_item
  name: (type_identifier) @name
  type: (_)? @body) @symbol.type_alias

(const_item
  name: (identifier) @name
  value: (_)? @body) @symbol.const

(static_item
  name: (identifier) @name
  value: (_)? @body) @symbol.static

(macro_definition
  name: (identifier) @name) @symbol.macro

(mod_item
  name: (identifier) @name
  body: (declaration_list)? @body) @symbol.module
