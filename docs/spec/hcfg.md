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

## Editing

Manifest edits preserve bytes outside the edited span, including comments and
formatting. A new map entry goes in sorted position if the existing map is
sorted and at the end otherwise. [Data editor][data-editor].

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
| `description` | `Option[String]` | The registry release's one-line summary. The loader refuses blank strings and control characters. Omission publishes an empty description. This field is outside canonical library content. |
| `charge` | `Charge` | `ChargeV1` selects the [charge policy](programs.md#prog-1-packages). `WorkspaceCharge` inherits the workspace's charge. |
| `sources` | `Map[String, String]` | Package-relative source file to module path. Several files may form one module. At least one source is required. Published content uses the same source inventory. The [path and file rules](packages.md#1-canonical-library-content) apply. |
| `dependencies` | `Map[String, Dependency]` | Source alias to [dependency binding](#dependency-bindings). Use `[]` when the package declares no bindings. |
| `program` | `Option[Program]` | [Entry, grants, and exports](#program). |
| `compute_exports` | `Option[List[String]]` | Dotted module and function names for [Wasm32 builds and SDKs](cli.md#output-kinds) when no `--entry` is supplied. The names select public functions in this package. Their order has no effect on the artifact. This list is outside canonical library content. |
| `guest_archives` | `Option[Map[String, String]]` | Generated module identifier to dependency alias. The dependency must resolve to a scoped package. The generated module must have a free logical source path. See [guest compilation](packages.md#preparing-an-archive-for-guest-compilation). |
| `build` | `Option[Build]` | [Build settings](#build-and-place). |
| `place` | `Option[Place]` | [Place settings](#build-and-place). |
| `tests` | `Option[Tests]` | [Test configuration](#tests). |
| `foreign` | `Option[Map[String, ForeignModule]]` | Module path to [foreign module configuration](#foreign-modules). |
| `selections` | `Option[Map[String, Selection]]` | [Published-root selections](#selections), allowed here only when this package is the workspace root. |
| `toolchain` | `Option[ToolchainPin]` | [Compiler selection](#project-toolchain) for a standalone package. |

### Workspace fields

The [`Workspace` schema][pkg-schema] declares the following fields.

| Field | Type | Meaning |
|---|---|---|
| `dev` | `Option[Map[String, DevPlace]]` | Member directory to [dev Place configuration](#workspace-dev). |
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
| `listen` | `Option[String]` | Public loopback address. Defaults to an OS-assigned port. |
| `backend_listen` | `Option[String]` | Inherited loopback listener behind the public proxy. Defaults to an OS-assigned port. |
| `sdk` | `Option[List[DevSdk]]` | `Ts(String)` or `Swift(String)` with a workspace-relative output directory. |
| `arguments` | `Option[List[DevArgument]]` | `Literal(String)` passes an argument verbatim. `Peer(String)` passes the named member's public address. |

Use a listed member directory as the key, or `.` for the root package.
The dev planner refuses an empty map, unknown members or peers, non-loopback
addresses, and work directories outside the workspace. SDK output directories
must be inside the workspace and must not overlap one another.
[Dev planner][dev-planner] and [dev command](launch.md#the-dev-loop).

```hcfg
pkg_v1.Workspace(
    members: ["api", "chat"],
    dev: Some([
        ("api", DevPlace(listen: Some("127.0.0.1:8080"), sdk: Some([Ts("web/sdk/api")]))),
        ("chat", DevPlace(
            arguments: Some([Literal("--api"), Peer("api")]),
            sdk: Some([Swift("swift/Chat")]),
        )),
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
| `Published` | `package: String` must be scoped. `major: u32` is the expected major. `root: String` pins the content as `sha256:` followed by 64 lowercase hexadecimal digits. `locator: Locator` names the source. `authority: List[Capability]` sets the consumer's ceiling. |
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
| `Git` | `url: String` names the HTTPS repository. `rev: String` pins the full commit ID. `reference: Option[String]` may name the full branch or tag ref from which the commit was resolved. `dir: Option[String]` may name the package directory in that commit. [GIT-1](packages.md#git-sources) defines their validation. |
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
| `Place.n_place` | `Option[u64]` | [Place registration allowance](../launch-settings.md#place-n-place). |

Build, run and dev use the selected package's `Build.root_limit` when set.
The CLI can supply `--set build.root_limit=BYTES` when the manifest omits it.
Supplying both is refused. A release requires an explicit root allowance.
Assembly from `--recipe` reads the allowance from the recipe.

### Tests

The [`Tests`, `TestRun`, and `GrantChange` schemas][pkg-schema] declare
the following fields.

| Field | Type | Meaning |
|---|---|---|
| `sources` | `Map[String, String]` | Additional source file to module mappings for this package's own tests. A test file can join a source module or form its own module. |
| `root_limit` | `Option[u64]` | [Root allowance for each test child](../launch-settings.md#tests-root-limit). |
| `grants` | `List[Grant]` | [Execution grants](#grants) for the suite. |
| `runs` | `Map[String, TestRun]` | Overrides keyed by full test definition path, such as `local/app@1/tests/test_twice`. An unknown test is refused. |

`TestRun.root_limit: Option[u64]` supplies [the allowance for one test](../launch-settings.md#tests-runs-root-limit).
`TestRun.grant_change: Option[GrantChange]` inherits the suite's grants when omitted.
Use `ReplaceAll(List[Grant])` to replace every grant,
`ReplaceDirs(List[Directory])` to replace only directory grants, or
`ReplaceNonDir(List[NonDirGrant])` to replace only the other grants.
A dependency's test configuration does not contribute to canonical library content.

### Grants

The [`Grant`, `NetRule`, `Binding`, and `DirectoryKind` schemas][grant-schema]
define grant values. The [`Directory` and `NonDirGrant` schemas][pkg-schema]
define the two subsets used by test overrides.

| Form | Fields and meaning |
|---|---|
| `Dir(String)` | Writable directory path. Directory grants are supplied in parameter order. |
| `ReadOnlyDir(String)` | Read-only directory path. The directory must already exist. |
| `ScopedDir` | Writable directory. `kind: DirectoryKind` is `ConfigDir`, `CacheDir`, `DataDir` or `StateDir`. `app: String` names the application. |
| Bare cases | `Compiler`, `Clock`, `Random`, `Tasks`, `Stdin`, `Stdout`, `Stderr`, `Process`. |
| `Net(NetRule)` | A [network rule](#network-rules). |
| `Env(List[String])` | Environment names. |
| `Secret` | `parameter: String`, `source: Binding` and `policy: String`. `Binding` is `Environment(String)` or `File(String)`. |
| `Cred` | `parameter: String`, `source: String` and `policy: String`. |
| `Foreign(String)` | Foreign interface approval. |
| `Loader(String)` | Named pool for a [Loader binding](launch.md#release-recipe-and-host-assembly). |
| `Exec` | `policy: String` and `profiles: List[String]` select [process execution policy](exec.md). |

Program grant paths that are relative resolve where the executable starts.
Test directory grants are relative to the isolated test work directory when
given as relative paths. When `Program.grants` is present, the CLI refuses
competing `--dir` and `--grant` arguments. Foreign and Exec approvals still
follow the CLI merge rules. See [entry grants](capabilities.md#cap-4-entry-grants)
and [test authority](programs.md#prog-4-tests) for capability rules.

#### Network rules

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
`Native(symbols: String, archives: List[ArchiveFile])` and
`Contained(symbols: String, file: String, sha256: String)`.
Each `ArchiveFile` requires `target: String`, `file: String` and `sha256: String`.
See [FFI-2](foreign.md#ffi-2-foreign-modules) and
[FFI-10](foreign.md#ffi-10-contained-modules-and-their-build) for module,
file, symbol and pin checks.

### Manifest refusals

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

## Other HCFG documents

Other consumers choose their own roots. The [user CLI configuration](cli.md)
and [operator settings](settings.md) have their own field and validation rules.
Store's workload tools read `workloads.hcfg` with the
[`workloads_v1.Config` root][workloads-schema].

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
