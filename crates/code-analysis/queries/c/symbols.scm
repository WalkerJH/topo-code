; Function definitions and prototypes. The adapter resolves the concrete name
; through pointer/parenthesized declarators and filters declaration matches that
; are function-pointer variables rather than functions.
(function_definition
  declarator: (_) @name
  body: (compound_statement) @body) @symbol.function

(declaration
  declarator: (_) @name) @symbol.function

; Variables. The adapter filters out function prototypes, local declarations,
; modifiers, and classifies static/const/var below. Initializers are captured as
; bodies so signature changes stay separate from value changes.
(declaration
  declarator: [
    (identifier)
    (pointer_declarator)
    (array_declarator)
    (function_declarator)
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
    (pointer_declarator)
    (array_declarator)
    (function_declarator)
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
    (pointer_declarator)
    (array_declarator)
    (function_declarator)
    (parenthesized_declarator)
    (attributed_declarator)
  ] @name) @symbol.var

(declaration
  declarator: (init_declarator
    declarator: (_) @name
    value: (_) @body)) @symbol.var

; Named struct/union/enum definitions.
(struct_specifier
  name: (type_identifier) @name
  body: (field_declaration_list) @body) @symbol.struct

(union_specifier
  name: (type_identifier) @name
  body: (field_declaration_list) @body) @symbol.struct

(enum_specifier
  name: (type_identifier) @name
  body: (enumerator_list) @body) @symbol.enum

; Typedefs, including function-pointer aliases. The adapter suppresses aliases
; that duplicate the tag of a named struct/union/enum definition.
(type_definition
  declarator: (_) @name) @symbol.type_alias

; Preprocessor macros.
(preproc_def
  name: (identifier) @name
  value: (preproc_arg)? @body) @symbol.macro

(preproc_function_def
  name: (identifier) @name
  value: (preproc_arg)? @body) @symbol.macro
