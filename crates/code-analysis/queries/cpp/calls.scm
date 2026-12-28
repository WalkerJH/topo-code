(call_expression
  function: (identifier) @callee) @call

(call_expression
  function: (field_expression
    field: (field_identifier) @callee)) @call

(call_expression
  function: (field_expression
    field: (template_method
      name: [(field_identifier) (operator_name)] @callee))) @call

(call_expression
  function: (template_function
    name: (identifier) @callee)) @call

(call_expression
  function: (qualified_identifier) @callee) @call
