(call_expression
  (identifier) @callee) @call

(call_expression
  (navigation_expression
    (identifier) @callee .)) @call

(callable_reference
  (identifier) @callee) @call

(navigation_expression
  "::"
  (identifier) @callee .) @call
