# HCFG

HCFG is Hirsel's typed configuration format. A `.hcfg` file is a UTF-8 document
with one qualified record constructor, written `module.Root(field: value, ...)`.
The reader matches the root against the schemas the caller accepts. The reader
uses the schema to interpret values and does not evaluate code. [Data parser][data-parser]
and [reader][data-reader].

## Syntax

HCFG uses Hirsel's [source text and comments](syntax.md#lang-1-source-text) and
[literal spelling](syntax.md#lang-3-literals). Commas separate fields and elements.
Line breaks are whitespace inside parentheses and brackets. A trailing comma is
allowed. Each record field uses `name: value`, in any order.
Nested records use unqualified constructors such as `Build(root_limit: Some(1048576))`.
A variant with named fields uses the same field syntax. A positional variant uses
arguments in schema order, as in `Dir("data")`. A variant without fields is a bare
name, as in `ChargeV1`. [Data parser][data-parser] and [reader][data-reader].

| Schema type | HCFG form |
|---|---|
| Scalars | Booleans, characters, strings, bytes and numeric literals of the expected type. The reader checks numeric range and refuses non-finite floats. |
| Unit and tuples | `()` for unit and comma-separated elements in parentheses for a tuple. A single parenthesized value without a comma groups a value. |
| `List[T]` | `[value, ...]`, in list order. |
| `Map[String, T]` | `[("key", value), ...]`, with unique decoded string keys. |
| `Option[T]` | `Some(value)` or `None`. Omitting an optional field means `None`. |
| Record | `Record(field: value, ...)`. Supply every field that has neither an option type nor a schema default. |

The scalar types are `bool`, `char`, `String`, `Bytes`, `u8`, `u16`, `u32`,
`u64`, `i8`, `i16`, `i32`, `i64`, `f32` and `f64`. An unsuffixed number
takes the schema's numeric type of the same literal kind. A suffix must match
that type. A byte literal such as `b'a'` supplies a `u8`. [Scalar reader][scalar-reader].

A document is refused for invalid UTF-8 or syntax, additional top-level input,
an unaccepted root, unknown or duplicate fields, a missing required field,
a duplicate map key, or a value of the wrong type, constructor or arity.
The reader also refuses when a decoding limit is exceeded. Limits cover input
bytes, syntax nodes, nesting, collection length, decoded bytes, key comparisons,
and diagnostics. A rejected document returns a bounded report. Issues carry schema paths and byte origins. Duplicate keys identify both spellings. An omitted field points to the enclosing record's closing delimiter. [UTF-8 and parser checks][input], [reader][data-reader], and [limits and diagnostics][data-limits].

## HCFG-VALIDATE-1. Witnessed document validation

A structural nominal declaration may attach one `@validate(function)` in its
declaring module. The witness binds the concrete type, its document alias,
descriptor and the closed specialization of that function and its helpers.
The function reads the constructed value, borrows a scoped `data.Check[T]`
issue sink and returns unit. A hook can neither replace the candidate nor
retain its occurrence handles. A change to reachable code or constants, the
report ABI or the cost schedule changes the validation artifact's identity.

**Attachment.** The hook is `fn(value: T, mut check: data.Check[T])` with no
result and no `waits`, where `T` is the annotated declaration: a transparent,
non-generic `type`. A second `@validate` on one declaration is a duplicate
attribute (LANG-7). `data.Check[T]` and `data.Place[T]` are opaque scoped types of
`std.data`, so a program can neither construct a sink nor keep a place past the
invocation that resolved it (PROG-2, OWN-19, OWN-20).

**Selectors.** `data.path(value, selector)` and `data.path_at(value, selector,
ordinal)` take the value under validation and a literal selector the compiler
checks against `T`. The `data.Place[T]` they return borrows the value, which
leaves the sink free for `data.issue(mut check, ..)`, and files issues only in
a `data.Check[T]`. A selector
is dot-separated steps from the hook's occurrence: a field name, a case name
followed by a payload field name or slot, a tuple slot, or `[]` for the list
element or map entry value at the supplied ordinal. An option is entered
without a step. The empty selector names the occurrence. `path` takes a
selector with no `[]` step and `path_at` one with exactly one.

**Closed call graph.** The compiler admits the hook's whole call graph when it
checks the declaration. The graph is the hook and every function a member calls
or names as a value: a function or closure reference, or a `code.describe`
descriptor. It refuses a hook whose graph reaches a closed-list function
(LANG-20) other than `code.revision`, a function with no body here, a host
operation, a granted authority, a wait or task channel, `isolate`, a `bound`
scope or a pack export. `code.revision` is admitted: the hook's code is
assembled without revisions (PROG-9), so a read returns `None` for every
revision root except a core function the compiler implements, whose revision
it returns. The value depends only on the hook's code address, which the
artifact identity covers. A call
through a function value is admitted, because nothing outside the graph can
produce one. A function value is made only by a reference in a member's body,
no static holds one (LANG-20 refuses a computed constant whose type holds a
`fn` or `StaticFn`), and the hook's input is data: a hooked type that holds a
function value is refused at its `@validate`. The refusal names the offending
function and the calls and references that reach it.

**Artifact.** The validation artifact identity is a hash of the report ABI
version, the cost schedule version, the type's path and the hook's code address
(PROG-10), which covers every function and constant the hook reaches. The
schema source map lists the byte range of the declaration, its rule, its hook
and each field. It has its own version and digest and is no part of the
artifact identity, so a comment or a moved declaration changes only the map.
The witness of a hooked type carries a rule image: the closed core code of
each hook its descriptor declares, in descriptor order, addressed by those
artifact identities. Every engine runs that image on the same executor. A host
reader runs a hooked root from the same compiler witness and rule image, on the
canonical evaluator its process installs, so its report is the guest's. A
built-in hooked root ships that pair with the toolchain, beside the SHA-256 of
the joined schema source it was built from; the build refuses a missing,
stale or orphaned pair and runs no generator. A host reader refuses a hooked
descriptor that carries no rule image, or in a process with no engine.

**Admission.** Parse one document through EOF and check the whole root's
structure. After a bad slot, continue only at a known sibling boundary.
A present malformed field receives its own error once. Fatal syntax, a wrong
root, a structural error or a hard refusal prevents all hooks. On a valid
root, visit each concrete occurrence once, children before parent. Visit record
fields in declaration order, tuple and active sum payloads in slot order, the
present payload of an option, and list elements and map entries in document
order. Equal values at different locations have separate occurrences. Execute
each hook's emissions in program order. Publish the ordinary `T` only after
the last applicable check succeeds. A later mutation or a separate constructor
has its ordinary language semantics.

**Result.** The validation ABI is `Result[T, data.Report]`. A report has
`outcome`, an ordered list of `issues`, and `truncated: bool`. The outcomes are
`Invalid`, `Limit(kind)` and `ValidatorFault(ruleSite)`. Each issue contains a
schema-owned code, a safe message, a schema path, a primary origin and an
optional related origin with its role. A document site identifies the input
revision and half-open UTF-8 byte offsets. Field names in a path come from
the schema. A numeric occurrence ordinal can distinguish equal elements.
Map keys, excerpts, secret handles and other input text stay private. A rule
site identifies the declaration or instruction in the matching schema source
map. A fault such as arithmetic failure, a failed assertion or selecting an
out-of-range occurrence ends validation at that site. A rule rejects data
by emitting an issue.

**Origins.** Distinguish a written field label, its value, a map key and its
value, and each list or payload slot. For a duplicate key, blame the later
written key and relate the first, even when their escapes differ. An explicit
`None` has its own written value span. An implicit `None` has origin
`Omitted`. An absent field filled by a schema default has origin
`DeclaredDefault`, even if a written value could have the same bits. Anchor
either missing occurrence at the start of the nearest written record's closing
delimiter, with a zero-length span. A default may also refer to its schema site.
Prefer the written operand as primary when a rule relates it to a default.

**Ordering and completeness.** At a record, emit unknown labels in lexical key
order, with source order for ties. Establish that order before applying the
output cap, charging comparisons even for a late key. Then check declared
fields in declaration order, including missing fields at their declared slot
and duplicate occurrences in source order. Process other collections in
occurrence order. Retain issues lazily, up to the document-wide diagnostic cap
K. Completing with exactly K issues yields `Invalid` with `truncated=false`.
Observing issue K+1 ends validation through an uncatchable stop and yields
`Invalid` with the first K issues and `truncated=true`. At K=0 a valid root
succeeds. Its first issue yields `Limit(diagnostics)`, an empty list and
`truncated=true`. A hard work or storage refusal before overflow preserves
the retained prefix and reports its own `Limit(kind)`. The outcome records
incompleteness even when no issue was dropped.

**Settings.** A document hook may check a relation whose supplied operands
already determine the answer. The owner checks the effective values after it
selects the active Place and merges the file, CLI, template, designated values
and defaults. For example, a file specifying only an upload frame size leaves
the frame-versus-total check to the resolver when a CLI assignment may supply
the total. A resolution report identifies each winning source and its role.
The activation owner checks authority, funds and clock-dependent calculations
before opening resources. A semantic setting in an inactive Place cannot
refuse activation of the selected Place. [Settings binding](settings.md)

**Resource boundary.** All hooks on the document share `validation_steps`,
`validation_bytes` and a bounded activation stack. With sufficient enclosing
resources, the same witness, bytes and limits give the same report on every
consumer. Account for argument transfer, occurrence lookup, comparisons,
stack frames, scratch and retained output before performing the work or
allocating storage. Charge variable-width operations for their input or
output length. Native addresses, platform word sizes, randomized hash
iteration and wall time cannot enter the logical charge. A witness with no
rules needs no validation executor when the caller requests no origins.

**Price schedule 1.** The validation artifact records the schedule version.
A change to any price or rule below changes that version.

*Steps.* Entering a block charges one step for its terminator. Each
instruction, a constant included, charges one step before it runs. Entering
an activation enters its first block. Charge one additional step per byte
transferred across the invocation boundary, and one per unit of a
variable-width operation's work row (docs/spec/budgets.md, "Work steps")
instead of that row's quantum and weight: a byte comparison's units are the
bytes of both operands, a copy's the bytes copied. Charge each operation's
units before its work. Scalar operations have fixed width. Zero steps cannot
enter a hook.

*Bytes.* Count sizes in octets. `validation_bytes` bounds the sum of the
four live quantities below at every point of the invocation.

| Quantity | Price | Reserved | Released |
|---|---|---|---|
| Argument image | Its canonical size. | Before the transfer copies its first byte. | When the invocation ends. |
| Activation | `64 + 8 × values + 16 × addresses + slots` for the entered function. | When the entry is admitted, before the frame is built. | When the activation returns or fails, or when the invocation stops. |
| Cleanup workspace | `32` per pending traversal item of a drop. | Before the item is recorded. A drop keeps its high-water reservation. | When that drop finishes, or when the invocation stops. |
| Hook storage | The logical bytes of each allocation. | Before the allocation. | When the storage is freed, or when the invocation ends. |

In the activation price, `values` counts the SSA values of the function's
closed IR body: parameters, block parameters, constants and results.
`addresses` counts its declared addresses. `slots` sums its declared slots'
sizes in the fixed logical layout. The price covers the frame's registers,
slots, return continuation and call scratch. It depends on neither the
arguments nor the target. In the canonical argument image a list or map has
an eight-byte count. Store each list element or map pair in visitation order.
A map key, string or `Bytes` value has an eight-byte length followed by its
bytes. A record, tuple or case payload stores its fields or slots in schema
order with no padding. A sum or option has an eight-byte case index before its
active payload. Unit takes no bytes. `bool`, `u8` and `i8` take one byte,
16-bit integers two, 32-bit integers, `char` and `f32` four, and other scalars
eight, in little-endian order, even on a 32-bit caller.
The executor keeps suspended activations in this priced workspace and runs
on its caller's thread. It reserves no host stack of its own, and its host
stack use does not grow with the activation count.

*Activations.* A document's hooks may have at most 64 live activations,
including the root. A call may enter fewer when its step or byte allowance
runs out first.

For example, a rule sums a two-element `List[u64]` and the values of a
two-entry `Map[String, u64]` with one-byte keys, then calls a comparison
helper. The image takes `8 + 8 + 2 × 8 + 2 × (8 + 1 + 8) = 66` bytes and
66 transfer steps. The rule body has 28 values and 5 addresses, so its
activation costs `64 + 224 + 80 = 368`. The helper has 4 values, 1 address
and one eight-byte slot, so it costs `64 + 32 + 16 + 8 = 120`. Both are live
during the call. The invocation needs exactly `66 + 368 + 120 = 554` bytes
and 2 activations. The rule charges 60 steps for its instructions and block
terminators and the helper charges 7. The invocation needs exactly
`66 + 67 = 133` steps. One fewer of any of the three refuses.

**Stops.** An operation can need several admissions. The transfer needs
steps and bytes. An activation entry needs the step for its first block's
terminator, the activation's bytes and one activation. An allocation needs
bytes. Apply the enclosing task's ordinary step and capacity rules first.
Validator-local stops then take precedence in the order steps, bytes,
activations, followed by executing the operation, including an issue emission
or a fault. A refused operation has no partial effects and keeps no
reservation. Preserve a previously observed terminal outcome. Return unused
outer reservations and discard unpublished values and scratch on every exit.
A stop is a typed result on every target. It never unwinds or ends the
process, and the same caller can validate again afterwards with its full
allowance. An outer task failure or host failure keeps its existing channel.
A validator-local resource stop returns `Limit(validation_steps)`,
`Limit(validation_bytes)` or `Limit(activations)`.

## Checking documents

`hirsel data check FILE` and the editor read a document through one check.
A fixed-role file (`hirsel.hcfg`, `config.hcfg`, `product.hcfg`,
`toolchain-packages.hcfg`, `workloads.hcfg`) is read with its built-in roots.
Any other document is read with the built-in module its `alias.Type` head
names. A head never shadows a built-in module, and a package cannot register
a built-in module's alias.

Otherwise the enclosing workspace names the schema. Each member's `schemas`
maps a root to a public function of no arguments whose whole body is
`data.witness("alias")` and whose result is `data.Witness[Type]` for that
root's alias and type. The check reads this declaration without running it.
It builds the witness from the member checked against the frozen lock, with
the editor's unsaved sources when in the editor.
`--schema module.function` binds the root to a function of the document's
own package, and `--package NAME` selects among the members that register
it. Both tools read with the same limits, with `diagnostics` raised to
`collection`.

| Exit | Verdict | Meaning |
|---|---|---|
| 0 | `valid` | The document decodes and every rule accepts it. |
| 1 | `invalid` | A structural or rule issue. |
| 3 | `incomplete` | A limit, validator fault, host memory or capacity stop. |
| 4 | `unresolved` | `data.root.unknown`, `.ambiguous`, `.inaccessible`, `.mismatched` or `.no_workspace`. |
| 5 | `unavailable` | The schema package does not check, or its lock or resolution fails. |

`--json` writes a [v2 envelope](cli.md#machine-output). `result` contains the
verdict, the schema binding, and any issues with their paths, site roles, and
spans. Read canonical diagnostics from top-level `diagnostics`. The editor
shows the same issues with their related
sites, a fault's rule in the schema file, hover from the schema's `///`
documentation and definition on fields, cases, types and the document head.
A document never keeps a previous version's verdict: a schema that cannot
be read gives `data.unavailable`.

## Editing

A command that changes an existing dependency binding preserves the bytes outside the
edited values. When `hirsel add` writes a new dependency or `hirsel update` changes the
root's selections, the edited file uses the `hirsel fmt --data` layout and keeps every
comment. A new map entry goes in sorted position if the existing map is sorted and at
the end otherwise. [Data editor][data-editor].

## Project and workspace manifests

The file name is `hirsel.hcfg`. The project loader accepts `pkg_v1.Package` and
`pkg_v1.Workspace`. A workspace can include a package at its root via
`root_package: Some(Package(...))`. Each other member has its own
`hirsel.hcfg` with a `pkg_v1.Package` root. See [workspace discovery](packages.md#3-finding-the-workspace)
for which file a command reads. [Accepted roots][project-roots] and [project schema][pkg-schema].

```hcfg
pkg_v1.Package(
    name: "local/app",
    version: "1.0.0",
    min_hirsel: "0.5.0",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [],
)
```

```hcfg
pkg_v1.Workspace(
    members: ["app"],
)
```

### Package fields

The [`Package` schema][pkg-schema] declares the following fields.
First-party libraries outside the toolchain inventory use the `hirsel.ai/` scope.

| Field | Type | Meaning |
|---|---|---|
| `name` | `String` | [Package name](packages.md#1-canonical-library-content). Bare names are reserved for toolchain packages. |
| `version` | `String` | The [version](packages.md#1-canonical-library-content) supplies the major. |
| `min_hirsel` | `String` | The [minimum Hirsel](packages.md#minimum-hirsel) the package needs, as `MAJOR.MINOR.PATCH` with no suffix. Required for a scoped or local name and refused on a toolchain package. It enters canonical library content. |
| `description` | `Option[String]` | The registry release's one-line summary. The loader refuses blank strings and control characters. Omission publishes an empty description. This field is outside canonical library content. |
| `topics` | `Option[List[String]]` | Up to five discovery topics, each a lowercase ASCII slug matching `[a-z][a-z0-9-]{1,23}`. This field is outside canonical library content. |
| `stated_loops` | `Option[bool]` | With `Some(true)`, refuses a `loop` or `while` without `limit` or `forever` in this package's sources and `tests.sources` ([LANG-16](language.md#lang-16-loops)). It never applies to a dependency. This field is outside canonical library content. |
| `charge` | `Charge` | `ChargeV1` selects the [charge policy](programs.md#prog-1-packages). `WorkspaceCharge` inherits the workspace's charge. |
| `sources` | `Map[String, String]` | Package-relative source file to module path. Several files may form one module. At least one source is required. Published content uses the same source inventory. The [path and file rules](packages.md#1-canonical-library-content) apply. |
| `dependencies` | `Map[String, Dependency]` | Source alias to [dependency binding](#dependency-bindings). Use `[]` when the package declares no bindings. |
| `program` | `Option[Program]` | [Entry, grants, and exports](#program). |
| `compute_exports` | `Option[List[String]]` | Dotted module and function names for [Wasm32 builds and SDKs](cli.md#output-kinds) when no `--entry` is supplied. The names select public functions in this package. A selected function is admitted by [the code it reaches](cli.md#compute-admission). Their order has no effect on the artifact. This list is outside canonical library content. |
| `compute_state` | `Option[String]` | Dotted module and type name of the [state type](cli.md#compute-export-roles) of this package's Wasm32 builds and SDKs when no `--state` is supplied. The name selects one closed type in this package. The type may name handles compute lacks; [compute admission](cli.md#compute-admission) judges the code that makes it. Each selected export takes its role from where that type stands in its signature. With `None`, the artifact holds no state and every export is a call. This field is outside canonical library content. |
| `compute` | `Option[Compute]` | [Wasm32 compute profile](#compute). |
| `guest_archives` | `Option[Map[String, String]]` | Generated module identifier to dependency alias. The dependency must resolve to a scoped package. The generated module must have a free logical source path. See [guest compilation](packages.md#preparing-an-archive-for-guest-compilation). |
| `schemas` | `Option[Map[String, String]]` | Document root `alias.Type` to the witness function `module.function` that builds its schema. See [checking documents](#checking-documents). |
| `build` | `Option[Build]` | [Build settings](#build-and-place). |
| `place` | `Option[Place]` | [Place settings](#build-and-place). |
| `tests` | `Option[Tests]` | [Test configuration](#tests). |
| `foreign` | `Option[Map[String, ForeignModule]]` | Module path to [foreign module configuration](#foreign-modules). |
| `selections` | `Option[Map[String, Selection]]` | [Published-root selections](#selections), allowed here only when this package is the workspace root. |
| `toolchain` | `Option[ToolchainPin]` | [Compiler selection](#project-toolchain) for a standalone package. It selects a compiler and is unrelated to `min_hirsel`, which states what the package needs. |

### Workspace fields

The [`Workspace` schema][pkg-schema] declares the following fields.

| Field | Type | Meaning |
|---|---|---|
| `dev` | `Option[Map[String, DevPlace]]` | Member directory to [dev Place configuration](#workspace-dev). |
| `dev_edges` | `Option[Map[String, Map[String, String]]]` | Edge name to its routes, each a path prefix and the `dev` member it reaches. See [dev edges](#dev-edges). Requires `dev`. |
| `members` | `List[String]` | Explicit member directories relative to the workspace. The root package belongs to the workspace through `root_package`. |
| `charge` | `Option[Charge]` | Charge policy for packages that use `WorkspaceCharge`. Only `ChargeV1` is allowed here. |
| `dependencies` | `Option[Map[String, Dependency]]` | Explicit bindings available to members through `Inherit`. |
| `root_package` | `Option[Package]` | The package in the root directory. Put its selections on the surrounding `Workspace`. |
| `selections` | `Option[Map[String, Selection]]` | [Published-root selections](#selections) for the workspace closure. |
| `toolchain` | `Option[ToolchainPin]` | [Compiler selection](#project-toolchain) for this workspace. |

The loader refuses a repeated member path, `.`, parent traversal, and other
invalid member paths. It also refuses a workspace that tries to inherit its own
charge or dependency declarations. [Workspace membership and inheritance](packages.md#4-workspaces)
define the checks that need the surrounding manifests, including duplicate
identities and members claimed by a nearer workspace. [Manifest validation][manifest-loader].

### Workspace dev

The [`DevPlace`, `DevSdk`, and `DevArgument` schemas][pkg-schema] declare
the following fields.

| Field | Type | Meaning |
|---|---|---|
| `workdir` | `Option[String]` | Working directory relative to the workspace root. Defaults to the member's package directory. |
| `sdk` | `Option[List[DevSdk]]` | `Ts(String)` or `Swift(String)` with a workspace-relative output directory. |
| `arguments` | `Option[List[DevArgument]]` | `Literal(String)` passes an argument verbatim. `Peer(String)` passes the named member's or [edge's](#dev-edges) public address. `Origin(String)` passes `http://` and that address. A member may name itself. |

Use a listed member directory as the key, or `.` for the root package.
Dev listeners have no configured address: each takes an OS-assigned loopback port, which dev
reports on stdout, in the member's dev state and in its status
([dev addresses](launch.md#the-dev-loop)).
The dev planner refuses an empty map, unknown members or peers, and work directories
outside the workspace. SDK output directories
must be inside the workspace and must not overlap one another.
[Dev planner][dev-planner] and [dev command](launch.md#the-dev-loop).

```hcfg
pkg_v1.Workspace(
    members: ["api", "chat"],
    dev: Some([
        ("api", DevPlace(
            arguments: Some([Literal("--origin"), Origin("api")]),
            sdk: Some([Ts("web/sdk/api")]),
        )),
        ("chat", DevPlace(
            arguments: Some([Literal("--api"), Peer("api")]),
            sdk: Some([Swift("swift/Chat")]),
        )),
    ]),
)
```

#### Dev edges

A dev edge is one listener that serves several members under one address, so a
browser reaches all of them from one origin. `dev_edges` maps each edge name to
its routes. A route maps a path prefix to a `dev` member key. Selected Places
with valid keys also get routes at `/place/<key>` unless the edge declares that
prefix. A request goes to the route with the longest prefix that matches its
path. A prefix matches only at a path-segment boundary: `/b` matches `/b`,
`/b/x` and `/b?q`, but not `/bx`. `/` matches every path. Dev compares the
prefix byte for byte with the undecoded request path and passes the request to
the member's listener with the prefix intact. A path that no route matches
gets `404`.

Edge names share one namespace with the `dev` member keys: `Peer(NAME)` and
`Origin(NAME)` resolve either. The loader refuses an edge named like a
workspace member or `.`, an edge with no routes, a repeated prefix in one edge,
and a prefix that does not start with `/`, ends with `/` (other than `/`
itself), has an empty segment, or holds anything but visible ASCII other
than `?` and `#`. The dev planner refuses a route to a member that has no
`dev` entry. It serves an edge when every member it routes to is selected,
leaves it out when none is, and refuses an edge with only some of them
selected. Every selected member also serves on its own listener.

This workspace serves a page from `site` and its WebSocket from `site/live`
at one origin. Both members compare the browser's `Origin` header with the
origin argument dev passes them:

```hcfg
pkg_v1.Workspace(
    members: ["site", "site/live"],
    dev: Some([
        ("site", DevPlace(arguments: Some([Literal("--origin"), Origin("web")]))),
        ("site/live", DevPlace(arguments: Some([Literal("--origin"), Origin("web")]))),
    ]),
    dev_edges: Some([
        ("web", [("/", "site"), ("/live/wire", "site/live")]),
    ]),
)
```

### Dependency bindings

The [`Dependency` and `Capability` schemas][pkg-schema] define these cases.
The map key is the alias used in source. `core` is always bound and cannot be
declared. The alias must match `[a-z][a-z0-9_]*` and be at most 64 bytes.

| Case | Fields and meaning |
|---|---|
| `Toolchain` | `package: String` is the bundled package and must equal the alias. `major: u32` must match the installed major. `authority: List[Capability]` must be empty. The toolchain supplies `std` and the [bundled package inventory][inventory]. |
| `Path` | `package: String` and `major: u32` name the member identity. `path: String` names the member directory relative to the declaring manifest. `authority: List[Capability]` sets the consumer's ceiling. |
| `Published` | `package: String` must be scoped. `major: u32` is the expected major. `root: String` pins the content as `sha256:` followed by 64 lowercase hexadecimal digits. `locator: Locator` names the source. `authority: List[Capability]` sets the consumer's ceiling. In an in-tree package's manifest (a `core/programs` member or helper package) it is a [toolchain pin](packages.md#5-resolution), read from the toolchain's vendored copy. |
| `Inherit` | Takes the whole workspace binding for this alias. The workspace must supply a binding with that alias. |

Each `authority` item is a bare capability kind. A duplicate kind is refused.
See [dependency authority](packages.md#11-dependency-authority) for the ceiling
check and [resolution](packages.md#5-resolution) for how bindings are resolved.
[Manifest validation][manifest-loader].

The [`Locator` schema][pkg-schema] defines the source for a published dependency
or selection. The content root pins what is loaded.
Only the root contributes to canonical library content. The locator tells
the resolver where it may obtain the content.

| Case | Meaning |
|---|---|
| `Store` | The binding supplies no fetch source. [Package resolution](packages.md#5-resolution) governs how the root is acquired. |
| `Archive(String)` | Slash-separated archive path relative to the declaring manifest. The loader resolves `..` lexically and refuses a path that leaves the workspace root. The lock records the resulting path relative to the workspace root. |
| `Url(String)` | HTTPS URL of a [package archive](packages.md#7-package-archives-fetching-and-the-store). |
| `Git` | `url: String` names the HTTPS repository, or `file://` and an absolute path for a repository on this machine, which has no `reference`. `rev: String` pins the full commit ID. `reference: Option[String]` may name the full branch or tag ref from which the commit was resolved. `dir: Option[String]` may name the package directory in that commit. [GIT-1](packages.md#git-sources) defines their validation. |
| `Registry(String)` | Canonical HTTPS registry origin. The loader checks the user's scope route before contacting the registry. [Registry trust](registry.md#5-client-selection-and-transport). |

### Selections

The [`Selection` schema][pkg-schema] has two required fields. `root: String`
pins the chosen published content in the same form as `Published.root`.
`locator: Locator` names its source. The map key is a scoped identity in
`name@major` form. See [workspace selections](packages.md#4-workspaces) for
where a selection may be declared and how it applies to the closure.

### Program

The [`Program` and `Export` schemas][pkg-schema] declare the following fields.

| Field | Type | Meaning |
|---|---|---|
| `module` | `Option[String]` | Module of the [entry function](programs.md#prog-3-entry). Defaults to `main`. |
| `function` | `Option[String]` | Entry function identifier. Defaults to `main`. An operation that needs an entry refuses a missing or invalid entry. |
| `grants` | `Option[List[Grant]]` | [Execution grants](#grants) for the selected package. `Some([])` explicitly supplies an empty list. |
| `exports` | `Option[Map[String, Export]]` | Additional [recipe exports](launch.md#release-recipe-and-host-assembly). Each key is a nonempty export name other than `main`. |

Each `Export` requires `role: Role` and `function: String`. Its
`module: Option[String]` defaults to `main`. `Replay` names a public
zero-parameter function returning `runner.ReplayEntry[G, H]`. `Publish` names
a public function without `waits` or capability parameters. Its parameter
and result types need a [PACK-15 adapter](packing.md#pack-15-the-typed-export-adapter).
The entry supplies the `main` export with role `Serve`. Declaring an export
grants it no authority. A dependency's program settings are unused. The exports
contribute to the release recipe identity but are outside canonical library
content.

### Build and Place

The [`Build` and `Place` schemas][pkg-schema] declare the following fields.
The launch setting links give the accepted ranges and defaults.

| Field | Type | Setting |
|---|---|---|
| `Build.root_limit` | `Option[u64]` | [Executable root allowance](../launch-settings.md#build-root-limit). |
| `Build.recording` | `Option[bool]` | [Recording build](../launch-settings.md#build-recording). |
| `Build.workers` | `Option[u32]` | [Worker count](tasks.md#conc-15-units), 1 to 1024. |
| `Place.n_place` | `Option[u64]` | [Place registration allowance](../launch-settings.md#place-n-place). |

Build, run and dev use the selected package's `Build.root_limit` when set.
The CLI can supply `--set build.root_limit=BYTES` when the manifest omits it.
Supplying both is refused. A release requires an explicit root allowance.
Assembly from `--recipe` reads the allowance from the recipe.

`Build.workers` is the only source of a standalone executable's worker count.
The CLI can supply `--set build.workers=N` when the manifest omits it, and supplying both is refused.
A value outside 1 to 1024 is refused and never clamped.
The count is absent from the executable's identity, the recipe and every pass key, so two builds that differ only in it share their compiled content.
Recipe emission and embedded-image builds ignore the manifest's worker count and refuse an explicit `--set build.workers=N`. A Place uses its host's worker settings.

### Compute

The [`Compute` schema][pkg-schema] declares the memory profile of the selected
package's [Wasm32 builds and SDKs](cli.md#output-kinds). Every Wasm32 build
reads the profile from the package. The CLI has no option for it. The schema
gives each field's default, and an omitted `compute` or an omitted field takes it.

| Field | Type | Meaning |
|---|---|---|
| `memory_pages` | `u32` | Linear memory in 64 KiB pages, from 1 through 65536. The module's memory never grows. It holds the machine stack, the activation stack, the cleanup reserve, the wire buffer, static data and the heap. The heap holds the [state](cli.md#compute-export-roles) of an artifact that names one, so the pages bound the state a machine can hold. |
| `stack_bytes` | `u32` | Activation stack of the functions that can recurse. A call chain through them that needs more fails with [`Stack`](failure.md#fail-17-stack-exhaustion). Every other activation runs in the engine reserve, which the build proves sufficient. |
| `cleanup_bytes` | `u32` | Bytes past the activation stack that only cleanup after a failure may use. |
| `wire_bytes` | `u32` | Maximum encoded input or result frame in bytes, from 1 through 1073741824 (1 MiB by default). Emitted as `wireBytes` in the module descriptor and enforced on both encoded inputs and encoded results. |

Admission refuses `wire_bytes` outside 1 through 1073741824 with a
`compute.wire_bytes:` diagnostic. Admission refuses a stack smaller than the largest aligned activation frame
of a function that can recurse. The `compute.stack_bytes:` diagnostic states the
minimum. Admission also refuses a profile whose stack, cleanup reserve, wire
buffer and static data do not fit in `memory_pages`. The diagnostic starts with
`compute.memory_pages:` and states the bytes the pages hold. The profile is
part of the artifact's identity and is outside canonical library content.

Every module also has a fixed 64 KiB machine stack, the linear half of the
engine reserve, for the code the compiler lowers and the runtime it calls. It
sits first in memory, below static data, and admission counts it in
`memory_pages`. A path that outgrew it would wrap past address zero to the
top of memory, so the build proves it cannot: it sums the stack frames of the
linked module along every call path from an export, counting a call through
the function table as a call to every function the table holds with that
signature, and refuses a module whose deepest path needs more than the
machine stack. The refusal names each function on that path with its frame.
A function that sizes its frame at run time is refused. User recursion never
reaches this proof: a function that can recurse runs on the activation stack,
not the machine stack. Any other call cycle in the linked module is refused,
except the abort renderer's, which is counted at its fixed depth.

The build proves the engine's own call stack the same way. It weighs each
function's locals and operand stack along the same paths and refuses a module
whose deepest path needs more than the engine budget, so the module runs in
every [supported host](sdk.md#compute-call-abi-v2). The diagnostic starts with
`compute.engine_stack:` and names each function on that path with its weight.

### Tests

The [`Tests`, `TestRun`, and `GrantChange` schemas][pkg-schema] declare
the following fields.

| Field | Type | Meaning |
|---|---|---|
| `sources` | `Map[String, String]` | Additional source file to module mappings for this package's own tests. A test file can join a source module or form its own module. |
| `dependencies` | `Option[Map[String, Dependency]]` | Additional bindings visible only in the files listed in `tests.sources`, including when production files share the module. Bindings use the [same forms](#dependency-bindings) as `dependencies`. An alias cannot be declared in both maps. |
| `root_limit` | `Option[u64]` | [Root allowance for each test child](../launch-settings.md#tests-root-limit). |
| `grants` | `List[Grant]` | [Execution grants](#grants) for the suite. |
| `runs` | `Map[String, TestRun]` | Overrides keyed by full test definition path, such as `local/app@1/tests/test_twice`. An unknown test is refused. |
| `refusals` | `Option[List[String]]` | [Refusal case](programs.md#refusal-cases) files, each a `.hirsel` path under the path rules that no other field of the manifest lists. A case is not a module of the package, and checks, builds and archives of the package do not read it. |

`TestRun.root_limit: Option[u64]` supplies [the allowance for one test](../launch-settings.md#tests-runs-root-limit).
`TestRun.grant_change: Option[GrantChange]` inherits the suite's grants when omitted.
Use `ReplaceAll(List[Grant])` to replace every grant,
`ReplaceDirs(List[Directory])` to replace only directory grants, or
`ReplaceNonDir(List[NonDirGrant])` to replace only the other grants.
`Add(List[Grant])` appends each grant absent from the suite in the order written.
`Remove(List[Grant])` removes every matching suite entry and preserves the order of the rest.
Both compare complete typed entries before interpreting the grants.
A test with a `places.Seed` parameter may choose its child's application key and seed body
with `TestRun.place_seed: Option[PlaceSeed]`. Both fields are `Bytes` and default to empty
when the test omits `place_seed`. A test with one or more `places.Places` parameters may
approve named parameters as open classes in the test harness with
`TestRun.open_places: Option[List[String]]`; omitted parameters remain fixed classes, and
naming an unknown parameter is refused. See [the places service](launch.md#launcher-services).
A test with one or more `Cred` parameters granted a `sealed:` source may supply each
parameter's credential JSON fixture path with `TestRun.sealed_creds: Option[Map[String, String]]`,
keyed by parameter name; relative paths resolve from the package manifest's directory.
The test runner delivers those files over `HIRSEL_SECRET_RIGHTS` as `ENTRY_CRED`, keeping
the test executable cacheable and free of fixed loopback ports. Naming an unknown or
non-`sealed:` parameter is refused.

Test-only dependencies are outside canonical library content. A test compilation uses
its selected member's test bindings, not the test bindings of its dependencies.
See [the test lock](packages.md#8-hirsellock) for resolution and lock flags.

### Grants

The [`Grant`, `NetRule`, `Binding`, and `DirectoryKind` schemas][grant-schema]
define grant values. The [`Directory` and `NonDirGrant` schemas][pkg-schema]
define the two subsets used by test overrides.

| Form | Fields and meaning |
|---|---|
| `Dir(String)` | Writable directory path. Directory grants are supplied in parameter order. |
| `ReadOnlyDir(String)` | Read-only directory path. The directory must already exist. |
| `InstalledDir(String)` | Read-only directory beneath the installation root, the directory that holds the running image. `.` or a relative path without `.` or `..` components. See [installed directories](launch.md#installed-directories). |
| `ScopedDir` | Writable directory. `kind: DirectoryKind` is `ConfigDir`, `CacheDir`, `DataDir` or `StateDir`. `app: String` names the application. |
| Bare cases | `Compiler`, `Clock`, `Random`, `Tasks`, `Stdin`, `Stdout`, `Stderr`, `Process`, `Telemetry`. |
| `Cores(u32)` | Whole dedicated cores. A zero grant gives an empty capability. |
| `Net(NetRule)` | A [network rule](#network-rules). |
| `Env(List[String])` | Environment names. |
| `Secret` | `parameter: String`, `source: Binding` and `policy: String`. `Binding` is `Environment(String)` or `File(String)`. |
| `Cred` | `parameter: String`, `source: String` and `policy: String`. |
| `Foreign(String)` | Foreign interface approval. |
| `Loader(String)` | Named pool for a [Loader binding](launch.md#release-recipe-and-host-assembly). |
| `Exec` | `policy: String` and `profiles: List[String]` select [process execution policy](exec.md). |
| `InstalledExec` | As `Exec`, with `policy` a path beneath the installation root, the directory that holds the running image. See [installed policies](exec.md#installed-policies). |

Program grant paths that are relative resolve where the executable starts.
Test directory grants are relative to the isolated test work directory when
given as relative paths. When `Program.grants` is present, the CLI refuses
competing `--dir` and `--grant` arguments. Foreign and Exec approvals still
follow the CLI merge rules. See [entry grants](capabilities.md#cap-4-entry-grants)
and [test authority](programs.md#prog-4-tests) for capability rules.

#### Network rules

`Net(Loopback)` grants TCP listen and connect on IPv4 `127.0.0.0/8`, ports 0–65535.

The [`NetRule` schema][grant-schema] declares these payloads. The [Net chapter](net.md)
defines the meaning and validity of each rule.

| Case | Payload |
|---|---|
| `Listen`, `UdpBind`, `UdpSend` | `cidr: String`, `first_port: u16`, `last_port: u16`. |
| `Connect` | The same three fields plus `public_only: Option[bool]`. |
| `UnixRoot`, `UnixListen`, `UnixConnect`, `UnixBind`, `UnixSend` | `label: String`, `path: String`. |
| `Resolve`, `Tls` | One positional `String`. |

### Foreign modules

The [`ForeignModule` and `ArchiveFile` schemas][pkg-schema] define
`Native(symbols: String, thread: Option[Thread], archives: List[ArchiveFile])` and
`Contained(symbols: String, file: String, sha256: String, imports: Option[Map[String, String]])`.
A contained row's `imports` maps each Wasm import namespace to an ordinary source module
of the same package, empty when omitted
([FFI-11](foreign.md#ffi-11-a-contained-module-is-admitted-by-its-pin-and-its-shape)).
`Thread` is `Any`, `Own` or `Initial`, and an omitted `thread` is `Any`.
Each `ArchiveFile` requires `target: String`, `file: String` and `sha256: String`,
and takes `system: Option[List[String]]`, the row's system libraries, empty when omitted.
See [FFI-2](foreign.md#ffi-2-foreign-modules) and
[FFI-10](foreign.md#ffi-10-contained-modules-and-their-build) for module,
file, symbol and pin checks.

### Manifest refusals

Before schema decoding, the package loader pre-reads `min_hirsel` from each package record
with the bounded literal reader of [Project toolchain](#project-toolchain). The reader
accepts a `Package` or `Workspace` root of any schema generation and decodes only that
field; other fields may use later labels, types and constructors. A well-formed minimum
that the running compiler does not satisfy refuses the command under
[MIN-4](packages.md#minimum-hirsel) before the schema is applied. Every later package
schema keeps this field, name and spelling at the top level of its package record.

After schema decoding, the package loader checks names, versions, paths,
identities, and settings. Passing schema decoding alone does not validate
a project. For instance, `sources: []` has the right type but the loader
refuses a package with no source files. [Package diagnostics](packages.md#9-diagnostics)
list the refusals from manifest validation and resolution. [Manifest validation][manifest-loader].

## Project toolchain

The optional `toolchain: Option[ToolchainPin]` field belongs to the top-level
`pkg_v1.Package` of a standalone package or to the owning `pkg_v1.Workspace`.
Omission and `None` both mean the manifest supplies no pin. A workspace member
or an embedded `root_package` that declares its own pin is refused. The
package loader enforces ownership when resolving or packing the workspace.

```hcfg
pkg_v1.Workspace(
    members: ["app"],
    toolchain: Some(ToolchainPin(
        request: "pre",
        release: "1.0.0-pre.2",
        record_sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    )),
)
```

The example digest illustrates the spelling. The three strings record one
decision. `request` is a published selector as defined in the CLI specification.
`release` is its exact SemVer without a leading `v`. `record_sha256` is the
64-digit lowercase hexadecimal SHA-256 of the signed record's original payload
bytes. Every host uses this same pin. A commit request also binds the full
source commit. The reader refuses a malformed or contradictory decision.
Local paths and private overrides belong in user-owned state.

The launcher parses bounded HCFG literal syntax, selects the package or
workspace nominal root, and decodes only its top-level `toolchain` field.
Other fields may use later labels, types and constructors. A duplicate
`toolchain`, invalid literal or exceeded reader limit fails discovery.
The selected compiler validates the complete project. The launcher refuses
a pinned release older than the first compiler supporting this field and
names the release and minimum in its diagnostic.

The pin selects an executable. It contributes no bytes to package content
or to the derivation of `hirsel.lock`. Package inputs and published bindings
continue to use the package specification. [Package identity](packages.md)
A pinned compiler that does not satisfy a member's `min_hirsel` is refused by that
compiler under MIN-4, which names `hirsel toolchain pin --update` and the manifest holding
the pin.

## Host dedicated cores

The optional `host.cores` record in `host_v1.Host` has two unsigned 32-bit fields.
`dedicated` defaults to 0 and offers that many whole physical cores to the host's
Process rooms. The launcher must still leave a general pool after excluding
those cores and their SMT siblings. `spin_us` defaults to 50. It bounds how long
a leased shard polls while its Unit is parked before sleeping. Zero parks
immediately. Idle unleased shards always sleep. Neither setting grants a
program authority. See [Dedicated cores](launch.md#dedicated-cores).

## Pack host compiler settings

A pack host reads `host_v1.PackSession`
([PACK-3](packing.md#pack-3-the-compiler-service)). Its `host.compiler` record
bounds the designation's workers, and two of its fields bound guest evaluation
([guest source](packing.md#guest-source)):

| Setting | Type | Meaning |
|---|---|---|
| `host.compiler.evaluate_steps` | `u64`, at least 1 | The largest `step_limit` a `compiler.evaluate` request may carry. |
| `host.compiler.evaluate_bytes` | `u64`, at least 1 | The largest `byte_limit` a `compiler.evaluate` request may carry. It may not exceed `host.compiler.memory_bytes`. |

Both are overridable defaults bound when the host designates a compiler. A request
whose limit exceeds its setting returns `Refused(Limit(Input))` and starts no
worker. The host never lowers a request to the setting. `compiler.limits(c)`
reports both values. Unconfigured, a host allows 50000000 steps and 16777216
bytes. The settings confer no authority and bound no compiled call, whose limits
are its caller's `bound` scopes.

A pack host sets them in its session:

```hcfg
host_v1.PackSession(
    host: PackHost(compiler: Some(ModuleSettings(evaluate_steps: Some(50000000),
        evaluate_bytes: Some(16777216)))),
)
```

## Other HCFG documents

Other consumers choose their own roots. Workspace lockfiles (`hirsel.lock`) use
the [`pkg_v1.Lock` root][pkg-schema] ([Packages §8](packages.md#8-hirsellock)).
The [user CLI configuration](cli.md) and [operator settings](settings.md) have
their own field and validation rules. Store's workload tools read `workloads.hcfg`
with the [`workloads_v1.Config` root][workloads-schema].

### Private Git credentials

Only the operator's `user_v1.Config` (`$XDG_CONFIG_HOME/hirsel/config.hcfg`,
or `~/.config/hirsel/config.hcfg`) accepts `git_auth`. The list defaults to `[]`.
For example:

```hcfg
user_v1.Config(
    routes: [],
    git_auth: [
        GitAuth(repository: "https://git.example/owner/lib.git", credential: BearerFile("/run/secrets/git-bearer")),
        GitAuth(repository: "https://git.example/owner/other.git", credential: BasicTokenFile(user: "ci", file: "/run/secrets/git-password")),
    ],
)
```

`BearerFile` supplies a Bearer token. `BasicTokenFile` uses the file's token as
its password and a public username that is nonempty and contains no colon or
control character. A path must be absolute. On use the file must open without
following a final symlink, be a regular file owned by the operator with no
group or other access, and be at most 16 KiB. After removing at most one final LF
or CRLF, it must contain a nonempty printable ASCII token without whitespace.

An entry matches the entire HTTPS repository path (including any `.git`),
case-insensitive ASCII host and effective port. Duplicate routes are refused.
The URL cannot contain user information, a query or fragment, percent escapes,
backslashes, or empty, `.` or `..` path components. See
[Git sources](packages.md#git-sources) for when a route can be used.

[input]: ../../crates/hirsel-core-syntax/src/parser/borrowed.rs
[data-parser]: ../../crates/hirsel-core-syntax/src/parser/document.rs
[scalar-reader]: ../../crates/hirsel-data/src/scalar.rs
[data-reader]: ../../crates/hirsel-data/src/read.rs
[data-limits]: ../../crates/hirsel-data/src/lib.rs
[data-editor]: ../../crates/hirsel-data/src/edit.rs
[project-roots]: ../../crates/hirsel-config-schema/src/lib.rs
[pkg-schema]: ../../crates/hirsel-config-schema/schemas/pkg_v1.hirsel
[grant-schema]: ../../crates/hirsel-config-schema/schemas/grants.hirsel
[manifest-loader]: ../../crates/hirsel-pkg/src/package_manifest.rs
[dev-planner]: ../../crates/hirsel-cli/src/dev_workspace.rs
[inventory]: ../../core/programs/toolchain-packages.hcfg
[workloads-schema]: ../../crates/hirsel-config-schema/schemas/workloads_v1.hirsel

### Deployment declarations

A runnable package can declare its desired Place as `deploy: Some(Deploy(...))` in
`pkg_v1.Package`. Its Program supplies the grant bindings. A deployment declaration
contains serving names, a memory allowance, class parameters, retention, regions,
readiness dependencies, prerequisite jobs and route policy.

```hcfg
pkg_v1.Package(
    name: "local/orders", version: "1.0.0", min_hirsel: "0.5.0",
    charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [],
    program: Some(Program(grants: Some([Clock]))),
    deploy: Some(Deploy(serve: Some([Http(["orders.example"])]),
                        memory_bytes: Some(268435456), places: [])),
)
```

A `pkg_v1.Stack` contains a map of stable member names to
`StackMember(package: Package(...), recipe: Some("..."), role: Root | Template | Job)`.
A recipe identifies an attested release by its 64-digit hexadecimal root.
Root and Job members require a recipe. A Template may omit it only if every
reference to it uses `Published`. An unreferenced Template still requires a recipe.

```hcfg
pkg_v1.Package(
    name: "local/hub", version: "1.0.0", min_hirsel: "0.5.0",
    charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [],
    program: Some(Program()),
    deploy: Some(Deploy(places: [
        Class(param: "boards", code: Pinned("board"), children: 4000, retire: Keep),
        Class(param: "apps", code: Published("app", 256), children: 16000,
              memory_bytes: Some(33554432), retire: Delete, room: Some(Process),
              origin: Some(Suffix("*.apps.example"))),
    ])),
)
```

The `code` member name is explicit. Both classes use the Template member's
`Program.grants` as a valued ceiling, which is empty if the grants are omitted.
`Published` also uses that member's pinned package roots. The operator approves
the ceiling in deploy preview before template admission. A Published class's optional `asset_bytes` bounds the sum of its release file lengths per path.
Omitting the bound or setting it to zero disables staging release files. Every release root needs a
matching `ReadOnlyDir` grant in the class ceiling and in the admitted recipe.
A Hub stages unapproved library pins by package root with `places.begin_packages`.
The frozen publish check must prove those pins `SuppliedPure`.
Inline `vendor/packages/` entries in the publish tree are refused.
A class can declare
`room: Some(Pool("name"))` or `room: Some(Process)` and
`fork: Some(true)` to approve copying retained state between children.
The optional `origin` assigns each birth a [separate browser origin](launch.md#front-route)
under a canonical wildcard DNS suffix.
`Started(name)`, `Healthy(name)` and `Optional(name)` refer to roots.
`CompletedJob(name)` and the names in `jobs` refer to Job members.
A secret binding maps a Program Secret parameter to the host-local name in its
`Sealed(name)` source. The launcher resolves that name when the Place starts.
The declared target, when present on a member, agrees with its stack target.

The checked root refuses cycles, unknown or mismatched references, conflicting
serving names and invalid route limits. Each HTTP route selects a served hostname
and path, an exposure, optional body, concurrency and rate limits, and response
headers. Class templates and prerequisite jobs retain distinct roles in the
desired catalog. Single-host deployments accept single-region spread and refuse multi-region spread until a multi-region Fleet can apply it. `spread` selects where the Place may be seated. A Store has no managed archive, so a root that declares `pitr_days` is refused `InvalidRetention`. Each region label is a nonblank single line of at most 128 UTF-8 bytes. A Place may serve HTTP and TURN on distinct SNI names. For example,
`serve: Some([Http(["media.example.org"]), Turn(["turn.example.org"], 14400)])`
selects the same owner for signaling and the four-hour TURN binding. The edge
sends PROXY v2 to its loopback listener. Exact hostnames default to TLS-ALPN-01
and wildcard hostnames use DNS-01. The operator can select the challenge for a
declared name with `--set deploy.challenge.NAME=METHOD`. Each HTTP hostname has
its own policies.
A public `/` fallback preserves directory routing. A private `/internal` prefix
returns 404 at the edge for that path and its descendants. Duplicate paths and
public descendants of a private prefix are refused. Replacing a release may
change its class declaration. Changing an existing group binding requires a new
group.

A `Deploy` or a `StackMember` with role `Root` or `Job` may stage immutable release
files before admission. Only one of the member and its embedded `Package.deploy`
may declare `assets`, even when the lists are identical. A `Template` cannot
declare assets. Each entry supplies one non-overlapping target directory.

```hcfg
assets: Some([
    LocalAssets(from: "web/build", to: "web"),
    LibraryAssets(dependency: "gfx", files: ["web/loader.js", "web/cmd.wasm"], to: "gfx_static"),
]),
```

`LocalAssets` captures the directory at `from`, relative to the manifest unless
absolute. It preserves dotfiles and dot directories such as `.well-known/` and
`.svelte-kit/` and refuses symbolic links. Its target is a plain relative path.

`LibraryAssets` selects a nonempty list of distinct literal names from the
[package assets](packages.md) of the declaring package's direct `Published`
dependency. The example requires an explicit `ReadOnlyDir("gfx_static")` in
the program grants. It stages exactly `gfx_static/web/loader.js` and
`gfx_static/web/cmd.wasm`. The library target and each joined path follow the
package path grammar. Targets cannot shadow one another or spell a shared
directory differently under ASCII case folding. File and directory collisions
are refused across the staged tree. Staging grants no authority and defines no
routes. The application chooses which files to serve and their media types.

The host builds the files into an immutable
generation named by the manifest's SHA-256. Each start of that release receives the
generation's tree as a directory descriptor. A read-only directory grant whose first
component the generation holds opens only in that tree, so a path the generation does
not hold is refused, never read from the working directory: with `to: "pub/dist"`, a
grant of `pub/uploads` is refused too. Such a start refuses a relative read-only grant
naming `..`. An absolute path, a grant of `.` and a writable grant skip the tree. The host writes nothing
into the working directory. Both forms stream content-addressed blobs independently of
`host.operator.source_bytes`. The host materializes files read-only with mode
`0o444` and directories with mode `0o555`.

Desired rows are keyed by member name (by package name for a standalone Place).
Their SHA-256 covers the UTF-8 JSON encoding of the pair
`["hirsel.deploy.desired.v1", rows]`, with object keys in sorted order and HCFG
integers in their decimal projection. Explicit target and memory settings take
part in lowering. Host allocation occurs after this step. The host separately
binds approval to the request, catalog, observed predecessor and reviewed facts.
