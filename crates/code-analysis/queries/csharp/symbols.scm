; Type declarations.
(class_declaration
  name: (identifier) @name
  body: (declaration_list)? @body) @symbol.class

(struct_declaration
  name: (identifier) @name
  body: (declaration_list)? @body) @symbol.struct

(interface_declaration
  name: (identifier) @name
  body: (declaration_list)? @body) @symbol.interface

(enum_declaration
  name: (identifier) @name
  body: (enum_member_declaration_list)? @body) @symbol.enum

(record_declaration
  name: (identifier) @name
  body: (declaration_list)? @body) @symbol.class

(delegate_declaration
  name: (identifier) @name) @symbol.type_alias

; Methods and constructors.
(method_declaration
  name: (identifier) @name
  body: (_)? @body) @symbol.function

(constructor_declaration
  name: (identifier) @name
  body: (_)? @body) @symbol.function

; Constants and static fields.
(field_declaration
  (variable_declaration
    (variable_declarator
      name: (identifier) @name
      (_)? @body))) @symbol.const

(field_declaration
  (variable_declaration
    (variable_declarator
      name: (identifier) @name
      (_)? @body))) @symbol.static

; Interface contracts.
(property_declaration
  name: (identifier) @name
  accessors: (accessor_list)? @body) @symbol.var
