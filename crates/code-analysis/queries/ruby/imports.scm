((call
  method: (identifier) @_method
  arguments: (argument_list
    (string)))
  @import @source
  (#eq? @_method "require"))

((call
  method: (identifier) @_method
  arguments: (argument_list
    (string)))
  @import @source
  (#eq? @_method "require_relative"))

((call
  method: (identifier) @_method
  arguments: (argument_list
    (string)))
  @import @source
  (#eq? @_method "load"))
