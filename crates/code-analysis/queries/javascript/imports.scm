(import_statement
  source: (string) @source) @import

(call_expression
  function: (identifier) @_fn
  (#eq? @_fn "require")
  arguments: (arguments (string) @source)) @import

(call_expression
  function: (import)
  arguments: (arguments (string) @source)) @import
