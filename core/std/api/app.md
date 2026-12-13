# Application composition

[API overview](../API.md). [Declarations](../app.hirsel). [Selection](../app-check.hirsel).

A program or Place reference pairs an explicit member key with a package
directory, and `program_entry` or `place_entry` selects a specific public entry
function within that package. Creating a reference has no effect. Pass
declarations to `new` to register entries, hosted Places, local providers and
release jobs. `group` flattens nested declarations without assigning new names.
`grants` and `program_grants` narrow a Place's or program's grant ceiling
without widening its declared grants, and `root_limit`, `program_root_limit`,
and `template_root_limit` set a positive per-member or per-template root
allowance.

`assets` binds a read-only Dir parameter and `bundle` names an existing
Exec profile. A site input uses `optional` or `require` and needs a matching
[HTTP publication](http.md). For a private service, use `endpoint` or
`program_endpoint`, declare the export with `expose` and name the consumer
input with `argument`, `program_argument`, `program_input` or `private_env`. An address supplies
no authority. Only explicit readiness predicates block startup.

A class names its manager, template, code policy, limits, room and fork
policy. Any pinned use requires a template recipe. A template used only
through `published` may provide a manifest with explicit grants and no
executable. Use `template_sdk_from` to name the separate source package.

`project` checks the complete value and returns decisions referring to
the flattened declarations. Composition and projection are pure. They
never start a program, read a secret, or bind a listener.
