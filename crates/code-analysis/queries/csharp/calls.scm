(invocation_expression
  function: (identifier) @callee) @call

(invocation_expression
  function: (generic_name
    (identifier) @callee)) @call

(invocation_expression
  function: (member_access_expression
    name: (identifier) @callee)) @call

(invocation_expression
  function: (member_access_expression
    name: (generic_name
      (identifier) @callee))) @call
