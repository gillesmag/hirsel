(function_definition
  name: (identifier) @name) @definition.function

(function_signature
  name: (identifier) @name) @definition.function

(type_definition
  name: (identifier) @name) @definition.type

(constant_definition
  name: (identifier) @name) @definition.constant

(_
  function: (identifier) @name) @reference.call

(_
  function: (field_expression
    field: (identifier) @name)) @reference.call
