; Functions and methods (definitions and declarations).
(function_definition
  declarator: (_) @name
  body: (_) @body) @symbol.function

(declaration
  declarator: (_) @name) @symbol.function

(field_declaration
  declarator: (_) @name) @symbol.function

; Global and static class variables.
(declaration
  declarator: [
    (identifier)
    (field_identifier)
    (pointer_declarator)
    (reference_declarator)
    (array_declarator)
    (parenthesized_declarator)
    (attributed_declarator)
  ] @name) @symbol.static

(declaration
  declarator: (init_declarator
    declarator: (_) @name
    value: (_) @body)) @symbol.static

(declaration
  declarator: [
    (identifier)
    (field_identifier)
    (pointer_declarator)
    (reference_declarator)
    (array_declarator)
    (parenthesized_declarator)
    (attributed_declarator)
  ] @name) @symbol.const

(declaration
  declarator: (init_declarator
    declarator: (_) @name
    value: (_) @body)) @symbol.const

(declaration
  declarator: [
    (identifier)
    (field_identifier)
    (pointer_declarator)
    (reference_declarator)
    (array_declarator)
    (parenthesized_declarator)
    (attributed_declarator)
  ] @name) @symbol.var

(declaration
  declarator: (init_declarator
    declarator: (_) @name
    value: (_) @body)) @symbol.var

(field_declaration
  declarator: [
    (field_identifier)
    (pointer_declarator)
    (reference_declarator)
    (array_declarator)
    (parenthesized_declarator)
    (attributed_declarator)
  ] @name
  default_value: (_)? @body) @symbol.static

(field_declaration
  declarator: [
    (field_identifier)
    (pointer_declarator)
    (reference_declarator)
    (array_declarator)
    (parenthesized_declarator)
    (attributed_declarator)
  ] @name
  default_value: (_)? @body) @symbol.const

; Type definitions.
(class_specifier
  name: (_) @name
  body: (field_declaration_list) @body) @symbol.class

(struct_specifier
  name: (_) @name
  body: (field_declaration_list) @body) @symbol.struct

(union_specifier
  name: (_) @name
  body: (field_declaration_list) @body) @symbol.struct

(enum_specifier
  name: (_) @name
  body: (enumerator_list) @body) @symbol.enum

(type_definition
  declarator: (_) @name) @symbol.type_alias

(alias_declaration
  name: (type_identifier) @name) @symbol.type_alias

; Preprocessor macros.
(preproc_def
  name: (identifier) @name
  value: (preproc_arg)? @body) @symbol.macro

(preproc_function_def
  name: (identifier) @name
  value: (preproc_arg)? @body) @symbol.macro
