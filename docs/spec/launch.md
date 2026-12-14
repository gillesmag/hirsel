# Runner launch modes and identity

The runner has ordinary, describe and preview launch modes (preview: below, v2.15). The launcher selects the mode
before program code runs. Both modes enter through the program's `main`, which
calls `runner.launch_factory` (a Place package) or `runner.launch_server` (a Program
that starts a Place); describe is the first branch of either, before store,
listener or other capability use. Selecting describe grants no capabilities.
Arguments and the describe response use private launcher transport, not grants
to the program. A program must reach this branch without using a capability.

## Immutable launch identity

The runtime supplies one private launch metadata value with `digest`, `target`,
`n_place` and `revision`. `digest` is the 32-byte SHA-256 digest of the executable image's
bytes, as specified by FIPS 180-4. `target` is that image's target triple.
`n_place` is the byte allowance used for this launch's place registration. The
launcher fixes these values before program code runs. The runner reads this
value; it never opens an executable file or hashes it for a session. There is
no public `code` function for launch metadata.

`n_place` is a launcher-supplied run option, carried in launch configuration
alongside digest and target. Runner's launch entries take no `n_place` argument and read
its allowance only from metadata. One executable can launch with different
allowances, so the full identity includes `n_place` independently of the digest.
Both native and evaluator launchers supply it, and describe reports it. Bindings
record the allowance of the described launch.

`revision` is the 32-byte `code.revision` of the
program's entry ([PROG-9](programs.md#prog-9-code-descriptors)), the value a recording's admission
already compares ([recording](../recording.md#what-a-recording-holds)), or unavailable for a
program assembled without revisions. It names the code, not the bytes: the same program built by
Cranelift or LLVM, at another optimisation level, or as a recording build has one revision and
different digests. The **release identity** is `revision`, `n_place`, the exported list, the HTTP route
bindings and the per-export slot schemas (RUNNER-SPEC §6 "One identity"), and it, not the digest, binds a store, matches a host record and
stamps a granted trigger. Welcome, `Status`, refusals and the release rows report
`digest` and `target`. When recovering a cold class Install, the host also
checks the successor's image digest to identify the exact pending assembly's
image ([PACK-17](packing.md#cold-class-install)). An assembly record's name is the host's
and is not launch metadata: v2.51's `assembly` field and its launch option are deleted.

`n_place` comes from the private option `--hirsel-n-place`<!-- doc-ref: external --> when it is
given, and the runtime records that it was given; otherwise the place runs at its own
`PlaceConfig.n_place` (RUNNER-SPEC §6 "One n_place"). The platform host and launcher always
give it. A const-parameter mechanism was
consideredA const-parameter mechanism was
considered and left out: it is a separate language feature and is unnecessary
for launch configuration. There is no compiler rule naming `runner@1/runner` to
require or extract a constant argument.

- To capture the image on Linux, the native launcher opens `/proc/self/exe`
  once and maps it read-only. The first digest reader hashes that mapping and
  releases it. If mapping fails, the launcher hashes the opened file directly.
  Replacement, rename or deletion of the file after launch leaves the digest
  stable. Both native backends use the same runtime launch boundary. A closed
  executable with no digest reader may omit capture on a run that is not recorded.
- Darwin has no name for the running image itself, only the path it was started
  from. A program started directly opens that path once (`_NSGetExecutablePath`)
  and hashes the file at once, before its first statement, and keeps neither the
  descriptor nor a mapping. Replacement, rename or deletion of the file after
  that leaves the digest stable. The hash is not deferred: macOS lets the file
  of a running image be written and truncated, so a later read could hash other
  bytes and a mapping could fault. Before it hashes, the program checks that the
  opened file's device and inode are those of the vnode its running code was
  mapped from (`proc_pidinfo` with `PROC_PIDREGIONPATHINFO`, one call). A file
  renamed or linked over the path between the exec and the open is another
  vnode: the digest is then unavailable, never that file's. The check cannot
  see bytes written into the running image's own file in that window, since the
  vnode stays the same. A child of the platform launcher takes the digest the
  launcher verified (below, "macOS") and makes neither check.
- An evaluator launching a built artifact hashes the artifact it loaded, and
  retains that artifact's target. It never hashes the evaluator executable.
  Source-only evaluation has no executable image and is unavailable.
- An embedded runtime receives the digest and `n_place` explicitly from its embedder
  before entry ([EMB-3](embed.md#emb-3-embedded-launch)), and the runtime never reads its
  own image. Its target is the immutable record of the slice the library was compiled
  for, never an embedder value. It copies or pins the supplied values for the whole
  launch; later mutation of the embedder's input cannot change them.
- For a platform launch, the launcher supplies the digest through
  the embedded identity path. It checks the SHA-256 of the opened, read-only
  content-addressed image and executes that same file by descriptor. Replacing
  the store pathname cannot change the executed image or its digest.
- An image that cannot be read at launch produces `Unavailable(reason)`.
  Missing source-only or embedded identity has the same representation. It
  does not fail launch. Its digest is empty; the known target, `n_place` and
  `revision` remain available, so the release identity does not depend on the
  digest.

The value is anchored in the launch owner, before user entry, and stays constant
through every task, describe response and session in that process. An embedded
or evaluator launch owns its own value for the entire run. Views of it cannot
outlive that owner. No filesystem lookup occurs when a view is read.

Launch metadata is an entry argument and passes the replay point
([CAP-8](capabilities.md#cap-8-the-replay-point)). A build without recording and a recording build
of one program are different executables, so their digests differ
([recording](../recording.md#what-a-recording-holds)).

`Welcome.release` identifies the serving deployment. With no AssetSet, it equals
the executable digest. With an AssetSet, it is SHA-256 over the UTF-8 bytes of
`hirsel.deployment.v1`, the 32 executable digest bytes and the 32 AssetSet digest
bytes in that order. An unavailable executable identity yields an empty release.
Generated bindings record digest, target and `n_place`.
`Welcome` carries `(caller, epoch, grant, frame_max, argument_max, release, target, n_place, now_ms, retention_ms, store_id, branch, queue_limits)`
under tag 4 of `hirsel.16`. Target and allowance are independent of the release digest.
When either identity is unavailable the diagnostic is "identity unknown", with
no mismatch report. A differing available digest, target or `n_place` produces
a developer diagnostic only. Compatibility is decided by entry identity and
schema fingerprints; a mismatch never rejects a compatible call.

## Launcher-resolved directories

A manifest grants a writable directory with `Dir("path")` or `ScopedDir(kind, app)`
and a read-only directory with `ReadOnlyDir("path")`. On the command line,
`--dir path` and `--grant ReadOnlyDir=path` give the two path forms, and
`--dir xdg-config:<app>`, `xdg-cache:<app>`, `xdg-data:<app>` and
`xdg-state:<app>` give the writable scoped forms. Scoped forms let a program
use the invoker's XDG directories without taking `Env`. Read-only path grants
give the entry parameter the same authority as `host.read_only`.

- **Name.** `<app>` matches `[A-Za-z0-9][A-Za-z0-9._-]{0,63}`, so it is never `.`,
  `..`, a hidden name, a path or a flag. `hirsel build`, `run` and `test` refuse
  another name in `--dir` or in a manifest's `dirs`, and the launcher checks it again.
- **Encoding.** The baked configuration tags a launcher-resolved directory as its own
  kind of slot (NUL, the form, `:`, the name; no path contains NUL), so the launcher
  never recognises one by reading a path. A relative directory whose name starts
  like a form is written with `./`: `--dir ./xdg-config:foo` is that path. Displays
  (`Dir=` in the release manifest, `--dir` in a refusal) write the form as `--dir`
  takes it. A read-only slot has its own tag and names a literal path, or carries the
  installed tag of an `InstalledDir` grant ("Installed directories").
- **Base.** For `xdg-config` it is `$XDG_CONFIG_HOME` when that is set and absolute,
  else `$HOME/.config`; for `xdg-cache`, `$XDG_CACHE_HOME` or `$HOME/.cache`; for
  `xdg-data`, `$XDG_DATA_HOME` or `$HOME/.local/share`; for `xdg-state`,
  `$XDG_STATE_HOME` or `$HOME/.local/state`. A relative value is ignored, as the XDG
  specification says, and `$HOME` too must be absolute. The directory is `<base>/<app>`.
  Under the launcher these variables name the child's own bases ("Child environments").
  When neither variable gives a base the run does not start (status 103), with the
  line `not started: directory grant `<form>:<app>` needs $<VAR> or $HOME set to an
  absolute path`. The program sees neither value unless it also holds an `Env` that
  covers it. Darwin uses the same rule; there is no `~/Library` form. An embedded
  launch reads no environment: each form's base comes from the embedder's `dir_bases`
  ([EMB-3](embed.md#emb-3-embedded-launch)), and a form whose base is not given refuses
  `start`.
- **Creation.** The launcher opens an existing directory as named and keeps its
  descriptor. Missing writable directories use the same creation rule for paths
  and scoped forms. During creation, the opened directory stays within the
  directory tree named by the grant because the launcher refuses symlinks and
  `..` and opens each component relative to a pinned parent. Replacing a
  parent's path leaves the walk on the opened parent. The launcher creates each
  missing component with `mkdirat` and mode 0700. If a concurrent creator wins
  that name, the launcher opens it only if it is a real directory. A symlink or
  other non-directory gives the directory-grant diagnostic with the resolved path.
  Principals with write access inside the named path's ancestors can populate the tree.
  Creation runs after the other entry grants are checked, just before `main`.
  A replay, a describe launch and a launch whose directories are rebound (the dry
  run and the prepare launch) create nothing. A missing read-only path refuses
  with status 103 and the startup diagnostic tells the invoker to create it.
- **Recording.** The directory is the `Dir` grant's root, as a path grant's is; a
  recording holds the grant, not where it was resolved.

`tmp:` is not a form: a shared temporary directory needs a private per-run directory
and its cleanup, which are their own design.

### Installed directories

A movable installation, such as a desktop bundle, reads its own read-only files wherever it
is moved and whatever directory it is started from. A manifest grants such a directory with
`InstalledDir("path")`, and the command line with `--grant InstalledDir=path`. The grant is
read-only, like `ReadOnlyDir`, and binds the next `Dir` parameter in slot order.

- **Root.** The installation root is the directory that holds the image file the process
  runs: the executable the kernel started, or a development slab's script, which the slab
  host records before `main`. It is resolved once at startup. Nothing else supplies the root:
  not argv, the environment, the working directory, a recipe or the build. A link to the
  image from another directory still names the directory of the file it points to. Before
  any open the root must still hold that same file (device and inode) under its name; a
  bundle moved or replaced after the start refuses with `the running image no longer lies in
  its installation`.
- **Path.** `path` is `.` (the root) or `/`-separated, non-empty components, none `.` or
  `..`, never absolute and without NUL. The build and `--grant` refuse any other path, and
  startup refuses it again.
- **Opening.** Startup opens the directory beneath the root without following any symbolic
  link and without leaving the root. A missing directory, a link anywhere on the path or a
  non-directory refuses the start (status 103) before `main`, with one line:
  ``not started: installed directory grant `PATH` (ROOT/PATH): REASON``, where REASON is
  `directory does not exist beneath the installation root`, `leaves the installation
  through a symbolic link` or `is not a directory beneath the installation as installed`.
  Paths below the opened root are opened beneath it like any `Dir` (CAP-4).
- **Encoding.** The slot is the read-only tag followed by NUL, `install:` and the path, so the
  form is told from a path by its tag. Displays write `InstalledDir=path`.
- **Scope.** A plain `Dir` or `ReadOnlyDir` path keeps its working-directory meaning
  ("Working directory"). A start the launcher runs for a group (one it hands a launch image,
  a Store, a staged asset tree, a work directory or the application's XDG home) and an
  in-process execution have no installation, and refuse an `InstalledDir` slot before
  `main`. The [law gate](#the-law-gate-and-the-settler) denies the grant.
  `hirsel run --rebind-dir` and `hirsel test --fixture` can stand in another directory for
  the parameter ([cli](cli.md#rebinding-a-local-directory)). An installed Exec helper's cwd
  label uses the [same root rule](exec.md#installed-profiles) from its policy file, and an
  `InstalledExec` grant finds that policy file beneath this root
  ([installed policies](exec.md#installed-policies)).

## Describe launch

The describe branch runs the supplied `place(mut Registry[G, H])` under
`bound bytes n_place`, using the launch's fixed allowance, without opening a
store or listener. It encodes this record with the ordinary value codec:

```hirsel
type Kind: codec + send = Compute | Transact | Query | Granted
type Described: codec + send { kind: Kind, identity: Bytes, args: Bytes, result: Bytes }
type Exported: codec + send { described: Described, args_fp: u64, result_fp: u64, revision: Bytes }
type Describe: codec + send { digest: Bytes, target: String, n_place: u64, revision: Bytes, exported: List[Exported] }
type ReleaseIdentity: codec + send { revision: Bytes, n_place: u64, exported: List[Exported], bindings: List[runner.HttpDescribe] }
type ReleaseManifest: codec + send { describe: Describe, release: Bytes, grants: List[String], root_limit: u64, recipe: Bytes }
```

`revision` is the launch's entry revision, empty when it is unavailable. A `Describe`'s
**identity digest** is SHA-256 over `u8 18 ‖ "hirsel.identity.v1" ‖` the value codec's bytes of
`ReleaseIdentity { revision, n_place, exported, bindings }` followed by the
value codec's bytes of the session hook list, including an empty list (RUNNER-SPEC §6 "One identity").
Entries are in registration order. `Described` has the fields `kind`, `identity`,
`args` and `result`, in that order, with no separate error field. Its `result`
is the schema of the value carried by `Returned`: `Result[R, E]` for transact,
and `R` for compute and granted. The two fingerprints come from
`std.codec.fingerprint_of` applied to `args` and `result`, respectively.
`revision` is the entry's 32-byte `code.revision` (PROG-9). It is empty in
programs assembled without revisions. It contributes to `release` and does
not enter the entry key or the client's `Want`.
Registration and encoding are bounded. A successful child writes exactly one
Describe and exits 0. A place capacity error is `PlaceCapacity(Room)` and a
duplicate registration is `AlreadyRegistered(identity)`. A schema whose
declaration fails over describe's empty memory store is `Migrate(text)`, the
store error's text as a start prints it after `migration failed: `. The child
encodes the error on stdout and exits 2. The error sum has that variant order.

Place registration and assembly and encoding of the success response share
one `bound bytes n_place`. After that bound ends, the parent may encode the
status-2 `PlaceCapacity` error. The helper's capture allowance is
`max(n_place, PLACE_CAPACITY_ERR_LEN)`, where `PLACE_CAPACITY_ERR_LEN = 20`
comes from the codec's u32 error tag plus Room's two u64 fields: 4 + 8 + 8.
Allowances of 0 and 1 return that capacity error intact. Capturing only
`n_place` is a mutant of this law, not an allowed truncation.

The CLI runs the built server as a child with an absolute wall-clock deadline,
set by [`build.place_timeout_ms`](../launch-settings.md#build-place-timeout-ms). It drains the
bounded response while the child runs. At expiry it kills and reaps that child
and reports `PlaceTimedOut`; no generated output is written. The deadline
covers entry through `main`, registration, encoding and child exit. Capacity,
duplicate registration and timeout errors leave the output destination alone.

For a Packed Place, `pack_host --describe` checks the module against its recipe
and evaluates the admitted Serve entry in Describe mode. The launch metadata
names the module digest and serving factory revision. It gives the entry
inert capability designations, the requested Place allowance, and no serving
startup record.
Packed Preview evaluates the same entry in preview mode. The helper bounds the
input from standard input by the Place allowance and returns the ordinary Preview
response for that module digest and serving factory revision.

The native launcher consumes the private prefix before constructing user `Args`. Every native
executable recognises the same private options, place or not: `--hirsel-describe`<!-- doc-ref: external -->,
`--hirsel-preview`<!-- doc-ref: external -->, `--hirsel-n-place=<bytes>`<!-- doc-ref: external -->, `--hirsel-wake`<!-- doc-ref: external -->,
`--hirsel-generation=<child generation>`<!-- doc-ref: external -->,
`--hirsel-idle=<ms>`<!-- doc-ref: external -->, `--hirsel-witness=<version>`<!-- doc-ref: external -->, `--hirsel-store-id=<hex>`<!-- doc-ref: external -->,
`--hirsel-install-predecessor=<hex>`<!-- doc-ref: external -->, `--hirsel-install-child=<activation>`<!-- doc-ref: external --> and
`--hirsel-dev-store`<!-- doc-ref: external --> (each of the last two ends the prefix), and `--hirsel-exec=<approval>`<!-- doc-ref: external -->
in an executable with Exec bindings only. The prefix is
the leading run of arguments that are recognised private launch options: the first argument
that is not one ends it, and that argument and every one after it become `Args` verbatim, so a
private option written after a place argument is never read as one. `--hirsel-install`<!-- doc-ref: external -->
and `--hirsel-activation=<version>`<!-- doc-ref: external --> are place arguments, read from `Args`
by `runner.launch_selection`, so they come after every private option. Four words are read
from the first argument after the prefix, and only in a place: `--hirsel-dry-run <dir>`<!-- doc-ref: external -->,
`--hirsel-store-verify <dir>`<!-- doc-ref: external -->, `--hirsel-store-repair <dir>`<!-- doc-ref: external -->, `--hirsel-store-snapshot <dir>`<!-- doc-ref: external -->, `--hirsel-release-snapshot <dir>`<!-- doc-ref: external -->, `--hirsel-snapshot-dry-run <dir>`<!-- doc-ref: external --> (launch word 20, below) and
`--hirsel-prepare`<!-- doc-ref: external --> (below). The linker bakes a `place` bit into the executable's launch
configuration when the entry reaches a Runner host root in `runner@1/runner`. `describe_launch`
answers Describe and Preview. `operate_with_report_body` opens the Store and runs the serving
lifecycle. Runner client and credential code can run in an ordinary program. The link also
checks where the package came from. The runner is the toolchain's when the installed
toolchain supplied it (its `core-packages` archive),
when it is a workspace member whose directory is `programs/<name>` under the library root the
invoker names (`--libraries ROOT`, or a checkout's `core` when the compiler is not installed), or
when the invoker's `--inputs` manifest marks it `"toolchain": true`. The library root and the
`"toolchain"` mark are the invoker's trust, exactly as supplying `core@1` is: whoever chooses them
already chooses the core the program is built on. Any other `hirsel.hcfg` member or published
archive named `runner@1` is a plain package, its program gets no bit, and its `launch_*`
functions are not bound to the launch words. The native link reads the provenance from the
check, the recipe link from the recipe's toolchain part (below). `hirsel store rehearse`, `hirsel store verify --release` and `hirsel store repair --release` read
the bit from the executable before touching the store or starting the program. If the bit is
clear or absent, the command names the executable on stderr and exits 104. In a directly launched
executable without the bit these words are ordinary `Args`: the program keeps its own
directories and its standard output, and receives the words as written. A malformed private
option in the prefix is refused before user code: the process writes `not started: ` and the
reason to standard error and exits 103. A launch that gives `--hirsel-n-place`<!-- doc-ref: external -->
runs at that allowance in every mode, within the Place's root limit. Without that
option, a standalone image uses its linked allowance if present. The host links a
shared image and passes the recipe allowance on each launch. With neither a launch
nor a linked allowance, serving uses `PlaceConfig.n_place` and Describe uses its
default. The wire configuration must repeat the serving allowance or the
start is refused `Disagrees` naming both, and `Status` and Welcome report it (RUNNER-SPEC §6
"One n_place"). There is no private option that names an assembly record (RUNNER-SPEC v2.42 deleted
the planned one, never built). Evaluator and embedded launch configurations
carry the same mode, the allowance and whether it is explicit.
SDK generation uses the driver's `describe_child` helper;
the CLI and generator share its bounded read, absolute deadline, kill and reap.

Laws: `place_run_bounded` kills a looping place at its deadline and observes no
store or listener; `identity_stable` keeps the launch digest after executable
replacement; `identity_unavailable` launches with an empty digest and produces
no mismatch diagnostic when the image is unreadable or evaluation is source-only.

## Place activation

A place passes the result of `runner.launch_selection(Args)` to its runner. The
ordinary place option `--hirsel-activation=<version>`<!-- doc-ref: external --> selects the activation
version that must match the current image under STORE's LOCK; version zero
expects an empty store. Omitting the option selects `Reopen`: genesis on an
empty store, and otherwise the store's current activation, so a plain restart
of the same executable reopens its store. `--hirsel-install`<!-- doc-ref: external --> requests a
standalone install and is mutually exclusive with an activation version. Use it
after `--` with `hirsel run`. The install runs `place` and `migrate`, validates
both handle sets, commits the activation under the store lock, closes the store
and exits. Start the executable again to serve.

An install reads no serving argument. A Place package's `main` passes
`runner.store_place` its `configure` callback, which builds the `runner.PlaceSetup` an
install and serving share. The `trigger_entries` list is in the setup, since a prepare scans pending
rows against it; the `wire` and `grants` are not, so setting them in `configure` is
refused at check. Its named factory reads the arguments only serving needs, adds the
binding, mints, and trigger author with
`runner.place_config(setup, wire, grants, trigger_author)` and serves. A launch
that only works on the store runs `configure` and never the factory: a standalone, hosted
or predecessor install, a store operation (launch word 20) or a prepare. Any other launch
of that `main` is refused `Missing("serving startup")`. A place whose factory requires
`--listen ADDR` therefore installs with `./place --hirsel-install`, and its host serves it
through the factory.

An install exits 0 whatever host the store belongs to: it skips the current-identity guard
and writes its own release identity. That is right for a standalone place, and for a store a
platform host serves it is right only when the identity is one the host keeps a record for.
A hand install meant for a hosted group must have the release identity of one of the records
the host can adopt, the marked deploy's OLD or NEW that the group still keeps: run an
executable of that record's code (any backend or optimisation level, since the identity is the
code's) with the record's allowance first and the install last, for example

```sh
./place --hirsel-n-place=1048576 --hirsel-install
```

The install then registers and writes its `Describe` at that allowance, not at `PlaceSetup.n_place`.
Written in another order (`./place --hirsel-install --hirsel-n-place=1048576`), the first
argument ends the private prefix, so the allowance is a user `Arg` that `launch_selection`
skips: the install runs at `PlaceSetup.n_place`, it exits 0, and its identity matches no
record when the two allowances differ.
The group's `Status.failing[].last` names those candidates with their identity digests and
allowances when the host finds no match, and keeps that cause ahead of each retry's own refusal or exit status
until a read matches. The group's
next retry reads the store and serves that record at the installed activation
(RUNNER-SPEC §14.3 "Leaving no record"); a group left failing by a decided deploy recovers
only this way, because a hot deploy needs a live OLD. Both options are run arguments,
which a recording holds like every entry argument. The launcher passes
`--hirsel-activation`<!-- doc-ref: external --> to serving children.

A store is bound to the release identity that activated it (RUNNER-SPEC §6, "Restart and
rebuild", "One identity"). The same code built by another backend, at another optimisation
level or as a recording build opens it. Other code, another allowance, another exported
list, other HTTP route bindings or other slot schemas are refused `NotCurrent` with the store's version and identity digest and this launch's,
and both executable digests as a diagnostic. To move a store to a new build, stop the old process and start
the new build once with `--hirsel-install`<!-- doc-ref: external -->, or deploy it with `hirsel deploy`.

A refused selection returns `NotCurrent(found)` before handles run. A disk
genesis or standalone install requires a known release identity (an available `revision`)
and returns `IdentityUnknown` if it is unavailable.

**Held runs (RUNNER-SPEC v2.66 §14.6 "The activation fate").** An install whose store holds
a run that this activation holds (one parked, or one started under another release identity)
settles it in the install's own commit. `--hirsel-held=release|cancel`<!-- doc-ref: external --> gives every held run a
fate, and each `--hirsel-held-entry=PATH=release|cancel`<!-- doc-ref: external --> gives one for that entry path. Both
are run arguments, like `--hirsel-install`<!-- doc-ref: external -->. An install that finds a held run with no fate, or
an entry option whose path is the entry path of no pending run and of no entry the old or new
release registers, exits 1 with `Unsettled` and the trigger report, and publishes no cut. A hand install that recovers a hosted group therefore names a fate when the
store holds held runs:

```sh
./place --hirsel-n-place=1048576 --hirsel-install --hirsel-held=release
```

A prepare launch takes `--hirsel-prepare <absolute-export-dir> <attempt> <image-digest> <fates>`<!-- doc-ref: external -->
as its place arguments. The attempt and image digest use lowercase hex for 16 and
32 bytes. `<fates>` is the lowercase hex of the deploy's `Fates` in the value codec, which is
the request's `held` field. The native launcher binds directory designations to that export
directory. The child receives no listener or private endpoint. The place
passes the scratch directory to `runner.prepare_deploy`. It verifies the image
key, stages the migration, validates both handle sets, and
syncs `PREPARED` before exiting.

## Release manifest

`hirsel build --manifest PATH` writes the release manifest after it links the
executable. It runs the built executable's preview launch (below) with an
empty old list through `describe_child`, with the same absolute deadline and
allowance. So the entries and `release` come from running `place` inside the
executable, and from no second list or second hash (RUNNER-SPEC D1, extended in
v2.15 §12.2). A preview error or timeout writes no manifest and fails the build
with that error. The manifest is one value of this type, encoded with the
ordinary value codec. Its type, `ReleaseManifest`, is declared with `Describe` above.

- `describe` is the preview child's `Describe`: digest, target, `n_place` and
  the exported entries in registration order. `n_place` is the allowance the
  child ran with. A hosted launch that selects another `--hirsel-n-place`<!-- doc-ref: external -->
  is a different release identity, and Welcome and the status route report it.
  `revision` is the entry's.
- `release` is the preview child's `release`, which it computes with
  `runner.release_digest`: SHA-256 over `u8 17 ‖ "hirsel.release.v1" ‖` the
  value codec's bytes of the registry's exported list. The driver never hashes
  the list itself. The running place computes the same function from its
  registry and reports it on the status route.
- `grants` is every grant baked into the executable, one canonical string each,
  sorted bytewise: a kind name as `--grant` takes it (`Clock`, `Random`, …),
  `Net=` or `Env=` followed by the rule or pattern text `--grant` takes, `Foreign=`
  followed by the interface's definition path `D` (`Foreign=hirsel.ai/sqlite@1/sqlite/Sqlite`), `Exec=`
  followed by the profile file path and the profile names as `--grant` took them
  ([EXEC-1](exec.md#exec-1-an-exec-grant-confers-what-its-programs-can-do-and-hirsel-does-not-confine-them)), and
  `Dir=` followed by the path or launcher-resolved form `--dir` took
  ([launcher-resolved directories](#launcher-resolved-directories)). The strings are a display of the recipe's grant bindings
  (below), which say which parameter receives each one. A directory path stays as
  given. It is resolved against the launch's working directory at startup, which
  the manifest does not know.
- `root_limit` is the executable's root limit.
- `recipe` is the 32-byte root R of the release recipe the executable was assembled
  from (below). `release` says what the public interface runs, R says what code was
  assembled, and the digest says which bytes run. R does not enter `release`, the
  release identity or the store's `releases` rows: two recipes of the same code under two
  toolchains have one identity.

Grants and the root limit are part of the executable's build key, so a manifest
describes exactly one executable. Limits the place sets in its own code (the call
credit configuration, `n_session`, `budget` and the others) are covered by the digest.
`hirsel manifest show PATH` prints a manifest as text. The manifest is the file `--manifest`
wrote. An executable carries none, and `show` refuses an ELF or Mach-O file as an executable.

## Release recipe and host assembly

`hirsel build` works in two steps. It checks the program and writes its code objects and its
release recipe into a code store. Then it assembles the executable from that recipe. Both
steps are the only build path. `hirsel build --emit recipe --code-store DIR` runs the first step alone and prints R.
`hirsel build --recipe R --code-store DIR` runs the second step alone, from objects already in
DIR.

**Objects.** A code store holds immutable objects, each named by the hash of its own bytes:
bodies, groups, annexes and values (PROG-10), and recipes. A **recipe** has a version, the normal-form
version and these parts:

- the **exports** (below): each declared export as its name, its role, its member's identity
  encoding (PROG-10), its address and its closed signature, in strictly ascending order of
  name. The program's `main` is always the export `main` with role `Serve`;
- the **closure**: the union of the closures of every export's member. Each of the parts
  below lists that union once;
- every group in the closure, as its hash and byte length, in strictly ascending order
  of hash;
- every body in that closure, as its hash and byte length with its annex's hash and byte
  length, in strictly ascending order of body hash;
- the **source rows**: each file an annex of the closure names, as its path and the 32-byte
  digest of its text, in strictly ascending order of path. A file's digest is here and in no
  annex. Binding a recipe's sites refuses a site whose file has no row;
- every **value** a body of that closure binds to a computed constant (PROG-10), as its value
  hash and byte length, in strictly ascending order of hash. A value object holds the value
  hash and the value itself, so a host binds the constant without running the program;
- the **foreign modules** ([FFI-3](foreign.md#ffi-3-archives-are-admitted-by-their-pin-before-linking)):
  one foreign leaf per reached foreign module, with its identity, symbol prefix, whole archive
  table and reached functions, in strictly ascending order of module identity;
- the **foreign archives** (FFI-3): the distinct archives the leaves and Foreign bindings
  select for the recipe's target, each its SHA-256 and byte length, in strictly ascending
  order of hash. An archive's bytes are a code-store object named by that SHA-256;
- the **toolchain packages**: each package of the closure the installed toolchain supplied
  (above), as its name and version, in strictly ascending order; the recipe link sets the
  `place` bit from this part alone;
- the prepared library directory, a count followed by its strictly ascending 32-byte install record digests. Each record commits to a compiler, checked image, target and the canonical bodies and closed groups verified for that target. Admission resolves the directory against the host installation before requesting objects. For registered bodies and groups the installation supplies any bytes missing from the host code store. A group verification covers the exact internal and external slot bindings committed by its hash. The install records the transitively reached groups for each such group. Admission projects an export through the prepared directory when it reaches that group. For each verified body, the record lists the required engine operation tags and Runner-only operations. Admission checks these requirements against the selected engine and recipe toolchain. An application still establishes its export roots, admits its engine and grants, and checks its edges into a prepared group.
  Admission reads it from the installation and checks its length and hash. Only bodies verified
  without app-bound constant slots can reuse the recorded Core check. Before publishing the
  recipe the host copies every imported body into its durable store;
- the launch inputs: the backend (Cranelift or LLVM release), the target, the root limit,
  `n_place`, and the **grant bindings**.

**Exports.** An export is a member of the program that the recipe declares invocable under a
**role**. The role fixes the export's required signature, who may invoke it, and which
grants it receives. An export is identified by (R, name, role). Exports are declared in the package's files and
nowhere else: no request, deploy or command adds one. A member that is not a declared export
is never addressable from outside the program, even by its correct address, identity or hash.
A private helper reached by an export is code of the closure and stays uninvocable, even when
its signature equals an export's. The package manifest declares exports
([packages](packages.md), `program`); the compiler checks each export's signature against its
role and derives a PACK-15 adapter for each Publish export. The recipe records each
export's closed signature ([packing](packing.md#pack-15-the-typed-export-adapter)). The role is a tag of a closed set, and a recipe naming a role the host does not
implement is `Unsupported`. There are three roles:

| Role | Exports | Required signature | Grants | Invoked by |
|---|---|---|---|---|
| `Serve` | exactly one, named `main` | PROG-3's entry | the grant bindings, approved by the operator for each deploy or by the caller of `hirsel run` | a launch of the assembled executable: `hirsel run`, the host's describe, preview, prepare and serving children, a standalone install |
| `Replay` | zero or more, one per Place pairing the package offers for replay | `pub fn NAME() -> runner.ReplayEntry[G, H]`, no parameters and not `waits` | none, ever | `hirsel replay` on a standalone stamped backup (below, "Replay of a historical query") |
| `Publish` | zero or more, each a function the package publishes for invocation by name | a `pub fn`, not `waits`, whose parameter and result types have a PACK-15 adapter and that takes no capability parameter | none: no grant binding names it | [CAC-5](#restore-and-invoke) |

Roles are compared exactly, also between exports of equal signature. A `Replay` export is
never launched as a program. Replay of a served call never invokes `main`, even when it
takes no parameters. A selected entry whose closure sets the `place` bit ("Describe launch")
may declare optional `Replay` exports if its release reaches no foreign function. A selected
entry that registers a Place requires a package manifest. Reaching Runner transport code
can set the `place` bit without registering a Place. No host pairs a `Replay` export with
an activation.

**Authority.** Knowing an export grants nothing. Its name, its member's address or identity,
R and the image digest are names: holding one lets a
party ask for nothing it could not ask for without it. `Serve` runs only through a launch the
host or the local caller makes, with the grants that launch approves. `Replay` runs only in
the offline replay runtime with no grant; the factory takes no parameter, so it holds no
capability (CAP-4). Only the offline wrapper holds the read-only backup directory and
command I/O. Schema and queries receive the typed declaration or read transaction of the
selected Timeline, never the wrapper's grants. No wire
request, Place, session, deploy request or other export can invoke a `Serve` or `Replay`
export. Only the `Publish` role is eligible for request dispatch.

The grant bindings follow `main`'s capability parameters in declaration order. Each binding
gives the parameter's ordinal, its kind, and the values that parameter receives, in order and
with their count: each directory path a `Dir` parameter takes, each rule text a `Net`
parameter takes, or the one interface definition identity a `Foreign` parameter takes.
A `Foreign` binding then holds a presence byte. For a reached interface the byte is one,
followed by the selected archive's SHA-256 and byte length. For an unreached interface
the byte is zero with no payload. An
`Exec` parameter takes the profile file path as given and the selected profile
names, and its binding then holds the grant's policy digest
([EXEC-2](exec.md#exec-2-launch-profiles-and-narrowing)). That digest covers each image pin
and every launch constraint, so replacing the profile file changes what the binding
approves. Every launch with an `Exec` grant, `hirsel run` included, loads the policy once,
compares its digest with this binding and builds the grant from that same loaded policy
(EXEC-1). For an installed profile the digest binds the install record and the profile's
root-relative paths but not the root, so a movable installation keeps its binding wherever
it is moved. The root is the directory that holds the policy file at launch, and the launch
verifies the installation before it pins any image
([installed profiles](exec.md#installed-profiles)).
A granted `Handover` parameter binds the single value `Handover` at its
ordinal. The manifest uses the same spelling. The image's service declaration carries the
handover protocol and TCP option layout versions and whether the entry holds
`Foreign`. Declaring the parameter selects a dedicated process even when
it is unbound. Only a granted parameter requests the handover service.

A `Loader` parameter takes one pool name from the package's `Loader(pool)` grant.
The recipe binds that name at the parameter's ordinal. At launch the pack host resolves
the approved binding to its own handle for the named pool. A missing binding, an
unknown pool or an executor without access to that pool refuses launch before entry.
The manifest displays the binding as `Loader=pool`.

A native launch designates its own Hirsel compiler executable for a live
`Compiler` parameter with a Compiler grant. A Loader binding alone supplies
only the pool. Dev, launcher, run and test derive this choice from the built entry.

So exchanging the paths given to two `Dir` parameters changes R. The
manifest's sorted `grants` strings are derived from the bindings for display and comparison;
nothing is assembled or launched from them.

Its root is `R = H("hirsel.release-recipe.v16", recipe)`. The header is `HIRRECIP`, a zero
byte, the 16-bit little-endian version 16 and the 16-bit normal-form version. The export
directory starts with its unsigned LEB128 row count. A row encodes the name as
length-prefixed UTF-8, the role as one byte (0 Serve, 1 Replay, 2 Publish), the role data, the
member's PROG-10 identity, its 32-byte address and its 32-byte signature digest. Serve
has a one-byte variant tag. Program (0) has no payload. Place (1) carries the closed
registration, Store schema, named serving factory and activation, in that order. Each is
its CoreIR identity followed by its 32-byte PROG-10 member address. The address fixes its
transitive revision through `code_revision(address)`. Replay and Publish have no role data. Serve records the
member's closed CoreIR ABI signature digest. A Replay or Publish row records
`H("hirsel.release-export-signature.v1", abi_digest, adapter_digest)` with two framed parts.
The member's annex supplies `adapter_digest`, the closed source and ABI digest
defined by PACK-14. Publish requires PACK-15 output custody. The offline Replay
factory and its callbacks run in one linked executable.

After its ordinary PROG-10 fields, an annex has a boolean presence byte for the export
declaration. When present, it holds in order the public and `waits` booleans, the source
parameter count including parameters erased by lowering (u32), a capability-kind mask in
grant-tag order (u16) and the 32-byte PACK-15 signature digest. Integers here are
little-endian. Serve uses its startup parameter declaration. Replay and Publish use the
export declaration and carry no startup parameters. The annex decoder requires the source
parameter count to cover every lowered ABI input. The host checks the export digest against
the decoded member's ABI and annex. It requires a public, non-waiting declaration with a
zero capability mask for both roles. For Replay, it also requires zero source parameters
and checks the lowered result type for the toolchain runner's `ReplayEntry`.
A Publish export's compiler-generated PACK-15 adapter is a separate member in the recipe
closure. Its identity appends `$pack_export` to the exported member's name. Admission
includes the adapter in the Publish closure and verifies its call binds the declared member.
The adapter is never itself an export row.

The launch record ends with optional sizing evidence computed from the package's
`program.sizing` entry with the selected target and executable root. A presence byte of
one is followed by a length in unsigned LEB128 and the encoded Runner evidence. A zero
presence byte has no payload. The host includes this evidence in the reviewed plan and
checks it against the candidate's Describe during preparation. A declaration with
unresolved input can be reviewed and cannot be approved for launch.

Publication derives a Place's binding from its Serve root and checks that the registration
and schema use the same Store handle type and that the serving factory takes the entry's
grants and returns its result. The checked activation and its binding adapters are ordinary
body, annex and group objects in the recipe inventory. Exact-closure admission roots them
under Serve, verifies the identities derived from the Serve code and walks their dependencies.
Admission refuses a Program root recorded with a placement, a Place root recorded as Program,
and a Place binding whose identities or addresses differ from the checked members.
### Three Place starts

| | Place row in a pool | Place row in its own process | Place started by a Program |
|---|---|---|---|
| Who runs the activation | the pack host worker | the native entry, before it enters the named factory | Runner, in the calling task |
| Who holds the table | the pack host | the process's runtime | the task that started the Place |
| How Runner gets the activation | `installed_bindings` | `installed_bindings` | made in place, then adopted |
| Recipe binding check | at installation | at assembly (the row is `Place(binding)`) | none: there is no recipe row and the registration is linked code |
| Dormant, frozen captures, G8c slot | yes | no | no |
| Staged or draining generation | yes | no, a restart replaces it | no |

The first two columns are executor-blind: a Place package writes one start, its
factory, and its `main` keeps only describe and the store launches (`runner.store_place`).
The third column is for laws, crash fixtures, the platform shard host, `webrtc_sfu`
rooms and embedded apps, which start Places with no launcher. A Program-started Place
gets no host check: the check guards admitted bytes, and the registration here is the
Program's own linked code.

A Program may start Places internally with Runner's operate or
place_head_selected. Each start runs the Place's registration once, in the calling task, and
adopts the resulting table (PACK-17). The Place's head, publisher and serving
tasks call that table by its handle, and no task registers again.
If its Serve closure reaches a named serving factory, admission requires a
`Place(binding)` root. Each registered dispatch slot has one of the five PACK-15 adapter kinds. The emitting
and participating writer hooks move to the writer task with their captures. Admission
checks the five kinds in the registration table.
Native assembly and evaluator installation consume this projection of the verified release.

The host checks both version fields on admission and when restoring an assembly record.
It refuses an unsupported version as `Unsupported`. If a version check fails during
restoration, the host refuses to start and names the record. Redeploy from source onto
fresh host state.

**Serving image.** Assembly emits native code from the
closure of the `Serve` export alone: no group, body or value reached only from a `Replay`
export enters the executable, and the executable holds no replay factory, replay-only
symbol or replay directory commitment. The annexes hold the site
maps failures report, so a comment that moves lines changes R but no address. The optimized
native link stores coordinates for the site words its retained sections reference. Each
surviving site word keeps its original value. R does not cover the host's toolchain: one R
can assemble to different bytes under another toolchain, and the assembly record (below)
says which.

**Working directory.** A directory path in a recipe stays as given. A relative path is resolved
when the executable starts, against the launch's working directory, which is an input of the
launch and never of the recipe. An `InstalledDir` grant resolves against the installation
root instead ("Installed directories"). `hirsel run` and `hirsel build --manifest` launch in the
caller's working directory. The launcher starts every child of a seated group (describe,
preview, prepare, install, serving and Store control) in its Place directory
`STATE/places/<P>/<I>/`, and every child of a group with no Fleet seat in that group's
directory `STATE/groups/<leaf>`, except a describe or preview of such a group: it binds no grant
and holds no Store, so it runs in the launch's scratch and creates no group directory. A recipe that moves to another host therefore resolves its
relative paths against that host's Place or group directory.

<a id="group-directories"></a>

**Group directories.** No request names a path the launcher opens, creates or deletes. The
launcher opens `STATE/groups` once and derives each group's directory beneath it from the
group's name alone. The leaf keeps each of `a-z`, `0-9`, `-` and `_` and writes every other
byte as `=` followed by its two lowercase hex digits. This is injective, never `.` or `..`, never
holds a separator, and stays distinct on a case- or normalization-insensitive file system. A
name whose leaf exceeds 255 bytes is refused. The leaf is opened beneath that descriptor
without following any link (`openat2` with `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS` on Linux,
`O_NOFOLLOW_ANY` on Darwin), so a start or an admission over a link planted at a leaf is
refused. A child receives the opened directory as its working directory. A Place's seatless
install or serving start also receives it as its Store: it takes the Place's first `Dir`
grant, whatever path the recipe names there, as dev's store does ("The dev loop"). A dedicated
child inherits it as FD 13 named by `HIRSEL_STORE`; a Place without a `Dir` grant leaves it
unused, and a run that finds `HIRSEL_STORE` but is not a Place's serving or install start is
refused. A program that is not a Place has no Store and is handed none. A Place's serving or
install start with a seat takes none either, since its seat backs its Store. A packed child's directory reaches the pack
host as a right with `Order::Start`, and its Store as one more. A Place's local Store is therefore
always its group's directory: backup, Store control, adoption and `DeleteStore` all
reach it there, never through a recipe path.
A serving or other start makes a missing leaf; a Store-control start on a Directory Store does
not, and is refused.
An admission reads each Exec policy file beneath the opened leaf; a group with no leaf yet has
no policy file. A policy read this way has no installation root, so it refuses an installed
profile ([installed profiles](exec.md#installed-profiles)). Entry names beneath a leaf are bytes, so a child's file whose name is not UTF-8
is deleted like any other.
`DeleteStore(name)` removes the leaf and everything beneath it relative to the open
descriptors, unlinking a link rather than following it. An offline reader of a group's local
Store (the backup of a cold group) opens the same leaf the same way, by the
group's name, never by a path the catalog names. A name is never added again while its
deletion is owed, so no new group starts over data that is being deleted.
A group retired with `Keep` leaves its leaf, and the name is free at once. A group added again
under that name gets the same leaf: the name alone derives it, and there is no fresh leaf and
no refusal. Its first start at activation 0 finds the kept Store at `v` and is refused
`NotCurrent(Active(v))`, and the host takes `v` up as a genesis adoption (RUNNER-SPEC §14.5
"Genesis"). So the same image serves the kept data, a Store another image activated refuses
every start and lists the group failing with that cause, and a claimed Store answers
`PlaceDeposed`, which the new incarnation's start, presenting no claim, cannot adopt (RUNNER-SPEC
§14.6 "Own-claim recovery"). To start the name empty, retire it with
`--delete-store`, or remove the leaf, before adding it again.

**Place directories.** Every launch of a group that holds a Fleet seat carries
`place: Some((P, I))`, where `P` is the Place number and `I` its seat incarnation (the Order
generation that began the host's tenancy of `P`), both nonzero decimal integers with no leading
zero. The launch carries `seat: Some(_)` in every mode that opens the Store (serving, every
`InstallKind`, and Store control), and the launcher delivers seat rights to every mode that
carries a seat; a launch whose `P` or `I` is zero, with `place: Some(_)` and no `seat` in a
Store-opening mode, or with `recording: Some(_)` and `seat: Some(_)` is refused. A standalone
Bucket group carries `seat` and `place: None`, and keeps its group directory. The launcher opens
`STATE/places` once at start, derives `STATE/places/<P>/<I>/` from `(P, I)` without following a
link at either level, and hands it as the launch's working directory in every mode (dedicated,
packed and Store control). Opening `(P, I)` checks `STATE/places/<P>/`: any non-incarnation
entry or incarnation above `I` refuses the start; every entry numbered below `I` that no live
child of this launcher works in is removed relative to the open root (unlinking links without
following them), and any leaf a live child still works in is removed when that child's exit is
reaped. `DropPlace(P, I)` removes `STATE/places/<P>/<I>` by the same rule (refusing a live
leaf, a zero component, a link at `STATE/places/<P>` or an I/O failure with no answer), removes
`STATE/places/<P>` when empty, and answers `PlaceDropped(P, I)` only after the leaf is gone.
The host owes a drop as a row `(P, I)` of its `place_drops`, written in the transaction that
ends the leaf's use: the acceptance of a signed move that begins a new tenancy of `P` (a higher
`I`) owes the earlier `I`, and the completion of a seat erase, which also deletes the group's
assignment and `P`'s inverse row when they still name `P`, owes the seat's `I`. The host sends
`DropPlace(P, I)` after that commit and again at each launcher session while the row exists,
through its shared background scheduler, and deletes the row on `PlaceDropped(P, I)`. No launch
waits on a drop: a returning seat has a new `I`, so it starts in an empty leaf, and its start
reaps the earlier one if the drop has not.
At start on Linux, the launcher atomically publishes `STATE/runtime.json` (temporary file in
`STATE`, sync, rename) with `pid`, kernel `boot_id` (`/proc/sys/kernel/random/boot_id`),
`start_time_ticks` (field 22 of `/proc/<pid>/stat`), `endpoint` (absolute operator socket path)
and `canonical_root` (realpath of `STATE`). An existing stamp whose owner is live (matching
`pid`, `boot_id` and `start_time_ticks`) refuses the start (`STATE is owned by pid N`); an
old-format or invalid stamp is refused; a dead stamp (absent PID, different `boot_id` or
different ticks) is replaced. Nothing but the launcher removes entries under `STATE/places`
while its stamp names a live owner.

**Authority.** A host takes a recipe only when an authorised deploy request names its R. That
is a request on the host's operator socket ("The operator socket" below), whose directory
permission and peer-UID check are the boundary. A request that names a raw R is the caller's explicit statement that a checker it
trusts produced this whole R, its bindings and annexes included; a hash proves only that bytes
are intact, and never that they were checked. A caller with narrower authority, such as a
deployment service that only schedules deploys for others, never forwards a raw R. It either
selects a publication the host has recorded, by its R, or submits source, which the host
publishes itself with the normal checker, using the host's own compiler caches and package
images and the bounds below. Its caches may be a resident compiler's memory
([cli](cli.md#resident-compiler)); a publication is the same R whether a resident or a
one-shot compiler produced it. The operator approves the grant bindings for each deploy.
A recipe that grants `Foreign=D` is deployed only when the request passes `--grant Foreign=D`
itself, and the deploy's output shows, before any child runs,
the interface, target, selected archive digest and recipe of each such grant
([FFI-4](foreign.md#ffi-4-the-foreign-capability)). A recipe that grants `Exec=FILE NAME`
is deployed only when the request passes that grant itself. The host then loads the
policy from `FILE`, resolved against the place's working directory, and compares its digest
with the binding's before any child of the attempt runs. Preview, prepare and serving each
check the digest again, and refuse to start on a different one
([EXEC-1](exec.md#exec-1-an-exec-grant-confers-what-its-programs-can-do-and-hirsel-does-not-confine-them)).
One local principal that both publishes and deploys needs no
signature. A request from another machine would add publisher authentication at this point: a
signature over R by a key the host is configured to trust establishes who vouched for R, and
the operator still decides whether to deploy it.

**Admission.** Before the host keeps or uses anything a request sends, it checks the request in
this order and refuses with the first failure. Steps 1-3 come before the host answers with the
objects it lacks.

1. The request comes through the control socket and names R. The recipe fits the launcher's
   recipe byte limit, hashes to R, and decodes completely and canonically (PROG-10's
   rule for one encoding per value): every list in strictly ascending order with no repeat, no
   bytes left over, and the current recipe and normal-form versions. The closure must
   fit the launcher's object count limit. A failure is `Unsupported`, `Hash`, `Malformed`, or `Limit(which)`.
2. The host takes the collection lock and reserves every object the recipe lists that the code
   store already holds, so collection cannot remove it, and only then computes what it lacks.
3. It reserves staging space for the lacking objects' listed lengths against its host-wide
   staging limit, within the attempt's limits on total bytes, on memory for decoded
   objects, on members, slots and nesting, on outstanding objects and on elapsed time.
   A request over a limit, or one the host cannot reserve now, is
   `Limit(which)`.
4. The host answers with the hashes it lacks, in one round. Each received object is charged
   against its listed length and the attempt's limits while its bytes stream in, partial frames
   included. An object the host did not ask for, or one already received, is
   `Unsolicited(h)` and is not kept. An object whose bytes do not hash to its listed hash is
   `Hash(h)`.
5. Every group, body, annex and value of the closure decodes within the limits under PROG-10's
   encoding rules, each annex against its own body, before any of it is put into a map.
   A body in a different normal-form version is `Unsupported`. Republish from source.
   Invalid frames are `Malformed`. A launcher may keep a pass for a fully verified recipe
   in its private memory. A pass is keyed by R, the verifier in the launcher's immutable
   toolchain and the configured per-attempt limits in steps 1–4, including the timeout.
   Only the launcher that performed the checks
   can create or use the pass. Restart discards it. On a hit the attempt checks the actual
   length and typed digest of the recipe and each reserved or staged object under its own
   limits and deadline. Matching bytes satisfy this step's decoding checks. A miss runs
   the decoder.
6. The host walks the closure from each export's member separately through the groups'
   `External` bindings, and keeps which exports reach each object. The union of those walks,
   compared as typed sets of groups, bodies, the annex paired with each body, foreign leaves
   and foreign archives, equals the listed objects exactly (`Missing`, `Extra`), and the host
   verifies that union once: an object two exports reach is decoded, checked and admitted
   once. A pass may supply the verified per-export reachability and bindings for exactly
   its R. Each attempt still checks its grants, bindings to outside resources, approvals,
   quotas and backend support. Two exports with one name, an export whose member is in no
   listed group, and a `Serve` export other than exactly one `main` are `Conflict(identity)`.
   An `External` address that is no listed group's member is resolved to a foreign function by recomputing FFI-9's
   address from each foreign leaf: its archive-set digest from the leaf's table, and each
   function's address from its identity, header text and C symbol, the leaf's prefix followed
   by the function's name. An address that neither a group nor a leaf gives is `Missing`. A
   leaf, or a function of one, that no slot reaches is `Extra`. Each leaf's table has a row
   for the recipe's target (`Missing` otherwise), and the foreign archives part is exactly the
   set of the pins and lengths selected by those rows and by the `Foreign` bindings
   (`Missing`, `Extra`). Each body's computed constant slots name, through its member's
   `Value(h)` bindings, exactly the listed values: a value no slot binds is `Extra(h)`, a slot
   whose value is not listed is `Missing(h)`. Each value fits its constant's type and hashes,
   with that type's closure hash, to `h` (`Binding`). Admission binds each constant to its value
   here, so every body that leaves admission is lowered with its constants bound.
7. Every slot's identity equals the bound member's or builtin's identity, every `Internal`
   index is in range, each group's members form one strongly connected component, each
   export's member identity and closed signature match its listed ones, and the closure has
   one address per identity with every slot's signature
   equal to its target's (PROG-10), a foreign function's signature being the one its header
   text states (`Binding`, `Conflict(identity)`). Each export is checked against its role
   (`Binding` otherwise). For `Serve`: the `main` annex carries the checked
   parameter types in declaration order. Each `main` parameter is a 64-bit word in
   CoreIR and has exactly one grant binding at its ordinal. The binding's kind must
   match the parameter type. For `Foreign[D]` the binding must also name the same
   interface definition identity D. A mismatch is `Binding`. For `Replay`: the signature is
   exactly `fn() -> runner.ReplayEntry[G, H]` for the toolchain's `runner@1` (no parameter,
   no `waits`), the export has no grant binding, and a recipe with a foreign leaf has no
   `Replay` export (FFI-8). For `Publish`: the member is `pub`, not `waits`, takes no
   capability parameter, its parameter and result types have a PACK-15 adapter, and no grant
   binding names it. A grant binding always belongs to `main`. No two leaves have one prefix
   (`Conflict(identity)`, the second leaf's). Before anything is linked, each foreign archive
   passes FFI-3's format and symbol checks for the leaves that select it.
8. Every `Builtin(n)` and every engine-operation tag is one the recipe's backend implements at
   exactly that number (`Unsupported`).
9. Every decoded CoreIR body passes the CoreIR verifier within the attempt's decode budget;
   a failure is `Malformed`. In a body the verifier admits:

   - every pointer states what it points at and who owns it;
   - a place is used only at the type its row gives it;
   - every step of an address stays inside its slot, block or sequence storage;
   - an indirect call reaches only a function of the call's signature;
   - each owned block has one owner, and a carrier owns or borrows the block installed in it;
   - no pointer or view is used after what it came from is dropped, freed, grown, released,
     overwritten or out of scope;
   - a sequence's, columns' or map's elements past its length, and a map's removed entries,
     hold nothing that owns;
   - nothing writes storage that a view reaches;
   - no place is lent `mut` while another pointer the callee can reach still reaches it, in an
     argument or in a word of an argument's row.

   The verifier is the whole memory-safety boundary for raw CoreIR ("What an untrusted author
   submits"). A matching pass from step 5 establishes that the same verifier accepted each body
   with its constants bound. The attempt charges the lookup and digest checks and checks its
   own deadline before it succeeds. Native object and release-image emission verify every
   final CoreIR module before handing it to Cranelift or LLVM.

A refusal, a disconnect or a host restart
releases the attempt's reservations and discards its staging. Publication of outside source and
assembly run under the same kind of limits on time, memory and output. How an optimised build keeps its peak memory
bounded by its largest release partition is an implementation matter
([release compile memory](../implementation/release-memory.md)).

**Assembly records.** An **assembly record** is an immutable host record naming one realised
combination: R, its admitted length and the admitting envelope's `decoded_bytes`, the toolchain fingerprint, the link closure (the
native link inputs a Dedicated image was linked from; empty for a Packed module), the image
or module digest that assembly produced, and its mode: Dedicated, Dedicated recording, or
Packed (a Place module the pack host serves). Its name is the hash of those fields under CAC-1. It is the host's name and is in no launch metadata or `Describe`
(RUNNER-SPEC v2.42): an activation names a release identity, which several records can share
(one R under two toolchains, or two recipes that differ only in grants), and the host picks
among them by RUNNER-SPEC §14.3 "What serves". On every Store-opening launch (genesis on open,
wake, restart at `Current(v)`, cutover candidate, and Packed cold class install), the launcher
resolves the assembly record named by `Launch.assembly` and hands its `R` to the serving child
(`Serve.recipe` or `ClassInstall.recipe`); an assembly record with no `R` is refused at the
launch with no fallback. The **toolchain fingerprint** is a hash of the effective environment
of the assembly: the resolved target features, the compiler and backend, the runtime ABI and
runtime archive, the linker, every link input and the effective settings. A host's toolchain is
an immutable installation, so every file it loads is covered. Image bytes are kept once per
digest, and any number of records may name one digest: two recipes that differ only in
`n_place` give two records and one image, and one recipe assembled under two toolchains gives
two records and two images. Native objects keep their own key (body, annex and emission
environment) and the final link keeps its own (R and the toolchain fingerprint). The host
reuses a cached mapping from such a key to bytes only when it produced that mapping itself under
that exact key. Objects from any code store are verified content, never a cached mapping.

**Durable publication.** The host's code store, its image store and its records are written
with the barriers the store uses (`host.sync` and `host.sync_dir`), in this order, so that after
any crash every record the host has synced names only complete, synced objects. The driver's
build cache, where a power cut may turn a write into a miss, is never used for them.

1. Received objects go into the attempt's private staging directory, which no reader and no
   collection sees.
2. After admission, each new object is synced, renamed into the code store and the code store's
   directories are synced. An object already present is kept, never rewritten.
3. Assembly writes the executable in staging. The host syncs it, renames it into the image store
   by digest and syncs that directory, then writes, syncs and renames the assembly record and
   syncs its directory.
4. On a Fleet bucket host, the launcher runs `code_publish` with the seat credential to publish
   the recipe's missing closure objects and then the recipe object under `<prefix>code/objects/`
   with create-only PUTs before answering the assembly ([Fleet](fleet.md) FLT-6). A failure or
   deadline timeout ends the attempt as `CodeMissing` and writes no pending record.
5. The host writes, syncs and renames the attempt's **pending record**, naming the attempt and
   its assembly record, and syncs its directory. The reservations become the pending record's
   roots. Nothing after this point, preview included, runs before this sync.

Pin acquisition, reservation and deletion take one collection lock, so no object or image is
removed between a presence check and the pin that keeps it. Collection removes only what no
root reaches. The roots are the union of: the assembly record of each retained activation
(current and previous), each pending record, each recording pin, and each live reservation. No
older `releases` interval is a root: nothing re-runs a stored call, so no retained journal needs its
code (RUNNER-SPEC §7). An assembly record keeps its image, its recipe and the recipe's closure.
The host keeps a per-store index from activation version to the assembly record that serves it,
so the store's `releases` rows keep their format. A decided selection, a commit, an Installed
outcome (at the attempt's `v`), a genesis adoption, a no-record group's adoption (at the read's
activation) and a host-run install write it; a probe's
intent never does (RUNNER-SPEC §14.3 "What serves"), and a recording pin names the assembly record of
the run it records and is synced before `Pinned` is answered. A retained image carries its runtime. The host reads its recipe envelope to recover
launch settings and keep referenced objects. A retained digest whose image is missing gives `ImageGone`.

A group supplies a
[`host.recording.retention_days`](../launch-settings.md#host-recording-retention-days)
setting in `recording_policy` to enable capture at each serving start. Each admission
requests the recording runtime and refuses a recipe with a foreign leaf
([FFI-8](foreign.md#ffi-8-a-program-that-reaches-foreign-code-is-never-recorded-replayed-or-reused)).
The CLI checks the recipe before it sends anything. No path names a tape: the session carries
only the recording ID, and the launcher writes the start's tape to `recordings/<ID hex>.tape`
in the group's directory ("Group directories"), making `recordings` with mode `0700` beneath the
opened leaf when it is missing. A recorded start never carries a seat, so its working directory
is always that leaf.
The host assigns each serving process a recording ID and commits its pin before
launch. The pin names the assembly and carries the checked expiry.
`hirsel tape replay --state HOST_STATE --tape TAPE` resolves the recording ID through
the pin. It asks a running host with `ResolvePin` on `HOST_STATE/operator.sock`. When no host
listens there, it takes `HOST_STATE/launcher.lock` and then the catalog's `LOCK`, both without
waiting, and reads the pin with `libexec/hirsel/pin_reader` (`platform_main/read_pin`), which
replays the catalog journal read-only and prints `found <assembly hex>` or `gone`. A held lock or a
host that does not answer exits 75 "temporarily unavailable"; a reader error is an error, never
`Gone`. A `Gone` pin, or a pinned image no longer in the image store, reports
`ImageGone` and exits 1. Replay then refuses a recipe with a foreign leaf before reading any record of the tape
(FFI-8), and runs the verified image from the host image store. Replay takes the
arguments and launch metadata from the recording.

### Hot deploy with live TCP sockets

An admitted dedicated serving entry with the `Handover` grant can cooperate
with the launcher to move plain TCP connections and listeners. A recording
deploy (`--record`) uses the ordinary drain path, as does a deploy without
the grant. A targeted capture cannot race another deploy. The launcher
independently rejects recorded claimants. [NET-21](net.md#net-21-live-tcp-handover)
defines which descriptors and application state the entry may offer.

**Store-backed replacement (EscrowAcrossReap).** The catalog prepares the
migration while OLD serves. After recording Pending, it dispatches the
write-pause cutover to OLD and then requests export to escrow for NEW's
assembly. The prepared import belongs to OLD's open Store. The two commands
use separate channels, so the socket decision cannot establish whether the
Store installed NEW. The launcher checks the target image versions before
asking OLD to quiesce. An export refusal leaves the normal Store cutover
and drain in charge.

The catalog waits for OLD's actual exit before launching a claimant.
A cleanup failure preserves the broker decision and triggers forced cleanup.
The catalog uses the install answer when available. If reap wins the race,
an ordinary recovery probe reads the Store under its `LOCK`. Only a verified
open can claim the held batch. When NEW finds OLD still current, the host
reopens OLD at a fresh generation with the same escrow ID. After a durable
install of NEW, a rejected claim can retry the Store-selected image once.
Socket failure cannot undo an installed migration or authorize OLD to open
an incompatible Store. A consumed or expired batch cannot be retried.
The host sends `HostStoreAccepted` and selects Front only after the broker
confirms activation for that child, escrow ID and socket count.

**Stateless replacement (WarmOverlap).** An explicitly stateless owner can
use `platform.replace_stateless` and `platform.overlap_event` for two
dedicated Process launches. A missing Store ID alone does not identify a
stateless group. Catalog hot deploys use the Store protocol above. The
owner starts NEW as a claimant and waits for its start before requesting
overlap. A pre-commit refusal leaves OLD in charge. Only an activated
successor can be selected. The launcher bounds OLD's lifetime after the
fence even if the owner stops reading events.

The launcher resolves these positive settings at host start. The
[operator reference](../operator-settings.md#host-handover-max-sockets)
lists their ranges.

| Setting | Default | Scope |
| --- | ---: | --- |
| `host.handover.max_sockets` | 4096 | Connections and listeners per offer |
| `host.handover.max_socket_state_bytes` | 65536 | Application bytes per item |
| `host.handover.max_total_state_bytes` | 16777216 | Application bytes per offer |
| `host.handover.fence_timeout_ms` | 500 | Time before forced reap |
| `host.handover.old_exit_timeout_ms` | 2000 | Grace after warm activation before termination and forced reap |
| `host.handover.escrow_ttl_ms` | 30000 | Lifetime of an unclaimed batch after reap |

### Targeted capture

An operator may record one serving start of an ordinarily served Place. The Runner
selects the group's current incarnation, generation, activation and ordinary assembly.
Reconciliation, another capture, an admission, a deploy or a backup in progress
returns `Error(Busy)`. A cold or retiring group, an already recorded group, or a
selection that has since changed returns `Error(Conflict)`. The host applies the
group's author policy, grant approvals and recording admission rules before draining
the selected ordinary child. A refusal leaves that child serving.

The recording assembly must come from the same admitted recipe as the ordinary
assembly. The launcher verifies both assemblies and the recording image. The Runner
rechecks the selection before handing off the Store and listener to a fresh generation.
It pins the recording assembly for that generation before launch. The catalog keeps
the ordinary assembly installed at the same activation. The recording id
belongs only to that start. No group recording setting changes.

A deploy racing capture either owns the group first or receives `Busy` until capture
releases it. At the end of the requested monotonic duration from Ready, the Runner
drains the recorded generation and starts the ordinary assembly in a fresh generation.
The Place sends `PlaceDrained` on its lifecycle stream after the serving and head tasks
have joined. The host requires this acknowledgment and a successful exit from the
matching incarnation and generation before completing the handoff. Recovery after
a crash retires any surviving capture child before resuming ordinary service. It never
reissues the recording start or rolls back a later deployment. Once the ordinary generation
reclaims the slot, the pin lives for the host’s configured publication grace period. A lost or truncated tape
cannot complete the request. A successful exchange returns the sealed tape under
[Recording credentials](../recording.md#credentials).

**Replay of a historical query.** Run one registered query using
`hirsel replay SOURCE --at SELECTOR [--release R | --candidate DIR] [--entry NAME] -- QUERY ARGS`.
The witness is the immutable Timeline cut of a standalone stamped backup, not a Store
projected from a recording. `SELECTOR` is `latest`, `version:BRANCH,V`, `at:BRANCH,MS`,
or `boundary:TOKEN`. An unstamped source, or a selector without a retained cut, is
refused. Bucket URLs are refused as `ReplayBucketUnsupported`; Bucket replay awaits
S&R S0′.

By default replay uses the recipe recorded for the selected boundary. If the backup carries
none (as with a plain Directory backup), supply `--release R` or `--candidate DIR`.
A retained recipe is read from the local code store (`--code-store DIR` selects it). As
with a deploy naming R, use only a code store populated by a checker you trust. A
candidate builds its recipe locally without running it.
Admission and offline assembly select the named `Replay` export or the sole such export;
ambiguity and absence are refusals. Its private typed adapter links without the serving
entry. No serving `main`, writer, migration, or serving grant is used.

The zero-argument factory supplies the schema and registration. The wrapper binds the
schema in `Open` against the selected catalog, builds the registry, and answers `QUERY`
by its full definition path. `ARGS` is one strict typed JSON value; the answer is typed
JSON followed by LF. Unregistered queries, queries that need a `Caller`, invalid
arguments, schema mismatches and query stops are refusals. `hirsel tape replay` instead
replays a recorded start; a tape supplies calls, not Store state. Rerunning a call that
writes would require a writable Preview child of a cut and is not part of this command.

When the host starts, before any collection, it reconciles every attempt. Staging with no
pending record is removed. A pending record that no surviving child or held answer can decide
is **Undecided**: a durable state that keeps both OLD's and NEW's roots, under which no install
command, ordinary wake, second deploy or retirement may change the group's roots. The host
decides it only by what the store reports under its `LOCK`, through a recovery probe. The probe is a
serving launch with no predecessor at a fresh generation. Its pair is saved in the
pending record as probe intent, never as the group's current pair, and a refused probe's
cause compares the store's activation with that intent, never with the group's pair: a probe of
NEW at 10 refused at 3 says it requested 10 and found 3 (RUNNER-SPEC §14.5 "Genesis"). Every
probe also names the attempt's activation `v` as its witness version. The first probe opens NEW's
assembly at `v`. An open of NEW at `v` that reports `releases[v].prepared`
equal to the attempt's prepared digest proves the install (RUNNER-SPEC §14.3; an open at `v`
with another `prepared` proves this attempt did not install): the host
makes NEW the current assembly and activation, keeps OLD's as retained, and records the
deploy `Installed`, in one durable transaction, and the probe goes on serving. A probe
refused `NotCurrent` reports one capture of the store, read before it exits and without
application handles: its store ID, activation, identity digest, on objects@1 its holder pair, and
`releases[v]` (RUNNER-SPEC §14.3 "The probe's read"). On objects@1 the capture is a follower
read; on log@1 the probe keeps the store's `LOCK` after the refused comparison and reads its
own recovered state. Row `v` decides the attempt even when another install has since moved the
store past `v`: the attempt's digest is `Installed`; another `prepared` is failed (`not
installed after recovery`), and so is no row on log@1, or on objects@1 no row under another
pair than the one OLD recorded with its import. On objects@1 no row under OLD's pair proves
nothing yet: OLD's delayed write can still land, so the next probe opens OLD's assembly at
OLD's activation, and that open, or its read, decides. The outcome never chooses what serves.
An Installed outcome also records NEW's assembly for `v` in the
activation index, whatever activation the read reports. In the same transaction the host
selects the store's current activation with a record whose identity digest is the read's
(RUNNER-SPEC v2.42), so a group never returns to `v` from a later activation. Two records can
share an identity (the same code under two backends, or a recipe that changed only grants), so
when both OLD and NEW match, the attempt's decided outcome picks: Installed serves NEW, failed
serves OLD. A probe that opens always serves the record it opened. When neither matches,
nothing is selected, the group's row keeps a durable no-record mark (the attempt, the read's
activation, its identity digest and allowance), and
the group is failing with the cause `No recovery candidate matches the store at activation a`,
followed by that identity digest (or "does not decode") and allowance, and the names, identity
digests and allowances of the candidates below. The mark, not the start that last failed, carries the
cause: `Status` formats it from the mark and appends the last start's own refusal or exit
status, so retries refused at the stale activation, retries that end before they report, and
a host restart keep it (RUNNER-SPEC §14.5 "Failing and backoff"). Each retry of a marked group, once refused, reads the
store as the probe does, without the witness row; when the read's identity digest is that of
the attempt's OLD or NEW that the group still keeps (both: by the outcome, as above), one
transaction makes that record current at the read's activation and writes it into the activation index there, and the
group relaunches at once (RUNNER-SPEC §14.3 "Leaving no record"). Adoption turns the mark
`Adopted`, which clears the previous cause. If the relaunch, or any later start before an open,
is refused and its read matches no candidate (another install moved the store again), the mark
is `Unmatched` again with a new cause at the activation that read found, and `Status` shows it.
A relaunch that dies before it reports leaves the mark `Adopted` and contributes only its own
exit status. The first accepted `PlaceOpened` clears the mark in either state. The deploy's outcome and its
index entry are not changed, and while nothing matches the selection is left alone. Roots follow RUNNER-SPEC §14.3 "Roots". Any other
answer (`Held`, a missing image, a failed read, an I/O failure) decides nothing: both roots stay, and the probe is retried under the
ordinary backoff. Neither a timer nor a retry count decides a root.
The platform host records the attempt as `Preparing` before its describe, preview and
prepare children and OLD's export. A `Preparing` row proves no cutover was sent, so after a host
loss it is aborted: OLD, if it still runs, is sent `HostAbort`, and the failure is recorded on
OLD's answer or end, never before (RUNNER-SPEC §14.3 "Preparing"). A drift retry records
the original attempt as well as the retry. Its abort releases either pause owner, including
when the host restarted before OLD took the retry export. An open that proves NEW's
install must also report the release that the preview reported for NEW, the release row's
`prepared` digest, and the store ID
recorded for the group. The first accepted `PlaceOpened` binds the group incarnation to
its store ID in the catalog before the host lets the runner serve. A first open at genesis
also records the activation the runner installed, replacing the empty-store selection 0.
Later serving starts, including probes and candidates, reopen
the selected store under its lock and check that ID before activating or serving. If the
registered directory is empty because its mount is missing, the fresh store has a different
ID. The launcher logs both IDs and the place refuses to serve. Restoring the original store
allows the group to start again.
The platform host's catalog keeps the attempt's pending row from before the candidate's start
to the cutover's decision, with the exact cutover command it sent; a new session sends that
command again and the launcher answers it from what it kept, so a host lost at any point in
the cutover installs NEW at most once (RUNNER-SPEC §14.3 "Across sessions").

**Hot deploy.** `hirsel deploy R --code-store DIR` admits R, fetches what is missing, assembles
with the host's installed toolchain for the recipe's backend and target, and publishes the
assembly record and the pending record, in that order. All of this happens before the preview
and before the old place exports, outside the write pause. A refusal or assembly failure stops
the deploy before anything is touched. Before the preview the host holds the old place up: it
wakes a cold place first, sends the old head `HostHold`, and relaunches the old place on a clean
end until the hold is granted; the hold lasts until the cutover or the attempt's abort, and a
drift retry takes it over under its own attempt
(RUNNER-SPEC §14.3 "Preparing", §14.4). The preview, the prepare child and the cutover all use
the attempt's one assembly record: the preview runs that record's image with the recipe's
`n_place` and grant bindings; the prepare child is given that image's digest; and before the
host accepts the import it checks that the prepared target's `Describe` and release record are
the ones the preview reported for that record. For a prepared row build, OLD releases the write pause on drift. The host counts the
restart against `evolve.rounds` and exports while OLD serves. For other plans OLD's first
drift is retried once and keeps the record: the deploy row returns to `Preparing` at a fresh attempt, OLD exports again under its
original [`host.operator.cutover_pause_ms`](../launch-settings.md#host-operator-cutover-pause-ms), the prepare child and import run again with the preview's `Describe` and
release, and once the discarded candidate has ended the new one starts at a new generation; that cutover keeps the original pause
deadline. A drift of the retried attempt fails the deploy (`drift`). The row records that the
retry is spent, so a host restarted after it re-sends the retry's cutover unchanged. The write pause keeps hot deploy's own checks (attempt and prepared
digest, store identity, version and activation, capacity, and the deadline), and no fetch,
assembly or closure walk runs inside it. The deploy reports the fetch time, the assembly time
and the write pause as three separate figures. The write pause starts with the first cutover
request. If OLD held a write during the pause, the host finishes the report when NEW's wire
writer confirms that it flushed the first durable write outcome. Otherwise the pause ends at
NEW's Ready. If NEW exits or retires without flushing a durable write outcome, its Ready ends
the pause. The host can serve another deploy while a report waits for this notice, and the
report wait has no deadline. A recorded digest is recovered from its retained bytes and never
by assembling again.

Laws: `grant_binding_order`, where a launch that reports which directory each `Dir` parameter
received gives the given paths, and exchanging them exchanges the reports; `assemble_is_build`,
where `hirsel build` and `publish` followed by `build --recipe` give byte-identical executables
on one toolchain, as agreement only; `assembly_environment`, where a change of runtime archive
or of a builtin's semantics number under one R gives another fingerprint and never a cached
image; `admit_refuses` covers each refusal above, and nothing is assembled until all checks
pass; `shared_digest`, where two recipes sharing one digest and one recipe with two digests
each keep their own record, bytes and allowance through a host restart and a collection;
`site_only_change`, where a moved comment keeps every address, changes R, and the failure sites
reported move with it. The deferred PACK-17 law `serving_image_has_no_replay_code` checks that the serving executable's symbols
and data hold no object reached only from a `Replay` export and its dormant Places hold no
per-Place replay state (PACK-17); `replay_export_roles`, where a `Replay` export with a
parameter, a `waits` factory, a recipe with a foreign leaf and a `Replay` export, and two
exports with one name are each refused, a `place`-bit program with no `Replay` export builds,
a zero-parameter `main` listed as `Replay` is refused as a role mismatch, and a `Publish`
export with a capability parameter or a grant binding is refused;
The oracle of each is the hand-derived
outcome stated here.

Version note (2026-11-21, deploy trust): the recipe lists grant bindings by parameter instead of
sorted grant strings, and object lengths; admission is bounded before the host asks for
objects; a raw R is the caller's attestation; assembly records replace one record per digest;
and host stores follow the publication order above. Pre-1.0, no recipe had been published, so
nothing migrates.

## Content-addressed publications

**CAC-1. Closure bundle.** A package archive, a code publication export and a retained
incident export use one envelope. Its fields, in order, are the eight ASCII bytes
`HIRSCLOS`, version byte 1, the typed root, a nonzero entry count, and that many
entries. A typed key is one kind byte followed by the 32 digest bytes. An entry is
its typed key, its payload length in bytes and its payload. Counts and lengths are
minimal unsigned LEB128 for u64. Entries are in strictly increasing byte order of
typed key. The root occurs exactly once. The last payload ends at end of input.

| Kind byte | Payload and digest |
|---|---|
| 0 body, 1 annex, 2 group, 3 recipe, 4 foreign archive, 5 value | The canonical object bytes and digest of that kind under [release admission](#release-recipe-and-host-assembly). The recipe key is R. |
| 6 library | One Zstandard frame under [Packages §7](packages.md#7-package-archives-fetching-and-the-store). The key is P over the expanded C under [Packages §1](packages.md#1-canonical-library-content). |
| 7 incident | The assembly-record digest followed by the tape digest, each 32 bytes. Hash the concatenation as one part under `hirsel.retained-incident.v1` with PROG-10 framing. |
| 8 assembly record | The assembly record's four digests in order (R, toolchain fingerprint, image digest, resolved native link closure), then R's admitted length and the admitting envelope's nonzero `decoded_bytes` as little-endian u64s, then a byte (0 ordinary, 1 recording, 2 packed): 145 bytes. Hash the payload as one part under `hirsel.assembly-record.v6`. A host re-reads R and re-admits packed releases within those recorded bounds; a record of any other length or with zero `decoded_bytes` is refused. |
| 9 recording image, 10 tape | The exact file bytes, keyed by ordinary SHA-256 within each kind. The tape has the [recording format](../recording.md#format). |
| 11 package lock | The exact `hirsel.lock` bytes, keyed by ordinary SHA-256. Its closure is one library entry for each published root the lock pins ([Packages §7](packages.md#7-package-archives-fetching-and-the-store)). |
| 12 docs | The head library's publisher documents, uncompressed, keyed by the docs digest ([Packages §7](packages.md#7-package-archives-fetching-and-the-store)). At most one, only in a library bundle, never a root and never reached from one. |

Only library, recipe, incident and package lock are bundle roots. An unsupported envelope version,
kind or root kind refuses as `Unsupported`. The recipient checks the expected root
kind and digest supplied by its caller. Re-encoding a library frame preserves P.
The envelope carries no invocation grant, publisher credentials or Store hold.

**CAC-2. One verifier.** Every bundle consumer runs the same exact-closure verifier.
It checks lengths against the receiving operation's byte, count and decode limits
before allocation and during expansion. A limit gives an explicit resource refusal.
It verifies each typed digest and canonical payload and derives the required set
from the root. Each member comes from the bundle even on a warm host. Missing, extra,
duplicate, out-of-order, malformed or wrong-kind entries refuse before admission.

- For a library, follow every exact and floor binding at its tested P. Check the child's
  identity and exclude toolchain bindings. Registry admission also checks floor history
  and the compiler interface under [Registry §2](registry.md#2-compiler-admission).
  The resolved lock, including any floor substitution, follows [Packages §8](packages.md#8-hirsellock).
- For a recipe, use the per-export typed reachability and binding checks of release
  admission, including paired annexes, bound values and the selected foreign artifacts.
  Compare the union with the recipe inventory and bundle entries. A recursive group's
  internal links belong to that group. One entry suffices for an object shared by exports.
- An incident reaches its assembly record and tape. The record reaches its recipe and
  recording image. The fingerprint identifies the assembly environment. The recording
  pin for the affected start binds the tape's recording ID to this assembly at capture.
  Exact incident replay checks the tape's recorded image and build digests under CAC-5.

Pack writes a library bundle from canonical objects. Archive, URL and Git admission use
the same reader and verifier. Recreate an unsupported archive from its source objects.
The confined registry worker supplies its explicit inventory of expanded library objects
to CAC-2. A retained recipe is admitted directly from its bundle. Local recipe
admission and the launcher's missing-object exchange supply the
typed recipe inventory to CAC-2. A cache can supply bytes for a listed object. The
verifier never discovers unlisted members through the cache.

### Store holds

**CAC-3. Authority over copies.** The registry controls distribution of its public copies
under [Registry §4](registry.md#4-bucket-commit-and-recovery). The package cache owns its
verified entries and can evict them. A Store owns the closure it explicitly agrees to
hold. A registry takedown denies fresh distribution even if another Store holds the same
bytes. Cache eviction, registry status and release of a hold each affect only their own
authority. Import into a different Store requires its own admission and acknowledgement.
Scoped Git acquisition uses [GIT-1](packages.md#git-sources) independently of registry availability.

**CAC-4. Durable hold.** The Store retain receiver runs CAC-2 against the owner-authorized typed root.
It calls the Store with one in-process argument containing the admitted root and its
canonical entries in typed-key order. The Store requires write authority. On success the Store returns a reference identifying this hold in
this Store. It acknowledges only after the closure and its hold survive recovery.
Every admission refusal precedes acknowledgement. Until the owner explicitly releases
the hold, collection preserves every member through recovery and loss of the source,
launcher roots or local caches. Export under a live hold produces a self-contained CAC-1
bundle. An authorized resolution racing release either acquires the entire closure for
that operation or answers `RevisionUnknown` before dispatch. After release commits,
every new resolution of that reference answers `RevisionUnknown`, including after
recovery or a new hold on the same root. Releasing one hold preserves every other hold.
In a Directory Store the durable MANIFEST decides the hold and its charge together.
A cut before that decision leaves both absent. A cut after it preserves both even
when the reply is lost.

The Store reports held bytes per reference as the sum of the canonical object lengths
reachable from it, once per typed key (expanded C for a library). Two holds can report
the same bytes. The Store charges shared objects once as ordinary Store data and
charges each hold's rows. A closure may span multiple ordinary Store value rows.
If the ordinary Store data budget cannot fund a hold, the Store refuses the hold
before acknowledgement. The operator sets retention duration, payer, caps and
availability terms outside Hirsel.

### Restore and invoke

**CAC-5. Restore, invoke and replay.** A supported host can restore a retained R
under ordinary release admission. Only a publisher authorized by the owner for that
publication may bind its checked file-derived exports. The caller needs separate owner
authorization for the selected export under [Exports](#release-recipe-and-host-assembly). Discovery
may return a name. Dispatch resolves the live hold and the exact (R, name, Publish)
row, including member identity, address and closed signature, before calling through
its compiler-checked [PACK-15 adapter](packing.md#pack-15-the-typed-export-adapter).
The selected member runs on typed arguments without activating the release's main.
The host refuses a private sibling before dispatch even with its correct address and
a signature equal to the export's. It also refuses a Serve or Replay row presented as Publish. Importing bytes confers no publisher or invocation authority.
The compiler worker takes the acquired CAC-1 recipe bundle and exact export
selection as its only program inputs. The receiving host admits its local compiler's
native module under [PACK-1](packing.md#pack-1-trust).

### Retained incident replay

Store retain currently refuses kind-7 incident roots. Incident retention and import
require CAC-2 admission for the recording assembly, image and tape.

Incident retention uses a complete Run tape from an explicitly recorded start
while its launcher pin resolves. The tape's recording ID selects the assembly.
The recorded launch digest must match the assembly's recording image. The Store
acknowledges the kind-7 incident root and its closure under CAC-4. Kind 10 is the
tape member. The hold preserves all replay inputs independently of the launcher pin.
The bundle includes the full tape and carries the same [credential handling
requirements](../recording.md#credentials).

The receiving owner verifies the whole bundle and approves the exact assembly
under the receiving host's native trust before importing it. The owner authorizes
the image again at replay. The host matches the tape's recorded launch digest
against the verified image before starting the image's tape reader. The reader
refuses a different build digest or an unsupported tape layout. It supplies the
recorded inputs and checks the outcome under [Recording](../recording.md).
An entry's reply-recovery choice creates no incident and captures no tape.

## Preview launch

*(Note: `hirsel build --manifest` and `hirsel manifest show` are built; the standalone `hirsel preview`<!-- doc-ref: planned --> and `hirsel confirm`<!-- doc-ref: planned --> CLI verbs below remain unbuilt.)*

`hirsel preview --exe NEW NEW.manifest OLD.manifest`<!-- doc-ref: planned --> compares two releases
without a store, a listener or a write grant. It refuses with exit 2 when NEW's
launch digest differs from NEW.manifest's, or either is unavailable. It then
runs NEW as a child in preview mode, with the same deadline, kill and reap as
describe. The child's arguments are the private prefix `--hirsel-preview`<!-- doc-ref: external --> and
`--hirsel-n-place=<bytes>`<!-- doc-ref: external -->. It reads OLD's `List[Exported]` on stdin, bounded
by the allowance. It runs `place` under `n_place` and answers each old entry,
in OLD's order, with the session's own answer to a Hello `Want`, `answer_want`
(RUNNER-SPEC §12.2). It writes one `Preview{describe: Describe, release: Bytes,
answers: List[Entry]}` and exits 0. Its errors are describe's, with the same
exit 2. With an empty old list it is how `hirsel build --manifest` reads a
release.

The CLI prints, per old entry, `unchanged` (`Ready`), `resolvable` (`Resolve`)
or `gone` (`Gone`); then each NEW entry whose key is in no old entry as `new`;
then the grant strings added and removed, and any change of target, root limit
or `n_place`. It gates nothing: it exits 0 whatever the differences are. It
compares entries, not schemas: `hirsel check --against REV|live[:GROUP]` plans
NEW's schema against a Store written at a revision or the served group's live
Store ([Checking packages](cli.md#checking-packages)).

`hirsel confirm MANIFEST ADDR`<!-- doc-ref: planned --> reads `GET /hirsel/status` at ADDR under an
absolute deadline, 10 seconds by default (`--confirm-timeout`<!-- doc-ref: planned -->), and prints
`confirmed`, `not ready: <phase>` (a 503), `not listening`, `different:
<fields>` or `unknown` (an empty digest on either side, with the other fields
equal). It exits 0 only for `confirmed` (RUNNER-SPEC §12.2).

Laws: `preview_is_placed` (RUNNER-SPEC L31) checks the preview's answers against
a live session's `Placed` answers for the same list; `manifest_exact` (L35)
checks the grants, the root limit and `release`; `confirm_identity` (L32);
`place_run_bounded` also covers the preview child, which observes no store or
listener.

## Dry run and dev loop

*(See RUNNER-SPEC v2.45 and STORE-SPEC v2.57.)*

`hirsel store rehearse DIR --release NEW` opens a private copy-on-write image of the place's offline store at DIR, runs NEW's `schema` in mode `Migrate` against it, and prints the release's evolution plan (STORE-SPEC §1.2 "The evolution plan"): the sizes the Store planner derives for the place's root limit with any `Shortage`, each value schema it appends with the rows that stay in their stored schemas, each table and index the declaration adds, drops or renames, each backfill with its row count, an `incarnation` line for each table it rewrites under a new id, which says the rewrite breaks provenance (STORE-SPEC §1.2 "Evolving rows"), a `refuse` line for each refusal with its code, collection, field path, stored schema number, row count and remedy, and last whether the previous release still opens the store after activation. It commits nothing to DIR and exits nonzero when the activation would fail. `hirsel dev` (below) activates each edit through the ordinary install and reopen. Neither verb has a mode the serving path lacks: both run the ordinary place open (RUNNER-SPEC §6). Each backfill line names why the index rebuilds (`new index`, or the inputs whose revision changed). A store another process holds exits 75. `hirsel store verify DIR --release EXE` and `hirsel store repair DIR --release EXE` start the release the same way, verify on a copy and repair on DIR itself; `hirsel store snapshot [DIR] --release EXE -o FILE` and `hirsel store rehearse --snapshot FILE --release EXE` start it the same way for a catalog snapshot (a served group's is `hirsel store snapshot --state S --group G -o FILE` over the operator socket, operator Ask 22, and starts no release) (STORE-SPEC §1.2 "The catalog snapshot (SE-R2)"): the release writes the snapshot of a copy of DIR, or with no DIR declares its `schema` on an empty Memory store and writes that store's, after the header `hirsel store snapshot`; and it plans against a snapshot the driver puts in an empty directory as `catalog.snapshot`, printing the dry run's report without the `store sizes` line. Launch word 20 says which (0 serves, 1 dry-run, 2 store verify, 3 store repair, 4 store snapshot, 5 release snapshot, 6 snapshot dry-run; any other value is refused), and [STORE-SPEC §15.6](../../core/programs/store/STORE-SPEC.md) has what verify and repair do. A store holds no recorded calls (RUNNER-SPEC §7), so no verify, `Status` or report claims replay availability for one. There is no tape check: re-running a served call is a replay of a recorded serving start (`hirsel tape replay`, [RUNNER-SPEC §7](../../core/programs/runner/RUNNER-SPEC.md#7-recording-r5)), and launch word 27 is unused.

Backfill counts give the source rows read and the rows emitted into the
preview image. A unique backfill reports the first duplicate by encoded
index key, then the first two encoded primary keys for that key, in an SE301
`refuse` line. The plan keeps the first row in its scratch index so it can check
later declarations. Any refusal makes the rehearsal exit nonzero.

Dry run takes the Store's lock while it captures the private image. It
refuses a store held by another process. The candidate uses the root limit
embedded in the executable and the same Store sizing overrides it would use
when serving. Arguments after `--` go to the candidate.

### The dev loop

`hirsel dev` keeps one Place serving while the developer edits its sources. Dev owns the
public listener and the Store directory it opened for the session. A compatible edit of a packed
Place stages its checked module in the running executor and activates it at that Place's Store
writer. A dedicated Place uses ordinary install and reopen ("Place activation"). The Store
persists across dev sessions.

Dev holds the public listener while it rebuilds and replays each client's Hello and
Subscribe after the next Place serves. An upgraded Runner connection wakes when either
socket has a frame or closes, when the active release changes, and when the proxy shuts
down. It forwards ready frames in both directions. Each public listener admits up to 64 concurrent
connections. It closes excess sockets and admits new connections as workers finish. A workspace
can declare TS/ESM and Swift outputs for each serving Place in its package manifest.

| Form | Does |
|---|---|
| `hirsel dev [SERVER] [--member NAME] [--port PORT] [--link] [--store DIR] [--fresh] [--set place.n_place=BYTES] [--json]` | Runs the loop. |
| `hirsel dev wait [SERVER] [--json]` | Waits for the selected edit to settle. |
| `hirsel status [SERVER] --context dev [--json]` | Reads the current session. |
| `hirsel dev stop [SERVER]` | Stops the loop for the package. |

`SERVER` is a package directory with a server entry and defaults to the current directory.
The loop also accepts `--set build.root_limit=BYTES` and the build options `--grant`, `--dir`, `--backend`,
`--libraries`, `--runtime`, `--source-core` and `--source-std`, and passes arguments after `--`
to the place. [`--set host.compiler.retired_code_bytes=BYTES`](../launch-settings.md#host-compiler-retired-code-bytes)
sets the pack host's retirement budget. With `program: Some(Program(…))`, dev uses the usual build rules for
[`Program.grants`](hcfg.md#program) and command-line grants. Otherwise dev puts the
store's `--dir` first, followed by the user's `--dir` and `--grant`, and adds `Clock`,
`Random`, `Tasks`, `Process` and `Stderr`. It also adds `Net=Listen 127.0.0.1/32 0-65535`
unless the user gives a `Net` grant. See [`build.root_limit`](../launch-settings.md#build-root-limit)
for the dev profile's root allowance.

| Option | Meaning | Default |
|---|---|---|
| `--store DIR` | use this existing or new store directory; dev never deletes it | the current dev-owned generation |
| `--fresh` | start a new dev-owned store generation; refused with `--store` | off |
| `--json` | one v2 [`StreamRecord`](cli.md#machine-output) per line on stdout, and nothing else there | off |

At a workspace root, [`Workspace.dev`](hcfg.md#workspace-dev) declares
which members to serve.

Dev starts every declared member. Repeat `--member NAME` to select a subset.
Each selected peer must also be in the subset. A serving member with a valid Place key
is reachable on its public listener at `/place/<key>/hirsel`. Dev edges also route
`/place/<key>/` to selected Places unless the edge declares a route at that prefix.
A more specific edge route takes precedence.

**Addresses.** Dev binds to `127.0.0.1`. Every listener defaults to port 0,
so the OS assigns ports and sessions from different checkouts can run side by side.
Pass `--port PORT` to choose one selected Place's public port. Dev refuses an occupied
port and derives its public origin from the bound address. The inherited listener behind
the public proxy, the `--link` relay and each dev edge remain OS-assigned.
Dev binds every selected member's listeners before it starts any member, and an
address stays the same for the life of the `hirsel dev` process, across rebuilds and
restarts. A member adopts the inherited listener by listening on port 0, under a listen
grant that permits port 0. Dev reports each address in three places:

- **stdout.** When a Place first serves, dev prints one line per client-facing service:

  ```stdout
  hirsel dev listen service=SERVICE address=127.0.0.1:PORT place=NAME
  ```

  `SERVICE` is `public`, or `link` under `--link`. `NAME` is the dev member key, or the
  package directory's name outside a workspace, and runs to the end of the line. With `--json` the
  same facts arrive as one `address` record per service, with payload
  `{"service":SERVICE,"address":ADDRESS}`.
- **Dev state.** `SERVER/.hirsel-dev/addresses.json` holds
  `{"place":NAME,"public":ADDRESS,"link":ADDRESS|null,"edges":{EDGE:ADDRESS},"session":ID,"pid":PID}` from the moment
  the listeners are bound. Dev removes it when the session ends. A file whose `session` does
  not match the live session's is left over from a session that did not end cleanly.
- **Status.** The live session's `hirsel status SERVER --context dev` reply carries the same
  `addresses` object.

**Edges.** A [dev edge](hcfg.md#dev-edges) is a further client-facing listener, bound like
the others before any member starts. It sends each request to the backend of the member its
longest matching route names, exactly as that member's own public listener would: the same
hold while the member rebuilds or restarts, the same session replay for a Runner Place, and
bodies, streamed responses and WebSocket upgrades passed through. It keeps the browser's
`Origin` and `Host` headers. A request to a plain member that is not a WebSocket upgrade
ends its connection, so the browser's next request is routed again. Dev reports each edge:

- **stdout.** Once bound, one line per edge:

  ```stdout
  hirsel dev listen service=edge address=127.0.0.1:PORT edge=NAME
  ```

  With `--json`, an `address` record whose subject carries `"edge":NAME` in place of
  `place`, with payload `{"service":"edge","address":ADDRESS}`.
- **Dev state and status.** The `addresses` object of every member an edge routes to
  carries `"edges":{NAME:ADDRESS}`. A member with no edge has `"edges":{}`.

A `Peer(NAME)` argument supplies the named member's or edge's public socket address, and
`Origin(NAME)` supplies `http://` followed by that address. A member may name itself.
Program arguments after `--` require one selected Place and follow its member arguments.
Among them, an argument that is exactly `{listen}` becomes the Place's own public address
and one that is exactly `{origin}` becomes `http://` followed by it, so
`hirsel dev -- --origin {origin}` admits the page dev serves. A member runs in its
package directory unless `workdir` names another directory relative to the workspace root.
Explicit `--link` and `--store` apply to a single selected Place.

Each member has its own compiler and watcher. Dev builds a Place module for its pack host
or an executable for a dedicated process. A plain member is ready when its process starts and is still
running. It receives the inherited listener and program arguments. The public
proxy passes its traffic through as bytes. Dev rebuilds and replaces the process
on edits and reaps it on exit or shutdown. A rejected edit keeps the current
process running.

A Runner Place completes the Store-open handshake before it serves. A packed Place's
opening and staging replies report the Describe the checked registration produced. Its
executor receives the pinned Store directory as a descriptor on the pack-host socket.
TS/ESM and remote Swift packages for Places are written to workspace-relative output
directories on first activation and when the serving image changes. The remote client
validates the image digest during its handshake, including after a body-only edit.
A rejected edit leaves the preceding generation and its SDK serving.
If a child exits, dev reports `PlaceCrashed` and restarts its serving image on
the same listener. A Place also reopens its store. A child that exits 103 (`NOT_STARTED`,
a startup refusal such as an unset Secret source) is not a crash: dev reports `NotStarted`
and does not restart it, because the same inputs would be refused again. The refusal text
appears once, and the next edit to a watched input starts the Place once more. Before acknowledging the Store or
attaching ingress, dev and production validate the opening report against the selected
activation, Store ID, registration binding and allowance. A recovery open with missing
or conflicting evidence is refused. Successful recovery reports `Restarted`.
JSON snapshots and events name the member in `subject.place`. Each member
numbers its own edit attempts. The terminal end record covers the session.
Use a member directory for status, edit receipts and control. Stopping any
member stops the session.

The control forms use a private, UID-checked Unix socket in the operator's runtime
directory. Its name is derived from the selected package directory's identity.

**One allowance.** A describe has no `PlaceConfig`, so dev cannot learn `PlaceConfig.n_place`
without opening the store. Dev therefore passes the allowance explicitly on every Place launch
from [`place.n_place`](../launch-settings.md#place-n-place), and prints it in the
`serving` line. Supply the same policy for an existing release and its dev session.
Serving and install launches pass the allowance and forwarded native options
before the dev store selector. The program reads the arguments after that selector.

```text
<exe> --hirsel-n-place=N [--hirsel-store-id=ID] [--hirsel-install-predecessor=DIGEST] <forwarded native options…> --hirsel-dev-store <program arguments…>
```

The store's `Dir` grant takes the first grant position whatever `--dir` values the user
supplies. The compiler's store is a separate directory and is never the place's store. Dev's
install releases every held run, so a run in flight across a rebuild continues on the new code
at its next attempt (RUNNER-SPEC §14.6 "The activation fate"). The fate rides on the install
launch itself: the runner maps dev's predecessor install to the fates `all: Release`. So dev
passes no `--hirsel-held`<!-- doc-ref: external --> word and refuses one among the program arguments, as it refuses a
launch selection.

**Identity.** Dev compares identity digests (RUNNER-SPEC §6 "One identity") computed from
`Describe` by a driver port of the runner's `identity_digest`. The port's oracle is a vector set
the runner package emits, `(describe bytes, identity digest)`, for a default allowance, a
nondefault allowance, an HTTP-binding change, a slot-schema change and a backend-only change.
Dev never treats `Describe.digest` (the executable digest) or `Status.release` (the exported
list's digest) as the identity.

**The dev directory** is `.hirsel-dev/` in `SERVER`:

| Path | Content |
|---|---|
| `dev.lock` | `flock` held by the running loop for this package |
| `stores/<G>/` | dev-owned store generations. `<G>` is a decimal dev creates with `mkdir` and never reuses; each holds a `.hirsel-dev-owned` marker written at creation |
| `stores/current` | a regular file naming the current `<G>`, written by temp file, rename and parent sync |
| `gen/<N>/place` | Immutable modules or executables. Dev keeps the active artifact and both artifacts of an unresolved activation. |
| `state.json` | The Store path and identity, the active artifact, and pending activation intent. Dev reopens the Store to prove the winning activation. |

**Per-store supervisor lock.** `dev.lock` excludes only this package's loops, and another
package's dev can name the same store with `--store`. Dev records its PID in
`hirsel-dev/<st_dev>-<st_ino>.lock` and locks that file in the runtime root selected
as for [the resident compiler](cli.md#resident-compiler), with `/tmp/hirsel-dev-<uid>/`
as its last fallback. Dev also locks a private descriptor of the store directory for its
whole life so a second dev on the same store refuses even with a different runtime root.
Other writers are fenced by the store's own `LOCK` and by the install's predecessor check
(rule 6).

**States.** A **receipt** is the SHA-256 over the canonical list of `(path, content digest)` of
every input a build read, plus the digest of the compiler executable that served it. The build
returns it, on failure too. Content digests come from the bytes the build captured, never from
file metadata, and the build compiles the same capture it hashes, so a tree that goes A, B, A
during a build yields the receipt of the bytes compiled.

| State | Serving | `--wait`<!-- doc-ref: planned --> |
|---|---|---|
| `Building` | the previous generation, if any | blocks |
| `Swapping` | nothing; connections wait (rule 10) | blocks |
| `Serving` | generation `g` | 0 at the success observation |
| `Unchanged` | the current generation | 0 at the unchanged observation |
| `Broken(build)`, `Broken(discover)` | the previous generation, if any | 1 at the failure observation |
| `Broken(migration)` | OLD, reopened | 1 at the failure observation |
| `Broken(start)`, `Broken(crashed)` | nothing | 1 at the failure observation |
| `RecoveryPending` | nothing; dev makes no serving claim | 1, with both identities |

Rules:

1. **Start.** Take `dev.lock`. The store is `--store DIR`, else the generation `stores/current`
   names, else a new generation; with `--fresh`, always a new one (rule 11). Take the per-store
   supervisor lock, bind the listener, build and describe. Then start the candidate with a
   plain reopen (no selection) through the launcher's child path with the host channel. On an
   empty store that is genesis. A `PlaceOpened` reply proves the store holds this identity and
   writes nothing; dev records the store ID from it. Only a `PlaceCurrent(version, read)` reply
   leads to an install: the store holds another identity, `read.binding`, and dev installs with
   it as the expected predecessor and `read`'s store ID as the expected store (rule 6), whether
   or not `state.json` locates an executable for it. A held store,
   corruption, `IdentityUnknown`, a failed readiness probe and a missing proof are each their
   own `broken` cause and never lead to an install. `state.json` is updated after each typed
   outcome; a crash before the update leaves a stale locator, and the next start's plain reopen
   decides.
2. **Change detection.** The watch set is the build's input set: every file workspace discovery
   reads (manifests, `[sources]`, `tests.sources`, foreign archives) and the directories that
   hold them. Dev watches the directories containing source paths and symlink targets.
   Linux uses inotify directory notifications. Darwin also watches the file vnodes for writes.
   Watches survive a failed discovery. Dev reconciles after queue overflow, invalidation
   or replacement of a watched directory, and [`host.dev.rescan`](../launch-settings.md#host-dev-rescan)
   bounds the interval between workspace rescans. A new file reaches the build only when a manifest names it. Events
   only wake the loop; the receipt decides.
3. **Start.** The first observed change starts a cycle. Dev waits for no quiet interval.
4. **Supersede.** A change observed during `Building`, up to the start of `Swapping`, ends the
   cycle `Superseded`: the candidate is discarded, never activated or reported `Failed`, and dev
   captures again and starts the next cycle at once. A change during `Swapping` never cancels
   the swap. When it settles, dev captures again and runs another cycle if the capture differs
   from the receipt. Settlement is serialized with child exits and SDK publication.
5. **Three-way gate.** Against the serving generation:
   - the same program as the serving image: the executable, without its embedded source
     text, would be byte-equal to the serving one, its site table included, so every site
     keeps its path, line and column. Dev decides this from the captured build inputs,
     reading each source file as its tokens with their lines and columns: an edit to plain
     `//` comments or trailing whitespace that moves no token is `Unchanged`, and one that
     shifts any token restarts the Place. Dev reports `Unchanged` before checking or
     producing an executable. If the inputs differ, dev reuses clean parses
     with matching captured bytes, parse mode and codec derivation inputs. It binds their
     file-local names to the current symbol table and attaches source sites to this occurrence. If the build produces the same
     executable digest, dev discards the candidate and also reports `Unchanged`. In both
     cases, the place keeps running;
   - the same identity, another executable (a foreign archive, a backend option, a lowering
     change): stop and reap OLD, start NEW with a plain reopen and require `PlaceOpened`
     (rule 6a). No install runs. A refusal is `Broken(start)`, and dev reopens OLD as in rule 7;
   - another identity: rule 6. An install always migrates and writes a new activation, so dev
     never installs an identity the store already holds.
   When staging a packed replacement, the launcher selects the checkout of the head
   that owns the Store. Staging leaves OLD callable. The staged registration alone
   supplies no proof of a Store activation.
6. **Swap.** Record OLD's and the candidate's immutable paths in `gen/` and `state.json` before
   the cut. For a compatible packed edit, Stage reserves retirement headroom and the
   serving Runner commits the activation on its current Store writer. Dev then orders
   Publish through the Catalog and selects NEW when the Runner acknowledges it. OLD's
   code stays pinned while its sessions drain. A Stage refusal before the activation
   leaves OLD serving. A change of Room, grants (including `CoreAllowances`) or
   schema uses the cold path. A process replacement with unchanged positive
   `dedicated` needs a second lease before NEW starts, as described under
   [Dedicated cores](#dedicated-cores).

   For a cold swap, send OLD SIGTERM, poll at [`host.dev.poll`](../launch-settings.md#host-dev-poll)
   for up to [`host.dev.stop_grace`](../launch-settings.md#host-dev-stop-grace), send SIGKILL, and reap it. Then install NEW
   through the launcher's child path with two install words: the **expected predecessor
   identity digest**, which the runner compares with the store's current activation binding
   under `LOCK` before `schema` and refuses `InstallPredecessor(found)` on drift; and the
   expected store ID (launch word 14), which the install checks. That install answers
   `PlaceInstalled(v, _)`, `PlaceInstallRefused(cause)`, or nothing when uncertain, and the
   launcher accepts `PlaceInstalled` without a target version. Dev never uses `InstallAt`,
   whose target is the store's commit head, which advances with every commit. The install
   settles every held run `Release` in its activation commit. Then:
   - `PlaceInstalled(v)`: start NEW with a plain reopen; it must reply `PlaceOpened` at `v`;
   - `PlaceInstallRefused(cause)`: rule 7;
   - no reply, a nonzero exit without a reply, or a dead child: rule 8.

   6a. **Ready.** A generation serves only when its own child has sent `PlaceOpened` on the host
   channel and `GET /hirsel/status` answers `phase: "ready"` (not `paused`) with the expected
   executable digest and allowance, within [`host.dev.ready`](../launch-settings.md#host-dev-ready); otherwise `Broken(start)`. Status and stop
   answer throughout build, install and this wait.
7. **Refused install.** The refusal is typed and came before the cut, so OLD's activation
   stands. Dev reopens OLD with a plain reopen, requires `PlaceOpened`, and enters
   `Broken(migration)` with the refusal and the install's stderr. If OLD's reopen is refused,
   dev enters `RecoveryPending` instead of claiming OLD serves.
8. **Uncertain install.** A failed install does not imply OLD reopens: after the durable cut a
   lost proof can leave NEW current. Dev probes without installing: a plain reopen of NEW, and
   if NEW is refused, a plain reopen of OLD. Whichever replies `PlaceOpened` is current and
   serves (`Serving` for NEW, `Broken(migration)` for OLD). If neither does, dev keeps both
   executables, reports `RecoveryPending` with both identity digests and the refusals, and makes
   no serving claim. The next cycle probes again before any install. Dev never runs a second
   install to resolve an uncertain one. The persistent-store guarantee covers a local directory
   backing; on an objects@1 backing dev reports the backing at start and the probe rules of
   "Hot deploy" apply.
9. **A Place that exits by itself** produces a named crash event. Dev reaps the child and
   reopens the same image with its expected store and activation. A successful restart requires
   the serving proof in rule 6a. A refused reopen reports `RestartFailed`. Exit 103
   (`NOT_STARTED`) is a startup refusal, not a crash: dev reports `NotStarted`, reopens
   nothing, and starts the Place again only in the cycle of the next watched input edit (a
   source, manifest or grant change). One rule covers every child exit, at launch or later.
10. **Listener.** Exactly one acceptor per phase. Dev's parent keeps the public listener open
    continuously. A Place child inherits no listener. Dev starts the platform host embedded in
    its executable, or the one `--platform-host FILE` names, as an ingress Execution
    ("Ingress rights"). Once a serving child's Store is accepted, dev sends the ingress a
    duplicate of the listener with the Front end of that child's stream, under the generation
    the child was started with ("Runner startup"), and reports the child serving after
    the ingress has attached it. Dev attaches a child only after its predecessor's group has
    stopped accepting, and a child is spawned only after its predecessor is reaped. When the
    ingress ends, dev stops the Place it served and starts both again (rule 9). A program
    that is not a Place inherits the listener as FD 3 with `LISTEN_FDS`. A connection that
    arrives between OLD's reap and NEW's start waits in the listener's backlog. When nothing
    will serve soon (`Broken(start)`, `Broken(crashed)`, `RecoveryPending`, or `Broken(build)`
    or `Broken(migration)` with no place), a dev worker accepts and closes each connection so
    that clients back off instead of hanging; dev stops and joins that worker before a child
    takes the listener.
11. **Fresh.** `--fresh` creates `stores/<G+1>/` with its marker, writes `stores/current` and
    starts there. It deletes nothing at start. A later start removes an old generation only if
    all of these hold: it is under `.hirsel-dev/stores/`; it was opened with `O_NOFOLLOW` and is
    not a symlink; it carries the marker; it is not `stores/current`; its `LOCK` can be taken
    without blocking, so no writer holds it; and it overlaps no source, SDK or compiler
    directory. Removal never deletes a held `LOCK` inode, which would let a second opener lock a
    new inode beside a live writer. A `--store` directory is never removed.
12. **Stop.** Each Place and each compiler worker leads a separate process group.
    Both watch the supervisor for process death. SIGINT, SIGQUIT, SIGHUP,
    SIGTERM or a stop request to the dev supervisor ends the session. Each worker uses
    rule 6's signal sequence to stop and reap its Place, then removes `dev.sock`.
    The supervisor joins every worker before exiting 0.

**Inputs fixed for a session.** The trees named by `--libraries`, `--runtime`, `--source-core`
and `--source-std`, and the build options, are not watched. Changing them needs a dev restart.
A replaced compiler executable is in the receipt, so it does trigger a cycle.

**Clients across a swap.** Every open connection belongs to the child that accepted it and
ends when that child stops.

| Client | Unchanged surface | Changed surface |
|---|---|---|
| SDK client, bound Caller | closes, backs off, reconnects with the same Caller, resubscribes with new IDs and resends its pending recovered request with its original bytes. STORE-SPEC §1.8 decides whether it gets a retained reply, starts fresh or receives a refusal | the TypeScript client reports `Gone` for each missing entry and continues serving matched entries. The application or bundler controls page reloads |
| SDK client, anonymous | a new Caller on reconnect, so a pending call settles `LocallyUnknown` and its effect may exist | as above |
| Page reload | promises and room handles are gone; a new client with the durable stream reports recovery through its callback | as left |
| Raw WebSocket, HTTP | the socket closes during the swap; a raw client needs its own reconnect, Hello, placement and subscriptions, and an HTTP request can lose its reply | as left |
| SDK client, any Caller, after a wire revision change | — | its reconnect offers its old `hirsel.N` and the neutral `hirsel`, gets a 101 on `hirsel` and Close 4405, and ends as `Incompatible(4405)` with no backoff; a page reload seats a client of the new revision (RUNNER-SPEC §3 "Frames") |

Dev prints no warning about anonymous Callers; the client explains `LocallyUnknown` when it
happens. There is no `Upgrade` frame: a removed entry reaches the page as `Placed(Gone)` (RUNNER-SPEC §6 "Matching an old client").

<a id="browser-origin"></a>

**Browser origin.** The runner's WebSocket ingress refuses an upgrade whose `Origin` header is
present and is not `http://` + `Host`, under a launch option dev passes; a request with no
`Origin` (a native client) passes. It defends a loopback place from pages of other origins in
the developer's browser. The supported bundler topology is the bundler proxying the place's
path: the page loads from the bundler (say `http://127.0.0.1:5173`) and the bundler forwards
the WebSocket upgrade to the dev address keeping its own `Host` (Vite's `server.proxy` with
`ws: true` and `changeOrigin: false`), so `Origin == http://` + `Host` holds. A page that
connects from the bundler's port directly to the dev address is refused. There is no allow-list.

**Proposed single-package SDK option.** `--sdk DIR`<!-- doc-ref: planned --> and `hirsel sdk ts` publish through one procedure, which
defends DIR's parent against an externally supplied directory holding user files:

1. **Lock.** Take a publisher `flock` on `<parent>/.<name>.hirsel-sdk.lock`, held to the end.
2. **Stage.** Render into `<parent>/.<name>.next-<pid>` on the same filesystem and fsync every
   file, the stage and the parent. A stage left by a dead publisher is removed under the lock.
3. **Validate.** DIR must be absent, empty, or owned: a real directory (not a symlink) whose
   inventory is exactly what the generator emits for the release its own `manifest.json`
   names: the fixed files plus each entry's stub path and the directories those paths imply.
   Any other file, directory or symlink is unknown. DIR must not contain or be contained by
   `SERVER`'s sources, the dev directory, the store or the compiler store. Anything else
   refuses with exit 2 and touches nothing.
4. **Identical.** If DIR already holds byte-identical content, delete the stage and stop.
5. **Publish.** Under the same lock validate again; a destination that changed since step 3
   refuses. Rename the stage to DIR if DIR is absent, else exchange them with
   `renameat2(RENAME_EXCHANGE)`. Fsync the parent, then remove the old tree, now at the stage
   name. `EINVAL`, `ENOSYS` or `EXDEV` from the exchange is a refusal naming the filesystem;
   there is no per-file fallback.

The exchange publishes a pathname atomically; it is not a snapshot across opens. A reader that
resolves files through DIR by path sees one generation per resolution. A reader that needs
several files from one generation compares `entries.js`'s `identity.digest` with
`manifest.json`'s `launch.digest` and retries the pass on a mismatch or `ENOENT`. In dev, steps
1-3 run while OLD serves, and steps 4-5 after a successful install and before NEW starts, so the
SDK never names a release that is not activated. Dev also publishes at genesis, on a plain
reopen, and whenever DIR is missing or not current for the activated release. If publication
fails after an install, NEW stays activated, dev reports `serving` with `sdk: "failed"` and the
cause, and retries from NEW's describe on the next wake without reinstalling.

**Output.** Once the first generation serves, stdout carries the address lines described
under **Addresses**. Human output reports a build in progress on stderr. If the first build
fails and dev keeps watching, stderr tells the developer to save a fix. Compiler output and
Place diagnostics also go to stderr.

With `--json`, stdout carries NDJSON. The first edit produces a snapshot, later edit
attempts and results produce events, and a controlled stop produces one end record.
An edit receipt names the attempted edit, the active generation and any generation
superseded by activation. An `Activated` receipt names the new generation. An `Unchanged`
receipt names the current generation with no superseded generation. A compiler refusal
reports `Failed` and leaves the previous generation serving if one was active. A `Superseded`
receipt names the active generation, which a newer save's cycle replaces (rule 4).
Status and selected-edit wait include the failed receipt's first cause and point to
the dev process's stderr for full diagnostics. The attempt includes the candidate
generation when allocated. A compiler diagnostic reports catalogue and numeric source
location without source text or paths. An install refusal reports its typed reason.

| Command | 0 | 1 | 2 | 75 |
|---|---|---|---|---|
| `hirsel dev` | the loop stopped | an error stopped the loop | usage or startup refusal | the store is held |
| `hirsel dev wait [DIR]` | the selected edit activated or was unchanged | the selected edit failed | usage | the edit could not be observed, or a newer save superseded it |
| `hirsel status [DIR] --context dev` | a live session answered | known unready with `--ready` | usage | no session or no serving proof with `--ready` |
| `hirsel dev stop [DIR]` | the loop stopped | — | usage | no session or the stop could not be observed |

**Refusals** are one block on stderr with exit 2:

| Case | Text |
|---|---|
| another loop holds `dev.lock` | "hirsel dev is already running for <dir> (pid N)" |
| another dev holds the store's supervisor lock | "hirsel dev is already supervising store <dir> (pid N)" |
| another process holds the store | the store's own `Held` refusal |
| `--fresh` with `--store` | `--fresh starts a dev-owned store; it cannot be combined with --store` |
| `--store` or `--sdk`<!-- doc-ref: planned --> overlaps sources, the dev directory, the compiler store or each other | `<dir> overlaps <other>` |
| `--sdk DIR`<!-- doc-ref: planned --> is not absent, empty or owned | `<dir> is not an SDK directory hirsel generated; it holds <first unknown entry>` |
| the exchange is unsupported | `<dir>: directory exchange is not supported on this filesystem` |
| `SERVER` has no server entry | the build's refusal |
| run inside the resident compiler | `dev must run in the terminal process` |
| an option dev does not take | `unsupported dev option` |

**Laws** (the dev/add design's slices S1-S5; cases in the package-directory harness of
`crates/hirsel-driver-tests/tests/native_laws/test_run_native.rs` unless named):

- data written in one session is read in the next (the store is not recreated);
- changed code installs and unchanged code reopens, by the typed replies (`PlaceInstalled(v)`
  then `PlaceOpened` at `v`; a third session `PlaceOpened` at the same `v` with no install);
- a refused migration keeps OLD serving on OLD's data;
- the three-way gate: an unchanged executable keeps the child PID, and a backend-only change
  gets a new PID at the same activation version with no install;
- destructive ownership (release gate): `--fresh --store X` refuses; a supplied store, an old
  generation that is a symlink, lacks the marker, holds a live `LOCK` or overlaps sources is
  never removed; a held `LOCK` inode is never unlinked;
- the allowance and identity match the runner-emitted vectors, and a nondefault `place.n_place`
  session reports it in `Status.n_place`;
- fencing: a different writer's install between OLD's exit and NEW's install is refused
  `InstallPredecessor`; a lost install reply after the cut probes NEW current and before it
  probes OLD current, judged by a separate plain reopen afterwards;
- watches see a rename-over, see a new file once a manifest names it, and an A, B, A edit during
  a build serves B's receipt and then a further cycle serves A; a warm resident build equals a
  fresh one-shot build of the same capture;
- an SDK reader following the reader contract never pairs two generations; after a refused
  migration `manifest.json` names OLD; publication never deletes user files (release gate);
  publication after an install failure does not reinstall;
- `--wait`<!-- doc-ref: planned --> right after an edit returns only once the edit serves; a broken edit exits 1 and its
  fix exits 0; no loop exits 75; concurrent waiters each settle on their own capture;
- swap recovery, replacing B24's same-socket assertion in `tools/tests/wire_admission.py`: a raw
  socket closes across a swap with a retryable code; a fresh raw Hello with the old want is
  answered `Placed(Gone)`; a regenerated client's want subscribes and reads the new value; an
  unchanged want resubscribes on a new socket with new IDs and reads the current value. A bound
  SDK tab's lost reply on both sides of the commit executes once (the stored reply returns after
  it); an unapproved origin is refused and a native client without `Origin` admitted; a
  connection queued between OLD's reap and NEW's start completes its Hello on NEW.

## Platform host and launcher

This section specifies how many programs from many authors are run on one machine. It was
ratified as Agent Platform 2027, Topics 2 and 3 (2026-11-22). The launcher is built as
`hirsel launcher` ("The launcher" below says which of its parts), and the platform host
and its catalog as the store package's `platform` and `platform_main` modules. `hirsel up`
starts the pair, and `hirsel deploy DIR`, `hirsel deploy` and `hirsel tape replay --state` are its
operator clients ("The operator CLI" below). The cold-place wake contract they rely on is
RUNNER-SPEC §14.

### Live TCP handover

A dedicated, unrecorded serving launch granted `Handover` receives a private
connected Unix stream at fd 18. Startup checks the parent, slot and mode in
`HIRSEL_HANDOVER` and removes it before exposing the environment. The
process sends `ChildHello` only when it takes part: before `ClaimStart` in a
claim, or at its first `wait_request` while serving. Activation ends a claim's
hello, so a successor must call `wait_request` again before it can export.
The launcher reads an exporter's hello without waiting and refuses a process
that has not sent one before any `HandoverRequest`, leaving it the sole owner
of its sockets. The launcher refuses live claims on a recording launch. A
normal start is cold. `StartClaim` selects a claimant. These explicit session
orders preserve the Store ownership rules. The session tags are 50 for
`StartClaim`, 51 for `WarmOverlap`, 52 for `ExportToEscrow` and 53 for
`ClaimEscrow`. Events 56 through 61 are `HandoverEnded`, `HandoverClaimed`,
`HandoverRefused`, `HandoverCleanupFailed`, `HandoverClaimRetained` and
`HandoverClaimLost`, respectively. The host diagnoses malformed tags before
closing the session.

Each frame has a four-byte little-endian body length, a two-byte version
(`HANDOVER_WIRE_V1 = 1`), a one-byte tag and its fields. TCP option layout
version 1 excludes the Clock designation. The length includes version and tag.
Only an item carries a descriptor, exactly one via `SCM_RIGHTS` on its first
length byte. The receiver checks the length, version, tag, descriptor count,
request id, sequence, item count and total state before accepting a batch.

* For `WarmOverlap` the launcher checks the successor's hello and
  `ClaimStart` before requesting an offer from its predecessor. Both children
  belong to the same group incarnation. After `OfferBegin`, the count must fit
  both the launcher's and the claimant's free descriptor allowance before
  `OfferGo`. A mismatch in either version leaves the predecessor serving.
  A failed preparation reaps the claimant and drops the launcher's duplicates
  before returning the originals to the predecessor.
* For `ExportToEscrow` the launcher first checks the target image versions.
  It keeps the complete offer across the predecessor's reap. Only then can a
  successor open the Store. `ClaimEscrow` binds a claimant to the same group
  incarnation and request. If preparation fails, a reopened predecessor may
  claim the same batch until expiry. Group teardown releases the batch.
* The launcher commits a complete offer only after preparation on the warm
  path. A non-Foreign warm predecessor closes its originals and refunds their
  charges before acknowledging the fence. A missing acknowledgment, a
  `Foreign` grant or export across reap requires confirmed exit and reap,
  including an empty child cgroup under cgroup custody. Control stream EOF
  alone never suffices. The launcher enforces the fence deadline by killing
  a hung predecessor. It closes the escrow copies before activation and
  bounds the remaining lifetime of an acknowledged predecessor, escalating
  from termination to kill.
* A predecessor that dies after `OfferEnd` can still supply the entire batch.
  The launcher reports its exit and the committed, held or lost outcome in a
  single `HandoverEnded` event. Its decision is a u32 tag, 0 for
  `Activated(count)`, 1 for `Held(count)` or 2 for `ActivationLost`. Only
  the first two carry a u32 count. If reap or exit collection fails,
  `HandoverCleanupFailed` reports the decision and the failed step without
  claiming an exit. A pre-commit refusal produces `HandoverRefused`.
  A subsequent claim produces `HandoverClaimed` on success,
  `HandoverClaimRetained` if preparation fails with the batch still held,
  or `HandoverClaimLost` if activation failed after consuming the batch.
  A consumed batch cannot be claimed again.

On Linux a launcher death kills its children through the parent-death signal.
A Foreign participant requires cgroup custody so the launcher can fence
descendants as well as the leader. On Darwin the launcher signals the child
process group before reaping its leader. If the launcher dies, the control
stream closes. A predecessor that has yet to receive commit can resume with
its originals. A claimant that has yet to receive activation drops its
pending entries. Losing the launcher between commit and activation can
therefore close the connections.

[NET-21](net.md#net-21-live-tcp-handover) defines the application boundary.

### Authority groups

An **authority group** is the unit a platform runs. One group is one program, one release
recipe R, one set of grant bindings, one store, and while it is live, one process that holds
that store. The group's name is its key in the platform catalog. It never changes, and no
two groups share a store directory. A deploy replaces a group's recipe and keeps its name and
store. Grants are approved per group at each deploy.

- **One process while live.** At most one process holds the group's store (STORE's `LOCK`).
  A hot deploy's prepare child opens only the export and the staged migration, never the
  store. Preview and describe children open no store. So a cutover runs OLD's head, then
  NEW's head, and never both. A second head is refused `Held` by the store itself.
- **Tenants.** A **tenant** is a billing and quota owner. A tenant owns any number of groups,
  and a group belongs to exactly one tenant. Groups of one tenant are separate by default. Two
  agents that act for separately authorised principals are two groups, even when one tenant
  pays for both. Each group has its own Store and grant bindings. A class
  child's Room governs process sharing ("The class line" below). Ordinary wire calls
  between groups follow the callee's `Caller` policy (RUNNER-SPEC rule 13). A class child
  with an approved called grant can also call its owning Hub ("Child calls to the Hub").
- **What an untrusted author submits.** An author whom the operator has not named a trusted
  publisher submits source only. The platform publishes that source itself with the normal
  checker, under its own compiler caches and package images and the limits of "Authority"
  above (the launcher's `Source` input, "Publish and assemble" below). It never accepts a raw R,
  a code object or an image from such an author.

  Admission is the memory-safety boundary for raw CoreIR from any publisher. The verifier
  (step 9) refuses any body that could read, write or call outside the places and functions its
  types grant. In a body it admits:

  - each box, counted holder, sequence buffer, resource and region block has one owner at a
    time, and no word comes to own what it was not given;
  - no pointer or view is used after the place or block it came from is dropped, freed, grown,
    released, overwritten or out of scope;
  - a sequence's, columns' or map's elements past its length, and a map's removed entries,
    hold nothing that owns;
  - nothing writes storage that a view reaches;
  - every `mut` loan and destination is exclusive against every pointer the callee can reach,
    whether that pointer was passed, returned, or loaded from memory.

  A trusted publisher is trusted for no memory property. The source checker alone enforces
  language-level capabilities, grants and module visibility, so raw CoreIR from a trusted
  publisher is trusted for those.

  The verifier's trusted base is the engines, the layout rules, the runtime operations and the
  allocator. Ordinary deploy admission refuses foreign code, an `Exec` grant and a recording
  build for source submitted by an untrusted author (FFI-1, EXEC-1). Class publication checks
  the operator-approved ceiling and Room ("Published classes" below).

The Platform library's `add_restored_bucket_group` verifies a standalone Bucket successor with its
caller's scoped object client. Enrollment refuses while the parent StoreId has a registered Catalog
owner, including a group whose retirement is pending. The Catalog records the fresh StoreId,
retained release binding, genesis claim pair and claim attempt before issuing the first Start.
Route selection waits for a matching `PlaceOpened`, including the successor claim and its attempt.
The caller supplies the launcher's Bucket backing.

### Stack reconciliation

A stack revision names an ordered set of root group operations and their dependency
graph. Each root names the original canonical Begin or Register request and its
SHA-256 intent digest. A class child still has its class identity and enters through
its Hub's Places grant. A stack cannot list it as a root.

On the Operator socket, `StackSave` compares the supplied predecessor revision with the
catalog's current revision for the stack name. The catalog checks the child preconditions,
unique names and request IDs, dependency types and acyclicity, listener and hostname
ownership, Store directories, and the combined tenant group and edge route limits.
The protocol accepts up to 64 roots and 256 dependencies. The plan supplies a positive
parallel operation limit within its root count. A dependency may name an absent root
only when declared optional. An invalid plan leaves child requests, routes and Stores
untouched. The accepted revision digest binds the catalog identity,
the previous revision, the ordered root intents, the dependencies and the parallel limit.
The catalog commits this revision and all child identities before admitting any child.
It may answer `AlreadyAt` when the current revision has the same ordered roots,
dependency graph and parallel limit, and each root still selects the release
recorded by that revision at the submitted input and policy. The answer carries
the digest of the whole desired state. A revision with a release job goes through
ordinary submission so each new job request can record its own completion.

The client submits each child on its own ordinary deploy exchange with the original
request bytes. The host checks the active stack revision before opening an operation or
acting on a held approval. Open admission, preparation and cut operations count against
the parallel limit. The regular tenant and host budgets still apply. The host checks
dependencies when admitting a child. A `started` dependency requires a launched serving
candidate for the upstream operation's selected release. `healthy` requires that the
candidate also opened the selected Store and reached Ready. A cold selection and a
serving predecessor do not satisfy these predicates. The status identifies a ready Place
with a public route separately. Public route status records catalog and launcher evidence.
Clients can probe external reachability separately.

A root declared as a release job may satisfy `completed-job`. The operator records the
job's durable result with `StackJobResult`, tied to the exact installed candidate and the
digest of its completion receipt. Repeating the same receipt is idempotent. Another
result for that job request conflicts. A required job needs success. An optional
dependency with a failed terminal operation or a recorded failed job result may be
skipped. A failed or uncertain job can be located by its stack revision and child
request ID. The operator owns the job invocation and recovery of uncertain external effects.

Each root retains its own grant and entry review. The operator can inspect or decide
a held child by its qualified request ID. `StackDecide` stores a set of exact reviewed
child digests and their held-entry fates in one catalog decision. A stale digest or a
missing fate refuses the whole set. A resumed Begin or Register applies the queued
approval only if it still matches the held plan and admission can proceed. A later
decision stage has its own digest.

`StackStatus` reports each ordered root's request ID, intent and decision digests,
upload, admission, assembly, prepare, cut or terminal phase, original predecessor,
assigned candidate and current catalog selection. Each selection names the incarnation,
activation and assembly, and includes the process generation when known. Dependencies
that block a root appear by upstream root name and predicate. On a partial failure
the catalog preserves successful child installations and keeps the failed child's
outcome. Resubmitting a committed child's request returns its recorded outcome. A
nonterminal child resumes by the original request ID. An open child must settle before
the desired revision can change. If terminal work needs replacing, publish a new desired
revision with a new request ID for that root. Matching roots can retain their request IDs.
The normal per-Store cutover and recovery protocol selects the writer throughout
reconciliation.

### The platform host

The **platform host** is a Hirsel program. It is itself a place with its own store, and it
runs under the launcher like a group, as the operator's group. Its catalog is ordinary
tables of that store:

- `groups`: per group name, its tenant, its author class (trusted or
  untrusted), its store directory and release memory allowance, its current assembly record
  and activation version, its retained activations' assembly records, and its listener address;
- `wake`: per group name, the one wake row of RUNNER-SPEC §14 (`Dirty(gen)` or
  `Clean(Option[next_due])`) and its generation counter;
- `deploys`: each pending deploy attempt and its assembly record (the "pending record"
  above);
- `pins`: per 16-byte recording ID, the 32-byte name of the assembly record the recorded
  process runs and its expiry in Unix seconds. The host makes the row durable before it
  starts the recorded process. A lookup at time `now` finds the assembly only while
  `now < expiry`; an absent row, an expired one and one an operator removed are all `Gone`.
  A store error is an error, never `Gone`;
- `quotas`: per tenant, its limits on groups, live groups, bytes and deploy rate;
- `classes`: per Place class, its Hub group and entry parameter, its approved template
  assembly and child grant bindings, its child bound and count, its per-child memory, its
  removal disposition and its 32-byte secret, with an index of the class's children by
  `PlaceKey` ("Place classes" below);
- `config`: the host's `max_places` and its other bounds.

The host does routing, quotas, wake scheduling and deploy orchestration. It decides which
group runs, when it starts and stops, which recipe a deploy installs, and which objects are
still roots. It does not compile, assemble or spawn. It asks the launcher for those
over the launcher's control socket.

**Bounded workers.** "10,000 listeners" means 10,000 groups that are durably registered and
wakeable. It does not mean 10,000 processes. At most `max_places` groups are live at once
(RUNNER-SPEC §14.2). A group that is not live costs a catalog row, a wake row and one
listening socket that the launcher holds.

**Routing.** Each group has one TCP listener, created by the launcher when the group is
added and held by it for the group's whole life. The host-side Front accepts HTTP and
SSE and dispatches through the serving Place's router in either executor. The group's
listening descriptor stays at ingress, so the accept queue outlives the child. Cutover and a restart therefore
lose no connection that is in the backlog. A connection to a group that is not live waits in
that backlog. This holds across a child's end and a host restart; a launcher loss loses
the backlog with its only holder (RUNNER-SPEC §14.5). The launcher reports the first readable listener of a cold group to the host
as `Arrived(group)`, and the host wakes the group (RUNNER-SPEC §14.3). Clients find a group's
address from the host's routing table. The host never proxies bytes.

**Running the host.** The launcher starts the host as its first group. Its granted `Dir`
is its store. Its arguments are the Unix root label, the path to the launcher's control
socket, `max_places`, `idle_ms`, and the operator socket's path. The host opens its catalog,
connects, sends `Hello`, and then runs one loop over one queue. A reader task posts each
launcher event into the queue in stream order, beside the host's two alarms: one absolute
wall-time alarm on the earliest due time (RUNNER-SPEC §14.3) or source upload deadline,
and one monotonic alarm on the earliest backoff retry (§14.5). After every input the host applies it, sends the requests
its commit allows in order, and re-arms each alarm on its current minimum, so neither wait
is armed only at start and nothing polls. A lost session, or a frame that does not decode,
ends the host with status 75. The launcher starts it again, and the new session's inventory
reconciles it.

**Quotas.** A start, a deploy or an added group that would exceed its tenant's quota is
refused with the quota it exceeds. The host never evicts a live group to admit another
(RUNNER-SPEC §14.2, "No eviction").

An authenticated operator can replace or delete a tenant's quota row over the
operator socket. Reads observe limits and usage at the same catalog snapshot.
The host commits a mutation before replying with its quota and the usage at
that commit, then retries queued wakes. Concurrent mutations serialize in commit
order. Repeating a set of the same limits or clearing an absent row preserves
the same quota state. A groups, live or template-bytes limit below current usage
refuses with `Busy` and the resource and count. The host preserves all obligations.

An absent row removes tenant caps. The host's own limits still apply. Zero is a
limit, and absent optional template and rate limits disable those checks. Set
and clear preserve deploy usage and the window deadline. A changed call limit
applies immediately, and a changed window duration applies when a new window
opens. A deploy without a tenant rate limit does not charge the rate meter.

### Starting the host

Run `sudo hirsel up` from an installed release on a Linux systemd host. The installer
creates the persistent service account `hirsel` and installs `hirsel.service` with
`Delegate=yes`. Its socket units default to TCP 80, TCP 443 and UDP 443, and can be
configured with `--ports HTTP[,HTTPS[,QUIC]]`, `--state DIR` and `--units DIR` (for
example, `--ports 8080` behind a TLS-terminating ingress). Passing `--fleet-listen IP:PORT`
installs a managed founder controller unit (`hirsel-fleet-control.service`) running
`hirsel fleet control --state DIR --listen IP:PORT --founder` alongside
`hirsel host run --external-controller`. Passing `--invitation FILE` writes a single-use
operator invitation to a new mode-0600 file once the service is ready. The
invoking user owns the file (root under `sudo`) and other users must have no
write access to its directory. The service runs
`hirsel host run` with an empty capability bounding set. With activation metadata, the
launcher checks the PID, socket names, protocol, listening state and bound addresses.
Without that metadata, it binds the configured public ports on the same dual-stack
wildcard address. Both modes pass the listeners to ingress. Startup exercises managed
child creation in the delegated cgroup under the
service account's security profile. A failed probe identifies the operation that failed.
For a single-box install without an external bucket or controller, the launcher starts
`local_bucket` over `STATE/bucket`. It reuses the persisted loopback port and distinct
control, worker, and restore credentials. The controller keeps its Store in the bucket;
`platform.db` remains local. Fleet Places open through the journal, with no object cache
or warmup budget against the loopback bucket.

`hirsel dev launcher` also starts a single-box Fleet when invoked with
`--set host.control_listen=IP:PORT` and `--operator-listen STATE/operator.sock`.
Use a loopback IP and a nonzero port. It uses direct-child tracking and the same
Catalog, controller, bucket, and journal as `hirsel host run`.

Systemd completes startup after `hirsel host ready` observes answers from both the catalog
and the local Fleet controller (failing immediately if `$MAINPID` exits early). For the
loopback install it also waits for founder enrollment and the journal plan.
Run [`bare_box_up.py`](../../tools/tests/bare_box_up.py) as root on a fresh Linux systemd VM
with an installed `hirsel` binary as its argument to verify occupied-port refusal, socket
activation, streamed single-node startup, repeated install, acknowledged-row recovery, the
stop transaction, and HTTP service without activation.

### Runner installation

On a dedicated Linux test machine, `sudo hirsel up --role runner [--runner-profile FILE]` starts the
target-native test supervisor from a root-owned toolchain. It refuses installed
serving units or serving state. Plain `hirsel up` refuses runner units and state.
Provision `/etc/hirsel-runner/tls.pem` (PEM certificate chain), `tls.key`
(private key) and `tokens` as root. The key and token file require mode 0600.
Each token line is a separate principal, `ht1_` followed by 32 random bytes in
lowercase hex. Give the client its token in `HIRSEL_TEST_REMOTE_TOKEN` and trust
the certificate issuer. The HTTPS listener defaults to `[::]:8443`. Set
`HIRSEL_TEST_LISTEN` in the supervisor's systemd environment to change the bind
address. Restart the supervisor to apply a certificate or token change.

The profile is a closed HCFG `runner_profile_v1.RunnerProfileV1` record. Each
field accepts a positive decimal `u64`. Omitted fields use these defaults.

| Field | Default | Enforced limit |
|---|---:|---|
| `memory_bytes` | 2147483648 | Worker cgroup memory |
| `cpu_percent` | 200 | CPU quota as a percentage of one core |
| `scratch_bytes` | 1073741824 | Executable tmpfs capacity |
| `scratch_inodes` | 65536 | Executable tmpfs inode count |
| `tasks` | 128 | Worker cgroup tasks |
| `nofile` | 512 | Open files per process |
| `file_bytes` | 1073741824 | Individual file size |
| `execution_ms` | 1800000 | Worker execution |
| `custody_ms` | 1800000 | Total custody of one attempt |
| `stop_ms` | 3000 | Worker termination grace |

For example, `runner_profile_v1.RunnerProfileV1(cpu_percent: 350)` gives the
worker 3.5 cores of quota. The execution limit must fit within custody. The
installer refuses limits the host cannot represent or enforce, including a
scratch size that is not a multiple of the host page size or an inode count
too small for the mount root and attempt directory.

The installer gives systemd and the supervisor the same normalized profile.
The supervisor reads the root-owned profile through a systemd credential.
An identical installation leaves the running supervisor alone. A change
requires an exclusive lock on the stable installation-owned admission inode
under `/etc/hirsel-runner`. The admitted slot holds a shared lock through
discard. A busy runner refuses the change and keeps its current settings and
units. Installation holds the exclusive lock through reload and supervisor
readiness. If activation fails, the installer restores the previous files.
Rerun the same installation after an interruption to recover the previous
complete revision. Before converting a pre-profile supervisor, drain its
attempt, explicitly stop the supervisor and leave the attempt cgroup and scratch
empty. The replay admission journal stays in the supervisor's private state
directory across profile changes.

The supervisor admits one attempt and returns 429 when admission is closed.
It starts custody at reservation, before upload, and keeps that deadline
through execution and result retrieval. Execution also has its own deadline
starting at worker launch. The earlier deadline stops the worker. A ready
result remains available until DELETE or the original custody deadline.
The accepted PUT response includes `Hirsel-Custody-Remaining-Ms`, sampled
when the supervisor prepares the response. A disconnected request leaves
custody with the supervisor.

The worker uses a separate account, private networking, and an executable
`nosuid,nodev` tmpfs. The worker cgroup has no swap. Its compiler store keeps
up to eight native link slots in scratch, keyed by build inputs. Compatible
seeds launch separate processes from the same linked image. The supervisor
retires an attempt before returning admission credit. The system manager
reaps the entire worker cgroup, the scratch mount stops, and the supervisor
discards input and results. The supervisor fences the previous worker at
startup. The private journal retains up to 1,048,576 principal/attempt digests
and refuses further submissions when full. Run the Linux system-manager law
with `python3 tools/tests/test_runner_host.py HIRSEL` as root on a fresh
disposable machine with the installed compiler.

A runner can publish determined native passes to a tester Depot. Provision
`/etc/hirsel-runner/signing_key` as a mode-0600 PKCS#8 Ed25519 key and
`verdict.hcfg` as a mode-0600 `user_v1.Config` listing that public key in
`cache.trusted_testers` as `Tester(key: "<hex>", tier: Sentinel)`. For an authenticated Depot, set
`write_auth: Some(Bearer(File("depot-token")))` and provision the corresponding
mode-0600 file in the same directory. The system manager supplies these
credentials only to the supervisor. Signing requires systemd 253 or newer
for `OpenFile=`. The manager opens a private collection descriptor for the
approved compiler. CLI startup marks inherited descriptors close-on-exec.
The supervisor checks the terminal, ordered rows, compiler and snapshot
identities and executed evidence after the attempt cgroup empties. A failed
or interrupted attempt publishes zero verdicts. The signer sends verified
records and their evidence blobs through one background publisher. A busy or
unavailable Depot can miss a publication. The guest result remains authoritative.
The publisher also writes each verified batch to a signed `file://` mirror in
`/var/cache/hirsel-runner`, beside a copy of `verdict.hcfg` as `trust.hcfg`.
The directory is group-readable by the attempt account. An attempt has no
network, so it reads passes from this mirror through `HIRSEL_TEST_DEPOT`. It
trusts the same testers, tiers, epochs and namespace and holds no signing key
or Depot token. The second attempt on an unchanged test is served from the
mirror instead of starting cold. An attempt never writes to the mirror.

The launcher reads optional overrides from `/etc/hirsel/host.hcfg` (type `host_v1.Host`).
The [launch settings](../launch-settings.md) specify bounds including `host.max_places`
and `host.idle_ms`. Reopening a catalog refuses a live-group limit below its durable Dirty count.
The host pages its group catalog by [`host.operator.workload_page`](../launch-settings.md#host-operator-workload-page).
It retains [`host.operator.event_retention`](../launch-settings.md#host-operator-event-retention) lifecycle events
and returns up to [`host.operator.event_page`](../launch-settings.md#host-operator-event-page) matching events per page.
A cursor older than retained history receives the oldest available position and a gap.
The service uses `/var/lib/hirsel` as its state directory `S`. The launcher binds
`S/launcher.sock` and `S/operator.sock` with mode 0600 and creates `S/catalog`. The released `hirsel` executable embeds the native
`platform_main` image in an ELF section on Linux and a signed Mach-O section on macOS.
Each attached Front debits its quoted grant from the ingress root for the lifetime of the
attachment. The stock platform image's root allowance is set in the [toolchain product](../../tools/toolchain-dist/product.hcfg).
The launcher stages that image in a private temporary directory for its lifetime and
starts it with working directory S and the program-visible argv
`platform_main ctl launcher.sock N M operator.sock` followed by the resolved operator, restart and collection bounds. Direct launcher invocations can
select an external host with `--platform-host FILE`. The host's grants are compiled into the image.
Its `Dir` is `/proc/self/cwd/catalog` on Linux and `./catalog` on macOS. Its Net root `ctl`
is `/proc/self/cwd` on Linux and `.` on macOS, with `UnixConnect ctl launcher.sock` and
`UnixListen ctl operator.sock` and `UnixListen ctl fleet-link.sock`, beside Clock, Random
and Tasks. The offline pin reader
uses the same `Dir` path. The store backup and restore helper's two `Dir` grants are the
first inherited slots, `/proc/self/fd/8` and `/proc/self/fd/9` on Linux and `/dev/fd/8` and
`/dev/fd/9` on macOS. The CLI starts each installed helper with the launcher services its
launch section declares, as `hirsel run` does, so a helper with a `Resolve` rule gets the
resolver on descriptor 4.
Nothing in the host changes its working directory. A missing host image ends the launcher
with status 74.

**The admission envelope.** The launcher binds the six `admission.*` settings from
compiled defaults, optional fields of `Host.admission`, or CLI assignments.
A field set twice refuses startup. `closure_objects` also fixes the outstanding
object-count reservation. The decoder bounds nesting independently.
The launcher publishes its effective bounds in `S/admission` before opening the
operator socket. An attested publisher reads them before uploading a release.
The envelope governs new admissions. Previously admitted releases keep
their assembly records and can still start, replay, or be collected after a grant changes.

**The operator listener.** The launcher passes the operator listener as descriptor 3 and
names it in `HIRSEL_OPERATOR_LISTEN=PPID:3:UID:DEV:INO`: the launcher's PID, the descriptor,
the operator's UID (the launcher's effective UID) and the device and inode of the socket file
the launcher bound it at, read while that file's path still resolved. The host's runtime takes
it at startup only when PPID is its parent and the descriptor is a listening `AF_UNIX` stream
socket, marks it close-on-exec and removes the variable. The host's first `listen_unix` adopts
it, and only when the socket the grant's root and path name has that device and inode; any
other first listen is Denied. The socket's own address is not consulted: the launcher may bind
through a `/proc/self/fd` path to a directory descriptor the host never holds. Accept on the adopted listener reads the peer's `SO_PEERCRED` and
closes a connection from any other UID before the program sees it. No other listener is
affected, and a tenant never receives descriptor 3 or the variable.

**The control peer.** While the launcher runs a bootstrap host, a connection to launcher.sock
is accepted as the session only when its `SO_PEERCRED` PID is the live host's; any other is
closed before it can replace the session or end its fence.

**Restart.** The launcher watches the host's pidfd in its one epoll set. When the host ends
with 75, by a signal or with any status other than 64 and 74, the launcher reaps it and
starts it again with the same argv: at once the first time, then with a doubling delay from
[`host.restart.backoff_first`](../launch-settings.md#host-restart-backoff-first)
through [`host.restart.max`](../launch-settings.md#host-restart-max).
A run lasting [`host.restart.healthy_reset`](../launch-settings.md#host-restart-healthy-reset) resets the delay. Groups, listeners, retained
cutover replies and cgroups stay live across the restart, and the new host's `Hello`
reconciles them. A host that ends 64 (usage) or 74 (catalog or installation) is not started
again: the launcher ends with that status.

**Operator loop.** Beside the launcher reader and both alarms, an accept task posts each
operator connection into the host's one queue, a reader task per connection posts its
frames, and a writer task per connection sends its answers in order. A logical reply is
bounded by [`host.operator.reply_bytes`](../launch-settings.md#host-operator-reply-bytes). One larger than the 16 MiB frame limit is sent as ordered `Part` chunks
whose frames fit that limit. The host charges queued frames, including the frame being
written, for their wire bytes. The connection's byte budget fits one maximum-size reply
with all its frame headers. The host funds the complete encoding and its frames before
queueing any part. The client reserves the declared total and delivers only the complete
ordered result. Each completed write releases its charge. The host detaches a
connection on a reply over the logical bound, a queue over its byte budget, or a write
failure. A `Begin` before the session's inventory is
reconciled is answered `Error(Busy)`.

### The operator socket

An operator exchange has one transport-authenticated principal. On
`STATE/operator.sock` the launcher passes its passive Unix listener to the host.
The state directory has mode 0700 and the socket has mode 0600. Before accepting
a frame, the listener checks the peer's effective UID against the operator UID.
The principal is `Uid(u32)`.

On Wire the exchange uses one client-initiated bidirectional QUIC stream, ALPN
`hirsel-operator/1`, TLS 1.3 mutual Ed25519 authentication and no early data.
The client pins the host key. The launcher extracts the 32-byte Ed25519 public key
from the peer's authenticated SPKI after CertificateVerify. The principal is
`Key(Bytes)`. Before decoding each Ask, including Data, EndInput, Confirm and
Decide, the host checks the key against the catalog's enrolled operator keys.
An unknown or revoked key receives `Error(Denied)` and the exchange closes.

The launcher offers a stream to the host with control event 29,
`OperatorOffer(slot: u64, key: Bytes, pairing: bool)`, on `STATE/launcher.sock`.
The host connects to `STATE/launcher-operator.sock` and sends a frame with length
8 and the little-endian slot. The launcher accepts the host process for this
generation and consumes the offer once. For an operator stream it forwards Ask
frames to the host and forwards all Answer frames back as they arrive, including
unsolicited progress, parts and the terminal answer. Transport loss closes the
relay and detaches the exchange. No operator frame supplies the principal.

#### Operator pairing

`host.operator_listen` binds QUIC on UDP and pairing on TCP at the
same address and port. TLS uses RFC 7250 raw public keys with canonical
RFC 8410 Ed25519 SPKI. The client verifies the pinned key and TLS verifies
possession on both sides. The catalog checks enrollment separately.

The founder issues invitations through its private pairing socket to the operator
UID. Each file contains a format identifier, a random 128-bit slot, the expiry
(Unix seconds), the founder's ML-DSA-65 public key and 256 random secret bits.
The issuer creates a new regular file with mode 0600. The workstation reads an
owned regular file of that mode. Transfer the invitation over a confidential,
authenticated out-of-band channel. Neither endpoint logs or echoes its contents.
The public connection carries a proof of secret possession.

Each endpoint creates its pairing identity on first use as a mode-0600,
seed-only RFC 9881 PKCS#8 file named `operator-pair-mldsa65.pk8`. The founder
keeps it in STATE and the workstation in its login configuration directory.
Login disables core dumps before reading the invitation. It clears its
in-memory invitation secret when the exchange ends and removes the consumed
file after saving the context. A claimed or expired invitation grants no
further access. Restarting the founder invalidates every outstanding copy.

The founder retains up to 32 live slots in memory for 120 seconds. Restart
forgets them. The founder records the Unix expiry and a monotonic deadline at
issue. Either deadline ends the invitation, so moving the wall clock back
cannot extend the slot. Only the founder evaluates these deadlines. A claim
atomically removes the slot and its secret before the founder replies. The
founder clears the raw secret at claim and retains the HMAC verifier for that exchange. The founder discards unclaimed
secrets at the monotonic deadline.
Both endpoints have a private ML-DSA-65 pairing identity. The pairing transcript
binds the protocol version, slot, expiry, both pairing public keys, both
Ed25519 transport keys, a fresh 256-bit nonce from each endpoint and the catalog
StoreId. Fixed-width fields and distinct founder challenge, workstation
redemption and founder acknowledgment domains identify each signed message.
The workstation verifies the founder's challenge against its invitation before
sending an ML-DSA-65 signature and an HMAC-SHA-256 proof under the secret.
The founder verifies the HMAC and both endpoint signatures and checks the deadline before offering the
bound workstation transport key for enrollment.

The file is the concatenation of ASCII `HOPAIR02`, the slot, the little-endian
u64 expiry, the 1952-byte founder public key and the 32-byte secret. Each TCP
frame has a little-endian u32 length and an exact-size payload. The workstation
hello contains the slot, workstation nonce, workstation transport key and
workstation pairing key, in order. The founder hello contains the founder nonce,
founder transport key and little-endian u128 StoreId. The transcript is ASCII
`hirsel-operator-pair/2`, one role byte, the file expiry, the founder pairing
key, the workstation hello and the founder hello, concatenated. The HMAC and
every signature take the whole transcript as input. The founder uses its own
slot record, key and catalog identity. The founder signs with ML-DSA-65 for
roles `H` (challenge) and `A` (acknowledgment) and with its Ed25519 transport
key for role `h`. The workstation computes its HMAC and ML-DSA-65 signature
for role `C` and signs with its Ed25519 transport key for role `c`. Pure
ML-DSA-65 (FIPS 204) uses an empty context string and fresh signing randomness.
Pairing keys sign only these messages. Each peer validates the canonical,
prime-order Ed25519 key in the hello and checks proof of possession under it.
The founder sends its hello, its ML-DSA challenge and its Ed25519 signature
in separate frames. The workstation sends its MAC, its ML-DSA signature and
its Ed25519 signature in separate frames. The last frame carries the founder
acknowledgment. The listener accepts only this version. Any other hello size
is refused. A refusal sends a single zero byte in a frame or closes the exchange.

| Condition | Required result |
| --- | --- |
| Unknown, already claimed or concurrently claimed slot | Refuse the losing claim before enrollment. |
| Expired at claim or before enrollment | Refuse enrollment. |
| Founder challenge fails under the pinned founder key | Withhold workstation proofs and refuse login. |
| Malformed invitation, modified expiry or incorrect secret | Refuse pairing and leave the context untouched. |
| Workstation HMAC or signature belongs to another endpoint or transcript | Refuse enrollment. All three proofs must verify over the founder's transcript with their assigned roles. |
| Founder transport proof fails | Withhold workstation proofs and refuse login. |
| Catalog refuses enrollment or the founder acknowledgment fails verification | Refuse login and leave the context untouched. |

The launcher offers the authenticated transport key with `pairing = true`.
The host commits and syncs enrollment and returns `OperatorKeyAnswer(key, true)`.
Only then does the founder sign its acknowledgment of this transcript. The
workstation verifies the acknowledgment before saving the context. A lost
acknowledgment can be recovered by issuing a new invitation for the same keys.
The invitation pin authenticates the founder's ML-DSA-65 key. The secret
authorizes its holder to enroll. The workstation proves possession of its own
ML-DSA-65 key. The catalog enrolls the workstation's Ed25519 key and the
workstation saves the founder's Ed25519 pin. Subsequent operator sessions
authenticate with these transport keys. Neither endpoint stores its peer's
ML-DSA-65 public key as an operator credential.

For each claim the founder writes the public slot, peer address and outcome
to the service journal, including the SHA-256 transport key fingerprint for a
confirmed enrollment. An interrupted catalog handoff can have an unconfirmed
outcome. Journal records exclude secrets and proof bytes.

Remote enrollment requires an invitation. After revocation the catalog refuses
the key before decoding its next Ask, including Data, EndInput, Confirm or Decide
in an open exchange. Tenants receive none of the control, handoff, pairing or
operator sockets.

#### The Fleet link listener

The Fleet link endpoint (fleet.md FLT-4) is a relay that faces the network, so it is not
the operator and holds no grant on `operator.sock`. The host binds a second listener,
`STATE/fleet-link.sock` (socket node 0600), after it adopts the operator's, and the
endpoint connects there. Before it starts a host, the launcher removes the socket node the
last host left. A connection on this listener carries the operator socket's frames and
codec, and the host answers node and registration reads, signed assignments, move orders and
signed genesis fences on it. Every other
request, a `PinnedAsk` included, is answered `Error(Denied, …)` before the host acts on it,
so nothing sent there deploys, backs up, takes a snapshot or reads a desk frame
(RUNNER-SPEC §14.13). (`platform.link_asked`.)

One connection carries one exchange. Each frame is a little-endian u32 byte length followed
by exactly one value-codec sum; the length excludes itself and is at most 16 MiB. Tags are
u32 in each direction's own namespace, in the declared order of `operator.Ask` and
`operator.Answer`. D is a client-generated random 16-byte request ID (Bytes), A a
host-generated `Attempt(hi, lo)`, G a `Group(name, incarnation)`, H 32 bytes and I a 16-byte
recording ID. A wrong length, an unknown tag, trailing bytes or an out-of-phase frame is
answered `Error(Protocol)` and closes only that exchange.

| Operator → host | Payload and rule |
|---|---|
| 0 Begin(D, precondition, input, foreign, exec, registration, stopAtPlan) | Bind the observed group, incarnation, predecessor, assembly, store identity and policy digest. An attested input names its root R alone: the host first admits R from its code store. When the launcher reports R missing from its code store (the typed MissingRecipe(R) failure, and no other), the host answers `Need [RecipeKey(R)]` once, the client meets it with the recipe's bytes in Data frames and EndInput, and the host admits those bytes as Attested; that admission's verdict is final. A recipe the host holds is therefore not sent again, and no frame carries a whole recipe. An owner that hangs up before the recipe is streamed ends the admission. A publication names R in the host store. Source names a manifest and gate setting. The registration is the group's document: the host compares its class lines with the recorded class rows, and a line it adds, changes or drops holds the deploy at a class decision before anything is admitted ("The class line"). |
| 1 Data(D, A, bytes) | One nonempty chunk of the admission byte stream, only on the connection that owns D's upload under A. For a source it is the needed blobs' bytes ("Source by content"). |
| 2 EndInput(D, A) | Ends that stream. A publication, and an attested input whose recipe the host holds, needs neither Data nor EndInput. |
| 3 Confirm(D, A, displayHash) | Confirms the exact display the client checked, printed and flushed: displayHash is SHA-256 over the display's UTF-8 bytes. Any other hash is `Error(Denied)`. |
| 4 Status(D) | Returns State, or `Error(UnknownRequest)`. Does no work. |
| 5 ResolvePin(I) | Returns Pin, looked up at the host's wall clock in Unix seconds, or `Error(Store)`. |
| 6 LookupGroup(name) | Returns GroupInfo(G) for the registered incarnation, or `Error(UnknownGroup)`, also while the group is still registering. |
| 7 Register(D, registration, input, foreign, exec, precondition, stopAtPlan) | Propose creation against observed absence. The first decision covers the initial group bindings. |
| 8 Decide(D, planDigest, verdict) | Refuse or approve with exact fates for the held plan. A digest mismatch returns the current plan. |
| 9 Backup(group) | Request backup work for this group. |
| 10 Identify, 11 Pinned(hi, lo, request) | Identify the catalog and check its identity on the exchange. |
| 12 ObserveGroup(name), 13 Plan(D) | Return the observed precondition or the operation’s current plan and digest. |
| 22 Snapshot(group) | Take the catalog snapshot of the group's store at its Ready serving place's head (STORE-SPEC §1.2 "The catalog snapshot"). It holds the group's backup slot: a deploy or backup in flight is `Error(Busy)`, and a cold group is `Error(Conflict)` naming its store directory. |
| 24 Desk(group, incarnation, pin, frame) | One Store desk read frame for the group's served store ([RUNNER-SPEC §14.13](../../core/programs/runner/RUNNER-SPEC.md#1413-the-host-desk-service)). `incarnation` is optional, `pin` is 0 to pin the head or a pin an earlier answer gave, and `frame` is a `store.desk_frame` request body. It takes no slot: a deploy or backup in flight is `Error(Busy)`, a cold group `Error(Conflict)` naming its store directory, another incarnation `Error(UnknownGroup)`. |
| 25 TapeCapture(group, incarnation, durationMs) | Either authenticated operator principal may request [one recorded serving start](#targeted-capture). An empty group or zero duration is `Error(Invalid)`. A missing group or mismatched incarnation is `Error(UnknownGroup)`. Success returns the complete encrypted tape on the pinned exchange. |
| 50 TapeNext(id, offset) | Continue a capture on the same pinned connection after a nonfinal part. The 16-byte recording ID and next byte offset must match the preceding part. |
| 30 LauncherIncident | Returns the launcher incident known to the host. Does no work. |
| 33 SetOperatorKey(key, enabled) | Only the local `Uid` may enroll or revoke the raw Ed25519 key. A remote `Key` receives `Error(Denied)`. A key with the wrong length, a noncanonical encoding or small order is `Error(Invalid)`. |
| 34 FenceGenesis(place, node, incarnation, generation, signature) | Verify the Fleet signature and raise the durable Place generation floor. |
| 35 CatalogAttestation | Return the catalog attestation public key to the enrollment helper on the operator socket. |
| 36 Bounds | Report the host bounds used by the paired operator client. |
| 37 RestorePlan(D, source, selector, destination) | Plan a restore using explicit absolute host paths and the ordinary Store planner. The launcher binds D to the exact request and saves the plan before answering. This request writes no restored child. |
| 38 RestoreGet(D) | Read the held plan or observe its receipt. |
| 39 RestoreDecide(D, H, approved) | Record one verdict for the exact restore digest. Approval publishes a fresh Store at the reviewed destination. |
| 46 OperatorKeys | Return the enrolled raw Ed25519 keys in catalog order. A remote `Key` receives `Error(Denied)`. |
| QuotaGet(tenant) | Either authenticated operator principal may read the tenant quota and usage from one catalog snapshot. |
| QuotaSet(tenant, limits) | Replace the tenant quota. Requires `Pinned` and either authenticated operator principal. |
| QuotaClear(tenant) | Delete the quota row only. Requires `Pinned` and either authenticated operator principal. |

Quota requests use the same nonempty, Store-bounded tenant key as registration.
The variants follow `HorizonReleaseReplyAsk` in the operator codec. `QuotaLimits`
encodes groups and live as `u64`, then template bytes as `Option[u64]` and deploy
rate as `Option[QuotaRate]`, followed by `fork: Option[ForkBudget]`. `QuotaRate`
holds calls and positive window_ms, both `u64`. The fork budget contains five
`u64` fields in order: tenant capture bytes, tenant peak reseal bytes, worker
slots, per-job capture bytes and per-job reseal bytes. These limits apply to the
addressed Catalog. A tenant owner spanning Catalogs provisions disjoint shares.
A fork admission reserves both per-job byte allowances and one worker slot in
the same transaction as the private job. Contention or an unassigned budget
answers Busy. Replacing or clearing a quota cannot invalidate outstanding charges.

Restore requests require the Catalog pin and either authenticated operator principal.
The Catalog forwards the request to the launcher. Launcher Request 27 and Event 30
carry the operator connection number and an encoded Ask or Answer. The launcher
keeps the operation receipt under the Catalog identity in its state directory.
A restore operation outlives its exchange and can be observed through the same
Catalog after reconnecting.

A Bucket adoption uses Register with a published restore receipt and a host-owned
destination profile. The launcher checks the profile coordinates against the
receipt, verifies the restored Store graph and genesis claim, and describes the
assembly. On a local assembly miss, a recovery that names the host's read-only Place
source profile fetches the receipt's recipe and answers the verifier's Need from
that profile's code prefix. The launcher checks the rebuilt assembly identity before
describing it. The Catalog checks the assembly against the restored release
binding and requires the parent Store to have completed retirement if it was
registered. Standalone Bucket adoption requires a dedicated assembly. Admission
refuses a restored release bound to a packed assembly before installing the group.
When the Catalog still holds the parent Store's activation, adoption checks its
tenant, assembly and release binding and installs its file generation with the child.
The standalone seat and expected genesis claim commit with the new
StoreId. The first serving open uses that claim as its conditional predecessor.
Routing waits for the matching `PlaceOpened`. A Fleet-managed seat requires a
signed assignment.

| Host → operator | Payload and rule |
|---|---|
| 0 State(D, principal, G, input, phase) | A committed snapshot. `input` is Register's input type: a Begin's source appears as Source(manifest), without its gate. Phase tags 0 AwaitInput(A), 1 Admitting(A), 2 AwaitConfirm(A), 3 Assembling(A), 4 Preparing(A), 5 Pending(A, v), 6 Undecided(A, v, reason), 7 Installed(v, assembly, report), 8 Failed(class, detail, report), 9 AwaitDecision(decision), with `decision` the settler's `Decision` ("Holds and decisions"). Installed and Failed are terminal and end the exchange. AwaitDecision holds no attempt. A creation proposal reports incarnation 0 until approval reserves its incarnation. The input remains bound to D. |
| 1 Need(D, A, keys, last) | One of the launcher's ordered parts of the missing set (`List[Wanted]`, bool), or, for a source, of the blobs the group's blob set lacks (`Wanted` gains 5 BlobKey(H), after the four object kinds' tags 0 to 4). |
| 2 Display(D, A, R, text) | The exact Foreign and Exec text to confirm, bound to the verified R. No child runs before it is confirmed. |
| 3 Pin(resolved) | 0 Found(assembly) or 1 Gone. |
| 4 Error(class, detail) | Class tags 0 Protocol, 1 Denied, 2 UnknownRequest, 3 UnknownGroup, 4 Conflict, 5 Busy, 6 Full, 7 Invalid, 8 Unassembled, 9 Store, 10 Uncompiled, 11 NotInstalledAfterRecovery, 12 Exhausted, 13 Red. Uncompiled carries a source's checker diagnostics; Exhausted is a source whose compile ran out of memory. Red is a gated source whose tests were not all green; its detail names each test that failed, stopped, did not start or had not ended by the admission deadline, with its outcome ("The law gate"). A trigger report with a held run that has no fate, or with an `entries` path that is the entry path of no pending run and of no entry OLD or NEW registers, holds the request for a decision and fails nothing; the former class 13 `Unsettled` is deleted. Failed uses the same classes. An exchange error never changes another request's outcome. |
| 5 GroupInfo(G) | A group lookup's result. |
| 6 Part(total, offset, bytes) | One in-order chunk of an encoded reply larger than one frame, from offset zero, contiguous, ending exactly at total. |
| 17 Snapshot(G, bytes) | The codec bytes of the group's `store.CatalogSnapshot`, taken by its serving place: the host sends it `HostSnapshot` (runner `HostCommand` tag 8) and relays its `PlaceSnapshot(bytes)` (`HostReply` tag 15). |
| 18 Desk(G, pin, reply) | The pin the frame was answered at (0 when it was refused without one) and the `store.desk_frame` reply body, from the group's serving place: the host sends it `HostDesk(ask, asker, pin, frame)` (runner `HostCommand` tag 9) with asker `DeskOperator` and relays its `PlaceDesk(ask, pin, reply, note)` (`HostReply` tag 16). |
| 36 TapePart(id, offset, bytes, last) | A nonempty consecutive part of the encrypted Run tape. The first offset is zero. Only the final part closes the exchange. |
| 21 LauncherIncident(incident) | An `Option[LauncherIncident]`. Incident tag 0 is `TelemetryRefusedSettings`, a Telemetry Unit exit with status 64. |
| 24 OperatorKey(key, enabled) | Confirms the catalog synced the requested enrollment or revocation. |
| 33 OperatorKeys(keys) | The local operator’s snapshot of the enrolled 32-byte transport keys. |
| 25 CatalogAttestation(key) | The catalog's Ed25519 public key for Fleet receipts. |
| 27 Bounds(bounds) | The host bounds for the paired operator client. |
| 28 Restore(bytes) | JSON containing the restore result and operation receipt, the current outcome and the immutable held plan facts. |
| Quota(tenant, limits, usage) | `limits` is `Option[QuotaLimits]`. Usage encodes eight `u64` fields in order: groups, live, template bytes, deploy deadline in Unix milliseconds, deploy calls, reserved fork capture bytes, reserved fork reseal bytes and reserved fork workers. |

A report is (fetchNs, assembleNs, pause, preview): two `Option[u64]`, a pause (0 NotStarted,
1 AwaitWrite, 2 Measured(ns), 3 MeasurementLost, 4 StartFailed(detail)) and the deploy's
preview ("Deploy preview"), whose parts not yet computed when the deploy ended are empty.

**Durable identity.** The catalog keeps one `requests` row per D: its canonical Begin bytes,
the first submitter, G, input, current attempt, admission deadline and status. An operator
receipt names Uid or Key. A Hub upgrade names its Hub group and Places parameter in
`HubClass(group, param)` (principal tag 2).
All authorized transports use the same canonical bytes and D. Replaying a request
over another transport returns the same committed State, including its original
principal. Transport metadata is outside the intent and plan digests. The status starts `Open`, becomes
`Held(Decision)` while awaiting a decision, and returns to `Open` when approval repeats
admission. Finishing the request replaces its status with `Done(Phase)`, which keeps only
the terminal phase. The catalog also keeps one `active` row per group naming its active
request. The first transaction for a new D binds it to its Begin bytes and allocates A
from a durable counter before any launcher request. A Begin whose D is known is looked up
before any wake or admission. Different bytes
for that D are `Error(Conflict)`. Identical bytes return the request's current state and may
attach to its work: while another connection owns it, this one gets the snapshot and closes.
Each terminal deploy row and its request's terminal phase are written in one transaction, so a
retried D after any loss of the host reads the recorded outcome and admits nothing. Terminal
records outlive later deploys and the group's removal (removal fails the group's open
request); they are history, never collection roots.

**The disconnect boundary.** Before the input is complete or a required confirmation
arrives, losing the owning connection makes progress impossible. The host sends
`Release(A)`, drops the admission, and keeps D waiting for its input. An identical Begin
takes the upload again under a fresh A and repeats admission and Need from byte zero, under
the request's original deadline ([`host.operator.admission_ms`](../launch-settings.md#host-operator-admission-ms) after its first Begin); a request that reaches its
deadline without input fails durably `Invalid`. A complete input goes on without its
connection: EOF only detaches the observer, and a later Begin or Status reads the outcome. A
wall alarm expires active admission stages at their deadline. Expiry fails the request
durably, releases the launcher attempt and kills a template Describe child if one is active. A
new launcher session (`Hello`) cancels every running admission; its owner is told
`Error(Busy)` and resends the same Begin. An admission refusal (overlap memory) and `AdmissionFailed`
are D's durable `Failed`. A request held in AwaitDecision has no attempt and no deadline: it
outlives its connection and the host's restart, and ends at a Decide or when a later Begin of
its group supersedes it (`Failed(Denied)`).

**Registering a group.** A Register is a Begin for a group that does not exist yet, under
the same durable identity: a known D attaches or is a Conflict exactly as a Begin's. For a new D, the host saves a creation plan against the observed absence and name generation.
Approval rechecks both and records the group's catalog row under a new incarnation, with no assembly
and **no wake row**, charges the tenant's group quota, and writes D's request and active rows
with a fresh A. The host then sends `Bind` for the group's listener and only after it the
`Admit` of the first release, whose approvals have no OLD (the summary's old root limit is 0
and every grant is new). This fresh attempt may use the launcher's pass under the
admission rules above. The phases are a Begin's: Need, Data, EndInput, Display, Confirm and
Assembling. A group without a wake row is *registering*: no arrival, due wake or dirty scan
reaches it, LookupGroup and Begin answer `UnknownGroup`, and collection names no root for
it. When its release is assembled, one transaction makes it the group's assembly at
activation 0, gives the group its wake row and leaves D waiting for its Store
(`AwaitStore(report)`). The host then sends `Release(A)` and wakes the group, whose first
serving start at activation 0 on its empty store is its genesis ("Place activation"). The
first start that opens the Store records D `Installed(activation, assembly, report)` with
the opened activation. If the wake is refused, or the start ends before opening and is not
retried at once, D records `Installed(activation, assembly, report)` with pause
`StartFailed(detail)` instead; the group stays registered and keeps its retries. A registration that
fails (an admission failure, a refused confirmation, a lost deadline, or a listener the
launcher cannot bind) records D `Failed` and removes the group row and its quota charge in
the same transaction, then sends `Close` for its listener, so the name can be registered
again. A name already in the catalog is `Error(Conflict)`, unless its registration is still
running, which is `Error(Busy)`; a registration whose input outlived its deadline fails there
and frees the name. A second group naming a store directory another group already holds is
`Error(Conflict)`. A Register before the host has reconciled with the launcher is
`Error(Busy)`.

**Recording a serving start.** The platform passes the registered `args` to every serving start.
With `record` set, each start opens its tape before guest entry and each helper owns its
[stream](../recording.md#local-scheduler-order) from entry through exit. The 16-byte recording
ID contains the deployment group's incarnation and the start's generation, each a little-endian u64, so no
two starts share one and a start sent again after a host restart names the same pin; its
destination is `dir/<ID in lowercase hex>.tape`. The pin (ID → assembly, expiry = the
host's wall clock in Unix seconds + retentionSeconds) is written in the transaction that
allocates the start's generation, so no recording runs before its pin is durable. Registration and each subsequent deploy request
a recording image through `Approvals.recording`. Admission refuses a foreign call before assembly.

### The operator CLI

The service owns `S=/var/lib/hirsel` (or the `--state` directory) with mode 0700. Run local operator commands
as the `hirsel` service user. Repeating `hirsel up` preserves an unchanged running service,
updates Hirsel-managed unit files in place when options or binary paths change, and refuses
to overwrite foreign unit files or occupy an already-bound public port.

Set `operator_listen: Some("IP:PORT")` in `/etc/hirsel/host.hcfg` to enable
pairing over TCP and operator exchanges over QUIC. The listener is off by default.

The client uses the active login context or the one named by `--context`.
The remote client reads the host's limits with pinned `BoundsAsk` (tag 36).
`BoundsAnswer` (tag 27) gives the recipe, closure, object, decode, member, edge,
source, manifest and reply limits, followed by the host state directory and native target.
The launcher passes these values to its catalog process at startup. The client uses
the state directory to lower default deployment bindings and checks an attested recipe's
target against the host. It generates D unless `--request-id HEX`
names it, saves the request locally and prints its ID before submission. A
client can reconnect with the same D and read the recorded outcome. A terminal outcome prints
one JSON object on stdout: the request, group, incarnation, phase and, when installed, the
activation, assembly and report.

The CLI submits with `hirsel deploy [DIR] [--source ROOT | --recipe R]`. Every deploy carries the group policy lowered from the manifest. For creation the host records the observed absence and name generation before the first decision. Approval reserves the name, incarnation and tenant quota in one catalog transaction. A definitive genesis failure releases the reservation. The name retains its last generation after removal.

The operator reads `hirsel op get OP` and decides with `hirsel op decide OP [--decision FILE]`. Both require the pinned catalog identity. Each plan uses SHA-256 of the canonical value-codec encoding of `DeployPlan`, including its versioned domain, authority, original intent, subject, input and computed stage facts. A fresh attempt preserves the digest when those facts match. An approval covers only that stage. The host compares the exact Foreign/Exec display bytes again at admission and the client flushes them to stderr before Confirm. At prepare the host compares the observed entries, trigger inventory and OLD's validated migration. OLD verifies held identities and fates against its exported pending table before reserving the import.

The finite envelope, caller receipt, plan and wait contracts are specified in [the CLI specification](cli.md).

### Deploy preview

Every deploy carries a preview of what NEW changes against OLD, in three parts. The host
builds it; the agent or person who proposed the release holds no deploy authority over it.

- **The grant diff.** The launcher's `Admitted` summary names every authority NEW's recipe
  gains or loses against OLD's approved recipe, as two sorted lists of lines (`added`,
  `removed`). A line is one value of a `Dir`, `Net`, `Env` or `Foreign` grant (`Dir=/data`,
  `Net=RULE`), one whole `Exec`, `Secret` or `Cred` binding with its policy digest when it
  has one (a `Secret` line names its source and patterns, never a secret's value), or one
  other capability by name (`Clock`), or one whole `Places` class ("Place classes" below).
  The program's own arguments (`Args`) are not
  authority and make no line. A registration has no OLD, so its diff is empty.
- **The entries.** Every entry OLD or NEW exports, by code identity and sorted by it:
  `added` (OLD lacks it), `removed` (NEW lacks it), and for an entry both export `changed`
  or `unchanged` by `code.revision` (PROG-9). The revision covers everything the entry
  reaches, so a release that swaps one function changes exactly the entries that reach it.
  OLD's side is its describe answer, NEW's the preview child's.
- **The triggers.** The prepare child's pending trigger report ("Preparing the pending
  trigger report"), which the launcher relays as that child's answer when it exits 0. A
  prepare child that exits 0 without one fails the deploy. Each `held` group shows the fate
  the activation gives it. A report with a `held` group that has no fate, or with an
  `unmatched` path, holds the request for a decision ("Holds and decisions" below): OLD's export
  is aborted once, and OLD keeps serving with its store unchanged (RUNNER-SPEC §14.6 "The
  activation fate").

The report of every terminal phase carries the preview as far as it was computed.

**Activation.** An operator's ordinary deploy with unchanged authority, no confirmation display, settled triggers
and an empty migration can assemble and cut over automatically. A Hub's `upgrade` cuts over
or refuses, and never holds ("Published classes" below). A nonempty diff waits for a person's decision, before `Assemble`, because every
child's authority, the preview child's included, comes from the group's approved bindings
("Child modes"). The host records the diff in the request's row in one transaction.
The request's phase is `AwaitDecision(decision)` ("Holds and decisions"). The hold has no
attempt and no deadline, survives its connection and the host's restart, and ends at a
`Decide` or when a later Begin of the group supersedes it (`Failed(Denied)`). A Decide must
name exactly the held diff: an approval records it as the request's approved diff and
repeats the admission under a fresh attempt and deadline, owned by the deciding connection,
and that admission passes the gate only when it finds the same diff; a refusal fails the
request `Denied`. Approval comes only from the operator, through the operator client
(`op decide`) on `operator.sock`. No entry of any group
decides, because NEW's code could rewrite that entry's Caller check. "Holds and decisions" below
widens the hold and the Decide from the grant diff to every fact of the settler.

Laws: L48 `deploy_admission_policy` (the hold and the decision) and L54 `deploy_preview`
(the entry diff and the trigger report), in RUNNER-SPEC §14.3; `grant_diff_names_each_authority`
in the launcher. The candidate re-run on a store fork that reports prompt-cache diffs
is separate from publishing.

### The law gate and the settler

*Specified 2026-11-25 (self-edit-gate-spec-2794, with RUNNER-SPEC v2.81), amended 2026-11-26
(self-edit-build-1c-2808, RUNNER-SPEC v2.82) and 2026-12-01 (retire-editor-principal-9067:
the editor principal is deleted, and a Published class is the one way to delegate code).
Built: the law gate (a Begin source's `gate`, self-edit-begin-source-2849), operator-decided
holds with `hirsel op decide`, the migration and runs facts from OLD's report of the bound
PREPARED with its settlement check, and source by content with per-group package roots. The
laws at the end of this section are planned.*

Every deploy request passes the same checks between its source and its cutover. This
section says what runs before a new revision serves, which facts need a decision, who gives
it, and how the cutover commits exactly what was checked. Everything not named here is the
deploy path above.

**Two principals.** A request's row records the principal that began it:

- `Operator`: the authenticated Uid or enrolled Key that submitted Begin or Register ("The operator socket"). The
  operator is the only principal that approves authority, confirms approval text or decides
  a hold.
- `Hub(class)`: an `upgrade` of a child of a Published class ("Published classes"). A Hub
  submits source through `places.publish` and has no reach to the operator socket.

There is no third principal. Code that no person approved runs only as a child of a Published
class, under grants the operator approved for that class ("Self-editing" under "Place
classes"). No socket, UID or catalog field lets an agent or a tool submit source for an
operator's group. No entry of any group approves authority, because NEW's code could rewrite
that entry's Caller check. The two principals differ only in what happens to a fact that is
not clear ("The settler").

**The law gate.** A Begin's source input `Source(manifest, gate)` asks for it when `gate` is
`true`. Only a Begin source carries a gate, and a Register is never gated. The operator may
set it, and a Hub's `publish` always does. A gated source is
admitted as `Source(tree, gate: true)`. The launcher's step 1 ("Publish and assemble")
runs these steps after `hirsel build PACKAGE --emit recipe --code-store DIR --frozen` gives H in its scratch, and before
it records H's recipe or admits `Publication(H)`; only the authority check, which reads
nothing but the tree's manifest, runs before the publish, so a denied tree compiles
nothing:

1. **The authority check, before any test runs.** Gate tests run as the launcher's OS user.
   The gate first reads the suite grants and per-test overrides from the tree's
   [`tests: Some(Tests(…))`](hcfg.md#tests) entry. A test may be granted only `Clock`,
   `Random`, `Stdout`, `Stderr`, `Tasks`, `Telemetry`, `Dir` and `ReadOnlyDir`. A directory grant must
   use a relative path with no `..` component that resolves inside the test's own fresh
   working directory (PROG-4). The gate stops with `Denied`, naming the test and the grant,
   and runs no test, when any of these holds:
   - the tree grants any test anything else (`Net`, `Env`, `Exec`, `Process`, `Secret`,
     `Cred`, `Foreign`, `InstalledDir`, `InstalledExec`, an absolute `Dir`);
   - a test's reach holds a foreign function, as `hirsel test` reports it;
   - the configuration names a property corpus or a recording.

   This is the gate's own rule, beside the group's approved bindings. A test's authority is
   never approved by a decision, because a test runs before any decision.
2. **The run.** `hirsel test PACKAGE --frozen` runs as the launcher's child in the same
   scratch, on the same files and `hirsel.lock`. It uses the launcher's compiler store,
   package store and the pass cache at `STATE/test-results` (passed as the run's cache
   root, never the user's default cache), the toolchain's memory limit and no test filter, so it runs
   every test of the package (PROG-4). Its `--json` report goes to a file in the scratch
   and is read whole, never cut at a size. Tests run in the `hirsel test` client, never in the
   compiler ([Resident compiler](cli.md#resident-compiler)).
3. **Pass storage.** The gate uses `STATE/test-results` under the launcher's account
   for [PROG-4](programs.md#prog-4-tests) passes. No test writes to it: a test's directory
   grant resolves inside its own working directory (step 1).
4. **The verdict.**
   - **Green**: every test passes, whether executed or reused. A package with no tests is
     green.
   - **Red**: any test fails, stops or does not start, or the request's admission deadline
     passes while a test runs. The launcher stops the test child and answers
     `AdmissionFailed(Red(rows))`, and the host fails D `Red` (class 13). The detail names
     each such test and its outcome.
   - **Lost**: the resident compiler's session is lost while the gate runs (cli.md: a
     `test` request "reports the lost answer"). This is never green and never a durable
     `Red`: the launcher answers `AdmissionFailed(GateLost(detail))`, the host sends
     `Release(A)` and answers the owner `Busy`, as for a lost launcher session, and the
     owner's retried Begin of the same D admits it again.

   No `--laws` strength row is read: a row is never an input to acceptance (R28,
   [laws](../laws.md)). The gate runs inside the admission deadline and holds one of the
   launcher's four admission slots while it runs. The launcher takes the deadline from
   `Admit`, so the gate has only the time left after upload and publication. A `check` or
   `test` child still running
   at the deadline is killed with its process group, and the verdict is `Red` with the one
   row `the tests had not all ended by the admission deadline`.
5. **The binding.** `Admitted`'s summary gains `gate: Option[Green(tree, H, toolchain)]`.
   Here `tree` is the SHA-256 of the tree's `launcher.Manifest` codec bytes, the bytes the
   operator's Begin carried ("Source by content"), and `toolchain`
   the launcher's toolchain identity, and the host records all three in D's row. H is the
   content of the package's sources and does not move with the toolchain, so the toolchain
   is recorded beside it. The tests and the publication are built from the same scratch files under
   `--frozen`, and one tree always gives one H, so the green verdict is the verdict of the
   code H publishes.

The gate filters correctness. It is not an authority boundary. The tree decides which tests
exist, so each settler claim below holds even when the gate is vacuous.

**The settler.** The host evaluates five facts for each request. A fact is **clear** when
it needs no person. Each fact is read from bytes that the cutover names or is bound to:

| Fact | Known at | Clear when | Read from, and bound at the cutover by |
|---|---|---|---|
| gate | before `Admitted` | `Green(tree, H)` | the launcher's summary. The cutover installs H's recipe R, its assembly record, the Describe and release that the preview reported for that record, and PREPARED for that release |
| grants | `Admitted` | the grant diff is empty | R's grant bindings against OLD's approved recipe. The cutover installs R |
| approvals | `Admitted` | R declares no Foreign definition and no Exec request | R, and the display that is bound to it |
| migration | prepare | the catalog delta (PREPARED kind 0x0082) and replacement inventory (0x0083) are both empty, so PREPARED carries no row (0x0084) | the PREPARED bytes OLD validated and bound (STORE-SPEC §3.5a M1–M3), as OLD reports them on `PlaceImported` (RUNNER-SPEC §14.3 "Preparing"), and the cutover names that digest. When no PREPARED exists, the prepare child's side report beside TRIGGERS; then nothing can cut over |
| runs | prepare | TRIGGERS has no `held` group and no `unmatched` path; or the request's fates give every held group a fate and leave no `unmatched` path. In both cases OLD's own settlement check passed | TRIGGERS, read only for the display and for a hold; the facts that clear it come from OLD's `PlaceImported` report of the bound PREPARED and from OLD's settlement check ("From check to cutover" item 4) |

- **Operator requests.** The operator's Begin is the operator's decision on its approvals
  (through Confirm) and on the fates it names. It is not a decision on the migration: the
  migration is known only at prepare, from the PREPARED that OLD bound, so a Begin cannot
  name it. A migration that is not clear holds the request at the `Prepared` stage, and
  only a Decide that shows its digest clears it ("Holds and decisions"). A grant diff
  holds the request. A held group that its fates leave unsettled, or an `unmatched`
  path, also holds the request. A gated operator request with a red gate fails `Red`.
- **Hub requests.** Authority was settled when the template was published, and the Hub's
  `upgrade` is the decision on the template's migration and on the fates it names. A fact
  that is still not clear refuses the call. A Hub request never holds, so no person is
  asked ("`upgrade`" under "Published classes").
- **"Migration clear" is exact.** Migrate stages nothing (STORE-SPEC §1.2):
  - no table is created, gets a new schema, or is migrated, renamed or dropped;
  - no index is created, rebuilt or dropped.

  An index rebuilt because its composite identity (an extractor revision or a codec
  fingerprint) changed is a migration, and
  so is a seed that keeps the name and codecs but rewrites rows: either one
  ships a replaced range. A release whose code changes but whose staged catalog is OLD's
  ships nothing, and its activation writes only the activation pair and release row.

**Holds and decisions.** A hold is the AwaitDecision of "Deploy preview", widened to every
fact. Only an operator request holds. Its phase is `AwaitDecision(decision)`, with

```text
Decision { tree: Option[H], root: Option[H], stage: Stage, grants: Grants, approvals: Option[Approvals], migration: Option[Migration], triggers: TriggerReport }
Stage = Admission | Prepared
Approvals { r: H, foreign: List[String], exec: List[String], text: String }
Migration { digest: H, changes: List[String] }
```

`tree` and `root` are the source tree's digest and its H, so the operator sees which source
they approve (`tree` is `None` for an attested or publication input, and `root` is `None`
when the source is ungated). `stage` says which facts
are computed. At `Admission`, `migration` is `None` and `triggers`
is empty because prepare has not run. At `Prepared`, every fact is computed, and an empty
part means that fact is clear. `approvals` holds R's Foreign and Exec lines and the exact
display text, as "Publish and assemble" step 3 makes them. The migration `digest` is the SHA-256 of the 0x0082 frames' payloads, in
order, followed by the 0x0083 inventory's sorted (id, kind) list. Neither frame carries the
export's head or version, which are in 0x0081, so the digest moves only when OLD's catalog
moves: a deploy, or an index build step on OLD, since a catalog record carries the index's
`state` (STORE-SPEC §3.5a "Catch-up"). The second only holds D again, which is safe.
`Inventory` is `{ id, count, digest }` and has no kind, so kind is derived: **dropped** when
the delta's change for `id` has no `after`, otherwise **empty** when `count` is 0, otherwise
**replaced**. Row counts and row digests are left out, so a change of OLD's data alone never
changes the digest. `changes` names each collection that the delta creates, gives a schema,
rebuilds, migrates, renames or drops, for display.

- **Where a hold happens.** Admission-time facts (grants, approvals) hold before
  `Assemble`, as in "Deploy preview". Every child's authority comes from the group's approved
  bindings ("Child modes"), so no preview or prepare child runs under an unapproved grant.
  Prepare-time facts (migration, runs) hold after prepare. The host aborts OLD's export
  once, as for L54's missing report, then releases the attempt and records the hold in one
  transaction, and OLD keeps serving with its store unchanged. The prepare child reports the
  migration even when an unsettled report stops it from writing PREPARED, so the migration
  and the runs hold together. A request therefore holds at most twice, once at each stage,
  until a fact changes under it. The approval given at the `Admission` stage stays in the
  approved set, so the second hold's decision shows only the prepare facts as undecided. No hold keeps an attempt, an export lease, a write pause or an assembly
  reservation. A hold has no deadline and survives its connection and the host's restart.
- **Decide(D, decision, verdict).** The operator sends it, only on `operator.sock`, with
  `verdict` `Approve(fates)` or `Refuse`. Its `decision` must equal the held one byte for
  byte, or the Decide is `Error(Denied)`. When the decision shows a held group or an
  unmatched path, an approval's `fates` replace D's recorded fates. Otherwise they must be
  `Fates(all: None, entries: [])`. An approval adds the decision
  to D's **approved set**, which holds the approved grant diff, display, migration digest
  and fates, and then repeats the admission under a fresh attempt and deadline, owned by the
  deciding connection. The repeated `Admit` carries the approved `foreign` and `exec` lines
  as its approvals. When the display it produces equals the approved `text` byte for byte,
  the Decide stands for its Confirm, and no Display or Confirm is exchanged. Any other display
  holds D again. A refusal fails D `Denied`.
- **Each repeated admission derives every fact again.** It publishes the tree again and
  continues only when it gets the recorded H. Any other H fails D `Invalid` with
  `republished root differs`. The recorded verdict stands only for the same H and the same
  toolchain identity, so the gate does not run again; under another toolchain it runs again. A fact passes when it is clear, or when
  it equals the approved value (the grant diff, the display text, the migration digest), or,
  for runs, when the approved fates give every held group a fate and leave no unmatched
  path. For fates that came from a Decide, every held group of the new report must also be
  one the approved decision showed, by (kind, entry path, argument schema, `hold`); counts
  and due times may differ. A group the decision did not show holds D again, even when
  `all` would give it a fate. The fates an operator names on its own Begin keep the first
  rule, because there `all` is the operator's stated policy. For approvals the approved value is the whole `Approvals`. A fact that differs, or that newly needs a person, holds D again with the new
  decision. Approval of one value never carries over to another.
- **The verdict is durable.** The deploy row gains `settled: Option[H]`, the digest of the
  PREPARED that the settler cleared, written in the transaction that moves the row to
  `Pending`. The host sends or re-sends a cutover only for a row whose `settled` equals the
  digest the cutover names, so a host restarted between import and settle never sends a
  cutover the settler did not clear.
- **Drift retry.** The settler evaluates the retry's own PREPARED and TRIGGERS before it
  sends the retry's cutover, and records `settled` again for the retry's digest. Any fact
  that fails the previous bullets aborts the retry's export once and holds D.
- **Supersession.** A hold ends at a Decide, or when a later Begin of the group supersedes
  it (`Failed(Denied)`).

**From check to cutover.** Once a fact is checked, nothing that commits can differ from it:

1. **Code.** D's canonical Begin bytes fix the manifest, so they fix every file by content.
   One tree gives one H, the gate's verdict is H's, and a repeated admission must give H
   again. R is H's recipe. The preview, the prepare child and the cutover all use the
   attempt's one assembly record of R. Before it accepts the import, the host checks that
   PREPARED's target Describe and release are the ones the preview reported for that record
   ("Hot deploy"). So the revision that cuts over is the revision that was tested.
2. **Grants and approvals.** The cutover installs R, whose bindings are the ones that were
   diffed. OLD's approved recipe changes only through another deploy that installs, which
   needs the group's `active` row, and D holds that row. So OLD is the same at `Admitted`
   and at the cutover.
3. **Schema.** The migration fact is a function of the PREPARED bytes whose digest OLD
   binds and the cutover names. OLD computes it while it validates those bytes and reports
   it on `PlaceImported`; the host never reads a file that the prepare child wrote beside
   PREPARED to clear it, because the prepare child runs submitted code, and
   `store.write_prepared` and its siblings are public, so that code can write any report
   it likes beside an honest PREPARED. The cutover is refused `Drift` unless OLD's head is the
   exported base. A catch-up round patches only the ranges that PREPARED ships, and a clear
   migration ships none.
4. **Runs.** The prepare child writes PREPARED only when every held row of its scan has a
   fate (RUNNER-SPEC §14.6). The rewrites that settle those rows are in PREPARED, under the
   digest that the cutover names. The prepare child's code is submitted, so OLD checks the
   settlement itself (RUNNER-SPEC §14.3 "Preparing"). OLD classifies its own pending
   rows at the exported base under NEW's identity digest and entries and the request's
   fates, derives each settled row's value, and refuses the import unless PREPARED applies
   exactly those values, whether in 0x0085 rewrites or folded into a shipped range of
   `store.triggers.pending`, and no rewrite on any other table. A request that named no
   fate settles no row, so a PREPARED that settles any run is refused. A PREPARED that
   cancels a run the request released is refused. At the final catch-up round, inside the pause, OLD
   runs the same scan on that round's base; a held row it finds that the request's fates do
   not settle aborts the export, and the request holds or, for a Hub, refuses. The settler
   never releases or cancels a run without a fate its principal gave. A run that the scan did not see stays parked by NEW's head under the
   identity guard (RUNNER-SPEC §14.6 "The identity guard"), and the next report shows it as
   held.

**Source by content.** A source is sent as a manifest, not inline:

```text
Manifest { package, grants, dirs, required_entries, files: List[ManifestFile] }
ManifestFile { path: String, digest: H, len: u64 }
```

`package`, `grants`, `dirs` and `required_entries` are the Tree's fields. `files` is sorted
by path with no repeats, and no path is a directory of another (`a` beside `a/b` is
`Invalid`). Paths follow the Tree's rules, and the lengths add up to at most the content allowance. This one form replaces the inline `Source(tree)` on the operator socket.
The launcher still receives a whole `launcher.Tree`, which the host assembles.

- **The group's blob set.** Each group has one set of blobs, kept in a host catalog table
  `blobs` keyed by (group incarnation, digest). It holds the blobs named by the manifest of
  the group's installed source and by every request of the group that is not terminal.
  Presence is per group. A digest that another group holds is still Needed, and its bytes
  must still be sent, so Need tells no group about another's content. Groups share nothing
  ("Authority groups").
- **The exchange.** After Begin, the host answers `Need(D, A, keys, last)` with
  `BlobKey(digest)` for each file whose digest the group's set lacks, in manifest order. A
  Need whose last part names no key means the input is complete, and no Data or EndInput
  follows. Otherwise Data carries the needed blobs' bytes back to back, in Need order, each
  exactly its manifest `len`, and EndInput ends them. The host hashes each blob. A digest
  that does not match, a short blob or an extra byte fails D `Invalid`, naming the path.
- **No path trust.** A blob is stored, found and compared only by its SHA-256. A path is a
  name in the manifest and nothing else. The host never opens a file by a submitted path,
  and the same bytes under two paths are one blob. The launcher writes the assembled tree
  into fresh scratch under `STATE` (mode 0700), never in a shared temporary directory,
  so no other local user reads or replaces a file of it.
- **Rooting.** D's row roots the blobs D received until D is terminal. The transaction that
  records D `Installed` makes D's manifest the group's installed manifest. The transaction
  that makes D terminal deletes every blob of the group that no remaining manifest names. A
  held request keeps its blobs, so the admission that a Decide repeats, on the operator's
  connection, reads every file from the host. An identical Begin after a lost upload Needs
  only what the set still lacks. The group's removal deletes its blobs with its rows.
- **Package roots per group.** Each group's catalog row gains `packages: List[H]`, the
  package roots the operator allows it, set by Register. A tree's
  `hirsel.lock` root outside the group's set fails with the diagnostic of an absent root,
  so one group's library is neither linked nor detected by another. The bytes are shared
  in the one package store underneath, as blobs may be.
- **Library release files.** For [`LibraryAssets`](hcfg.md), the operator binds the
  declaring package's direct alias to its published name, major and pinned root.
  A selection must agree. For source input the captured lock must identify the
  member, its edge and that published root. Only the captured workspace can
  supply an inherited alias. Attested input, including a stack member, requires
  an explicit published pin in that package and the exact read-only target grant
  in both the program and the recipe. The operator reads verified package
  content offline under the normal locator rules. A missing entry, mismatched
  identity, unavailable proof or absent asset refuses capture. Only the requested
  item 8 files enter the asset manifest. This adds no group package permission
  and requires no host lookup of the library.
- **Installs that are not source.** An install from an attested or publication input clears
  the group's installed manifest, and its blobs go when no request names them.
- **The request row** stores the manifest in place of the files. The rule that two trees fit
  one stored value no longer constrains `TREE_BYTES`.

What the host does where the rules above leave a choice, and why:

- **Limits.** [`host.operator.source_bytes`](../launch-settings.md#host-operator-source-bytes) bounds file content and
  [`host.operator.manifest_bytes`](../launch-settings.md#host-operator-manifest-bytes) bounds the encoded manifest.
  Their sum must fit the launcher frame. The CLI prices each file before reading its contents.
  A receipt binds a resumed upload to the original manifest digest. An admitted request keeps
  its original input allowance and deadline when the host reopens with smaller limits.
  The host checks the complete admission message including approvals before sending it.
  A truncated tree refuses before the launcher allocates its file bodies.
- **One key per digest.** Need names each digest once, at the first file that carries it,
  in parts of at most 4096 keys; the same bytes under two paths are sent once. A file of
  length 0 is never Needed, and its digest must be SHA-256 of no bytes, or the manifest is
  `Invalid`. So an all-present or all-empty tree Needs nothing.
- **Per-blob commit.** Each blob is stored in its own transaction as soon as its bytes hash
  to its digest, and only while D is not terminal, so a lost upload resumes from the blobs
  that arrived and a crash leaves no blob that no row could root. Blob keys are the group
  incarnation as 8 big-endian bytes, then the digest.
- **The installed manifest moves with the selected release.** The group row's `source` is
  set in the transaction that selects NEW: at the first install, and in recovery's
  selection of a new release. A non-source NEW sets it to none. Recovery that keeps OLD
  leaves it. The sweep in D's terminal transaction keeps the installed manifest's digests
  and the active unfinished request's, and deletes the rest of the group's blobs.
- **Error texts.** A blob that does not hash to its digest fails `Invalid` with "the bytes
  sent for P do not match its digest", an extra byte with "a byte follows the last needed
  blob, P", and an EndInput inside a blob with "the input ended within P".
- **The lock check comes first.** An operator group's publish reads the tree's
  `hirsel.lock` before it compiles. A pinned root outside the group's `packages` fails
  `Invalid` with "ID ROOT is not one of the group's package roots, and --frozen does not
  fetch (source S)", whether or not the shared package store holds that root, so the answer
  tells no group what another linked. A lock that is not a version 1 lock is `Invalid`.
  Register sets `packages`. This all-pins check covers operator group source only; a Hub's
  `publish` verifies its pins through its own sealed view instead ("Published classes").
- **Green names the manifest.** `Admitted.gate`'s `tree` is SHA-256 of the manifest's codec
  bytes, the bytes the operator signed off on sending, not of the assembled tree.
- **The CLI.** `hirsel deploy PACKAGE --source DIR` walks DIR: every regular
  file by its `/`-joined UTF-8 path, skipping any component that starts with `.`, and
  refusing a symbolic link or any other kind of file. PACKAGE is the package directory
  within DIR, `.` by default. Each configured grant becomes a tree grant, and its Foreign and
  Exec ones are also the request's approvals. The CLI sends the manifest, then exactly the
  blobs the host's Need names, in its order, in 256 KiB Data frames, and EndInput; nothing
  when Need names none. A source's display is shown unchecked, since only the host knows
  its H. The group document names its authorized package roots.

**Laws** (planned, platform host suite unless noted). Each names the bug it catches:

- `gate_tests_exact_revision`. A green gated tree installs a NEW whose release identity's
  revision is the entry revision of the recorded H. A repeated admission whose publish gives
  another H fails `Invalid`. Bug: the tests checked other code than the code that cut over.
- `gate_red_never_cuts_over`. A tree with one failing test fails `Red` naming it, no
  `Assemble` is sent, and OLD serves unchanged. Bug: a red gate is skipped or ignored.
- `gate_test_authority_closed` (launcher). A tree whose [`Tests` configuration](hcfg.md#tests)
  grants a test `Net`, `Exec` or an absolute `Dir` fails `Denied`, and no test child starts.
  Bug: agent-written
  test code runs with the launcher user's ambient reach.
- `settler_holds_each_fact`. Four operator trees each leave one fact unclear: a grant, a
  migration, a held run with no fate, and a fate that names an unmatched path. Each ends in
  AwaitDecision showing exactly that fact. A fifth tree, which edits one function body and
  changes no fact, installs without a Decide. Bug: the settler misses a fact, or holds a
  clean edit.
- `decide_rederives`. After an approved migration, the repeated admission derives another
  migration digest and holds again, and does not install. Bug: an approval carries over to
  a value nobody saw.
- `blob_presence_per_group`. Group B's manifest names a digest that only group A holds, so
  B gets `Need` for it. A blob whose bytes hash to another digest fails `Invalid`. Bug: a
  group probes or borrows another group's source.
- `settler_reads_bound_prepared`. A prepare child that writes an honest PREPARED with a
  dropped table and, beside it, a migration report and TRIGGERS that show nothing, holds D
  with the drop in its decision. Bug: the settler reads a file the submitted code wrote.
- `prepared_cannot_settle`. For a request that named no fate, a PREPARED whose 0x0085
  frame releases a held run, beside a TRIGGERS with nothing held, is refused by OLD and
  cuts nothing over; with approved `Release` fates, a PREPARED that applies `Cancel` to
  that run is refused. Bug: the activation commit applies a fate nobody gave.
- `decide_fates_only_shown_groups`. A decision showing one held group, approved with
  `all: Some(Release)`, holds again when the repeated admission finds a second held group.
  Bug: an approval's `all` fates a run nobody saw.

L48 `deploy_admission_policy` keeps its hold and decision cases, which now use the
`Decision` value.

**Prior art** (from the projects' documentation as known to this lane; not re-opened here):

- **ADOPTED:** GitHub branch protection's rule that the last pusher's approval does not count.
  Here the code that proposes a change never approves its authority.
- **ADAPTED:** Bazel's remote-execution `FindMissingBlobs` and upload by digest. Here presence
  is per group, not per instance, so Need cannot be used to probe across groups.
- **NOT TAKEN:** Kubernetes admission webhooks, where a policy service that a workload could
  reach decides. Here no entry of any group decides.

### Place classes

A **Place class** lets a group, the **Hub**, register Places. Each child has its own
Store, entry bindings and identity. The Hub holds the class as a `Places` entry grant and
uses it through `places.ensure`, `places.remove` and `places.list`
([CAP-5](capabilities.md#cap-5-provider-operations)). A child template can request a
delegated `Places` parameter for another approved class of its owning Hub. Classes stay
flat. The child has no class declaration or manager grant of its own.

#### The class line

The Hub's Deploy declaration binds each `Places` parameter with a `Class` entry in
`places`. Its `code` chooses the source of the child's recipe. `Code::Pinned(template)` names an
attested recipe through a Template member. `Code::Published(template, templates)` names a
Template member's package roots and sets the maximum number of templates the Hub can hold.
Both forms take the valued grant ceiling from that member's `Program.grants`. Omitting
those grants gives an empty ceiling. The child's own Store directory and seed are
identity-bound inputs. Both code sources admit the same kinds of grants, subject to the
approved values and verified executor requirements.

`children` bounds registrations, `memory_bytes` bounds each child's release, and `retire`
sets what removal does with the Store. `Keep` detaches the Store from the child. `Delete`
drains the child and frees its Store bytes. The class also declares an optional `room`
(`Room::Pool(name)` or `Room::Process`) and the default-off `fork` permission.

`origin: Some(Suffix("*.apps.example"))` gives each child a browser origin derived
from its birth. The wildcard is the initial `*.` and the only wildcard. It precedes
at least two lowercase ASCII DNS labels, each 1–63 bytes, with letters, digits and
interior hyphens. Supply internationalized labels as A-labels. The name formed with
the 41-byte `PlaceKey` fits in 253 bytes. The class refuses a trailing dot, port or
noncanonical spelling. The Catalog stores `apps.example` as the suffix.
The Hub group must declare the matching wildcard as an HTTP `FrontName` using
DNS-01. A wildcard `FrontName` defaults to DNS-01. Front name matching is ASCII
case-insensitive.

The operator approves the class line in the deploy decision before the host admits
templates. Changing any of the approved facts holds for a new decision. The CLI's
`--approve all` stops at that decision so the operator can review the exact plan. An approval
binds the values in the ceiling, including each network rule and each named Secret or
Cred binding with its source and uses. The same inclusion check requires the class
ceiling to contain the template's verified grants. A child receives the selected
template's bindings. An assignment can only narrow those bindings.

Preview shows the maximum authority. Net rules print their actual IP ranges, ports
and public-address restriction where present. DNS and TLS rules do not bind the
application protocol or HTTP origin on a socket. A Secret with `tls_send` lets the
peer return the secret bytes to the child. Births of every class in one named pool,
or in one partition of a `ScopedPool` class, share a PID, memory and seed exposure, side
channels and crash fate; preview names the pool, the partition bound and the host's
`host.places.pack_processes` pack hosts, shared by every pool. Process-owning grants
(Foreign, Exec, Stdin, Env, Compiler, Loader, Handover, unrouted UDP or Unix sockets, positive `CoreAllowances.dedicated`, and
`NetAllowances` with `busy_poll_us > 0` or `hw_timestamps: true`) force
`Room::Process` and cause preview to refuse an explicit `Room::Pool(name)` or
`Room::ScopedPool`. Preview reports the host enclosure warning.

```text
HOST: this code can act as this host's operator
```

A pinned recipe is admitted, assembled and described at class approval. Published
recipes pass those checks when the Hub publishes them. Admission, build, the law
gate and describe receive no serving grants. The law gate may bind its own test
grants within its test allowance.

The launcher checks the approved Room against the verified launch plan. It reports
the selected executor at admission and uses that selection to assemble the image.

For classes that can pack, Pinned defaults to the tenant pool and Published
defaults to a pool scoped to the tenant and class. An explicit pool name
selects that named pool. A pack host keeps its room for the life of its process.
If a class omits its room and its ceiling needs a service the packed executor
cannot supply, the launcher selects Process. An explicit Pool requires an
image the packed executor can serve.

#### Co-location affinity

A deployment may declare a `GroupAffinity` edge (`PreferSameHost`, `RequireSameHost`, or
`RequireSamePackHost`) naming an approved anchor group. `ScopedPool` fixes a birth's typed
executor partition and does not itself promise same-host placement across Fleet; `Process`
remains a dedicated process.

- **Preview and registration.** `RegisterAsk` and `BeginAsk` reject self or empty anchors,
  unregistered or retiring hard anchors on the host, and any `RequireSamePackHost` edge where
  either endpoint resolves to `Process` (including recorded groups) or where the subject and
  anchor have distinct resolved `runner.ResolvedRoom` (`PoolId`) values (`InvalidClass`).
- **Start, placement forwarding and move acceptance.** Before launching a serving child,
  forwarding `PlacementAsk`, issuing a `PlaceWant`, or accepting a Fleet assignment/move order,
  the Catalog re-checks hard-edge compatibility against the resolved `runner.ResolvedRoom` and
  refuses impossible `RequireSamePackHost` seats (`Denied` / `InvalidClass`) and unseated hard
  anchors on Fleet hosts without emitting any launcher `Start`.
- **Best-effort soft affinity and honest SLOs.** `PreferSameHost` never blocks preview, start,
  failover, or moves. Co-location residency never promises a µs latency SLO; hardware loss may
  make a hard edge unavailable.
Laws `platform_affinity_refuses_impossible_same_pack_host_at_preview` and
`platform_affinity_refuses_incompatible_start_and_move_accept`.

#### Dedicated cores

A class ceiling carries one optional `CoreAllowances { dedicated: u32 }` grant.
An omitted grant authorizes no `Cores` binding. An explicit `Cores(0)` authorizes
a zero request. Both debit zero. No other ceiling binding may name `Cores`.
Deploy preview shows `cores: N` for a declared grant. Changing the grant requires
a new operator decision. A class template may request at most the approved count
(CAP-7). Fleet reserves the approved count even when the image requests less.
A positive count requires `Room::Process` even when the template uses fewer cores.
An explicit pool or scoped pool is refused.

The launcher plans the host's whole physical cores once from its allowed CPUs.
Each process receives a disjoint lease and the remaining general pool. On Linux
the pool excludes every dedicated core's SMT siblings. The launcher retains the
lease through child exit and releases it on reap or failed start. A warm
replacement reserves a full second allowance while OLD serves. If it cannot
reserve that many cores it refuses before cutover and OLD keeps its lease.
A changed allowance takes the cold path, releasing OLD before NEW starts.
A Fleet assignment keeps its approved debit until removal. A change requires
a new placement, and a Fleet class must have no outstanding births before
replacing its allowance, as for a change of Room.

The private child argument `--hirsel-cores=N`<!-- doc-ref: external --> agrees with the image's
`--grant Cores=N`. Only the count enters launch metadata. The per-child
`HIRSEL_CORES_SETTINGS` file supplies `spin_us`, dedicated CPUs and pool CPUs.
These host choices never enter a tape. Zero grants and replay bypass placement.
An impossible cpuset, an empty general pool or a Linux shard affinity failure
refuses start before user code (exit 103). Darwin retains exclusive slots
without affinity.

#### Network allowances

A Place or Place class may declare `NetAllowances { tcp_kernel_bytes: u64,
udp_kernel_bytes: u64, busy_poll_us: u32, hw_timestamps: bool }` (default all-zero/false,
bounded by `busy_poll_us <= 50_000`).

- **Room isolation.** Declaring `busy_poll_us > 0` or `hw_timestamps == true` forces
  `Room::Process` and causes deploy preview to refuse an explicit `Room::Pool(name)` or
  `Room::ScopedPool` (`InvalidClass`), keeping busy-poll CPU burn and NIC PHC state isolated
  from shared pack-host co-tenants. Explicit `tcp_kernel_bytes > 0` alone is permitted in
  `Room::Process` or in `Room::Pool` when the host's ceiling funds the sum.
- **Deploy preview and approval.** Preview displays every non-default `NetAllowances` field.
  Changing any field changes the reviewed policy/class digest and holds for operator approval.
- **Launcher propagation.** When starting a serving child with non-default approved
  `NetAllowances`, the launcher propagates `tcp_kernel_bytes`, `udp_kernel_bytes`,
  `busy_poll_us`, and `hw_timestamps` into the child process's network settings
  (`host.tcp.kernel_bytes`, `host.udp.kernel_bytes`, `host.net.busy_poll_us`, and
  `host.net.hw_timestamps`), preserving any other inherited `HIRSEL_NETWORK_SETTINGS` fields.
- **Fleet placement.** The Catalog stamps approved `NetAllowances` onto forwarded `Placement`
  commands and signed `PlaceWant` requests so the Fleet controller enforces additive byte
  accounting and capability matching against each host's `NodeNetCapabilities`
  ([FLT-4](fleet.md#flt-4-placement-and-drain)).
Law `class_net_allowances_forces_process_displays_preview_and_holds_on_change`.

#### What `ensure` supplies

`ensure(p, key, seed)` supplies an application key and seed bytes. Through a published
class's selected template, it also selects which admitted recipe the child runs.

- **The seed.** A template can declare a `places.Seed` entry parameter
  ([CAP-4](capabilities.md#cap-4-entry-grants)). The host grants it at every start of the
  child, not only at genesis, with the seed bytes of the first `ensure`, the child's
  application key and its `PlaceKey`. A template registered by hand as an ordinary group
  has no seed to grant and does not start.
- **The bound and the charge.** `children` bounds the class. Each child is also one group
  against the Hub's tenant group quota. Both are checked and charged in the transaction
  that creates the child. At either bound `ensure` answers `Error(Full(limit))` and
  changes nothing: `Class(n)` for the class bound and `Tenant(n)` for the tenant quota,
  with `n` the bound. `remove` releases both charges in the commit that marks the child
  retiring (step 1 of "`remove`"), so each bound counts registered children only, and a
  removed child's place can be taken by a new birth under the same key.
- **Sizes.** The longest key and the longest seed are the named settings
  `host.places.key_bytes` and `host.places.seed_bytes`. A longer key or seed answers
  `Error(Full(KeyBytes(n)))` or `Error(Full(SeedBytes(n)))`, with `n` the setting, and changes
  nothing. An empty key is a key like any other.

#### `ensure_from`

`places.ensure_from(p, key, seed, parent_key, at)` registers a named sibling in the same
class. The operator must explicitly approve copying retained state between the class's children
(`fork`, off when omitted). A change holds for approval. A Published class also
requires `places.on` for the source's current template and the selected historical release.
Both application keys must satisfy all grant prefixes and the class key-size bound.
A parent outside template scope is indistinguishable from a missing parent.

`Latest`, `Version(v)`, `At(unix_ms)` and `Cut(id)` select a boundary; `Latest`,
`Version(v)` and `At(unix_ms)` select main (branch 0), while `Cut(id)` selects the exact
101-byte `CutId` (selector 3). `ensure_from` returns `Forked { ensured, cut }`, naming the
exact `CutId` the child was founded from even for convenience selectors. `At` uses recorded time
and takes the last qualifying physical transition, including equal-time ties. It cannot
round a request outside coverage to a retained boundary. Every branch, pin and catalog
row is restored from the *same* boundary. The child runs the still-approved historical
release with its **own** key, seed and route, without running genesis or rewriting
application data. Its Store and later reclamation are independent of the parent.
A restore point that attests only the code cannot select a held template with release files.
`Created` means the child is durably registered with a verified seat, not that it is warm.

The destination name identifies one intent: creation kind, parent key, tagged selector,
seed digest and requested template. A matching live retry returns `Exists` without
opening the parent, even if it was removed. Different intents, ordinary `ensure` against
a fork, and self-forks conflict. A pending name counts against admission but cannot be
listed, woken or routed. A removed birth ends permanently. Its application key is free for a new birth,
but the removed fork's intent stays spent: a delayed retry of that `ensure_from` answers `Gone`. `Busy` and
`Unavailable` do not establish that no work occurred; retry the same intent.

`SourceMissing` means no eligible visible parent; `NoHistory` means it has no usable
history. `Target` distinguishes the six history misses, without exposing internal
coordinates. `Unverified` is a missing or invalid required signature, `Damaged` a
missing or corrupt retained graph or code, and `Unsupported` an unsupported format
or backing. Approved but unavailable code is `Unpublished`; unauthorized code is
`Denied`. Definitive pre-pin failures do not register a child; an irretrievably failed
pinned intent keeps its refusal under the same key and cannot silently select again.
`Full(ForkPhysicalBytes)` refuses before exceeding the physical work allowance.

The caller and native attenuation are defined here; hosts must not enable classes for
forking until the trusted Hub handoff, Store foundation and seating path are available.

`places.resolve_cut(p, parent_key, at, mode)` (management request tag 7) resolves a
selector on `parent_key` into a fixed 101-byte little-endian `CutId` carrying the Store
identity, branch, `CutBoundary` (`source_kind` 0 backup or 2 Place; 1 is retired) and
32-byte root commitment over the signed base manifest (`cut_id_bytes` / `cut_id_of_bytes`).
`EvaluateOnly` resolves without pinning; `Promotable(until_ms, budget_bytes)` requests a
bounded Fleet GC root (refused with `Unsupported` until GC pins land). `resolve_cut` follows
the same narrowing as `ensure_from`, and under recording both tag 7 and `ForkAt` selector 3
fail closed with `Unavailable` before send (G-134; tape format stays at 34).

#### Identity

The Hub Store reserves five registry tables. `hirsel.runner.place_classes` holds the classes,
`place_names` indexes each live application key by class, `place_children` holds child
records by PlaceKey, `removed_forks` holds a receipt for each removed fork intent, and
`place_retirements` holds outstanding Catalog withdrawals.
At the Hub's
first writable serving open whose launch lists a `Places` parameter with no record, the runner
draws a 32-byte class secret `S` from its entry `Random` and stores it with the Hub Store's
`StoreId` in `hirsel.runner.place_classes`. The operator does not supply `S`, the Catalog never
holds `S`, and no operation returns `S`. For an application key `key`:

```text
tag      = SHA-256("hirsel.place.class.v1" ‖ len32(hub) ‖ hub ‖ len32(param) ‖ param)[0..5]
PlaceKey = "c" ‖ base32lower(tag) ‖ base32lower(HMAC-SHA256(S, le64(incarnation) ‖ key)[0..20])
```

Each class starts its birth counter at zero. Creation increments it with checked arithmetic;
`le64(incarnation)` is the resulting unsigned eight-byte little-endian value.
`len32` is a byte length as a little-endian u32. `base32lower` is RFC 4648 base32 in lowercase
without padding, so a `PlaceKey` is 41 ASCII bytes (`c`, 8 bytes for the class tag, 32 bytes for
the MAC). The `PlaceKey` is the child's group name in the catalog, its Store and its Front route
key. The tag is public and routes an uncached arrival inside one Catalog to the child's Hub
without carrying a Hub incarnation; a class whose tag collides with another class on the same
host is refused at approval. On an enrolled host, a class child has no Catalog row or Store
until its first arrival asks the Hub through `HostChild`. The Catalog caches the answer and
asks Fleet to assign the Place. The signed order seats it (fleet.md FLT-10 "A class child
asks for its Place"). The Hub's program never sees `S` and cannot compute a `PlaceKey`; it
receives one in `Reach`. A `PlaceKey` reveals nothing about its application key, so the Front
cannot be used to test which keys exist.

A deploy that changes a class line keeps `S`. A class that is dropped and declared again, or a
restored Hub Store (whose writable restore carries a new `StoreId`), gets a fresh `S` and an
empty registry, so no child of the new class shares a name with a child of the old one.

#### `ensure`

`ensure(p, key, seed)` is one transaction of the Hub's Store, answered directly by the Hub's
runner without relaying to the Catalog:

| The Hub's Store has | Answer | Effect |
|---|---|---|
| no registration for the application key | `Ok(Created(reach))` | advance the class counter, index the key, write the live child and charge it in one commit |
| a `Live` row with the same seed digest | `Ok(Exists(reach))` | none |
| a `Live` row with a different seed digest | `Error(Conflict)` | none |
| no row, and the class at its bound | `Error(Full(Class(n)))` | none |

The seed digest is SHA-256 of the seed bytes. A key or seed over its size setting is
refused before the Store is read. Tenant group bounds are checked when the child's first
arrival fills the Catalog's cache row (`HostChild` -> `PlaceChild`).

- **One child per key.** Concurrent calls for one key read its registration in writer order.
  The Hub's Store has one writer, so one transaction commits the row and the other reads it
  and answers `Exists` with the same `Reach`. There is no lookup followed by a write.
- **No half-created child.** The template is assembled, a class child has no listener to
  bind, and genesis is the child's first serving start at activation 0 on its empty store
  ("Place activation"). Creation is therefore exactly one commit in the Hub's Store, and a
  crash leaves the row or nothing. The Catalog creates its cache row on the child's first
  arrival (`sought` -> `HostChild` -> `PlaceChild`), in the same transaction that asks Fleet
  for a Place on a bucket host.
- **Retrying creation.** A manager that lost the answer can repeat the same `ensure` and
  gets `Exists` with the same `Reach` if the row survived. Delegated calls can report
  `InDoubt` ("Child calls to the Hub").
- **The seed binds once.** The first `ensure` fixes the seed. No operation replaces it.
- **A new birth has a fresh identity.** After removal, ensuring the same application key
  creates a new PlaceKey, route and empty Store. A bucket seat receives a new Fleet
  Place number and prefix. The old route continues to answer 404 and the terminal head
  at the old prefix remains final.

`list(p, after, limit)` answers up to `limit` children of the class in ascending
`PlaceKey` order, starting after `after`. It names registered children only, never a
retiring or removed one. It reads one committed catalog state and wakes no child.

#### Front route

A class child has no listener of its own. A class with `origin: Some(Suffix(...))`
issues `Reach.base` as `https://<PlaceKey>.<suffix>/hirsel`. On a loopback development
listener it issues `http://<PlaceKey>.localhost:<port>/hirsel` with the bound port.
An origin-free class issues `<front-origin>/place/<PlaceKey>/hirsel`. The origin is
`https://<name>` for the Hub's first named HTTP Front, `http://<host>:<port>` for
its concrete listener, or empty for an unbound `:0` Hub. An unspecified listener
address uses loopback. A caller dials an `http(s)` base as `ws(s)`. The Hub registry
uses the launcher's resolved origin for every Reach it returns. `places.wire` uses the
issued base verbatim for scope, Net and public fallback.

Front serves `/` and `/hirsel` on the isolated origin for that birth alone. The shared
`/place/<PlaceKey>/` path remains an inert relay. A route exists from the commit that
creates the child and ends at the commit that marks it retiring. The Place route meets
three requirements for a class child:

1. **A request for a registered cold child is a wake cause.** The Front asks the host to
   wake the child and serves the request once the child serves, under the wake rules of
   RUNNER-SPEC §14.3. A cold child is never answered 404, and never 503 for being cold.
   It answers 503 only when the wake itself is refused or fails.
2. **The Front resolves a class child's key by asking the host.** It keeps route state
   only for live children. A registered cold child costs the Front no memory, so the
   number of registered children is bounded by catalog storage and not by the Front.
3. **A removed or retiring child answers 404**, the same answer as a key that was never
   registered. It never answers 503, which would invite a retry.

The owner of the Place route agreed these three on 2026-12-01. They change one earlier
rule of that route: a registered cold Place used to answer 404 or 503.

Front traffic remains subject to the application's `Caller` policy. A serving Hub can
instead call a `FromHub` entry of its own registered child through an approved `ChildCall`
slot. Runner authenticates the owning Hub and both births on private host channels; this
operation does not use `Reach.base` or `Net`.

#### Child calls to the Hub

For either code source the operator can approve calls to the Hub in the class ceiling.
`Hub(parameter: "vendor", entry: "complete")` binds the child's typed `places.Hub[A, R]`
parameter to one host-only entry of its owning Hub. The Hub registers that entry with
`runner.hub_entry` and includes its exact entry key in a bounded call mint. The host checks
the entry and both codec schemas against the ceiling, the template request and the serving
assignment. Preview names the source class, parameter and types, owning Hub, destination
and call bounds. A child can send anything it can read and receive anything the Hub returns.

`places.hub_call` sends one bounded request and gets one bounded reply through the
child's execution-bound `places` stream. The Catalog derives the caller from the accepted
serving generation and supplies its birth `PlaceKey` to the Hub separately from the
application arguments. The Hub checks the live birth and the entry grant before dispatch.
The application still decides what that birth may do. A cold Hub can wake for the call.
If the host cannot establish whether a dispatched call completed, it returns `InDoubt`
without retrying it. Only a serving assignment can confer a called grant, and `Seed`
access requires its own installed grant.

`places.hub_call(slot, take arg, timeout_ms)` returns `Result[R, places.HubError]`
and waits. `places.child_call(slot, expected, start, take arg, timeout_ms)` uses a
separate, class-bound outgoing slot of the serving Hub. Its target is the expected
birth, never a name resolved to the newest child. Both operations share one source
window on the execution-bound attachment (`ServingFields.source_window: u32le`,
installed by the host; default 8, range 1–32). Management traffic does not consume
a call slot. A full window refuses a new issue with `Busy` before dispatch.

Every call frame starts with `u64le(body length)`. Within the body, `id` and
`slot` are `u64le`, `ms` is `u32le`, `registration` is `u64le`, and `field(A)` is `u64le(len) ‖ A`:

| Body | Meaning |
|---|---|
| `09 ‖ id ‖ slot ‖ ms ‖ field(A)` | Child → Hub, including delegated Places |
| `0a ‖ id ‖ slot ‖ ms ‖ start:u8 ‖ birth:41 ‖ field(A)` | Hub → child; `0` running only, `1` allow wake; canonical ASCII birth |
| `0b ‖ id` | Cancel one exchange; not proof its worker stopped |
| `0c ‖ id ‖ ms:u32 ‖ birth:41 ‖ field(base) ‖ designation ‖ policy:u8` | Child → launcher: a same-host link to `birth`; shares the `09`/`0a` ids, window and `0b` |
| `80 ‖ id ‖ status:u8 ‖ payload` | Complete only this exchange; only success (`00`) carries bytes |
| `80 ‖ id ‖ 00 ‖ 00`, `‖ 00 ‖ 01 ‖ registration ‖ token:16`, `‖ 00 ‖ 02 ‖ registration` | Answer to `0c` only: Public, Tier 0, or Tier 1 with exactly one descriptor; else one of `3 4 5 10 20` |
| `81 ‖ offer ‖ kind ‖ carrier ‖ registration ‖ source ‖ [token:16]` | Launcher → holder: an inbound link (kind `00` Wire, `01` Lifecycle; carrier `01` Tier 0 with token, `02` Tier 1 with one descriptor; source `00` Hub, `01 ‖ birth:41`, `02` host); never answered |

The launcher answers a `0c` in two steps. It first relays `0c ‖ end_ns ‖ birth ‖ field(base) ‖
designation` to the host as `PlacesAsked`. The Hub's scope check answers `00` when the
link is admitted, or one of `3 4 5 10 20`. Any other answer, including `00 00` or
`00 01`, is `5`, because only the Front directory names a holder. The launcher keeps the policy on the numbered request through both steps.
After scope approval, policy `00` (PublicOnly) returns `00 00` immediately.
For `01` (SamePack) and `02` (AnyHostLink) the launcher
orders the ingress `Link(5, ticket, end_ns, birth)` (see "Ingress rights"), and the
directory's `Linked` answer becomes the caller's `80`. For SamePack the launcher returns Public unless the same PackHost holds
both children. This decision precedes any holder offer or socket creation. A matching
pack gets a fresh Tier 0 token. Only the explicit AnyHostLink carrier probe can receive
a Tier 1 socket for a separate holder. Other policy bytes are invalid. With no ready ingress, or when the ingress is lost before it answers,
the caller hears `5`. A cancel or the cutoff still answers `20` at once, and a later
answer is stale.

IDs start at 1 on each attachment, advance in issue order, and never repeat or
wrap. Replies may arrive out of order; a cancellation or timeout on one ID cannot
complete another. Source, target and byte credits survive possible dispatch until
positive completion or fence. The caller does not supply a window or a principal.

The request carries one canonical argument. The argument and successful reply each have a 65,536-byte
maximum. The entry may declare a smaller reply limit. Zero timeout returns
`Deadline`. Larger timeouts are capped at 10 seconds, including the wake. A
failure in an admitted handler can return `Failed` after an effect. An explicit
retry of an effect needs the application's own durable operation ID.

`places.wire(p, n, reach, policy, room)` returns `Result[places.WireOpen, places.HubError]` and
waits. `WireOpen` is `Linked(PlaceWire)` or `Public`. The host first checks, before it
writes a byte, that `n` permits the public route of `reach.base`. The Hub's registry then
checks that `reach.place` lies inside `p`'s scope and that `reach.base` equals the base it
issued for that birth byte for byte, all before the Hub's Front directory is consulted. A
failed check answers `Denied`, so a forged `Reach` naming a live sibling never reaches the
directory. The directory picks the carrier, never an address. A remote, unresolved or
moving holder answers `Public`, and the caller dials `reach.base` as before. `PlaceWire`
is a resource with no constructor or codec. It is the authority for its link's frames:
`places.send(w, frame)` and `places.recv(w)` take only the link. Dropping it closes the
link, and the peer's next receive answers `Gone`. `places.split(take w)` returns
`(WireIn, WireOut)`, so one task can receive with `places.recv_in(r)` while another sends
with `places.send_out(s, frame)`. Dropping `WireIn` closes the inbound side, dropping
`WireOut` closes the outbound side, and dropping both frees the link. A half that cannot be
allocated fails the split, and the cleanup closes the link.
A link is ordinary memory. Unless `policy` is `PublicOnly`, `wire` charges the caller's
current limit `places.link_bytes(room)`, that is `2 * room + 12288` bytes: `room` frame
bytes for each direction plus the 24-byte slots of the two 256-frame queues. The charge
is taken after the `Net` check and before the Hub is asked. It fails with an ordinary
capacity failure when it does not fit, and it is refunded at once on any answer but a
link. A linked end keeps the charge until the end closes or the run ends. A send copies
its frame only once the frame fits the outbound room, and a frame longer than `room`
answers `TooLarge`. Queued frames, frames taken but not yet installed, a Tier 1 body
being read, and a Tier 1 frame sent in a sealed `memfd` until the peer's carrier has taken
it all count against the room of their direction. At the run's end every link
closes without waiting on its peer, and its carrier threads are joined, so every charge is
refunded before the run's limits retire.
A re-registration, stop, move or revocation closes the link, and the next `wire` resolves
again. On the holder's side, `places.accept(a: Args, room: u64)` returns
`Result[places.Inbound, places.HubError]` and waits for the next link the launcher offered
this serving run. `a` is the run's own `Args`, so an inbound link reaches only the run
that holds it. The accepting task pays `places.link_bytes(room)` for each accepted link,
as `wire` does. A run that is not serving answers `Denied`. `Inbound` carries the
`PlaceWire`, its `LinkKind` (`WireLink` or `LifecycleLink`), the holder's registration and
the launcher-stamped `LinkSource` (`SourceHub`, `SourceChild(PlaceKey)` or `SourceHost`).
An image that reaches `PLACE_LINK_ACCEPT` records `accepts_place_links` in its release
recipe's launch facts, and admission refuses a recipe whose fact differs from its
closure. The launcher then passes it the `places` stream even without a `Places`, `Seed`,
`Hub` or `ChildCall` grant, and a run without the fact refuses the stream. Host operations 225–229 (`PLACE_LINK_OPEN`, `PLACE_LINK_SEND`, `PLACE_LINK_RECV`,
`PLACE_LINK_ACCEPT`, `PLACE_LINK_CLOSE`) open a link, carry one protocol frame each,
accept one and close one or both sides (mask `1` inbound, `2` outbound, `3` both).
Closing never waits or allocates, and closing a closed side does nothing.

`Places(parameter: "sessions", class: "session_pool")` uses that same call path to
the Hub's registry. It gives the child `ensure` and `list` for a birth-specific key partition
of the named class. Every handle shares the target class's existing bounds. The prefix
returned by `places.delegated_prefix` is the canonical length-prefixed `PlaceKey` of the
calling birth. Keys are absolute and must append at least one complete canonical key
component ([TEN-1](tenants.md#ten-1-keys)). A replacement birth gets a new prefix.
`within` and `on` can only narrow the delegated grant. Manager operations through a
delegated grant answer `Denied` before any effect. A Published target requires an
admitted template for `ensure`. The registry checks an existing row's selected template
before it can return `Exists`. `Created` requires a positive durability acknowledgement.
If a creation may have committed and confirmation is lost, the call reports `InDoubt`.

#### Cold children

A cold class child has a group row, a wake row and a class index entry, and nothing in
memory: no process, no Unit, no socket and no timer. It is in no pack host. The number of
registered children is bounded by the class bound, the tenant quota and catalog storage,
and not by `max_places`, which bounds live groups (RUNNER-SPEC §14.2). A live child is an
ordinary group of its executor.

#### `remove`

`remove(p, key, expected)` retires the birth whose Reach names `expected`:

1. One Hub commit verifies the class and key, deletes the child and its key index,
   releases the class charge and records the withdrawal under `expected`. The host
   withdraws the cached route, releases its charge and cancels outstanding lookups for
   that PlaceKey. A new birth under the application key has a different route.
2. The host drains a live child through `Retire(group, incarnation)`
   (RUNNER-SPEC §14.5).
3. The class line sets the Store disposition. With `Keep`, the detached Store stays
   and its pending triggers never run. For a Directory with `Delete`, the host records
   the owed Disk deletion when it removes the group rows and retries until the Store
   is empty (RUNNER-SPEC §14.5). For a Bucket seat with `Delete`, step 1 also commits
   the removal request under the catalog's authenticated binding of Fleet Place number
   P to this Hub, class, key, child incarnation and approved disposition and revision.
   The host retries the signed request until Fleet commits `Removing`, including
   after a restart. Operator removal by P and class retirement batches use the same
   transaction. A racing first seat records P for this retirement or is refused.
   Fleet designates an eraser for P and the exact claim. The eraser installs the
   terminal Bucket head. Its first authorized sweep leaves only that head, and the
   janitor re-sweeps the prefix forever. The Hub and its other children keep serving.
   See [FLT-10](fleet.md#removing-a-bucket-seated-class-child).
4. The host drops the child name generation once its group and Fleet assignment have
   ended. The Hub deletes its withdrawal on Catalog acknowledgement. Restarts and
   repeated removals retry any outstanding withdrawal for that birth.

A repeated removal of an absent PlaceKey answers `Ok(())`. A PlaceKey registered
under a different key or class answers `Denied`. Neither case changes a live child.

Direct group retirement of a class child is `Denied`. The class retires its children
under its approved disposition, with the index and charge updated in the same commit.

#### Retiring the Hub or a class

A class is part of the Hub's authority and ends with it. Two requests end a class: an
operator retirement of the Hub, and a deploy whose group document drops the class. Each
is held for a decision
(`AwaitDecision`) that states the class and its count of registered children. No deploy
removes a class without that decision. On approval the host:

1. marks the class ending in one commit, from which every operation on it answers
   `Error(Gone)`;
2. retires each child by the steps of `remove`, resuming after a restart, until the class
   index is empty;
3. once every retiring child's rows are gone, removes the class row, and for a Hub
   retirement then retires the Hub with the store disposition the operator's request
   named (RUNNER-SPEC §14.5 "Removing a group", step 3).

The children end before the Hub does. A refusal leaves the class, its children and the
Hub as they were.

#### Updating a Pinned template

Changing a `Code::Pinned` template takes a deploy of the Hub's group document. One
submission can change the Hub and the template under the same operator decision.

- A template whose grants or executor differ from the approved line holds for a decision.
  One that keeps them proceeds.
- After approval each child moves to the new template by the ordinary deploy steps of a
  group: a live child runs a hot deploy. At its next wake a cold child with a Store
  installs the approved release against that Store's selected predecessor before
  serving. For a Packed template the launcher enters the private Install root
  of the selected module ([PACK-17](packing.md#cold-class-install)). A child's
  first wake selects the approved release for genesis.
- A live child whose install fails keeps serving its old template. A failed cold wake
  leaves the stored selection in place and the Front route unavailable. The Pinned class's
  approval names recipe and grants. An install that also needs a migration or held-run
  decision reports the refusal for that child.
- Workload status for the Hub reports the approved recipe, the assembly once described,
  and counts of moved, pending and failed children. The child's workload status reports
  its failure for that approval. These facts survive a host restart.
- **No child ever starts under a recipe or grants that no decision approved for its
  class**, and none starts under a superseded template after it has moved.
- The Hub tolerates children on both templates during a rollout. Wire answers a call to
  an entry the child lacks with `Placed(Gone)`.

#### Published classes

The operator approves the class's ceiling and package roots. The Hub publishes
templates from source and selects an admitted template for each child. A Template
member referenced only by Published classes may omit its recipe. Every Pinned
reference requires an attested recipe.

The Hub's requests use the same source checker, law gate and recipe admission as
deploys. Publication cannot change the approved ceiling or choose an executor outside
the class's room. A Hub request that needs an authority decision is refused. When the
operator changes a class line, the deploy holds for approval before admitting code.

**The operations.** A Published class can stage files and package roots, publish templates and upgrade children:

```text
pub opaque type Template: codec + key + send
pub type Tree: codec + send { package: String, grants: List[String], files: List[TreeFile], assets: Option[AssetSet] = None }
pub type TreeFile: codec + send { path: String, content: Bytes }
pub type PinUse: codec + send = NeedsApproval | SuppliedPure
pub type PinRow: codec + send { id: String, root: Inline[u8, 32], usage: PinUse }
pub type Published: codec + send { template: Template, describe: Bytes, pins: List[PinRow] }
pub type PublishRefused: codec + send = Uncompiled(String) | Red(List[String]) | Denied(String) | Invalid(String) | Full(Limit) | Busy | Unavailable
pub type Moved: codec + send = Moved | Current
pub type MoveRefused: codec + send = Unpublished | Unsettled(Bytes) | Failed(String) | Gone | Denied | Full(Limit) | Busy | Unavailable

pub fn begin_assets(p: Places, manifest: AssetManifest) -> Result[Upload, PublishRefused] waits
pub type PackageRoot: codec + send { root: Inline[u8, 32], len: u64 }
pub fn begin_packages(p: Places, roots: List[PackageRoot]) -> Result[Upload, PublishRefused] waits
pub fn finish_packages(p: Places, upload: Upload) -> Result[(), PublishRefused] waits
pub fn need(p: Places, upload: Upload, cursor: u64) -> Result[AssetPage, PublishRefused] waits
pub fn put(p: Places, upload: Upload, digest: Inline[u8, 32], offset: u64, chunk: Bytes) -> Result[(), PublishRefused] waits
pub fn finish_assets(p: Places, upload: Upload) -> Result[AssetSet, PublishRefused] waits
pub fn publish(p: Places, tree: Tree) -> Result[Published, PublishRefused] waits
pub fn on(p: Places, template: Template) -> Places
pub fn upgrade(p: Places, key: Bytes, expected: PlaceKey, fates: Fates) -> Result[Moved, MoveRefused] waits
```

An assetless `Template` names its admitted recipe's 32-byte digest. A template with files
names SHA-256 of `"hirsel.places.template.v1" ‖ recipe ‖ generation`. Both digests are
32 raw bytes. The generation identifies the complete immutable file manifest.

The Hub passes sorted release roots and file rows (path, SHA-256, byte length) to
`begin_assets`. Each root needs a read-only directory binding and must preserve the
other bindings' path resolution. `need` starts at cursor zero and returns at most 256
missing digests plus the next cursor. Reuse requires possession by this class. For each
requested blob the Hub sends ordered 64 KiB chunks, with a shorter final chunk where
needed. The launcher checks the digest. `finish_assets` returns the opaque set that
the same Hub and class can attach to `Tree.assets`. Temporary sets expire. Each file
counts against the class's `asset_bytes` limit even if two paths share its content.

The Hub offers distinct package roots and lengths to `begin_packages`. Each root
names one canonical library entry. The Hub uses the same `need` and `put` calls for the
requested entries, and the launcher verifies their package roots and encoding.
Only roots held by that class can be skipped. A completed upload holds its roots for
the class until the upload expires. A held template also retains the staged roots it
used as `SuppliedPure`. The launcher stores library entries in `STATE/packages`.
Release files use the asset store.

`Uncompiled` and `Red` carry the launcher's report of a refused check and of a red gate,
as its admission `Failure` does. `Fates` is the fates value of a deploy (RUNNER-SPEC §14.6
"The activation fate"), declared in core's `places` module so that a Hub names it without
the runner. `Limit` gains
`Templates(u32)`, `SourceBytes(u64)`, `ImageBytes(u64)`, `Memory(u64)`, `BuildMemory(u64)`, `TenantBytes(u64)`,
`Cpu`, `Wall`, `Rate`, `Pools(u32)` and `AssetBytes(u64)`, and `Refused` gains `Unpublished`. A `Full` reply
is `01 ‖ kind ‖ u64le(bound)` with kinds 0–14 in declaration order (`Pools` is 13, a
`ScopedPool` class's distinct registered partitions, and `AssetBytes` is 14); the host refuses any other kind.

`on(p, template)` narrows the grant to one template
([CAP-7](capabilities.md#cap-7-attenuation)). It asks the host nothing. Through the
narrowed grant, `ensure` registers children on that template, `upgrade` moves a child to
it, and `list` names only the children that run it. `remove` is unchanged. `ensure` and
`upgrade` through a Published grant that is not narrowed answer `Error(Denied)`, and so does
every operation through `on` of a Pinned class's grant. `publish` through a Pinned class's
grant answers `Error(Denied("the class pins its code"))`. Narrowing twice keeps both
templates, as `within` keeps both prefixes: through `on` of two different templates,
`ensure`, `list` and `upgrade` answer `Error(Denied)` without a host effect, and so does
`upgrade` through a grant with no template. `within` limits the key of `upgrade` as it
limits `ensure`'s.

**`publish`.** The Hub supplies source and an optional staged file set. It never supplies a recipe, a
code object, an image or a verdict ("What an untrusted author submits"), and the grant
list in its tree is a request the host checks, never a statement the host trusts. One
`publish` is one admission. Every step below reads bytes the launcher built or the host
computed, a refusal at any step records nothing, and nothing holds for a person:

1. **The tree.** `Tree` follows the rules of `launcher.Tree` and has no `--dir` binding.
   A tree over `host.operator.source_bytes` answers `Error(Full(SourceBytes(n)))`.
   The build and the gate read one private package store per admission. It holds
   copies of the class's staged and approved library pins. A Git pin requires
   class approval and a verified fetch. An unapproved staged pin must pass the
   frozen build's `SuppliedPure` check, as must a workspace member used without
   approval. A missing pin answers `Error(Invalid(text))` naming its lock row.
   Inline `vendor/packages/` paths answer `Error(Invalid(text))`.
   The build's receipt records each pin as `NeedsApproval` or `SuppliedPure`.
   A template is allowed only while every `NeedsApproval` root is approved by
   the class. All serving bindings fit the approved valued ceiling.
2. **The build.** The launcher builds the source. When the package declares Program
   grants, it builds the recipe with those declarations. Otherwise it uses the tree's
   grant arguments. A refused check answers `Error(Uncompiled(report))`. When an unapproved
   pin fails the `SuppliedPure` check, the report names its package and root, the production
   or gate variant, and the member or definition and condition that failed.
3. **The law gate** uses its test grant allowance. A test granted more than the gate
   allows answers `Error(Denied(text))` and runs no test. A red gate answers
   `Error(Red(rows))`. A lost gate answers `Error(Unavailable)`.
4. **The recipe.** The host checks each verified binding of R against the approved valued
   ceiling. A `Places` parameter requires a matching delegated binding to another approved
   class of this Hub. A typed `Hub` parameter requires its approved entry and schemas
   ("Child calls to the Hub"). A root limit over the class's `memory_bytes` answers
   `Error(Full(Memory(n)))`.
5. **The image.** The launcher assembles R. An image over [`host.places.image_bytes`](../launch-settings.md#host-places-image-bytes)
   answers `Error(Full(ImageBytes(n)))`. For a packed image, the serving pool's mask must admit its
   complete import table ([PACK-7](packing.md#pack-7-the-import-mask)); an import
   outside it answers `Error(Denied(text))` naming the import row. The launcher runs the
   template's describe check once in a grant-free child under the publish CPU, memory and
   process-group wall clock limits. It returns the same typed limit answers as build and gate.
6. **The record.** One commit of the catalog adds the template to the class row: R's
   hash, its assembly record, its grant bindings, its lock roots, the gate's
   `Green(tree, H, toolchain)` and its file generation. The same commit charges recipe bytes, image bytes and logical file bytes
   to the Hub's tenant, or answers `Error(Full(TenantBytes(n)))`.

`publish` answers `Ok(Published(template, describe, pins))`, with the describe answer's codec
bytes ("Describe launch") and the checked usage for each exact package pin in the submission's
lock, in receipt order. An asset-only change can reuse the checked backend. The Catalog rechecks
the class line, binding approvals, toolchain and tenant quota at commit. A
tree whose template the class already holds answers from the class row and compiles
nothing. Concurrent calls for the same tree, file set and held package roots share one admission.

**Templates held.** The class holds at most `templates` templates. A template that a
child runs, or that a child is moving to, is never dropped. Any other template is kept
as a cache: when a `publish` needs a place, the host drops the one least recently
published or used, and with none to drop answers `Error(Full(Templates(n)))`. An
operation that names a dropped template answers `Error(Unpublished)`, and publishing its
tree again gives the same `Template`. The class's templates are roots of the launcher's
collection ("Collect") beside `groups`, `deploys` and `pins`.

**`ensure`.** Through `on(p, template)`, `ensure` is the transaction of "`ensure`" with
one more row: a template the class does not hold answers `Error(Unpublished)` and changes
nothing. The child's group row names the template's assembly and file generation. An upgrade that changes the generation starts a replacement with its own directory descriptor, including in a pool. A template is no
part of a child's identity, and `ensure` never moves a child: of an existing key it
answers `Exists` only through the template the child runs and `Denied` through any other,
as `list` names only that template's children.

**`upgrade`.** `upgrade(on(p, template), key, expected, fates)` moves one child to `template`:

| The catalog has | Answer |
|---|---|
| no registered child matching the key and expected PlaceKey | `Error(Gone)` |
| the template not held | `Error(Unpublished)` |
| the child already on the template | `Ok(Current)` |
| a request of the child to another template that is not terminal | `Error(Busy)` |
| otherwise | the outcome of the request below |

The move is one deploy request of the child's group. Its D is derived from the child's
`PlaceKey`, its incarnation and the template, so a caller that lost its answer calls
again and joins the same request or reads `Current`. The request records the principal
`Hub(class)`. The template is admitted and assembled, so the request starts at Preparing
and follows the deploy steps of any group (RUNNER-SPEC §14.3). For a cold child,
`upgrade` starts the Store-control owner at the recorded StoreId and activation. This
also applies when OLD's template has been revoked. A registered child with no recorded
StoreId cannot open a Store-control owner. Before genesis its upgrade answers `Busy`
while the class holds OLD and `Denied` after revocation. The host uses OLD's recorded
Describe for preview. NEW's prepare child and the owner then run the ordinary
prepare, import, and cutover sequence. Arrival and due-time wakes stay behind the
owner. On install, the catalog selects NEW and writes both child template references
before the host accepts NEW's serving generation.

The settler evaluates the same five facts ("The settler") under this rule:

- **Authority was settled at `publish` and no call changes it.** `gate`, `grants` and
  `approvals` are read from the template's row. The transaction that clears the request
  for its cutover checks that the class still holds the template and that the class
  line still states every grant the template binds, and otherwise fails the request
  `Denied`.
- **The Hub's call is the decision on the data facts.** A Hub's `upgrade` decides both
  `migration` and `runs`. The migration is the template's own and never holds, unlike an
  operator request's, which holds for a Decide ("The Hub decides the data facts" gives
  the reason). For `runs` the call stands where an operator's Begin stands: `fates` are
  the fates the Hub names, where `all` is the Hub's stated policy.
- **A fact that is not clear refuses. It never holds.** A held group with no fate, or
  an unmatched path, answers `Error(Unsettled(report))` with the pending trigger
  report's codec bytes. A prepare or install that fails answers `Error(Failed(detail))`.
  A cutover that drift still refuses after the host's retries answers `Error(Busy)`. No
  request of a `Hub` principal is ever in `AwaitDecision`, and `hirsel op decide` has
  nothing to answer for one.
- **"From check to cutover" applies unchanged.** OLD checks the settlement itself
  against the fates the Hub gave, and the cutover names the PREPARED digest the settler
  cleared.

A refusal leaves the Store and selected template at OLD. For a cold child the host
disposes of the Store-control owner. A later wake can open OLD while the class still
holds its template. If the class withdrew it, the child stays cold and its route
answers 503. Moving back is an `upgrade` to an earlier held template, with that
template's own migration. Each `upgrade` counts against the
tenant's deploy rate and answers `Error(Full(Rate))` over it.

A Hub that keeps its children with `hirsel.ai/tenants@1` records on each directory row the template
its child was ensured or last moved on, and moves a class's children from one template to
another with that package's rollout steps
([TEN-2](tenants.md#ten-2-directories), [TEN-8](tenants.md#ten-8-rollout)).

**A line that narrows.** When an approved deploy narrows a published class's ceiling
or package roots, the host drops every template that binds a grant the new line does not
state, or whose receipt needs approval of a root the new line does not state. A template
whose pins are all self-supplied keeps them through the narrowing. A child on a dropped template does not start, and a request on
its Place route answers 503, until the Hub moves it. The decision states how many
templates and children the new line refuses. If those counts change before approval,
the operator sees the updated decision. If a cleared cutover still needs a
template the new line would drop, approval answers `Busy`. The operator can retry
the approval once the cutover settles. A line approved before clearing takes effect
in the clearing check.

**Bounds.** Each bound has one place where it is charged:

| Bound | Named by | Charged to | Over it |
|---|---|---|---|
| source of one publish | `host.operator.source_bytes` | the request | `Full(SourceBytes(n))` |
| processor, memory and wall time of each build, gate and describe child | [`host.places.publish.cpu_seconds`](../launch-settings.md#host-places-publish-cpu-seconds), [`host.places.publish.memory_bytes`](../launch-settings.md#host-places-publish-memory-bytes), [`host.places.publish.wall_ms`](../launch-settings.md#host-places-publish-wall-ms), enforced as the caps of a `Compiler` worker are ([PACK-3](packing.md#worker-seats-and-caps)), inside `host.operator.admission_ms` | the request | `Full(Cpu)`, `Full(BuildMemory(n))`, `Full(Wall)` |
| publishes at once | [`host.places.publish.slots`](../launch-settings.md#host-places-publish-slots), fewer than the launcher's admission slots, so one slot is never a Hub's | the host | `Busy`, with no queue |
| publishes and upgrades over time | the tenant's deploy rate (`quotas`); publishing a selector the class already holds is free, while a new selector counts even when it reuses a checked backend | the Hub's tenant | `Full(Rate)` |
| one image | [`host.places.image_bytes`](../launch-settings.md#host-places-image-bytes) | the request | `Full(ImageBytes(n))` |
| templates held | the line's `templates` | the class | `Full(Templates(n))` |
| stored recipes and images | the tenant's byte quota (`quotas`) | the Hub's tenant | `Full(TenantBytes(n))` |
| children, and each child's memory | the line's `children` and `memory_bytes`, and the tenant's group quota | the class and the tenant | `Full(Class(n))`, `Full(Tenant(n))` |

A child's own processor and bytes while it runs are its Place allowance, in either Room
([In-process code loading](packing.md)). A build that reaches a cap ends its
child and leaves the launcher, the host and every other admission as they were.

**Laws** (planned). Each names the bug it catches and the harness it joins:

- **Class grants stay within the approved ceiling.** The same cases apply to Pinned
  admission and publication. An omitted ceiling grants nothing. Approved `Net`, `Secret`
  and delegated bindings can be admitted within their exact approved values. A binding
  outside those values, an invalid called slot, or an import outside the serving pool's
  mask refuses admission and records no template. Preview holds for operator approval,
  selects `Room::Process` for process-owning grants, displays the host warning and rejects
  an explicitly requested pool for those grants. After any publish, `ensure`, `upgrade`
  or ceiling change, the class line and decision log bound what each starting child receives.
- **A Published upgrade settles or refuses**, beside `settler_holds_each_fact`. One template adds
  a table and moves with no person. One holds a run with no fate: `Unsettled`, OLD
  serves and its store is unchanged; with a fate it moves and PREPARED applies exactly
  that fate. One fails its migration: `Failed`. No `Hub` request reaches
  `AwaitDecision`. Bug: a Hub's move waits for an operator nobody asks, or applies a
  fate nobody gave.
- **A selected Published template stays held.** At the `templates` bound a
  publish drops only a template no child runs or moves to, and a child wakes on its
  template after any number of later publishes and a launcher collection. Publishing a
  dropped tree gives the same `Template`. Bug: an image is collected under a cold
  child.
- **Publication is bounded** (launcher). A tree whose build spins, or allocates past the
  cap, ends at the cap with its typed answer while a second admission completes; with
  every Hub slot taken an operator's Begin still admits. Bug: a Hub's user stalls the
  host's deploys.
- `class_charge` gains the template bytes: the tenant's stored bytes equal the bytes of
  the templates the class holds at every commit, across crashes.

#### Self-editing

A self-editing app is a Hub with a Published class. The operator deploys the Hub
and approves the class ceiling. The Hub submits the edited child's source through
`places.publish` and selects a published template with `places.upgrade`. The app can
keep authority in the Hub and expose a narrower service to the child. Any rights the
child holds directly come from the approved ceiling.

**The Hub decides the data facts.** A template's migration is the template's own and never
holds, and the Hub names the fate of each held run of the child ("`upgrade`"). No edit
waits for the operator. A hold on a child's migration would protect nothing, because the
edited code owns every row of the child's store and can rewrite or delete any of them in
an ordinary transaction. The cutover's own safety is unchanged: a refused move leaves OLD
serving on an unchanged store ("From check to cutover"). So:

- Data that edited code must not be able to destroy belongs in the Hub's store.
- A Hub that wants a person to review an edit asks its own user before it calls
  `upgrade`. That is the app's policy and no platform hold.

**What the operator approves.** The operator approves the class line and later changes to its ceiling, room, code policy
or bounds. The Hub decides which eligible edits run.

**Publishing a harness proposal.** An app that enables `harness.release` keeps its
proposals in the Hub's store. The app's tools propose the source rows and the package they
build. The Hub's publish step turns one proposal into one template and one move:

1. **The tree.** The step builds a `places.Tree` from the proposal's rows: `package`, the
   `grants` the tree asks for, and every file. The workspace includes its `hirsel.lock`,
   and each root the lock pins must be one of the line's `package_roots` or be supplied
   through class-scoped package staging and proven pure by the build.
2. **Publish.** It calls `places.publish(p, tree)`. One tree gives one `Template`, and a
   tree the class holds answers from the class row, so a step that runs again after a
   crash or a lost answer compiles nothing twice.
3. **The entries.** It reads `Published.describe` and checks each entry the Hub calls on
   the child: its kind, its identity and both codec fingerprints. A template that lacks
   one, or changes one, settles the proposal Rejected, and no child moves.
4. **Move.** It calls `places.upgrade(places.on(p, template), key, expected, fates)`. The request's
   D is derived from the child's `PlaceKey`, its incarnation and the template, so a
   repeated call joins the same request or reads `Current`.

The step settles the proposal in a transaction of the Hub's store:

| Answer | Settlement |
|---|---|
| `Moved` or `Current` | Published |
| from `publish`: `Uncompiled`, `Red`, `Denied`, `Invalid`, or a `Full` that names the request's own size or build cost (`SourceBytes`, `ImageBytes`, `Memory`, `BuildMemory`, `Cpu`, `Wall`) | Rejected, keeping the refusal's text |
| from `upgrade`: `Failed(detail)`, `Denied` or `Gone` | Rejected, keeping the refusal's text |
| `Unsettled(report)` | the Hub's fate policy: it names fates and calls again, or settles Rejected |
| `Unpublished` | outstanding: the step publishes the same tree again and gets the same `Template` |
| `Busy`, `Unavailable`, or a `Full` that names a rate or a quota (`Rate`, `Templates`, `TenantBytes`) | outstanding: the step runs again |

The agent's turn runs in the Hub, which holds the model's `Net` and `Secret`, so a move of
the child never holds the turn that proposed it. A run of the child that is in flight at
the move is a held run, and `fates` is the Hub's stated policy for it: `Release` declares
its recorded steps valid on the new code, and `Cancel` ends it (RUNNER-SPEC §14.6). With no
fate the move answers `Unsettled` and the child serves on, unchanged. After `Moved` the Hub
starts a fresh turn against the new template. Every refusal of a move leaves the child on
the template it had, so a Rejected proposal needs no undo.

The Published class laws also cover a self-editing class of one child.

### The launcher

The **launcher** starts the installed Hirsel supervisor with a private control
stream. The supervisor owns the child inventory for that launcher lifetime.
Loss of the supervisor ends the launcher and drains its children. The host's
catalog holds the durable decision records. What it keeps on disk is
content-addressed: the code store, the image store and the assembly records, each named by
the hash of its own content (above). Such a file is either complete or absent after a crash,
so keeping it is caching, not state. Its operations are these:

`hirsel launcher --control SOCKET --state DIR` serves the control
session of RUNNER-SPEC §14.5. It holds the launcher lock and the groups' listeners, starts
children, and collects unused objects. `Bind` names the group and its listener address. An
empty address binds no listener: a class child is bound so, from the turn that commits it,
and its only way in is its Place route ("Front route").
`Start` selects
the child's mode, and a serving `Start` may name a recording (its 16-byte recording ID
and destination). The child receives the destination as `HIRSEL_RECORD` and the ID as
`HIRSEL_RECORD_ID`. A recording assembly requires this capture on a serving start
([local scheduler order](../recording.md#local-scheduler-order)).
The launcher waits on a single epoll set for its control session, cold listeners,
child endpoints, pidfds and cgroup population changes.

A new catalog's `Hello` lists each accepted start, including a queued child,
as `Pending` until the launch outcome is known. A serving child's inventory
entry includes the activation and assembly selected by its start. A duplicate
`Start` while pending shares that outcome.

For a Linux process start, the launcher may report `Launched(child, Started)`
on zero-byte EOF from the exec error pipe if it has observed neither the child's
exit nor a pending KILL or TERM for that child. An exit or signal in the same
batch as EOF counts. In that case the launcher reaps the child, drains its
group, releases its claim once and reports `Ended` with status `Unconfirmed`.
It retains this end for inventory until acknowledged. An exec error still
reports a spawn refusal. Only the runner's authenticated ReadyFrame proves
that the serving image is running.

The catalog sends `SelectServing(child, cut generation)` after the first
accepted Ready for a Dirty generation and after the transaction committing a
cut. It repeats its committed selection on each reconciliation with that live
child. The launcher holds the latest selection in memory per group incarnation
and refuses an older cut. Only the selected, authenticated live child with its
own accepted Store and published route table receives new Front sessions.
Existing sessions keep their owner. The supervisor marks a Store accepted after
the launcher writes the complete acknowledgement to that child's control stream.
Until then, Hello replays the child's opening proof after the inventory. Cutover acknowledgement releases OLD's saved result, including on abort.
Before transferring the listener to a new generation, the supervisor withdraws
the old generation through its private Front control endpoint. The Front
interrupts any pending accept and hands back the listener only after it has
accounted for that accept. This acknowledgement ends old-generation acceptance.
Clients in the kernel backlog stay on the same listener. The old generation
finishes its admitted exchanges and closes each connection at the exchange
boundary. Withdrawal also releases a listener whose Place has yet to publish routes.

**Serving executor.** The launcher resolves the admitted recipe named by the selected
assembly. The driver's [serving-executor rule](../../crates/hirsel-core-driver/src/place_image.rs)
applies the [grant isolation rules](../../core/core/launch_grant.hirsel) to the
verified Serve entry and its launch plan to select the artifact. Admission reports that decision to the deploy preview, including
the reason for a dedicated process. A recorded execution uses a dedicated process.
A packed Place uses the Front for TCP listening and holds only per-execution grants.
For every group, admission refuses a directory grant exposing launcher state or the
operator listener, and a Unix grant naming a private state endpoint or that listener.
Relative paths resolve in the assigned work directory. Startup checks the opened
directory and Unix operations check the pinned endpoint, including aliases. The group
retains its own work directory, Store and staged asset grants.
The host must admit the serving module's complete import table under
[PACK-7](packing.md#pack-7-the-import-mask). The launcher supplies the release and
its recipe under the group's approved grants. The endpoint starts the package's
[serving factory](packing.md#pack-17-runner-installed-image-and-place-instance)
in that Place's execution. Both serving executors give the Place one connected
duplex stream to the Front. Only the toolchain Runner can take it. Release
admission checks the enclosing definition's toolchain package and module for
this operation. A Place whose recipe has a `Places` or `places.Seed` parameter also gets its
own `places` stream from either executor ("The `places` service"): a dedicated child at
descriptor 8, and a packed one with its start, after its lifecycle and Front streams.
Describe, preview, prepare and install use their process modes. For a Packed
root Prepare or cold class Install the launcher starts its pack-host helper
on the selected module. Only a serving start can enter that module's factory.
The Prepare helper checks the recipe and module digest before entering the
private Prepare root. Each declared Dir resolves to the named predecessor
export with its original read-only flag. The helper receives the attempt,
candidate module digest, factory revision and fates, and uses the private
lifecycle stream for row catch-up. OLD keeps custody of the live Store.

The packed endpoint keys starts, commands, stops and end reports by the same child
identity as a process launch. A start carries the group's release memory allowance
(`Launch.memory`: a class child's line `memory_bytes`, or none when the group states
none), and the pack host holds that child's root limit to it; a start without the field
is malformed. A repeated start of a live child returns its existing
phase. `Stop` requests the Place's ordinary drain. `Kill` requests a run stop on its
execution. The launcher reports `Ended` after the tasks of that execution have ended
and released their Store and router. Ingress keeps the group's listener across a stop
or replacement. A forced end supplies no clean report. Other Places in the pool retain
their routes, Store handles and executions. A pool process
loss ends each of its live children without a clean report.

The serving pack host starts under a memory limit of its own (`HIRSEL_MEMORY_LIMIT`;
on Linux the launcher also sets it as the pack host's soft `RLIMIT_DATA`, never above
the hard limit, because a process's guard only lowers the limit it inherits). When the
operator sets `HIRSEL_MEMORY_LIMIT` for the launcher, the pack host runs under the
launcher's limit. Otherwise its limit is 4 GiB for its own pools and code plus 32 MiB
for each of [`host.max_places`](../launch-settings.md#host-max-places), at most the
host's memory (the smaller of `MemTotal` and the cgroup's `memory.max`), in whole GiB
and never under 4 GiB. A development pack host keeps 4 GiB. The limit counts private
writable memory whether or not it is resident, and a Store-backed Place holds about
16 MiB of it beyond its heap. Every other helper keeps the 4 GiB default.
A template and its launch name the release tree by its 32-byte generation digest.
An all-zero digest selects no tree. A replacement stages in its head's execution only when it selects the same immutable
release tree and its launch plan names the grants that execution was opened with, because the grant table is fixed when an
execution opens. The pool refuses any other replacement at Stage, and the launcher
replaces that Place cold: it stops the head and, after the head's end, starts the new
release under the same child. A candidate the head refuses is given up at once, which
releases its lease.
Before Runner can commit a packed replacement, the pack host reserves the outgoing image's
retirement bytes at Stage under
[`host.compiler.retired_code_bytes`](../launch-settings.md#host-compiler-retired-code-bytes).
If the reservation fails, the serving head stays active.

**Cold-wake budget.** The packed Cranelift recovery fixture has a 1,000 ms budget for the first
`GET /hirsel/status` after the group reports `Cold`. The timer starts before the client
connects and ends when it has read the complete `200 ready` response. It includes the
wait in the listener backlog, the host's start order, Place execution startup, native
module loading, Store open and recovery, Front registration, and the response.

The probe uses a release build, the default idle interval, and the same pack host across
the idle stop and wake. The pack host keeps the last admitted release's launch plan and
serving descriptors in memory. It opens the assembled native module on wake and checks
it against those descriptors. The budget measures this fixture under those conditions.

Run [`cold_wake_probe.py`](../../tools/tests/cold_wake_probe.py) from the repository root
with the release bundle directory as its argument. Use a private `TMPDIR` and set
`HIRSEL_MEMORY_LIMIT=8G` for the deploy setup. The probe checks the response, serving
generation, pack host PID, and elapsed time.

**Move envelope.** For install mode (tag 0), the fields are the generation, install
kind and `move_envelope`. For serving mode (tag 1), the fields are the generation and
the serving record, where `move_envelope` follows `witness`. Both encode
the platform-authored envelope as a little-endian u32 length followed by the opaque
bytes. Serving mode follows the envelope with the optional Room and the Place's
optional seat (fleet.md FLT-10), then the launch's recording option. The limit is
`MAX_MOVE_ENVELOPE = 4096` bytes. The decoder refuses a larger length as
`MoveEnvelopeTooLarge`. An empty envelope
is a zero length. The launcher carries the bytes to the child in its private
`--hirsel-move-envelope=HEX`<!-- doc-ref: external --> prefix. The runtime offers the length at launch word 25
and the bytes at word 26. The fake launcher retains the same bytes for each start.
The platform host sends the claim a Fleet move brought the group here under, and an
empty envelope for a group no move brought here (RUNNER-SPEC §14.12.2). Both executors
read it from the same serving record. Fleet's claim protocol is specified in
[Fleet](fleet.md).

- **Publish and assemble.** It admits recipes (steps 1-8 above) and assembles images. It
  writes objects with the "Durable publication" order above, steps 1-4. Step 5, the pending
  record, is a host catalog row, which the host commits only after the launcher has
  answered that steps 1-4 are durable. Admission runs on the control session, one attempt
  per deploy attempt, at most four at once:
  1. `Admit(group, attempt, input, approvals, deadlineMs)` opens it. The last field is
     the absolute Unix millisecond deadline the host recorded at Begin. It covers the
     source upload, publication, law gate, verification, object exchange and final input
     EOF. Reattachment keeps the original deadline. The launcher converts it to a
     monotonic deadline on receipt and shares that deadline between its phases. A refusal
     names the phase that ran out. The input is `Attested(root, recipeBytes)`,
     whose missing objects the host requests from its client, or `Publication(root)`,
     whose objects the launcher reads from its own code store, or `Source(tree)`. A tree
     is the codec bytes of `launcher.Tree`: a package path, the grants and `--dir`
     bindings to publish with, and the files (within the admitted content allowance, plain relative paths,
     no repeats). The launcher writes the files to fresh scratch and runs its own
     `hirsel build PACKAGE --emit recipe --code-store DIR --frozen` there as a child, under the launcher's compiler
     store, package store and code store and the toolchain's memory limit, which it
     inherits. The tree therefore carries its `hirsel.lock`, and its dependencies come
     only from packages the host already holds. A clean exit is a publication H in the
     launcher's code store, which the attempt then admits as `Publication(H)`: admission
     sees only publications. A refused check is `Uncompiled` with the checker's
     diagnostics up to [`host.operator.diagnostics_bytes`](../launch-settings.md#host-operator-diagnostics-bytes), with an omission marker if truncated; a compiler out of memory is `Exhausted`. Neither
     records a recipe. The same tree always gives the same H as `hirsel build --emit recipe --code-store DIR` of the
     same files. A gated source (`Source(tree, gate: true)`) runs the law gate in the same
     scratch after the publish and before it records H's recipe ("The law gate"); a
     red gate is `AdmissionFailed(Red(rows))` and records no recipe, and a lost compiler
     session is `AdmissionFailed(GateLost(detail))`.
  2. For an attested input the launcher opens the verifier exchange with the root and
     recipe from Begin or Register. The verifier computes the distinct object keys the
     recipe lists that are missing locally and returns them in ordered
     `Need(attempt, keys, last)` events of at most 65536 keys. The final part is sent even for an empty set.
     The client sends the requested object frames and final tag in bounded Data chunks,
     followed by EndInput. The verifier checks each object's kind, length and content hash,
     including its staged bytes, and verifies the closure against the recipe's entry roots
     before reporting Admitted. Missing, mismatched or unsolicited objects fail the attempt
     as Invalid. The host can issue Display or accept Confirm only after admission. The
     prior installation stays committed on refusal. A
     recipe whose hash is not the attested root is refused before any Need, and so is any
     input after the verifier's final tag. The launcher reads the session no further
     while a verifier has a frame of input it has not taken, so a slow upload bounds the
     launcher's buffer; children's ends are still reported while it waits, and later
     requests wait only until the verifier takes that frame.
  3. `Admitted(attempt, root, summary, display)` reports the verified root, its root
     limit beside the approved OLD recipe's, the grant diff against OLD's recipe,
     the dedicated executor reason (absent for a packed release), the recipe's target and place allowance, the gate's `Green(tree, H, toolchain)` when
     the admission ran it, and the approval text (foreign archives and `Exec` profiles).
     The host records the green verdict in D's row and decides the approvals from it. OLD and NEW serve side by
     side through the cutover, so the two root limits together must fit the group's
     memory limit, or the host answers `Refused(Memory)`, which releases the attempt. A
     nonempty grant diff the operator has not approved holds the request for a decision
     ("Deploy preview"). The host can issue `HoldAdmission(attempt)` for an admitted recipe
     named by a publication or attested input. The launcher can retain its verified closure
     in that admission slot up to the original deadline. An active admission can reclaim the slot.
     `ApprovedPublication(root, previous)` uses the held closure when the root, group incarnation
     and approval inputs match. The launcher rechecks current host policy. A mismatch refuses,
     and an absent proof starts ordinary admission under the new attempt's deadline. Nonempty
     approval text waits for the operator to confirm exactly that text. An untrusted
     author's deploy is source only, without Foreign or `Exec` grants, and is refused
     before `Admit`. The host checks NEW's preview against the target and allowance, and records its identity digest.
  4. `Assemble(attempt, code_prefix)` builds and syncs the image and its assembly record; when
     `code_prefix` is `Some`, it then publishes the recipe's closure and recipe to the Fleet
     bucket's code prefix (`code_publish`) before answering.
     `Assembled(attempt, assembly, digest, fetch, assembly_ns)` answers it with the
     assembly name, the image digest and the fetch and assembly times in nanoseconds. The
     launcher then holds a reservation of the assembly for the attempt until the host
     releases it, which it does once the deploy's Preparing row is durable.
     `AssembleDescribe` also runs a packed class template's grant-free Describe from the
     held admitted closure in a bounded child. `DescribedAssembly` carries the resulting
     Describe bound to that assembly's digest and Place allowance.
  `AdmissionFailed(attempt, failure)` (`Denied`, `Invalid`, `Unassembled`, `Uncompiled`,
  `Exhausted`, `Red(rows)`, `GateLost` or `CodeMissing`) ends an attempt at any step. `Release(attempt)` or a new session cancels a running attempt.
- **Launch.** It starts a group's children: install (genesis and standalone install),
  describe, preview, prepare, serving and Store control. Application children run a retained
  image by digest in the group's working directory with descriptors for their mode
  ("Child modes" below). Each
  launch is keyed by the child's identity, and the launcher holds at most one serving
  launch per group outside a cutover (RUNNER-SPEC §14.3). It reports each child's end to
  the host, with the Clean report of RUNNER-SPEC §14.4 when the child sends one.

  An install start selects `Genesis` (activation 1 on an empty store) or
  `Standalone(v)` (install exactly at the next store version `v`). The check
  and install take the same store lock. The child writes one bounded value on
  standard output after it closes the store. The launcher reports
  `Placed(child, PlaceInstalled(v, false))` on success or
  `Placed(child, PlaceInstallRefused(reason))` on a typed refusal. It keeps that
  answer until the host acknowledges `Ended`. An end without proof leaves the
  outcome uncertain. A recovery probe can resolve it by opening the store under
  its lock ("When the host starts" above). The hot deploy protocol still uses
  OLD's cutover and a serving candidate.
- **Collect.** It removes objects only when the host names the full root set: the union
  that "Durable publication" lists, which the host reads from `groups`, `deploys` and `pins`,
  together with the launcher's own live reservations. A reservation is an object set that
  the launcher has synced for an attempt whose pending row the host has not yet committed;
  it lives in the launcher's memory and ends when the host commits or abandons the row. The
  host releases a reservation only after its pending row's commit is durable. "Durable
  publication" requires one collection lock; the root read and the unlink are now in two
  processes, so the lock becomes a **collection fence** that spans both, in this order:
  1. The host sends `CollectBegin`. The launcher takes the fence and answers. While it is
     held, the launcher still makes reservations, but it ends none: a release the host
     sends is deferred until the fence ends.
  2. The host reads the roots from one catalog snapshot taken after that answer, and
     sends them in `Collect(roots)`: each group's current and retained assemblies, NEW's
     assembly of each Preparing, Pending or Undecided deploy (OLD's is the group's current
     one, so an unresolved deploy keeps both choices), and each unexpired recording pin's.
     A Failed or Installed deploy row is history and roots nothing. The host starts a
     collection every [`host.gc.interval`](../launch-settings.md#host-gc-interval) seconds on a monotonic clock, after the session's inventory is
     reconciled. One collection runs at a time.
     If it cannot read the snapshot it sends `CollectAbort` instead: the launcher removes
     nothing, ends the fence at once, applies the releases it deferred and answers
     `Collected(0)`, so a later collection can run in the same session.
  3. The launcher removes each object that neither those roots nor any reservation it holds
     reaches, then ends the fence and applies the deferred releases. A kept assembly record
     keeps its image and its recipe's closure in the code store (recipe, groups, bodies,
     annexes, foreign archives). The code store is collected under the admission lock: the
     launcher first applies the running admissions' notes, keeps every object an admission
     still holds, and an admission gives up its hold only after its assembly record is put.
     Nor is any code object removed within [`host.gc.publication_grace`](../launch-settings.md#host-gc-publication-grace) seconds of its publication: a publish that
     finds an object already stored refreshes its modification time, so every object of a
     publication's closure, shared ones included, outlives a collection that runs between
     the publish and the `Admit` that names it (git's `gc.pruneExpire`, for the same
     reason). Only a publication left unadmitted beyond that grace may be removed, and its admission
     then fails (`AdmissionFailed`) until it is published again.
  4. A `Bind` immediately after an active `Collect` may answer with its group-keyed
     `Bound` or `BindFailed` during the sweep. An intervening request keeps `Bind` in
     order. Start, Stage and other object-dependent requests still wait for the sweep.
     Admission publication waits for sweep completion, and `Collected(n)` follows
     the end of the fence and application of the deferred releases. A sweep that fails on
     I/O (reading, unlinking or syncing the object directories) ends the fence the same way
     and answers `CollectFailed`, never `Collected`; the launcher writes the error to its
     standard error, and the host's next interval starts a fresh collection.

  The same collection removes generations of immutable release files: each `deploy.assets` staging
  ([hcfg](hcfg.md)) is an immutable generation `STATE/assets/generations/<digest>`, copied
  from content-addressed blobs in `STATE/assets/blobs`. `Collect(roots)` names the generation each root release was staged with:
  the group's current release and, while a deploy is Preparing, ColdInstalling, Pending or
  Undecided, both OLD's and NEW's. The launcher keeps every generation that the roots name,
  and three more kinds the host cannot name:
  - a generation a child of this launcher holds: a dedicated child while its process lives,
    and a packed Place while the pack host starts or serves it;
  - a generation a request in flight holds: a child pending its start, queued, waiting on
    its journal decision, draining or in failed cleanup;
  - a generation staged since the fence (`AssetsStaged` answered after `CollectBegin`):
    the host's snapshot cannot name it yet, so it is kept until the next collection.

  It removes every other generation, renaming it to a `.stage-` name and syncing
  `generations/` before deleting the tree, so a removal cut short never leaves a partial
  tree under a generation's name. It then removes each blob in `STATE/assets/blobs` that no
  kept generation and no pending staging names, and each stage (`.stage-*`) or blob
  temporary (`.part-*`) no pending staging writes: one left there was left by a launcher
  that stopped. Whatever kind of entry holds a removed name goes with it, and every delete
  is relative to the open `generations/` or `blobs/` directory and follows no link. A
  failure removing any of them answers `CollectFailed`, as for objects.

  An object synced under a reservation is therefore either named by a pending row that was
  durable before the host's snapshot, or still reserved when the launcher unlinks. The
  Launcher finishes an entered sweep before processing a replacement session. The
  replacement drops any unused fence and receives no completion for its predecessor
  (RUNNER-SPEC §14.5). A launcher without a current root set from the host removes nothing.
- **Drop a Place.** `DropPlace(place, incarnation)` (Request 37) removes the directory of
  one seated Place tenancy, the one a `Launch` carrying `place: Some((place, incarnation))`
  works in. The launcher answers `PlaceDropped(place, incarnation)` (Event 41) once that
  directory is gone, including when it never existed, and answers a failed removal with
  nothing. The host sends the request again for as long as it owes the drop.

**Restarts.** The launcher keeps no decision record, but a live launcher does know its
children. The host learns them over the control session: `Hello` ends the old session, and
its answer is an inventory taken in the launcher's one state loop, after which every event
follows in order (RUNNER-SPEC §14.5). An ended child stays in the inventory until the host
acknowledges its end, with its exit status, its report, the selection it was launched with and
the last answer it gave before ending (a `PlaceCurrent` with any read it carries, a refusal or
`PlaceStoreMismatch`), and the host applies that answer before the end. A **host restart** adopts the live children the
inventory names, reconciles each pending deploy as "When the host starts" says above, and
probes only the `Dirty` rows left without a child. A **launcher loss** is fenced by the
launcher lock. The child identities in the delegated cgroup tree are the process
inventory left by the predecessor. A successor in the same delegation empties and removes
those cgroups under the lock before it can answer `Hello`. It removes staging and
answers with no child. The host binds the groups' addresses again and probes every
`Dirty` row. A launcher loss also loses the listener backlogs.

**One control socket.** The launcher's control socket is the platform's single
authority boundary, as the control socket of "Authority" is. Its filesystem permission
admits only the host's OS user. Operators and tenants reach the platform through the host,
which decides and records each request before it asks the launcher. `hirsel host run` is this
pair: the launcher, plus the platform host it starts as its first group. `hirsel deploy DIR`
and `hirsel deploy` send their requests to the host.

**The launcher is the parent, not an `Exec` child.** The host does not start groups
through an `Exec` grant, and it does not start the launcher as one either. An `Exec`
profile could pin the launcher's own image (EXEC-4), so the pin is not the reason. These
are:

- **Groups outlive the host.** A run's children die with it (EXEC-6). If the launcher were
  the host's `Exec` child, a host crash would end the launcher, every live group and every
  listener, so one fault in the operator's group would stop every tenant. With the launcher
  as the parent, a host crash ends only the host: live groups keep serving, cold groups'
  listeners keep their backlogs, and the restarted host adopts the live children (above).
- **Descriptors.** An `Exec` child receives only descriptors 0, 1 and 2 (EXEC-1, EXEC-3).
  The launcher retains the group's listening descriptor for ingress and passes the
  serving child's private lifecycle and Front descriptors at launch.

A trusted group may hold an approved `Exec` grant to run tools. The launcher's control
socket belongs to the host. No group child inherits it.

**Runner startup.** Each serving Execution has a sealed startup record. Runner
takes the Front stream, the lifecycle control stream, the group's scoped scratch
directory, the typed serving launch fields and the opaque installed-bindings handle once. It passes its checked startup
values to the serving factory. Both executors use the lifecycle stream and the
scratch directory for export and backup. The Front stream carries ingress.
A directly launched executable, such as a dev Place, serves through its own
local Front. Runner then takes only the lifecycle stream and the scratch
directory from the record, and answers the open on that stream.
The serving fields include the child generation that the launcher assigned to
this stream. Dev supplies its serving generation and a local Front uses its
own generation. Runner uses that value for the acceptor fence. A Store
activation version can persist across serving generations. A managed
recording preserves the generation for replay. The fields also tell Runner
whether startup received a Fleet seat. Runner refuses a seat backing without
a seat and refuses any other backing when the launch supplies a seat.

**Ingress rights.** The host-side Front runs in the ingress Execution, a second process
of the platform host image that the launcher starts with the one argument `ingress`
and supervises apart from the catalog host. A catalog host restart leaves it running.
For each start the launcher creates a fresh unnamed Unix datagram pair and a fresh Unix
stream pair and passes one end of each through that child's descriptor table only (3
and 4), named by `HIRSEL_INGRESS=PPID:3:4` (or `PPID:3:4:5:6:7` when the host has public
edge listeners: TCP 443 on 5, TCP 80 on 6, and UDP 443 on 7, in one descriptor list). Before
any guest code runs, the runtime checks the variable against its parent, checks that
descriptor 3 is an unnamed connected Unix datagram socket whose peer is its parent under its
own UID, then reads one challenge naming its own PID with a fresh 16-byte receiver number.
When public edge descriptors are named, the runtime also checks that 5 and 6 are listening
TCP sockets and 7 is a bound, unconnected UDP socket. Every check must pass before the
runtime answers the challenge and makes those descriptors available to the ingress, each
once. A failed check ends the process. The launcher sends no group attachment before that
answer. The rights are Net sockets, so only a live run of an image granted Net answers.
Any other image leaves the challenge unanswered and receives no right.

One transfer is one datagram: version 1, kind 1, the receiver number and a 64-bit
transfer number, with these rights in this order: a duplicate of the group's
listening TCP socket, absent for a group with no listener, and the Front end of one serving
child's connected Unix stream. A group with no listener needs a key in its `Attach`.
The launcher never reuses a transfer number on a receiver. The runtime gives Runner a
listener only for a transfer newer than every earlier one, and the Place stream only
after that listener. It receives every right close-on-exec and closes every delivered
descriptor when the datagram is truncated, carries any other control message, names
another receiver or transfer, or holds any other socket kinds. A replayed or older
transfer consumes nothing.

The stream (4) carries length-prefixed control records, a kind byte followed by
little-endian 64-bit words. The launcher orders `Attach(1, transfer, generation,
sockets_max, role, key)` after it has sent the datagram and `Withdraw(2, transfer)` at a cutover or
stop. The key is the rest of the Attach record, and may be empty. The ingress answers `Attached(1, transfer)`, `Refused(2, transfer)` or
`Withdrawn(3, transfer)` and reports `Ended(4, transfer)` when an attached group has
finished. A withdrawn group stops accepting and keeps its open exchanges. The
launcher's copy of the listener keeps the backlog. The ingress asks `Sought(5, 0, key)`
about a key under which no Place is live, and the launcher relays it to the catalog host
as `PlaceSought(key)`. The host answers `PlaceFound(key, finding)`, which the launcher
orders as `Found(3, finding, key)`: 1 no Place is registered under the key, 2 the host
does not wake the Place, 3 the host is waking it. For a non-PublicOnly `0c` the Hub admitted, the launcher orders
`Link(5, ticket, end_ns, key)`. Its key is the target's birth, and its ticket is never
reused on an ingress. The ingress answers `Linked(8, ticket, answer)` off its order
loop, so a cold key's wait never holds up the `Found` that ends it. The answer is `00 00`
for the public route, `00 01 ‖ u64le(transfer)` for the holder attached under that
transfer, or one status byte: `3` the host found no Place, `5` the host could not be
asked or the directory stopped, `10` too many waiters on the key, `20` the cutoff passed first.

A Fleet reader uses its own child role and generation (launcher role and mode tag
6). The signed plan names the group, Place, holder and resident limit. The group
must have a dedicated Place image admitted on this host. The launcher resolves
the private seat credential `sealed:fleet_reader_<place>` from the host vault,
where `<place>` is the decimal Fleet Place number. Provision it with read-only
access to that Place's bucket prefix. An absent credential refuses the start.
The reader receives a separate scratch directory, lifecycle stream and Front
stream. It receives no Store directory, journal slot, move envelope or wake word.

A seated installed child without a wake opens a follower. It checks the current
release against its registered image and any selected nonzero activation after
catch-up. Its `PlaceOpened` carries no claim. After acceptance the launcher sends
only the Front stream under the group key with role 1. The ingress registers it
when the reader publishes Routes. Withdrawal, expiry or loss ends only that
transfer. The holder (role 0) stays selected throughout.

The launcher attaches a group's selected serving child once that child's Store is
accepted, and never before the ingress has answered its challenge. It starts every
serving child with `--hirsel-generation=<child generation>`<!-- doc-ref: external --> and orders the attachment
with the same generation, so the Place and its Front refuse each other's frames from any
other generation. The serving Place reports its Front socket count in
`PlaceReady.ingress_sockets`. It requests its configured Wire session count, one slot
to answer a Wire refusal, and the app router's declared socket count when present.
An in-process shard already holds its Front and requests zero ingress sockets.
Dev and supervision send the selected child's count in `Attach`. Ingress reserves
the entire group grant from its own remaining task allowance. On a host with public
edge listeners, each socket can fund the larger of the HTTP/1 tasks and the HTTP/2 driver.
If the reservation fails, it closes the transferred rights and answers
`FrontCapacity(6, transfer, requested_bytes, available_bytes)`. The launcher reports
the capacity refusal for that child. A withdrawn group keeps its grant until it ends.
At its socket limit the group stops accepting from its listener, leaving pending
connections in the listener backlog until a slot opens. It closes an excess socket
already accepted by the shared edge. HTTP/2 stream legs use exchange rows and
consume no additional socket slots.

At most one transfer accepts on a group's listener: when the selection moves, or
the group retires or closes, the launcher orders `Withdraw` and attaches the next
selected child only after `Withdrawn`, `Refused` or `Ended` for the old transfer. After
the attachment the launcher closes its copy of the Front end, so the ingress holds the
only host-side end of that Place stream. A serving child whose attachment is refused,
or whose group ends while it still accepts, receives SIGTERM. The built-in
`certs@1` attachment has the lifetime specified below.

**Place routes.** Every listener the ingress holds serves one more route beside its
own Place's routes: every path below `/place/<key>/` reaches the Place registered under
`<key>`, its Wire under `/hirsel` and its app HTTP routes alike: a WebSocket upgrade,
plain HTTP, an SSE stream and a keyed operation. A browser
on one origin reaches every Place of the host this way and needs no other port. The
Front has no direct-port route to a Place.

A key is 1 to 128 bytes of ASCII letters, digits, `-`, `.`, `_` and `~`. The Front
treats it as opaque. The launcher sends a group's name as its key when the name has
that form, and an empty key otherwise: such a group serves its own listener and is not
reachable by key. A built-in Place of the host (`certs@1`) is attached under its own
name. `@` is outside the key alphabet, so no request path names it, and only the
ingress's own dial reaches it ("The edge feed" below). An attached group registers its key once its Place has published its
routes. The registration ends when the group is withdrawn or ends. A later registration
under the same key replaces the earlier one, and the end of the earlier group then
changes nothing.

The Front caches live registrations only. It holds an entry for a key while a group is
attached under it, and nothing for a Place the host has registered that has no attached
group, so its memory grows with the Places that serve and not with the Places that
exist. A key with no live registration is resolved by asking the host. The host answers
that the key names no registered Place, which covers a key never registered and a Place
since removed, or that the Place is registered and not serving. A request for a
registered cold Place is a wake cause: the host starts the Place and the Front serves
the exchange once the group attaches. A host that does not wake the Place answers that
it is stopped. The Front asks once for a key however many exchanges wait on it, and asks
again on the next miss after the host answers that it is waking the Place. An exchange
waits for the registration for at most the Front's handler time (`handler_ms`) and is
then answered as for a stopped Place. The Front holds at most `host.wake.waiters`
exchanges for one key (an exchange that gave up still counts until the host answers or
the key registers); the next is answered at once with 503 and `Retry-After: 1`, as for a
stopped Place, and the host is still asked if no ask is out. The host never sees the
overflow, and the wake goes on.

The Front resolves the key once, when the request head is complete, and the exchange
stays with that registrant until it ends. A registration change applies to later
exchanges only. The Front never replays an exchange to another registrant. This is the
rule Envoy applies to a route update (xDS changes select the cluster for new requests
and leave streams in flight on their host) and Kubernetes applies to an Endpoints change
behind an Ingress; it differs from a Cloudflare Durable Object, whose name is routed to
one live instance that the platform starts on demand.

**Readers under a key** (RUNNER-SPEC §16.6). A key has at most one holder and at most
one local reader. The holder is a group of this host, or a verified reliable `hirsel-place-data/1`
Place-data binding that reaches the holder's host. Until a reliable `hirsel-place-data/1` binding
exists, no remote holder is advertised for the key. Each kind of registration replaces only the
earlier one of its kind, and the end of a registration changes only its own kind: a reader that
withdraws or ends leaves the holder, and a holder that moves leaves the reader. An exchange under
the key goes to the reader while one is registered, and otherwise to the holder; a key whose holder
has stopped and that has no reader answers as stopped. A reader registers once its first catch-up
has returned, withdraws while its follower restarts, and is never started by a request: a
request for a cold Place wakes or reaches the holder. The reader's session task sends `OpenWriteLeg` on its launcher Front
stream to reach the holder under its own registered key. The reader sends the client's clear
Authorization value on that stream before the holder's dial. For an exchange opened on a registered
group's own launcher stream, the Front sets `caller = Some(PlaceCaller(key, role,
registration))` from its live table.
Opens delivered from a remote `hirsel-place-data/1` binding and all listener opens carry `None`. Dialing the
reader group's address follows the same reader-first rule as any other listener.
The launcher takes the attachment's role from the selected child's placement. The
role word is 0 for a holder and 1 for a local reader. Reattaching that child
preserves its role.

The registered Place receives the exchange on its own Front stream, with its published
route key and the `/place/<key>` prefix removed from the target and request line. On the
shared route, Front strips request `Cookie`, response `Set-Cookie` and `Clear-Site-Data`,
and sets `Content-Security-Policy: sandbox` and `X-Content-Type-Options: nosniff`.
On the isolated origin, Front resolves the birth from the request authority. It
lowercases the host and removes one trailing dot. The host must be a single PlaceKey
label followed by its class's suffix. TLS accepts an omitted port or `:443`. A loopback
origin must name the Hub listener's bound port. A mismatched authority in the same
request is refused with 400. A wrong suffix or port, an unknown or retired birth, and
any `/place` path at a birth origin receive 404. The registrant applies its `std.http_origin.OriginPolicy`
to the upgrade. The exchange counts toward the registrant's connections.

A client receives exactly one of these for each exchange:

| Condition | Answer |
|-----------|--------|
| The key has a live registration | The registrant serves the exchange |
| The host has no Place registered under the key (never registered, or removed), the key is malformed, or nothing follows the key (`/place/<key>` with no `/`) | `404` with the body `{"refused":"place_unknown"}` and `Connection: close`. A removed Place never answers `503`, which would invite a retry |
| The Place is registered, has no live registration, and the host does not wake it | `503` with `Retry-After: 1`, the body `{"refused":"place_stopped"}` and `Connection: close` |
| The registrant ends, or refuses the exchange for its connection limit, before any response byte | The same `503` |
| The registrant ends during an upgraded session | A WebSocket Close frame with code 1012 and the reason `place_stopped`, between two of the registrant's frames, then the connection closes |
| The registrant ends inside an HTTP response, or inside a WebSocket frame | The connection closes |

A Place's own routes are one table on its Front: the Wire routes under `/hirsel`, then
the app HTTP routes the Place configured (`PlaceConfig.http`, RUNNER-SPEC §12.1), all on
the Place's one listener and one Front stream. The Place refuses at start an app route
whose first path segment is `hirsel` or `place`, so an app route never shadows the Wire
or a Place route.

`/place` and every path below it are reserved on every listener: a Front with no
directory answers them with the `404`. When the listening group's Place stream ends,
ingress stops accepting on that attachment and closes the Place's own exchanges.
An exchange already routed to another live Place keeps its client socket until the
exchange ends.

When the ingress Execution ends, every Place stream it held closes. For ordinary groups
the launcher sends SIGTERM to each serving child whose Front end it had sent and
reports each child's `Ended` to the catalog host. A child whose Front end the launcher
still holds keeps running and attaches to the replacement. The launcher starts a
new ingress with new pairs and a new receiver number, at once the first time,
then after 250 ms doubling to 8 s, reset by
an answered challenge. A launcher loss ends the ingress with its control session.

The catalog host owns the lifecycle and placement of `certs@1` (CERT-9). Loss or
refusal of its Front attachment ends the exchanges on that stream. Its serving child
keeps its Store open and the launcher retains the selected child and its role. Once
the new ingress answers the launcher's challenge, the launcher creates a fresh Front
stream pair. It passes the Place end to the live child over its private launcher
channel and attaches the Front end under the same key and role with a fresh transfer
number. The launcher announces replacement rights in the certificate child's Store
acceptance. Each replacement on the private lifecycle stream is an empty length-prefixed
frame followed by a service byte carrying one `SCM_RIGHTS` descriptor. The child
ends the old attachment's sessions before it publishes routes on the replacement.
This also applies to a Fleet host's local `certs@1` reader. Reattachment needs neither
a catalog command nor a new Store claim.

**Dedicated child lifecycle.** The launcher starts the image directly in a
new session, enters its working directory by descriptor, and passes only its mode's
descriptors. Standard streams use files or `/dev/null`. The runtime consumes the
verified image descriptor at entry. A serving child receives its private control endpoint (descriptor 4),
and connected Front stream (7). HTTP and SSE reach its router through host ingress. A dedicated
raw protocol service may receive a separate listener under its declared network grants.

The Linux service uses managed lifecycle. The development launcher tracks direct children.

- Managed lifecycle requires a delegated cgroup v2 subtree and fails startup before
  opening stores or binding sockets if one cannot be opened (no cgroup2 mount or cgroup v2
  membership, membership outside every cgroup2 root, or a non-delegated cgroup directory).
  The launcher uses a subtree keyed by its state directory, found through
  `/proc/self/mountinfo`: the cgroup2 mount whose root holds the `0::` path of
  `/proc/self/cgroup`, joined with that path less the root, so a relocated or namespaced
  mount resolves. On systemd 254 and later the installed unit runs its launcher in
  `hirsel-launcher`. Its marked delegated parent holds the state-keyed workload directory.
  The launcher enables the available memory controller for this subtree. Older or
  memory-unaccounted delegations still manage child lifetimes. Each child is born in its own cgroup with a pidfd. After the leader exits,
  the launcher requests `cgroup.kill` and reads `cgroup.events`. If the cgroup is still
  populated, epoll waits for a population change. The launcher reports `Ended` after
  observing `populated 0`, reaping any adopted descendants and removing the cgroup. An
  explicit kill targets the whole cgroup.
- `hirsel dev launcher` uses direct-child tracking without creating or
  recovering cgroups. The pidfd tracks and reaps the direct child; its descendants can
  outlive it and can keep inherited descriptors open.

**macOS** (macOS slice S12). macOS has no cgroups, so use the development launcher on macOS.
It starts each child with
`posix_spawn` in a new session (`POSIX_SPAWN_SETSID`), never with `fork`, tracks it with
`EVFILT_PROC` registered in its kqueue before it can be reaped, and kills its process group.
A child that exits before its watch is registered is reported at the next turn.
Darwin executes by path only, so a verified image runs from a private clone of exactly the
file the launcher verified (`fclonefileat`, else a copy, mode 0500 in a 0700 directory),
which is also the child's image descriptor; the clone lives as long as the child. Each
clone is a new file, and macOS charges about 130 ms on the first exec of a file.
`posix_spawn` fixes the environment before the child has a PID, so a raw protocol service's
`LISTEN_PID` names the launcher, its parent (net.md, inherited listener).
A descendant that starts its own session escapes the group kill and can outlive `Ended`.
That is the same limit as the Linux development launcher, stated here for operators. The
cgroup inventory a successor recovers, `cgroup.kill` and the `cgroup_lifecycle` law do not
apply. Directory watches use `EVFILT_VNODE` on directory descriptors where Linux uses inotify.

### The Telemetry Unit

A host whose `host.telemetry.endpoint` is assigned runs one Telemetry Unit: the
toolchain's `telemetry` package, run by the launcher as a dedicated process and
supervised apart from the catalog host, like the ingress. It is no group and no Place, it
has no store, and it is in no pack host. It holds the collector's credential, and a
secret-bearing program never shares a process with other owners' code
([packing](packing.md)). A slow or failing collector therefore costs no Place memory and
no Place scheduler turn. A host that leaves the endpoint unassigned starts no Unit and
makes no sink, and every sink operation there is one load and a return.

**Sinks are launcher memory.** A process cannot make its own sinks and no program
attaches them. The launcher makes a **sink region** for a process before it starts it: an
unnamed shared memory object (a memfd sealed against resizing on Linux, an unlinked POSIX
shared memory object on macOS) holding a header with the region's geometry, three process
words (the operations that had no sink, the tied sinks handed out and the recording
runtime's acknowledgement that it mapped the region), then the process's unit sinks by
directory slot and its tied sinks. The geometry
is the host's: `unit_sinks`, `tied_sinks`, `ring_bytes`, `open_spans` and `cells` of
`host.telemetry`. The same geometry serves every process of the host.

The process inherits the region on one descriptor, named in
`HIRSEL_TELEMETRY_SINK=PPID:FD`: descriptor 5, or 9 for ingress and dev serving children. The ingress uses 3 for rights,
4 for control, 5 for HTTPS, 6 for HTTP and 7 for QUIC. It reserves 8 for secret rights. Before any guest code runs, the runtime checks the
variable against its parent with its other rights, checks that the descriptor is a
shared memory object of exactly the size its header states (sealed against resizing on
Linux), maps it, closes the descriptor and removes the variable. A failed check ends the
process. A process
started without the variable has no sink. A unit whose directory slot is past
`unit_sinks`, and a tied thread past `tied_sinks`, has no sink either, and the region
counts each of its operations.

The launcher gives a region to each pack host, each dedicated serving child, the ingress
and the catalog host. Describe, preview, prepare and install children, compiler workers
and installed helpers get none. The region outlives its process: the records a process
wrote before it crashed stay readable.

**Funding.** `host.telemetry.memory_bytes` is all the memory telemetry takes on the host:
every live region and the Unit's batch. The launcher charges a region when it makes it
and releases the charge when the Unit has let it go (below). A configuration whose one
region and batch do not fit the allowance is refused at host start
([SET-3](settings.md#set-3-refusal-and-activation)). After that, a process whose region
does not fit what is left starts with no region, and the launcher counts it. A start is
never refused or delayed for telemetry.

**Grants.** The Unit's grants are its recipe's grant bindings, as every program's are
("Release recipe and host assembly"). The launcher derives them from `host.telemetry` and
builds the installation's own `telemetry` package with them in a compiler child,
`hirsel build telemetry@1 --entry ENTRY --grant ...`. The build subject is the toolchain
package by name, never a copy of its files, so
[CAP-11](capabilities.md#cap-11-the-telemetry-sink)'s admission of `TelemetrySource` holds.
The image is content-addressed by the compiler identity and the build's arguments, under
`STATE/telemetry/`: unchanged settings build nothing on a later start. The host serves
while the first build runs, and the rings fill and drop until the Unit drains them. A
build that fails is reported and the host serves without a Unit.

For the endpoint `SCHEME://HOST[:PORT]`, with the port defaulting to 443 for `https` and
80 for `http`, the derived grants are exactly these and no others, beside `Clock` and
`Tasks`:

| Endpoint | `Net` rules |
|---|---|
| `https`, DNS name | `Resolve HOST;Connect 0.0.0.0/0 PORT-PORT;Connect ::/0 PORT-PORT;Tls HOST PORT-PORT System` |
| `https`, IPv4 literal | `Connect HOST/32 PORT-PORT;Tls HOST PORT-PORT System` |
| `https`, IPv6 literal | `Connect HOST/128 PORT-PORT;Tls HOST PORT-PORT System` |
| `http` | the same rules without the `Tls` rule |

A DNS name's addresses are not fixed at host start, because a collector's addresses
change while the host runs. What a name-bound grant pins is the name: the `Tls` rule
admits only a handshake that verifies `HOST` under the system roots.

When `host.telemetry.credential` is assigned, the launcher adds
`Secret:key=SOURCE to HOST`, with a source of `env:VAR`, `file:PATH`,
`dotenv:PATH#NAME` or `sealed:NAME` ([TLS-5](tls.md#tls-5-secrets)). The credential
therefore reaches no other host, and no grant names `*`. A credential with an `http`
endpoint is refused at host start, because a `to` policy admits only a verified TLS
peer. An entry grant is present or the run does not start
([CAP-4](capabilities.md#cap-4-entry-grants)), so the package has two entries and the
launcher builds the one the settings select: `exporter.main_keyed`, which takes the
`Secret`, when a credential is assigned, and `exporter.main`, which takes none, when it
is not.

**Starting the Unit.** The launcher starts the Unit with a fresh unnamed Unix datagram
pair and a fresh Unix stream pair, named in `HIRSEL_TELEMETRY=PPID:RIGHTS:CONTROL`, and
the runtime answers the same challenge as for `HIRSEL_INGRESS` ("Ingress rights") before
any guest code runs. The launcher sends no region before that answer. The Unit's
arguments are the launcher's alone: the endpoint, the header name, `batch_bytes` and
`interval_ms`. It reads no sink count, allowance or geometry from its arguments.

One transfer is one datagram: version 1, kind 1, the receiver number and a 64-bit
transfer number, with exactly one right, a duplicate of one process's region. The stream
carries length-prefixed control records as the ingress stream does. After the datagram
the launcher orders `Attach(1, transfer, geometry, kind, name)`: the region's six
geometry words, the process kind (1 pack host, 2 dedicated child, 3 ingress, 4 catalog
host) and, for a dedicated child, its group name. The words are little-endian, as in the
ingress's orders, and the name runs to the record's end. When that process has ended it orders
`Detach(2, transfer)`. The Unit answers `Attached(1, transfer)` or
`Refused(2, transfer)`, and `Detached(3, transfer)` once it has drained what the region
still held and unmapped it. The launcher releases the region's charge at `Detached` or
when the Unit ends. Whenever its count of processes started with no region changes, and
once after a restart, it orders `Unfunded(3, count)`. Any other order ends the session,
and the launcher starts the Unit again.

A runtime host thread serves this session, apart from guest code. It maps each region
with its `Attach` geometry into a table of region slots that the Unit's
`telemetry.drain` and `telemetry.cell` read by slot ([CAP-11](capabilities.md#cap-11-the-telemetry-sink));
a slot whose region was released is reused. A slot's region cell 0 is the transfer it
holds, so the Unit restarts a slot's cumulative cells when its transfer changes. The
Unit's entries are `exporter.main(source, net, clock, tasks, args)` and
`exporter.main_keyed(source, net, clock, tasks, key, args)`. It exits 64 for arguments it
cannot read.

The Unit drains every attached region in turn into its one batch. It takes a region's
geometry from the launcher's `Attach` record and never from the region's header, and it
reduces every index it reads from a region to that geometry: a dedicated child may run
foreign code, which can write its own region. A record that does not fit what its ring
holds ends that drain; the Unit discards the ring's backlog and counts it. Its memory is
its one batch, whatever a region holds. Beside its other cells the Unit exports
`hirsel.telemetry.unfunded`, the launcher's count of processes started with no region,
and for each region `hirsel.telemetry.no_sink`, its operations that had no sink, and
`hirsel.telemetry.discarded`, its backlogs discarded. Every point read from a region
carries the attribute `process`, the region's transfer.

**Restart.** The launcher watches the Unit's pidfd and starts it again as it does the
ingress. Regions, with their rings and cumulative cells, stay as they are across the
restart, and the launcher transfers every live region again under new transfer numbers.
A Unit that exits 64 has refused its settings. The launcher stops restarting it and
sends `TelemetryRefusedSettings` (launcher event tag 28) to the catalog host on the
control session. The launcher retains the incident and sends it again after `Inventory`
on each `Hello`. The host keeps serving and reports the incident in its reply to
`LauncherIncident` on the operator socket. While no Unit runs, the rings fill and drop,
and each drop is counted.

**Settings.** All are `host.telemetry` fields of `host_v1.Host`, bound by the launcher at
host start. Every default is policy.

| Setting | Meaning |
|---|---|
| `endpoint` | The OTLP/HTTP base URL. No default. Unassigned means no Unit and no region. |
| `header` | The request header that carries the credential. Defaults to `authorization`. |
| `credential` | The source may be `env:VAR`, `file:PATH`, `dotenv:PATH#NAME` or `sealed:NAME`. Unassigned means the Unit sends no credential header and holds no `Secret`. |
| `unit_sinks`, `tied_sinks` | The unit and tied sinks of each region. |
| `ring_bytes`, `open_spans`, `cells` | The bounds of each sink. |
| `memory_bytes` | The allowance for every region and the batch. |
| `batch_bytes`, `interval_ms` | The Unit's batch buffer and metric interval. |

### Child modes

| Mode | Runs | Store | Inherited listener | Private descriptors |
|---|---|---|---|---|
| install (genesis, standalone) | `place`, `migrate`, `handles` | the group's store | none | its answer on stdout |
| cold class install (Packed) | the Serve entry's Store setup and class activation | the group's existing Store, Directory or seated | none | the helper's bounded Install answer |
| describe | `place` | none | none | its answer on stdout |
| preview | `place` | none | none | its answer on stdout |
| prepare | `place`, `migrate`, `handles` | the export directory | none | none |
| serving | the place | the group's store | none for HTTP/SSE | its private lifecycle endpoint (4) |
| Store control | the installed Runner helper | the group's existing Store, Directory or seated | none | its lifecycle stream (0 and 1), Store (8) and scratch (9); on a streamed seat its journal data (10), control (11) and object link (14) |

A Store-control start names the StoreId, activation, release binding, allowance and,
on a seat, the group's start claim. The helper opens a Directory Store under LOCK, or
a seated Store under that claim as a serving start of the group would, and reads the
active Describe from it after recovery. A seated Store-control or install start works
in its Place directory, receives the seat rights, and on a host that runs the journal
helper takes the same journal decision and slot as a serving start. The launcher opens
the Store and scratch descriptors and holds the group's Store slot for the helper's
generation. This start grants no application capabilities. The
launcher never selects the helper for Front routing. The helper speaks the normal
export, import, cutover and abort protocol and can capture a prepared digest for
recovery. See RUNNER-SPEC §14.3.

A serving start sends `PlaceOpened` after opening and checking its Store. It waits
for `HostStoreAccepted` before application takeover, orphan-session recovery, keyed
recovery or due triggers. The Runner starts serving once its publisher and Front
are ready.

After the Front idle fence and the serving and head tasks have both joined, the
managed drain sends one `WakeReport(Option[u64])` on its lifecycle stream and
waits for the write. The launcher keeps the report on the authenticated serving
child's inventory row. A second report is a protocol error and invalidates the
first. Only a proven successful end delivers the report with `Ended`. Without
that proof the catalog keeps the row Dirty and probes it.

The image's recipe declares its Hirsel grants. The launcher runs children under its
OS user and uses cgroups for lifecycle management in managed mode. The serving child's private endpoint
reaches only the launcher's handler for that child. Serving also gets the group's private
staging directory for the export exchange. Prepare receives the path of the named export
directory and syncs `PREPARED` there before it exits.

When the serving child can resolve names, descriptor 4 carries its private launcher
channel. The launcher supplies Runner's lifecycle stream over that channel. Each
resolver call receives its answer on a separate stream bound to that call. The
launcher checks the child's instance and its Net or credential grant before lookup.

`hirsel launcher run IMAGE [-- arguments...]` starts a built Hirsel executable with the resolver ceiling recorded in its launch section.
The public `hirsel` command (the `hirsel-launcher-<host>` release asset) serves this command itself.
It needs no installed toolchain and no manager home, so a host that only runs built programs ships that one file.
An image that designates a compiler worker is the exception: it runs under the selected toolchain.
`hirsel run`, `hirsel dev` and `hirsel test` also supply the resolver for programs
with these grants. A raw `./image` whose grants need it does not start ("Launcher
services"). See [NET-11](net.md#net-11-name-resolution).

### Child environments

A child's environment is built, never filtered from the launcher's: the launcher starts
every child it runs (application images, Store control, Store helpers, pack and platform
hosts, telemetry images, the compiler building submitted source) with an empty
environment plus the names its kind reads, then the names that child's start sets itself
(its descriptors, scratch, image, rights). Every Hirsel runtime child inherits
`HIRSEL_NETWORK_SETTINGS` ([net](net.md)). Every child that runs work on the host (helpers
and the applications that bind their grants) also inherits `TMPDIR`, so the whole tree
keeps its temporary files where the launcher keeps its own: a staged join's launcher
points it at its private scratch, and without it they fall back to `/tmp`. The compiler
inherits `HOME`, `PATH`,
`TMPDIR`, `XDG_CACHE_HOME`, `XDG_CONFIG_HOME`, `XDG_STATE_HOME`, `XDG_RUNTIME_DIR` and the
`HIRSEL_CACHE_DIR`, `HIRSEL_HOME`, `HIRSEL_OFFLINE` and `HIRSEL_JOBS` settings
([cli](cli.md)). A child that binds the program's grants (install, prepare, serving) also
inherits each name its `Env` grant covers, and is given its own XDG bases: the launcher
sets `XDG_CONFIG_HOME`, `XDG_CACHE_HOME`, `XDG_DATA_HOME` and `XDG_STATE_HOME` to
`config`, `cache`, `data` and `state` under `.xdg`. A Place with a local Store uses `.xdg`
in its group's scratch, outside the Store. Other applications use their working directory.
The application's bases and `HOME` are independent of the launcher's. The launcher makes
the bases before the start and opens each without following a link. A link or non-directory
at `.xdg` or a base refuses the start. A packed Place uses the same bases for its `xdg-*`
directory grants.
An `Env` parameter requires a dedicated process. The `certs@1` host is the installation's own helper and
starts as one. Describe and preview bind no grant, and a recording's replay binds
only the grants its tape holds: they inherit only `HIRSEL_NETWORK_SETTINGS`. Store bucket helpers inherit the helper allowlist. Each object store key pair a Store bucket
helper needs, sealed or the operator's, reaches it as a set 7 secret right. The Fleet controller is a helper too: the
launcher reads the `fleet.bucket.*` settings from its own environment and hands every
controller setting over as an argument, and its bucket and every credential as secret
rights, never as a name ([fleet](fleet.md) FLT-4 "The controller process"). So an operator credential in the launcher's
environment reaches no child unless a list names it or the child's `Env` grant covers it:
an `Env` grant reads the launcher's own environment, every name in it but the reserved ones
below, so `Env=*` hands an application whatever else the launcher inherited. An image that
sees only the names its operator set for it needs a carrier for those values, which
launches do not have yet.

No `Env` grant covers a name starting `HIRSEL_`, `LISTEN_`, `LD_` or `DYLD_`, whatever its
patterns, under the launcher, `hirsel run` and `hirsel test` alike: `HIRSEL_` names are
the toolchain's own (its child protocol and operator credentials), `LISTEN_` names are the
activation's, and `LD_` and `DYLD_` names steer the dynamic loader before program code
runs. So `Env=*` is every other name. The exceptions are the two names `hirsel test`
hands the program, `HIRSEL_TEST_SIM_SEED` and `HIRSEL_TEST_PROPERTY_CORPUS` ([cli](cli.md)). `hirsel dev` runs the program in the developer's session and passes that session's
environment, as `hirsel run` does, less every `HIRSEL_` and `LISTEN_` name but
`HIRSEL_NETWORK_SETTINGS`: those belong to whatever started the session (its launcher's
descriptors, scratch, asset tree, tape and activation), and `hirsel dev` sets its child's
own. `hirsel test` likewise drops a launcher's descriptor, scratch, Store, asset-tree, tape
and activation names from each test run.

### Launcher services

Some grants are served by the launcher, never by the executable itself. The executable
does not start its own resolver or compiler worker: that would give the program
authority outside the ceiling the launcher enforces. The launcher hands a built
executable these services:

| Service | Carried by | Needed by |
|---|---|---|
| resolver | descriptor 4 and `HIRSEL_RESOLVER_INSTANCE` (32 hexadecimal digits) | a `Net` parameter whose grant has a `Resolve` rule; a `Cred` parameter whose STS endpoint is a DNS name |
| compiler worker | `HIRSEL_LAUNCH_COMPILER` (an absolute path) | a `Compiler` parameter |
| places | `HIRSEL_PLACES` (the decimal number of an inherited descriptor, a connected Unix stream to the platform host) | `Places`, `places.Seed` or `places.Hub[A, R]` |
| Store | `HIRSEL_STORE` (the decimal number of an inherited descriptor, the group's directory) | the first `Dir` grant of a deployed Place's install or seatless serving start ("Group directories") |
| staged assets | `HIRSEL_ASSETS` (the decimal number of an inherited descriptor, the read-only `tree` directory of the asset generation the start names) | a read-only `Dir` grant over a `deploy.assets` root ([hcfg](hcfg.md)) |

`hirsel run`, `hirsel dev`, `hirsel test`, `hirsel launcher run` and the serving launcher
supply each service the executable's grants need. Install and prepare children resolve
no names, so they are given no resolver: their `Net` grant has no rules, and an STS
endpoint named by DNS is `Denied` there.
Only an installing or serving start is handed its asset tree; describe, preview and
prepare children take none, and none of them keeps a generation from a collection.

When a run needs a service it was not given, it does not start, exactly like a missing
grant ([CAP-4](capabilities.md#cap-4-entry-grants)): it runs no program code, exits with
guest status 103, and prints one line per parameter that needs the service, in
parameter order and among the other missing grants:

```text
not started: grant `NAME` needs the launcher's SERVICE; start it with `hirsel launcher run IMAGE`
```

`NAME` is the parameter's name and `SERVICE` is `resolver`, `compiler worker` or `places service`. `IMAGE` stands
for this built executable: `hirsel run` takes a package directory, not an image. A
service that is present but malformed also refuses startup with status 103, with one line:

```text
not started: the launcher's SERVICE is malformed: DETAIL; start it with `hirsel launcher run IMAGE`
```

`DETAIL` is one of: `HIRSEL_RESOLVER_INSTANCE is not 32 hexadecimal digits`, `descriptor 4
is not open`, `descriptor 4 is not a Unix stream socket`, `HIRSEL_RESOLVER_INSTANCE is
set, but this program has no grant that uses it`, `HIRSEL_LAUNCH_COMPILER is not an
absolute path`, `HIRSEL_PLACES is not a descriptor number`, `the places descriptor is not
open`, `the places descriptor is not a Unix stream socket`, or `HIRSEL_PLACES is set, but
this program has no grant that uses it`. No lookup, compiler call or `places` operation
ever runs without its service.

**The `places` service.** The launcher gives each execution that needs the service its own
stream, at descriptor 8 of a Process child or with the packed execution's start to its pack
host, and relays requests to the platform host (RUNNER-SPEC §14.5 "The places relay").
Manager operations address classes of the group that holds the grant. A class child with
`Seed` reads its own seed at startup. A serving execution keeps the stream for an installed
`places.Hub[A, R]` or delegated `Places` grant, including when it declares no `Seed`.
The host resolves those calls from the accepted serving execution and its slot assignment
("Child calls to the Hub"). The launcher and Catalog each check the installed
Seed grant for opcode `04`. Recording an execution with installed called slots is
refused at startup. A describe or preview child binds no grant and gets no stream.
`hirsel dev` and `hirsel test` supply the installation's `places_harness` helper. It keeps
classes and their children in memory with the platform host's catalog code. Each test
with a `Places` or `places.Seed` parameter gets its own harness,
so a test never sees another test's Places. `hirsel dev` starts a harness the first time
an image needs one. Each start of the program gets a new stream to it, so the session's
Places outlive a restart. The class of a request is the program's `Places` parameter at
its position, approved at its first request. The harness registers each Place and never
starts it. Its `Reach.base` is the Place's Front route alone.

A run that declares a `places.Seed` is a child of the harness's class `seed`. A test can
choose its application key and seed bytes in its named `TestRun` in `hirsel.hcfg`, for
example `place_seed: Some(PlaceSeed(key: b"repo", body: b"seed"))`. Both byte strings
are empty when the field is omitted and in dev sessions. At the first seed request the
harness registers the child with the catalog's `ensure`. Every start reads that row.
Classes default to `Code::Pinned` in the harness (`publish` answers
`Denied("the class pins its code")`, and `upgrade` and operations through `places.on` answer
`Denied`). A named `TestRun` can select `Code::Published` for specific `Places` parameters
with `open_places: Some(["apps"])`. Those classes support `publish`, `places.on` and
`upgrade` against the harness catalog with an empty grant ceiling. A test with a `Cred`
parameter whose grant source is `sealed:<name>` can supply its fixture JSON file in its
named `TestRun` with `sealed_creds: Some([("credential",
"fixtures/cred.json")])`; the test runner delivers each fixture over `HIRSEL_SECRET_RIGHTS`
as `ENTRY_CRED` without opening a socket or baking the bytes into the test binary. `hirsel run` and `hirsel launcher run` supply no `places` service, so a program with a
`Places` or `Seed` parameter does not start there.
For this service the line ends `; run it under a platform host, hirsel dev or hirsel test`.

The other descriptors a launcher may pass (the serving lifecycle endpoint, socket
activation, the ingress pair, the dev store and the test runner's inherited directory
slots) select a launch mode or a directory grant; they are not services a grant needs.
A test runner's inherited directory slot that is absent refuses startup as a directory
grant that cannot be opened.

### Preparing the pending trigger report

The prepare child scans the triggers in the staged store after `migrate` and after opening
both handle sets. It writes `TRIGGERS` beside `PREPARED` in the export directory before
syncing `PREPARED`, and the launcher relays that file as the child's answer when it exits 0
("Deploy preview").

For each pending trigger row of the staged catalog (`store.triggers.pending`, branch 0), the
child classifies it against NEW exactly as NEW's head will at dispatch (RUNNER-SPEC §14.6).
The classes are tried in this order, which is the order of `advance_trigger`, and a row
takes the first that applies:

1. **`cancelling`**: a row whose cancel was requested, parked or not. NEW's head finishes it
   as cancelled at its due time before it looks at its entry, so NEW's entries do not
   matter.
2. **`held`**: a granted trigger that is parked under a hold, or whose attempt is at least
   1 **and** whose revision stamp differs from NEW's identity digest. The stamp is the
   identity digest of the release that started it (or the one a release selected; RUNNER-SPEC
   v2.42 §14.6). The
   activation commit settles every such row by its fate (RUNNER-SPEC §14.6 "The activation
   fate"): `Release` restamps it with NEW's identity digest so that NEW runs its next attempt,
   and `Cancel` requests its cancel so that NEW's head ends it `Cancelled`. So NEW never parks a
   row that this activation would have held. This class comes before `gone`: `triggers.start` runs before
   the head looks for the entry, so a started granted run under another digest whose entry
   NEW removes is held, not consumed. A parked `Request` hold is held even when the
   digests are equal.
3. **`gone`**: NEW's trigger entry list does not allow its entry, or no registered entry of
   NEW has its kind, path and argument schema. NEW's head will consume it with the terminal
   `Gone` when it comes due. Two records can share an identity (the same code under another
   backend, or a recipe that changed only grants); then a started granted run passes
   `triggers.start` and lands here if its entry is gone. NEW's head consumes these rows even when NEW lists no trigger entry at all
   (RUNNER-SPEC §12.1).
4. **`changed`**: an allowed entry whose `revision` (PROG-9) differs from OLD's. It runs
   NEW's code when it comes due.
5. **`unchanged`**: every other row.

The report gives the exact count and earliest due time for each (class, kind, entry path,
argument schema). Each `held` group also carries `fate: Option[HeldFate]`, resolved from the
deploy's `Fates` (the prepare launch's fourth argument). Each `held` group is also keyed by
`hold: Option[HeldBy]`, `None` on other classes, with `HeldBy = Cut | Revision(same_code: bool) | Request(same_code: bool)`: `Cut` is a started run that is not
parked, `Revision` and `Request` name its hold, and `same_code` is true when the rows' stamp
equals NEW's identity digest. A `Request(same_code: true)` group was held by this code, and a `Revision(same_code: true)` group is a
rollback to the code that started it. The fate is one per entry path; `hold` informs it and never selects it
(RUNNER-SPEC v2.66 §14.6, residual R-2393-1). TRIGGERS is the value-codec
`TriggerReport { rows: List[TriggerScanRow], unmatched: List[Bytes] }`, and `unmatched` lists
each `entries` path that is the entry path of no pending row and of no entry OLD or NEW
registers. When every held group has a fate and `unmatched`
is empty, the child writes PREPARED with one activation rewrite per held row (STORE-SPEC v2.103
§3.5a; when NEW's migration replaces `store.triggers.pending`, the scan reads the staged range and the settled rows travel in that range instead); a rewrite list that does not fit fails prepare with `Limit(triggers)`. Otherwise it writes TRIGGERS and no PREPARED, and exits 0; the host holds the request for
a decision ("Holds and decisions"). When it writes no PREPARED (planned), the child also reports the
migration it staged, the 0x0082 payloads and the 0x0083 (id, kind) list, beside TRIGGERS,
so a hold shows the migration and the runs together. That side report is only displayed:
with no PREPARED nothing can cut over, and a PREPARED's facts come from OLD ("From check to
cutover"). A report above the prepare child's bound fails
prepare with `Limit(triggers)`. The guard on started granted runs uses the identity digest,
whose entry revision covers changes in `handles` such as table names, bindings and key codecs,
and which a rebuild of the same code by another backend leaves equal.

Laws. Built for both the launcher (`crates/hirsel-cli-launcher/src/launcher/laws.rs`) and the
platform host (`core/programs/platform/platform.hirsel`, `core/programs/platform/platform_laws.hirsel`
covering L39, L41–L43, L45, L48–L49, L51–L52, and `runner.hirsel` L40): `group_one_head`, where a cutover's NEW head opens the store only after
OLD's head has closed it, and an extra launch of the group is refused `Held`;
`launcher_restart_stateless`, where a launcher killed at every step of a deploy and
restarted gives the host's reconciliation the same result as the host's records alone,
and a host killed at every step adopts the live children and starts no second serving
child of any group; `child_mode_authority`, for descriptors and the control socket;
`collect_reservation_handoff`; and L46 (RUNNER-SPEC §14.3), where a child's end samples
its listener before the watch resumes. The delegated `cgroup_lifecycle` law checks
that a successor recovers the predecessor's cgroup inventory and that an ordinary child's
grandchild PID is gone by `Ended`, and `law_managed_lifecycle_fails_without_delegation`
checks that managed startup fails startup without a delegatable cgroup v2 subtree
instead of falling back silently. The platform host suite
(`platform_laws.hirsel`) also covers `collect_reservation_handoff`'s host half,
admit-after-collect, store-identity enforcement, and drift-retry pause recovery.

## The Front terminates public TLS

**H1** (dependency H1 of [TURN-2](turn.md#turn-2-the-tcp-fallback)). The ingress Execution
("Ingress rights" above) is the edge of a host. It holds the host's public ports 443 and 80,
performs every public TLS handshake, and routes each connection by its SNI name: to the
Front route table for HTTP, or to a Place's stream listener for a TLS-wrapped byte stream
(TURN over TLS). The reference deployment has no other TLS front. Certificates and their
keys are rows of the built-in Place [`certs@1`](certs.md), issued over ACME and installed by
the ingress without a restart.

This section says how the ingress accepts a public connection, how a place's non-HTTP
stream listener sits behind it, and how that program learns the client's real address. The
stream contract is general: the listener receives a plaintext byte stream from a named TLS
client and its address, and nothing in it is specific to TURN.

### The shape: the ingress terminates, and streams get a PROXY v2 header

The launcher binds one TCP listener for 443, one UDP socket for 443 (QUIC / HTTP/3), and
one TCP listener for 80 on the host's public address and passes a duplicate of each to the
ingress in `HIRSEL_INGRESS` (`PPID:3:4:5:6:7`) under the same rights challenge. They are
**shared listeners**: they belong to no group, and the launcher's copies keep their backlogs
and UDP receive queue across an ingress restart. For each connection accepted on 443 the
ingress does this:

1. It calls `tls.hello` ([TLS-9](tls.md#tls-9-server-handshake)) and reads `server_name`
   and `alpn_offers`.
2. A hello whose ALPN offers include `acme-tls/1` (RFC 8737 §3) is a TLS-ALPN-01 validation. The
   ingress answers it from the challenge row for that name
   ([CERT-4](certs.md#cert-4-challenges)) and closes.
3. Otherwise it reads its **certificate set**, a `Latest` value that maps each served name
   to a chain and a `Secret` with use `tls_serve`. It takes a `secret.share` of the key and
   calls `tls.accept`.
4. It routes by the name's `forward` (below). `Http` enters the Front route table. For
   `Stream` and `Turn` the ingress opens a TCP connection to the place's stream listener,
   writes one PROXY protocol version 2 header first (HAProxy, `proxy-protocol.txt` §2.2),
   then relays plaintext both ways. The place reads and checks the header before any byte
   reaches the program's protocol code.
5. A name with no entry in the certificate set is declined by dropping the `Hello`, which
   sends `unrecognized_name`. The ingress starts no order for it.

When the UDP 443 socket is present alongside TCP 443, the ingress also serves HTTP/3 over
QUIC v1 ([HTTP B-15](http.md#b-15-edge-front-http3-alt-svc-priorities-and-goaway-drain))
from the same `std.https` certificate set and edge routes table: only `Http` routes are
served over QUIC, keys stay confined to `tls_serve`, `Alt-Svc: h3` is advertised on TCP
443 responses only while HTTP/3 is active, RFC 9218 `PRIORITY_UPDATE` schedules QUIC
streams, A4 stream credit returns only on handler release, and `Stop(D)` drains HTTP/3
through two-phase RFC 9114 §5.2 `GOAWAY` alongside TCP 443 and port 80.

*Not reversible without a new section:* the PROXY v2 header is the ingress contract for
every non-HTTP stream, and the ingress Execution is where public TLS ends.

Port 80 serves two things and routes nothing: an HTTP-01 validation
([CERT-4](certs.md#cert-4-challenges)), and for every other request a `308` to the same
host (without an explicit `:80` port or trailing dot) and target under `https`. When TLS ends upstream, an operator can activate only
the named HTTP listener. Port 80 then selects the HTTP group by the request's Host and
path policy. An unknown host receives 421, including requests to a reserved Place
path. A known host without a matching path receives 404.

Why the ingress terminates, and neither each group nor a separate product does:

- **One process per host already sees every connection.** The address is shared by many
  groups, so something must read SNI before any group sees the connection. The ingress
  holds every group's listener and the Front end of every Place stream, so it is that
  reader without a second product to install, configure and keep in step with the catalog.
- **No group holds a serving key.** Terminating in each group would put server
  certificates, private keys and renewal in every group's process. Only the ingress
  unwraps a serving key, and it holds no group's code. A program can still terminate TLS
  itself on a listener it owns (TLS-9), as a standalone run, a local mock or a proxy does.
- **The launcher and the catalog host still proxy no bytes** ("Routing" above). The
  ingress already carries every HTTP byte; it also relays streams.
- **The header is the one reputable fronts send.** HAProxy `send-proxy-v2`, nginx stream
  `proxy_protocol`, Envoy's upstream `proxy_protocol` transport socket and Caddy L4 all
  write it, and LiveKit runs TURN over TLS behind one (`ExternalTLS` and `ProxyProtocol`
  with trusted CIDRs, `pkg/service/turn.go:279`). A place's stream listener therefore
  also works behind an operator's own front, which is outside this contract.
- **Not taken:** version 1 (text) headers. A receiver must not guess the format (§2), and
  one decoder is enough. *Reversible:* v1 can be added as a second accepted signature
  later without changing anything here.
- **Not taken:** issuing at handshake time for a name the catalog does not hold. No caller
  chooses a served name.

An operator may put a CDN in front of a host. The CDN then terminates the client's TLS, the
host's names use the HTTP-01 or DNS-01 challenge (CERT-4), and HTTP's `ingress` prefixes
(HTTP-1 `Config.ingress`) name the CDN as before.

### Declaring a stream listener

A place opens its stream listener as it opens any listener: `host.listen` under its `Net`
`Listen` rule ([NET-1](net.md#net-1-socket-operation-declarations)), or the inherited listener
a dedicated raw protocol service receives from the launcher. What makes it an H1 listener is that the program
accepts on it through `proxy.accept` (below), configured with the trusted front prefixes.
Those prefixes come from the same place configuration as HTTP's `ingress` field (HTTP-1
`Config.ingress`, "configured proxies"). For a hosted place they are the loopback
addresses, where the ingress dials from.

For a hosted group, the catalog's `groups` row has `fronts: List[Front]`, with
`Front { names: List[FrontName], forward: Http(List[EdgePolicy]) | Stream | Turn(u32) }`. These are the SNI names the ingress
routes to the group, the way it forwards them (as HTTP through the Front route table, or
as a stream with a PROXY v2 header), with the host selecting the ACME challenge for each name
([CERT-4](certs.md#cert-4-challenges)). A `Turn` forward carries the
Place's resolved [`place.turn.lifetime_max_s`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/relay.hirsel#L39)
in seconds, so the route is visibly a TURN allocation owner rather than an unknown stream.
A group can own an HTTP signaling name and a TURN/TLS name together. HTTP routes by
the group key, while TURN receives PROXY v2 on that group's loopback listener. The host's
routing table carries every binding in `fronts`. The ingress receives that table over the edge feed
(below). The holder of `certs@1` projects its names in the certificate Store
([CERT-1](certs.md#cert-1-tables)). An
`Http` front is refused `InvalidName` on a group whose name is not a Place key ("Place
routes" above), because the ingress reaches the group by that key. *Reversible:* the field
is catalog data.

### Routing by SNI

- A stream name maps to one group. HTTP groups may share a name with disjoint path bindings. The ingress reads the ClientHello's `server_name` (RFC 6066 §3)
  and picks the route from the name alone. No ALPN is required. Browsers send none for TURN,
  so TURN cannot depend on one. The one ALPN the ingress reads is `acme-tls/1`, which
  marks a validation and never a client.
- A name is a DNS name or a wildcard `*.<name>`. A wildcard matches exactly one leftmost
  label (RFC 6125 §6.4.3), and an exact name wins over a wildcard that also matches.
  At most one wildcard covers a name, because the label it replaces is the leftmost one.
  The order is therefore total: the exact name, else the one wildcard, else the
  connection is declined.
- A wildcard is one `front` name of one group, written and checked as any other name.
  Two groups cannot hold the same wildcard and path binding (`NameTaken`). A group may hold an exact name
  that another group's wildcard covers, and that name is then the exact group's alone.
- The route and the certificate are each picked by this order, separately. A name whose
  exact certificate is not yet issued completes its handshake with a wildcard certificate
  that covers it, and still routes to the exact name's group.
- A ClientHello with no SNI, or with a name not in the table, never reaches a stream
  listener or a route. The ingress declines it with `unrecognized_name`.
- An HTTPS name and a stream name cannot be the same name, because without ALPN nothing tells
  the two apart. A place that serves both uses two names, for example `turn.example.org` and
  `example.org`. *Reversible:* an ALPN split for a protocol whose clients do send ALPN can be
  added as a second key later.

### Wildcard names and the default group

A group that declares an HTTP Front wildcard with a fallback policy is the **default
group** for ordinary names that wildcard covers. For a class `origin` with that
wildcard, Front binds a PlaceKey leftmost label to its birth. The group uses DNS-01
for the wildcard certificate. The child needs no certificate entry of its own.

An HTTP connection belongs to the Front. Each exchange first selects its [path policy](http.md#public-front-route-policy). An explicit prefix routes to its own group. For a fallback policy the target selects the destination as follows.

| target | served by |
|---|---|
| `/place/<key>/…` | the registrant of `<key>`, resolved through the Front directory ("Place routes" above), whether or not the default group is attached |
| every other target | the default group, as its own listener serves it |

Both use the origin of the name the client dialed. A default group's page can use the
shared keyed route for Wire calls. An isolated child's page uses its own `/hirsel`.
Each exchange travels from the ingress to its registrant's Place stream. Keyed traffic
neither starts the default group's process nor traverses it.

A target for a default group with no attached serving child is resolved as a key with no
live registration is: the ingress asks the host, a cold group is woken, and the answers
are those of the "Place routes" table. An exact name follows the same rules; a wildcard
changes only which names reach the group.

A `Stream` or `Turn` wildcard relays every covered name to the group's stream listener.

### The edge feed

The ingress holds no durable state. Everything it routes and serves by arrives over two
legs, each from the process that owns the data:

| leg | data | source | carrier |
|---|---|---|---|
| routes | the name to group table | the catalog host's routing table | a launcher relay on the ingress control stream |
| rows | certificate rows and challenge rows | `certs@1` | one Wire session that the ingress dials through its own Front directory |

**Routes.** After every `Inventory`, and after every catalog commit that changes the
routing table, the catalog host sends the launcher the whole table at its committed
catalog position. The first `Inventory` of a host process sends the host's Binds, and its
table waits until the launcher has answered each of them, so one table carries every
resolved listener and a Bound or BindFailed does not each resend it. For each group with a `front` it carries the group identity, each
name with its resolved challenge, and one of `Http(key, policies)`, `Stream(listen, idle_ns)` or
`Turn(listen, lifetime_s)`. The launcher keeps the latest table and a serial that it
raises for each one, and orders `Routes(4, serial, table)` on the control stream: to a
started ingress after its challenge and before any `Attach`, and to a running ingress at
each new table. The ingress validates the complete table before replacing its routes and
advancing its serial. Stale or invalid candidates leave the active table in service. The record carries the whole table and is never a
difference, so a lost or repeated record needs no repair beyond the next one. A table's
encoding is at most 262,144 bytes; a `front` write that would pass that is refused
`TableFull`.

A connection keeps the route it was accepted under. A name that leaves the table is
declined from the next ClientHello.

The grant is the control stream itself: only the launcher holds its other end, and the
ingress has proven itself to the launcher by the challenge ("Ingress rights" above). The
catalog host reaches the ingress in no other way and still proxies no byte.

On receipt of a table, the ingress sends its name declarations and catalog position
in a holder-directed reconciliation call to `certs@1` (CERT-1). If the subscription
is on a reader, the ingress opens the call directly to the holder. This call requires
the same authenticated ingress origin as the rows subscription, scoped to the source
host's own catalog. The ingress keeps the latest whole table for retry until the
holder commits it or a newer table supersedes it. The launcher serial orders route
delivery within a launcher lifetime. The catalog position orders durable name
updates across launcher restarts. A missing table supplies no declarations to apply.
An explicitly empty table withdraws that catalog's names.

**Rows.** The ingress opens one Wire session to `certs@1` by a local dial through its
Front directory, under the name `certs@1`, and subscribes to the one query `edge`
([CERT-5](certs.md#cert-5-the-ingress-installs-by-proof)). Only the supervised Front's
private edge-feed task can originate an Open with transport peer `Ingress`. The Front sends
that Open on the selected certificate Place's Front stream. A listener, another
local dial or a group's launcher stream cannot select this origin. The receiving
Runner binds it to the Wire session before dispatch. Each answer holds every
certificate row and every pending challenge row of one snapshot. The ingress installs
each row it has not proven yet, removes the served names the answer no longer holds, and
registers and clears challenge routes to match.

**Refused rows.** Each row's install either applies or is refused with its
[`rotate.Kept`](tls.md#tls-10-rotation) reason, `Expired` or `Unproven(e)`. A refused host
keeps serving its last proven row. The ingress records the refusal with the name, the
answer's snapshot version and the reason, and reports the whole refused set to the launcher
whenever it changes (control frame 7). The launcher logs each new refusal on stderr, sends
the set to the catalog host as `EdgeRowsRefused` (again after `Inventory`, and as an empty
set when the ingress ends), and the host's status lists it. A later answer that carries the
same bytes keeps the refusal's first version. `Unproven` can pass on a retry: the unwrap
admission can be refused for a full byte allowance (`KeyError.Capacity`), which the proof
reports as `Refused("unwrap")`. The ingress therefore installs each `Unproven` row again from
its record, 250 ms after the refusal and then doubling to 8 s, until it applies or a new
answer replaces it. `Expired` bytes are never installed again; only new bytes for that name
clear it.

**Recovery.** Each leg recovers by sending its whole state again, and neither waits for
the other.

| event | routes | rows |
|---|---|---|
| the ingress restarts while the catalog host is down | the launcher sends its retained routes and grants the configured KEK generations again | the launcher reattaches the selected certificate child. The ingress dials the local reader or holder and proves the first `edge` answer |
| the catalog host restarts | the ingress keeps its table; the host sends the table again after `Inventory` | unchanged |
| the launcher restarts | the ingress ends with its control session. The catalog host supplies a new table after `Inventory` | the new ingress reads a first answer once a certificate reader or holder is reachable |
| `certs@1` moves, loses its holder, or its serving child ends | unchanged | the session ends; the ingress keeps its installed set and dials again, at once and then after 250 ms doubling to 8 s. The directory resolves the name to a local reader, else to the holder on this host or on a peer link |

A started ingress accepts on 80 for HTTP-01 validations and redirects immediately, without
waiting for `certs@1` rows. It accepts on 443 once it holds a routes table and has applied
a first `edge` answer, each row installed or recorded as refused. A refused host is not
ready: it is in the refused set and keeps its old row, or none. The 443 gate itself does not
wait for every row to install, because 443 also serves `acme-tls/1`, which a renewal needs. Until then 443 connections wait in the launcher-held
backlogs. Reconciliation of names at the holder does not gate these reads. A catalog
outage alone delays neither leg of an ingress restart. If the certificate child
also died and no eligible reader or holder is reachable, the 443 listeners keep their
backlogs until the rows leg recovers while port 80 stays up for HTTP-01.

Why two legs and not one subscription from the catalog host:

- **Each fact has one owner.** Routes are facts of this host's catalog, and exist for a
  cold group. Rows are facts of `certs@1`, the same on every host of a Fleet. A single
  feed would make one owner relay the other's data.
- **The catalog host serves no Wire and holds no Place stream.** It speaks to the
  launcher alone. The relay adds one request and one record to links that exist; a Wire
  client to the catalog host would add a serving surface to it.
- **Rows through the catalog host would put it in the certificate path.** Its restart
  would then delay an install, and a host could not rebuild its set while the catalog
  host is down.
- **Not taken:** certificate rows on the control stream. The launcher would copy every
  chain, and the Front directory already finds `certs@1` wherever it serves.

*Reversible:* both legs are private to a host and change with one release of the
platform host image.

<a id="host-sealed-sources"></a>

**Host-sealed sources.** A Secret or Cred entry grant may name `sealed:NAME`.
The manifest form for a Secret is `Sealed("NAME")`. Names use ASCII letters, digits,
underscore and hyphen and fit in a single filename. A sealed Cred contains the AWS
credential fields `AccessKeyId`, `SecretAccessKey`, `Token` and `Expiration` in the
IMDS response format. `cred.fetch` returns the access key as an opaque Secret. The
ID, token and expiration have their normal TLS-7 visibility.

The launcher resolves a sealed binding from its private state at each install,
prepare or serving start. Each packed Execution receives its own entry rights.
For an environment Secret the launcher passes the named application value as an entry right. It passes the entry's policy and per-kind index
on the rights pipe. Startup consumes the descriptor before binding the parameter.
A missing right or a policy mismatch refuses the start. The runtime exposes entry
rights only through their typed parameters. Neither application Dir mounts nor
Exec children receive plaintext files or secret-bearing descriptors. An approved
Exec profile runs with the OS user's authority over host files and services,
including host-key files and any user-accessible TPM unwrap. [EXEC-1 trust boundary](exec.md#exec-1-an-exec-grant-confers-what-its-programs-can-do-and-hirsel-does-not-confine-them) and [EXEC-3 spawn](exec.md#exec-3-spawn).

Each sealed store has a random 256-bit root. The host key lives separately under
`$XDG_CONFIG_HOME/hirsel-sealing/host.key` (default `~/.config/hirsel-sealing`).
Hirsel wraps the root with its HKDF-SHA512/ChaCha20-Poly1305 key-wrap provider.
On a machine with TPM2 the host additionally seals that wrapped root with
`systemd-creds --with-key=tpm2`. A TPM failure refuses unwrap. On a machine
without TPM2, status reports `host`. In that mode anyone who copies both the host key
and the sealed store can open them. For offline theft protection, protect the host
key on a separate or encrypted volume.

HKDF derives the application's X25519 recipient key from the root with a distinct
purpose. Clients generate an ephemeral X25519 share and use the shared secret with
the same authenticated key-wrap provider. The authenticated context includes both
public shares, the entry name and its generation. A different recipient or altered
envelope gives `HostSealRefused`. A separately encrypted copy of the root can be
opened only with the operator's recovery key. Recovery uses its own authenticated
purpose and atomically installs a machine seal for the replacement host.

**Secret rights.** A process the launcher starts may receive `Secret`s outside its entry
grants. An entry grant binds one source to one `main` parameter
([CAP-4](capabilities.md), [TLS-5](tls.md)), so it cannot carry a list whose length the
operator's settings decide. A secret right can.

- **Descriptor.** The launcher reads every source and passes the read end of a pipe
  at spawn. It writes the rights without blocking its supervision loop and closes
  the write end after the last byte.
  `HIRSEL_SECRET_RIGHTS=PPID:FD` names it. The bytes are in no argument, environment
  value or file. The whole descriptor is at most 64 KiB: one version byte (1), then per
  right a `u64` label, the policy text under a `u16` length and the bytes under a `u32`
  length, every integer little-endian. A right with no bytes is refused.
- **Receipt.** The runtime removes the variable, refuses a designation whose parent is
  not its own or whose descriptor is not a pipe, reads the pipe to its end and closes it,
  all before any worker or guest code runs. It holds each right as a granted `Secret`
  under the launcher's policy. A descriptor that is not wholly records ends the start.
  Secret and Cred entry bindings can receive their pipe without a Net grant. A recorded
  or replayed run receives none.
- **Use.** The toolchain Runner's `runner.secret_rights()` gives each right as its set,
  its number in that set and a `Secret`. The program never holds the bytes: the `Secret`
  is opaque exactly as an entry grant is
  ([FLT-9](fleet.md#flt-9-the-edge-place-certs1-and-the-edge-kek)). No loadable Place
  binds the getters.
- **Labels.** The label is the set in the high 32 bits and the number in the low 32.
  Set 1 is the edge KEK: the number is the generation and the policy is `wrap`. Set 2 is
  a DNS provider token (Cloudflare): each public grant carries the label of the right it
  names ([CERT-9](certs.md#cert-9-the-host-starts-certs1)).
  Set 3 belongs to a Fleet seat (and the host's bucket helpers: the journal helper, the
  Fleet controller and the seat eraser). For a **streamed Fleet seat**, set 3 carries
  the bucket coordinates — endpoint (0), region (1), bucket (2) and optional non-empty
  prefix (3), plus for a dedicated child the three journal slot descriptor numbers (10, 11,
  13) — and carries **no bucket credential and no `Net`** (5, 7, 9 are absent, and the
  launcher adds no resolver ceiling for the bucket endpoint). An old streamed right that
  still carries a bucket credential or `Net` is refused. A standalone Fleet seat, the
  journal helper, the Fleet controller and the seat eraser hold no journal slot and carry
  the Net ceiling (5) and sealed Cred source (7) and material (9) in set 3.
  A Store-opening seat carries the tenant from its Catalog group row. When that tenant
  matches the host backup custody record, the launcher delivers the checkpoint key (16)
  under `sign(ed25519)`, deployment (17), tenant (18) and public signer hex (19) in
  a standalone seat. The runtime verifies the public signer against the key. Runner supplies
  Store with the signing callback when it opens the Bucket so subsequent cuts can sign
  their base manifests. Other tenants receive no checkpoint key.
  A streamed seat, dedicated or packed, never receives the checkpoint key: the runtime
  refuses (16) beside a journal slot. The journal helper receives (16) to (19) from the
  host custody instead, and signs a streamed seat's base manifests over the seat's slot
  (STORE-SPEC §15.3): only for the Store the Catalog bound to that slot, and only when
  the Catalog's tenant for the Place matches the custody's. A sign ask for another Store
  is refused; a Place of another tenant gets no signature and its manifests stay unsigned.
  Runner's private getters read those records from the current Execution. The public
  `runner.secret_rights()` getter cannot see set 3. A packed Start passes the read end
  on its order stream. The launcher streams the descriptor while the pack host reads it,
  before the pack host reports the start.
  Sets 4 and 5 bind sealed Secret and Cred parameters respectively. Their numbers count
  parameters within each kind.
  Set 6 is a DNS provider key pair (Route 53), numbered as set 2 is: the policy is `kdf`
  and the bytes are one credential document (`AccessKeyId`, `SecretAccessKey`, an empty
  `Token` and `Expiration` `never`), so neither the key id nor the secret key is in an
  argument. The runtime holds each as a sealed `Cred` that only the Runner's private
  `runner.dns_cred(label)` gives out; `runner.secret_rights()` cannot see set 6. A
  launcher refuses a key id or secret key that holds a quote or backslash. Only a
  dedicated process takes set 6: a packed Start that carries one is refused.
  Set 7 is a Store bucket helper's object store key pairs (`bucket_tool`, `bucket_open`):
  number 0 reads a Place's objects and number 1 writes the Bucket. Each is a `kdf`
  credential document as set 6's is, with a session token and its RFC 3339 `Expiration`
  for a temporary key. The runtime holds each as a sealed `Cred` that only the Runner's
  private `runner.bucket_cred(number)` gives out, and only a dedicated process takes set 7.
  The helper reads no key from its environment: without the right it needs it refuses.
- **Taken once.** A running process takes no new right. The launcher reads the sources
  again at the next start of that process.

- **Not taken:** one entry grant per generation. `main` would need a parameter per
  generation, and a host with one more generation would need another image.
- **Not taken:** the bytes in the environment or an argument. Both are readable by the
  program and by other processes of the same user.

*Reversible:* the descriptor is private to a host's launcher and its children and changes
with one release of the platform host image.

<a id="backup-custody-keys"></a>

**Backup custody keys.** A Store backup custody
([STORE-SPEC §15.4](../../core/programs/store/STORE-SPEC.md)) has two kinds of private key,
and both are values of a sealed store (host-sealed sources, above).

- **Where.** The custody's root is the directory the store command's `--custody` names, or
  the host state its `--state` names. `sealed/` under that root is the sealed store that
  holds the keys, and `backup/` under it holds the custody's record, anchors and ledger.
- **Names.** `store_backup_checkpoint` is the Store checkpoint key, the 48-byte Ed25519
  document of [TLS-5](tls.md#tls-5-secrets). `store_backup_opener_<epoch>`, the epoch in
  decimal, is that epoch's opener key, a 64-byte ML-KEM-1024 seed. Every name that
  begins `store_backup_` is host-reserved: `hirsel secret set` and
  `hirsel secret rotate` refuse it, and only the store driver resolves a `Sealed` source
  that names one. Only the store driver makes these values, one command for the
  checkpoint key and one for an epoch's opener key, and neither prints the private
  bytes.
- **Policy.** The driver delivers `store_backup_checkpoint` only under `sign(ed25519)` and
  an opener key only under `store_restore`. Nothing else resolves the names, so no run
  holds either key under another policy.
- **Delivery.** The store helper has one entry for each key and one for the commands that
  need none. The sealing entry declares one `Secret` parameter with the source
  `Sealed("store_backup_checkpoint")` and the policy `sign(ed25519)`. The opening entry
  declares one with `Sealed("store_backup_opener")` and `store_restore`, and the driver
  resolves that source to the opener key of the epoch in the backup's verified manifest.
  The driver passes the one value as a sealed entry right, set 4 number 0, on the
  secret-rights pipe. A start without its right is refused, so a sealing run cannot
  receive an opener key and an opening run cannot receive the checkpoint key.
- **Custody.** The bytes pass from the sealed store through the driver's private buffer
  and the pipe into the helper's run-owned memory. They are in no argument, environment
  value, recording or file outside the sealed store, and the program holds a `Secret`
  and never the bytes. A recorded or replayed run receives no right, so neither entry
  starts under one.

<a id="fork-link-offer"></a>

**Fork link offer.** A class fork's `ReadForkPoint` or `FoundBucketFork` on a Bucket host
with a journal helper is answered first by `Event::ForkLinkOffered(transfer, attempt,
generation, place, closure)`, not by a worker. The launcher makes one fresh socket pair
per link (`place`, plus `code` for a read or plan), passes the helper ends in one datagram
under a fresh transfer number on the descriptor-transfer channel used by the journal slot
right below, and holds the worker ends and the job; a fork transfer and a journal slot
transfer never share a transfer number. It offers only while no fork runs and no journal
transfer waits. The Catalog answers with `Request::ForkLinkDecision(transfer, attempt,
generation, refusal)`: `None` starts the worker with the bucket coordinates and its link
descriptors (`ForkReader::{Place, Code}`, `BucketFounder::{Place, Code}`, set-3 fields
`FORK_PLACE_LINK` and `FORK_CODE_LINK`) and no credential; any other decision, a lost
helper or a Catalog restart closes every pair and answers the dispatch empty. A dispatch
under tape, without a helper or bucket, or whose custody tenant is not the job's, gets its
digest alone with no offer. See [Fork links](fleet.md#the-seats-journal-slot).

<a id="journal-slot-right"></a>

**Journal slot right.** A streamed [Fleet seat](fleet.md#the-seats-journal-slot)
carries three connected Unix stream descriptors as one right, in fixed order:

| Slot position | Dedicated fd | Set-3 field | Role |
|---|---|---|---|
| 1 | `10` | `10` (`SEAT_JOURNAL_DATA`) | Attachment and frame chunks |
| 2 | `11` | `11` (`SEAT_JOURNAL_CONTROL`) | Head, settle, fence and detach reports toward the helper, and grants, acknowledgements, polls, settle requests and terminal outcomes back to the child |
| 3 | `14` | `13` (`SEAT_JOURNAL_OBJECT`) | Object link: object requests from the Place to the helper's lane pool and their replies back to the Place |

`F_open` stays **3** descriptors per open streamed child (4 with a local objects cache):
the object-link descriptor takes the place of the child's direct S3 lane socket, and the
child receives no bucket credential, `Net` or bucket resolver. The helper owns the
ordinary slot's data, doorbell and report clients, rings the local doorbell and serves
the object link on its lane pool. It serves the link when it admits the slot, with two
grants of absolute keys: every object operation but `ListUploads` under the Place's
prefix, and `Fetch`, `FetchRange`, `PutConditional` and `PutIf` under the stream root
([STORE-SPEC §12.11.12](../../core/programs/store/STORE-SPEC.md)). The link admits nothing else. The wire carries Store
records, frame bytes and object link traffic. Process-local clients stay in the helper.

On each helper start the catalog host supplies the enrolled bucket coordinates,
stream plan, `host.journal.op_ms`, `host.journal.lanes` and
`host.journal.janitor_share`. The launcher grants the helper the configured host bucket
credential and endpoint `Net` in set 3 (unlike a streamed seat, which receives neither).
A child attachment carries neither a Store opening nor an object cache descriptor. The
helper reconstructs the [janitor opening](fleet.md#the-seats-journal-slot) from its host
inputs, the Place head and fresh catalog admission.

The launcher creates three fresh unnamed Unix stream socket pairs. Using the receiver- and
transfer-number checks of "Ingress rights", it passes all three helper ends in one atomic
datagram in order (data, control, object link) on the private descriptor-transfer channel
with the catalog-authorized child identity and Place prefix. The helper binds all three to
the same ordinary slot and answers admission before the launcher delivers the child ends.
The helper supplies the stream ID, coordinates, root and Store slot limits for Runner to
validate against the seat before open. The launcher closes its copies after transfer and
participates in no slot traffic. An incomplete or refused transfer closes all three pairs.

A dedicated child inherits the triple in its seat (descriptors `10`, `11` and `14`). The
seat record designates the three descriptor numbers (`10`, `11`, `13` in set 3) and carries
no bucket credential or `Net`. Before guest code, the runtime verifies the launcher parent,
the streamed serving mode and three distinct, connected, unnamed Unix stream sockets,
rejects collisions with other launch descriptors, takes all three close-on-exec, and
refuses any set-3 bucket credential or `Net` alongside them. For a packed child the three
descriptors travel in order (data, control, object link) with that child's authenticated
Start order (after `control`, `front`, `workdir`, `stderr`, optional `places` and the
`seat` pipe, before optional `assets`) and belong to that Execution alone. The launcher
refuses a packed Fleet seat without a journal slot before dispatch. The pack host
accepts only a streamed seat and refuses a set-3 pipe carrying a bucket credential or
`Net`, or a seat with fewer or more than three journal descriptors. Runner
takes each once from the sealed startup record. Only a streamed serving seat accepts this
right. A missing, extra or malformed descriptor — including an old two-descriptor right —
refuses the start. The secret-rights pipe still encodes only secret records. Neither
the group's entry nor `runner.secret_rights()` can take a slot.

A dedicated streamed child's seat also carries a text record, label 14 in set 3, holding its
class line's `memory_bytes` in decimal (`18446744073709551615` when the line names none). The
child has no pack host, so its seat answers each `workspace_widen` up to that ceiling from the
child's own Unit, and `workspace_release` keeps nothing ([PACK-18](packing.md#pack-18-parked-unit-density)).
A dedicated journal right without the record, with a record that is not a decimal `u64`, or a
packed seat or a seat with no journal right that carries one, refuses the start. A packed
child's widens go to its pack host's pool instead, and its ceiling travels on `Start`.

The helper fixes the slot number and prefix from admission and refuses attachment to a
different prefix or a second binding. Both ends bound record lengths before allocation
and apply Store's chunk, queue and acknowledgement rules (§12.11.12 of STORE-SPEC).
Transfer buffers are bounded per admitted slot and charged at admission. A stalled
child can block only its own frames. Loss of any of the three streams ends that slot.
Socket writes and EOF never acknowledge a Store ticket or release a durable pin.

The private catalog control connection also handles prefix lookup for a rebuilt
pin and admission for a janitor ask. A lookup returns only the assigned Place
prefix. An admission reply applies once, to the outstanding ask on that connection
for the named group incarnation, Place, prefix, StoreId and observed head pair.
It carries the row's matching `Continue` attempt. The observation includes the ORIGIN from the same head read. Recovery
and its catalog commit precede the reply and require no child descriptor. A
genesis slot grant binds the catalog's prospective StoreId before the child
can publish its absent-only head. Losing the connection discards unused replies. The catalog reconciles any close already in progress before it
admits a competing start. After either peer dies during descriptor transfer,
the launcher drops partial transfers. It reports the inventory of delivered
children and waits for the old helper's end before replacing it. An already
delivered child whose helper died ends its streamed open or run on connection
loss. Ending that child and accounting for its exit precede another start or
close of the group.

The transport adapts Goose's separation of framed process traffic from its worker
queue. PostgreSQL's single-reader, single-writer shared-memory queue would require
shared mappings and process wakeups for each direction. The launcher's existing Unix
descriptor transfer supplies both isolation and peer-death notification.
[Goose LSP transport](https://github.com/aardappel/goose/blob/96bc6e2d0efaa1dd87ec1b645d9f6a799590c242/src/lsp_rpc.h)
and [PostgreSQL `shm_mq`](https://github.com/postgres/postgres/blob/9ebc9a458c38465cd9609814cfc9ca3a2f46fef5/src/backend/storage/ipc/shm_mq.c).

**The edge KEK.** The launcher opens each sealed generation that `host.edge.kek` lists at every
start of the ingress and of the `certs@1` host, and passes the generations as secret
rights of set 1. A running process takes no new generation.

**The `certs@1` host.** A host whose `host.edge.kek` lists a generation runs the
installed helper `certs_host` as the serving child of the group `certs@1`
([CERT-9](certs.md#cert-9-the-host-starts-certs1)). The launcher resolves that group's
assembly to the helper instead of a code store, runs it in the host's state directory,
whose `certs` holds its Store, and at each start passes the KEK generations, the credential of each
`host.certs.dns` entry as a secret right of set 2 (a Cloudflare token) or set 6 (a Route 53
key pair). A single argument contains a codec-encoded list of provider coordinates (zone
id or hosted zone, never a key id), entry names and the corresponding secret-right labels.
The catalog host learns only how many generations there are, which
decides whether it holds the group.

### Certificates

The ingress selects the certificate by the same SNI name. It holds a serving key only as a
`Secret` with use `tls_serve`, unwrapped from a `certs@1` row under the edge KEK
([CERT-6](certs.md#cert-6-keys-at-rest-and-the-edge-kek)). A place behind the ingress holds no server
key and sees no handshake. The TURN URL's host name (`turns:turn.example.org:443`) is the
certificate's name.

**Installing a set.** When a certificate row arrives, the ingress proves it and only then
publishes a new certificate set with `latest.publish`, under the one rotation lifecycle
([TLS-10](tls.md#tls-10-rotation)). A row that fails its proof is not installed, the set in
use stays, and the host's status names the row and the failed check.

**No connection drops for a certificate.** A serving key is used once per connection, for
the handshake signature. An established connection holds its own traffic keys. A handshake
in flight holds its own `secret.share` and the chain it read. Publishing a set touches
neither, and the ingress is never restarted for a certificate.

**Start.** A started ingress builds its certificate set from the first answer of the edge
feed's rows leg before it accepts on 443 ("The edge feed" above). Until then the
connections wait in the launcher-held backlog.

### What the program sees

A plaintext byte stream on an accepted `Socket`, with the same operations, bounds and deadlines
as any accepted TCP socket (NET-1). The ingress ends TLS both ways:

- the client's `close_notify`, a TLS failure or a TCP end closes the upstream connection, and
  the program sees end of stream (receive returns 0, or `Reset`), which is its "disconnected";
- the program closing its socket makes the ingress send `close_notify` to the client;
- the ingress's idle timeout must be long enough for the program's own idle or refresh rule,
  so the ingress never cuts a stream the program still counts as live. TURN routes carry the
  allocation lifetime and apply the exact bound in [TURN-2](turn.md#turn-2-the-tcp-fallback).

`host.accept`'s `Addr` and `net.peer_addr` stay the kernel's peer, which is the ingress. The
client's address is a value that `proxy.accept` returns. The std implementation splits
the accepted socket for the bounded read, then rejoins it under NET-7.

### The header: required, checked, consumed exactly

```hirsel signatures std/proxy
// package std, module proxy
pub type Header { source: Addr, destination: Addr }  // the client, and the address it dialed
pub type Refusal = Untrusted | Missing | Malformed | Local | Family | TooLong | Silent | Ended | Failed(NetError)
pub type Step = Need(u64) | Done(Header, u64)  // total bytes needed so far; or the header and its length
pub type Config: shareable + send { trusted: List[net.Prefix], header_max: u64, header_ms: u64 }

pub fn config(trusted: List[net.Prefix], header_max: u64, header_ms: u64) -> Result[Config, ()]
pub fn step(b: Bytes, header_max: u64) -> Result[Step, Refusal] noalloc
pub fn accept(take s: Socket, peer: Addr, c: Config, time: Clock, accepted_ns: u64) -> Result[(Socket, Header), Refusal] waits
```

`config` refuses an empty `trusted` list, since such a listener could accept nothing. It also
refuses a `header_max` below 28 or above 65,551 (16 + 65,535). The defaults are `header_max`
536, the spec's smallest TCP segment payload (§2), and `header_ms` 3,000, the spec's "at least
3 seconds to cover a TCP retransmit" (§2).

On an H1 listener the header is **required**. `accept` takes the socket and returns it only
with a valid header. Every refusal drops the socket inside `accept`, which closes the
connection before any byte reaches the program. The checks run in this order:

1. **`Untrusted`.** `peer` (IPv4-mapped IPv6 normalized as in `wsock`) is outside every
   `trusted` prefix. This is checked before any byte is read. Ignoring the header, as
   `X-Forwarded-For` is ignored from an untrusted peer, is wrong on a byte stream. The 12-byte
   signature would reach the protocol code, and for STUN its first byte 0x0D reads as a
   message start. LiveKit uses the same REQUIRE-or-REJECT policy.
2. **`Missing`.** The first 12 bytes are not the signature
   `0D 0A 0D 0A 00 0D 0A 51 55 49 54 0A`. This includes a version 1 `PROXY ` line and a
   direct client that skipped the front.
3. **`Malformed`.** The version nibble of byte 13 is not 2, or the command nibble is neither
   0 nor 1. Or byte 14 is not a value §2.2 lists. Or the length in bytes 15 and 16 is shorter
   than the family's address block (12 for IPv4, 36 for IPv6). Or the bytes after the address
   block do not tile exactly into TLVs (type, two-byte length, value).
4. **`Local`.** Command 0 (LOCAL). §2.2 says a receiver accepts LOCAL with the real endpoints.
   On an H1 listener those endpoints are the front's, so a LOCAL connection would carry the
   front's address as the client's. *Deliberate deviation.* A health check of an H1 listener
   is a plain TCP connect, which closes `Missing` after the connect has already proven the
   listener up.
5. **`Family`.** A PROXY command with byte 14 not `0x11` (TCP over IPv4) or `0x21` (TCP over
   IPv6): UNSPEC, UDP, or UNIX.
6. **`TooLong`.** 16 + length exceeds `header_max`. This is checked as soon as the first 16
   bytes are in, before the rest is read.
7. **`Silent`** and **`Ended`.** The header is incomplete at `accepted_ns + header_ms` on
   `clock`, or the peer ends first. **`Failed`** carries any other receive error.

`accept` reads exactly the header and nothing more. It receives with `max_receive` set to
the bytes `step` still needs (16 first, then 16 + length), so the program's first receive
returns the first byte after the header. TLVs are skipped, `PP2_TYPE_CRC32C` included: the
checksum is not verified, since the front is trusted and the link is local. *Reversible.*
A new TLV need adds a reader and changes nothing above.

`Header.source` is the client's address: the program's peer for every purpose, including
admission keys, quotas and TURN's XOR-MAPPED-ADDRESS. `Header.destination` is the address the
client dialed: the program's local address for that connection, which TURN's nonce binds.

**Where the deadline runs.** `accept` runs in the connection task the program spawns for
each accepted socket, never in the acceptor. A silent trusted peer therefore holds one
connection slot for `header_ms` and never stalls accepting. A cold hosted group works
unchanged: the header waits in the launcher-held backlog with the connection, and
`accepted_ns` is the accept, not the connect.

### Trust boundary

- The stream listener must be reachable only from the front. A hosted place binds it to
  loopback, where the ingress of the same host dials it. A trusted prefix trusts every
  process at that address. A loopback prefix trusts every local process, so a loopback
  listener is safe only on a host where every local process is the operator's.
- Net authority is unchanged. The header names addresses and grants none. Accepted peers
  inherit the listener's authority (NET-6), and `source` is data the program keys on.
- The trusted list is the operator's, never the client's, and is separate from Net, as
  HTTP's `ingress` is.

### Build slices

| slice | depends on | content |
|---|---|---|
| **U6** (turn.md) | — | `proxy.step`, the sans-IO decoder: signature, version and command, family, length, TLV tiling, `TooLong` |
| **H1-a** stream accept | U6 | `proxy.config`, `proxy.accept`: the trust check before reading, exact reads, deadline from `accepted_ns`, drop on refusal; std API page |
| **A1** `alpn_offers` | — | the accessor of [TLS-9](tls.md#tls-9-server-handshake) in core and the TLS provider, with its recording |
| **A8** edge feed | A4, [A9](certs.md#build-slices) | the routes relay (`Routes`, the launcher's kept table, the catalog host's send after `Inventory` and after a commit), the `edge` query and the ingress's session to `certs@1`, the KEK generations at ingress start, wildcard `front` names in the catalog, and `Http` connections served from the Front route table with a default group |
| **A4** ingress TLS | A1, [`certs@1`](certs.md#build-slices) | the shared 443 and 80 listeners, hello and SNI routing, the certificate set on `Latest`, prove-then-publish, the challenge answerers, and the stream relay with its PROXY v2 header. It deletes what the ingress supersedes: the external front configurations under `deploy/wire` and `deploy/ingress`, their container check, and the generator that wrote a front's configuration from the catalog |

### Laws

- **`proxy_v2_header`** (U6 and H1-a, in std's own laws). It catches a decoder that misreads
  the layout, accepts what §2.2 forbids, ignores an untrusted or missing header instead of
  closing, or reads past the header. Cases: TCP4 and TCP6 headers built by hand from §2.2's
  layout, with and without a TLV, give exactly their `source` and `destination`. The same
  header delivered one byte at a time gives the same result. A stream byte written right after
  the header is the program's first received byte. An untrusted peer and a missing header are
  each closed with no byte read past the decision. LOCAL, UNSPEC, UDP, UNIX, version 1,
  a short length, a TLV overrunning the length, and a length over `header_max` are each closed.
  A silent trusted peer is closed at `header_ms`. *Oracle:* `proxy-protocol.txt` §2.2's byte
  layout, by hand.
- **`tls_front_stream`** (A4, in `tools/tests/ingress_front.py`, with the ingress as the
  front under test). It catches an ingress that routes by anything but SNI, forwards a
  stream name without the header, or leaks one name's traffic to the other's listener.
  `openssl s_client -connect 127.0.0.1:443 -servername stream.test` with no `-alpn`
  reaches the stream listener. The listener's `Header.source` equals the `s_client`
  socket's address, and bytes echo both ways. `-servername web.test` reaches the HTTP
  route, whose exchange carries the `s_client` address as its peer. `-noservername` and
  an unknown name each end with the `unrecognized_name` alert and reach no listener. A
  direct connection to the stream listener from a non-loopback address is closed. Closing
  `s_client` ends the program's stream. *Oracle:* OpenSSL's own client and the kernel's
  view of its socket, not Hirsel's decoder.
- **`edge_feed_follows_catalog`** (A8, cases of `tools/tests/ingress_front.py` beside
  `tls_front_stream`, on a launcher, a catalog host and an ingress as started in
  production). It catches an ingress that is never told a route, keeps a route whose row
  is gone, applies an older table over a newer one, or comes back from a restart with no
  routes. A `front` row written through the operator socket makes `openssl s_client
  -servername` for its name reach that group's listener, with no step on the ingress.
  Removing the row ends the next hello with `unrecognized_name`. After the ingress is
  killed, with the catalog host stopped, the same certificate child stays live. The
  replacement ingress serves the previously issued leaf on its first successful handshake
  and the same names reach the same listeners. *Oracle:* the launcher's child identity,
  OpenSSL's peer certificate and the listener's accepted socket.
- **`wildcard_default_group`** (A8). It catches a wildcard that matches two labels or
  none, a wildcard that beats an exact name, a `/place/<key>/` exchange that waits on or
  wakes the default group, and a non-Place target that reaches a Place. The match table
  joins `core/programs/runner/runner-front-route-law.hirsel`: for `*.w.test` held by one
  group and `x.w.test` by another, `a.w.test` gives the first, `x.w.test` the second, and
  `w.test` and `a.b.w.test` give none. *Oracle:* RFC 6125 §6.4.3, by hand. The served case
  joins `tools/tests/ingress_front.py`: with the default group cold, `-servername
  a.w.test` and a request for `/place/<key>/…` is answered by the Place registered under
  the key while the default group's listener receives no connection, and a request for
  `/` on the same name is answered by the default group. *Oracle:* each program's own
  response body and the launcher's `Arrived` events.
- The catalog cases of wildcard names (a wildcard accepted with `Dns01`, the same
  wildcard refused `NameTaken` in a second group, an exact name under another group's
  wildcard accepted) join the `front` cases of
  `core/programs/platform/platform_front_laws.hirsel`. *Oracle:* the rules of "Routing by
  SNI" above.
- **`edge_handshake_never_gaps`**, **`edge_rows_reach_set`** and the other certificate
  laws are in [Certs](certs.md#laws).
