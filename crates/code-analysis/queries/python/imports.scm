(import_statement
  name: (dotted_name) @source) @import

(import_statement
  name: (aliased_import
    name: (dotted_name) @source)) @import

(import_from_statement
  module_name: [(dotted_name) (relative_import)] @source) @import
