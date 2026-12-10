(function_item
  name: (identifier) @name
  body: (block) @body) @symbol.function

(struct_item
  name: (type_identifier) @name) @symbol.struct

(enum_item
  name: (type_identifier) @name) @symbol.enum

(trait_item
  name: (type_identifier) @name) @symbol.trait

(type_item
  name: (type_identifier) @name) @symbol.type_alias

(const_item
  name: (identifier) @name) @symbol.const

(static_item
  name: (identifier) @name) @symbol.static

(macro_definition
  name: (identifier) @name) @symbol.macro

(mod_item
  name: (identifier) @name) @symbol.module
