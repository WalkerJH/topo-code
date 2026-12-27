(call_expression
  function: (identifier) @callee) @call

(call_expression
  function: (member_expression
    property: [(property_identifier) (private_property_identifier)] @callee)) @call
