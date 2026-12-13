# Capabilities

### CAP-1: Authority is explicit

Files, directories, network, processes, clocks, randomness, standard streams, environment
variables, tasks, credentials ([`Secret`](tls.md#tls-5-secrets)), credential sources
([`Cred`](tls.md#tls-7-credential-grants)), native code
([`Foreign[I]`](foreign.md#ffi-4-the-foreign-capability)) and child processes
([`Exec`](exec.md#exec-2-launch-profiles-and-narrowing)) are reached only
through operations that take a capability argument.
These capability values are the only way a program affects or observes the world outside
its values. A function holds authority only through its parameters (CAP-3). Top-level `const` values cannot hold capabilities.
These bounds bind the run's own code. A child process that an `Exec` grant starts is not
bound by them, and the grant confers what its programs can do
([EXEC-1](exec.md#exec-1-an-exec-grant-confers-what-its-programs-can-do-and-hirsel-does-not-confine-them)).

```hirsel
fn stamp(c: Clock) -> u64 { host.mono_ns(c) }
```
```hirsel
fn stamp() -> u64 { host.mono_ns() }                     // refused: CAP-1, no Clock argument
```

### CAP-2: Capabilities are opaque

A capability type is an opaque type ([PROG-2](programs.md#prog-2-visibility)) declared by core. Its values are made only by its own module, from entry grants (CAP-4) or
by attenuation (CAP-7), so no program can forge one. `Foreign[I]` is made only from an
entry grant ([FFI-4](foreign.md#ffi-4-the-foreign-capability)).
A `Secret` can also be sealed from bytes the program already holds
([TLS-5](tls.md#tls-5-secrets)). Sealing gives the program no authority it did not have
before, because it already held those bytes. A capability is also made by **virtual
construction**: `provide.dir`, `provide.net`, `provide.stdout`, `provide.stderr`,
`provide.clock`, `provide.random`, `provide.process` and `provide.exec`
([EXEC-8](exec.md#exec-8-exec-at-the-replay-point-and-served-exec)) ([core](core.md#provide)) each make
a fresh capability whose provider is local state of the run, with the endpoint that answers
it (a `Served` port, a `ClockHand` or a `StopTrigger`). Virtual construction grants no host
authority: what such a capability reaches is only what the program that answers it already
reaches (CAP-1), and a virtual `Net` never authorizes a granted `Secret`
([TLS-5](tls.md#tls-5-secrets)). A capability that holds state is a
resource ([OWN-3](ownership.md#own-3-kinds)); one that only designates authority is plain,
and copying it copies the designation, never the thing designated. A `Secret` is a
resource: each holder keeps its bytes and charges until it is dropped
([TLS-5](tls.md#tls-5-secrets)). Each capability type
declares whether it is `send` ([CONC-2](tasks.md#conc-2-the-send-bound)).

```hirsel
fn forge() -> Dir { Dir(fd: 3) }                         // refused: PROG-2, Dir is opaque
```

### CAP-3: Authority is received

A function's authority is exactly the capability values it receives as arguments, directly
or inside argument values (fields, collections, counted payloads). There are no authority
summaries in v1: no declaration lists the capabilities a type or a function may hold, and a
generic `T` may carry any. An owning closure captures no capability
([LANG-14](language.md#lang-14-captures)), so a callable value holds no authority of its own
and reaches the world only through the arguments of each call; a scoped callback uses the
receiving call's capabilities for that call. A later authority facade is reserved
([reserved](reserved.md), R19).

```hirsel
fn load(d: Dir, p: String, f: fn(Dir, String) -> Result[u64, IoError] waits) -> Result[u64, IoError] waits {
  f(d, p)
}
```
```hirsel
fn opener(d: Dir) -> own fn(String) -> Result[HostFile, IoError] waits {
  fn(p: String) -> Result[HostFile, IoError] waits { host.open(d, p, Read) }   // refused: LANG-14, captures Dir
}
```

### CAP-4: Entry grants

The only capabilities a run starts with are the arguments of `main`
([PROG-3](programs.md#prog-3-entry)). The run's configuration grants each parameter. A
`Secret` parameter is granted from an environment variable or a file that the launcher
reads before the run starts ([TLS-5](tls.md#tls-5-secrets)), and a `Cred` parameter from a
credential source that only the provider contacts ([TLS-7](tls.md#tls-7-credential-grants)); a run
whose configuration does not grant one of them, or whose provider cannot give one on this
host (a `Dir`'s minimum host, [core](core.md#contracts-the-signatures-do-not-state)), or that needs a
service only its launcher supplies and was not given it ([launcher services](launch.md#launcher-services)), does not start: it runs no
program code and has no host effect, and reports as
[PROG-3](programs.md#prog-3-entry) says. Nothing else in a program receives authority from
the host. A configuration is refused if it supplies a grant with no matching entry parameter.
An `Exec` or `Foreign` parameter is granted only by the explicit approval on the launching
command ([EXEC-1](exec.md#exec-1-an-exec-grant-confers-what-its-programs-can-do-and-hirsel-does-not-confine-them),
[FFI-4](foreign.md#ffi-4-the-foreign-capability)). A package, recipe or binding, an
installation's install record, or the presence of a helper on the host adds no authority to
it ([installed profiles](exec.md#installed-profiles)).

A `Handover` grant lets a dedicated process participate in its launcher's
[live TCP handover](net.md#net-21-live-tcp-handover). It grants no address rules.
The recipient must supply its own live `Net` and, for receive timestamps, a live
`Clock`. A `Net` alone cannot request, offer or claim a batch. All Units in a
process share one claim and one outstanding request. Recording applies to the
entire process, including calls from an opaque Unit.

A `Places` parameter is granted one **Place class**
([Place classes](launch.md#place-classes)): the right to register Places up to
the class's bound. A Pinned class names an attested recipe. A Published class
lets the Hub submit source under approved package roots and select an admitted
recipe for each child. In both cases the operator approves a default-empty
valued ceiling. A template's verified grants must fit that ceiling, and a
child's startup bindings must fit the selected template's grants. The grant
comes from one entry in the Deploy declaration's `places` list, and the operator approves it in
the group's deploy decision. A `places.Seed` parameter is granted only to a class child,
by its host, at every start. It carries the seed bytes of the first `ensure` for the
child, the child's application key and its `PlaceKey`. No configuration a person writes
grants a `Seed`, so a program that declares one and is not a class child does not start.
Under `hirsel test` and `hirsel dev` such a program runs as a class child of the harness
([the `places` service](launch.md#launcher-services)).
Both grants need the launcher's `places` service
([launcher services](launch.md#launcher-services)).

A `Telemetry` parameter is granted like a `Clock`: the configuration names it and the host
gives the run its unit's sink ([CAP-11](#cap-11-the-telemetry-sink)). No configuration
grants a `TelemetrySource`. The host supplies one to the entry of the toolchain's
Telemetry Unit, and any other entry that declares one is refused (PROG-3).

A `Cores` parameter is an owned, non-`cross`, non-`shareable` resource grant
([CONC-15](tasks.md#conc-15-units)) received as an unmarked `view` parameter of `main` or
`@test`. The run's configuration grants it with an explicit non-negative count (`Cores=N`,
default `0` when a host supplies a zero budget): a run whose configuration omits the grant
for a declared `Cores` parameter does not start, while `Cores=0` is legal and starts with
`cores.available(c) == 0`. Nothing in a program forges a `Cores` handle; additional handles
come only from `cores.split` (CAP-7).

A `Dir` parameter is granted a writable path (`Dir`), a read-only path
(`ReadOnlyDir`), a read-only directory beneath the installation root of the running
image (`InstalledDir`, [launch](launch.md#installed-directories)), or a writable
directory relative to an XDG base (`ScopedDir`).
The launcher creates missing writable directories after checking the other entry
grants. A missing read-only directory refuses startup and tells the invoker to
create it. A grant whose XDG form has no base or whose path names a non-directory
also refuses startup. [Launch](launch.md#launcher-resolved-directories) specifies
how the launcher resolves and creates directory grants.

Native launches resolve relative directory grants and Secret source files against the
program's working directory. When a startup refusal concerns a path the host could
resolve, the diagnostic includes its absolute path.

At native Unix launch, a standard stream may be absent. `EBADF` while acquiring its
corresponding inherited descriptor (0 for `Stdin`, 1 for `Stdout`, 2 for `Stderr`)
still allows the grant, with a false terminal bit. A read that needs input reports
`StdinError.Other(EBADF)`. A nonempty write reports `WriteError(written: 0, error: Closed)`.
`EBADF` while acquiring a descriptor explicitly supplied in place of the inherited
one is a startup error. Once the provider owns a descriptor, `EBADF` from an
operation on it is an error under that operation's contract.

A write to a standard stream whose reader has gone (`EPIPE`) reports
`Closed` with the bytes written before it, as a write to a sealed virtual stream does
([core](core.md#provide)). `Closed` therefore means the other end is gone,
whether it was absent at launch or closed later; no write reports `Other(EPIPE)`. The process
ignores `SIGPIPE`, so the write returns rather than ending the run. A recording made before
this rule replays its recorded `Other(32)`. A socket's or child pipe's `EPIPE` is not an
`IoError`: those halves report `Reset` ([net](net.md), [exec](exec.md)).

### CAP-5: Provider operations

The **provider operations** are exactly the host primitives listed in [core](core.md). A
foreign call ([foreign](foreign.md)) is not one: it has no provider, no virtual form and no
replay point. The standard library's capability modules are ordinary code over them, and a program cannot
declare another. Each is carried out by a **provider**: the implementation behind the
capability, chosen by the run's configuration: the host, or a controlled provider such as
a simulation that a test configures. A program may also select a provider itself, by
calling the operations on a capability of virtual construction (CAP-2): the program's own
code answers them through `provide` ([core](core.md#provide)). This selects a provider for
the existing operations; it declares no new one. The caller pays the same charges and
admissions against a virtual provider as against the host for the same operations
([MEM-24](budgets.md#mem-24-logical-charges)). Programs cannot tell providers apart except by the
values the operations return. An engine may call a provider in more than one
form, never with different behaviour: a provider that forwards every operation to another
is indistinguishable from it. A provider operation that may wait is declared `waits` and is a cancellation point
at its issue ([CONC-7](tasks.md#conc-7-cancellation-points)). Provider operations state
their allocation in their result types as every operation does
([MEM-21](budgets.md#mem-21-admission)); host memory behind them is not charged, except a
`UdpSocket`'s receive pool and a group's queues ([MEM-19](budgets.md#mem-19-limits)), whose
refund waits for their recorded retirement. Core task,
channel and `Arc` operations are not provider operations; their choices are events
([CONC-10](tasks.md#conc-10-event-order)).

A write that commits part of its bytes returns how many ([core](core.md)), and the rest is
sent from there. When `stdout` takes only `C3` of `C3 A9 78` and returns `written` 1, the
next call sends `A9 78`, each byte exactly once:

```hirsel
fn write_all(out: Stdout, b: Bytes) -> Result[(), WriteError] waits {
  let mut done: u64 = 0
  while done < list.len(b) {
    match stdout.write_bytes(out, list.slice(b, done, list.len(b))) {
      Ok(()) => { done = list.len(b) },
      Error(e) => { if e.written == 0 { return Error(e) }; done += e.written },
    }
  }
  Ok(())
}
```

A temporary directory's name starts with the bytes already in `name`. Here it is `t-`
followed by the suffix, and `name` ends as that whole name; a prefix holding `/` or a NUL
gives `Denied` and creates nothing:

```hirsel
fn scratch(d: Dir) -> Result[(Dir, String), IoError] waits {
  let mut name = string.new()
  string.reserve(mut name, 2 + host.TEMP_NAME_SPARE_BYTES)
  string.push(mut name, "t-")
  let dir = host.mkdtemp(d, mut name)?
  Ok((dir, take name))
}
```

A file replaces another durably when its bytes are synced before the rename and the
directory after it ([core](core.md)); a crash at any point leaves `snap` holding the old
bytes or the new, and the new once `sync_dir` has returned `Ok(())`:

```hirsel
fn replace(d: Dir, b: Bytes) -> Result[(), IoError] waits {
  let mut f = host.open(d, "snap.tmp", Write)?
  match host.write(mut f, b) { Ok(()) => {}, Error(e) => return Error(e.error) }
  host.sync(mut f)?
  host.close(take f)?
  host.rename(d, "snap.tmp", "snap")?
  host.sync_dir(d)
}
```

`host.random(r, mut b)` fills the entire writable capacity starting at byte zero and sets
the length to that capacity. A reserved, partially filled or full 16-byte buffer receives
16 fresh bytes. Zero writable capacity raises `Bounds` before issue. The draw admits
nothing. CAP-8 records the requested length and the delivered bytes.

```hirsel
fn store_id(r: Random) -> Bytes {
  let mut b: Bytes = list.with_capacity(16)
  host.random(r, mut b)
  b
}
```

File reads preserve the existing prefix. `host.read` and `host.read_at` append into spare
capacity and return the count. With no spare capacity they return `Error(Other(22))`
(EINVAL) before issue. With room available, `Ok(0)` means EOF. Clear the buffer to reuse
its storage, or reserve more space to continue appending.

`host.stopped(p: Process) waits` completes after the process receives its first
SIGTERM or SIGINT, including a signal received before the call. It is a
cancellation point at entry and while waiting. Its issue and delivery pass
the replay point ([CAP-8](#cap-8-the-replay-point)). Native entry installs the
handlers before entering a program that receives `Process`. A second SIGTERM
or SIGINT takes its default action and ends the process immediately. A launch
without `Process` leaves the host's signal dispositions untouched.

`places.ensure`, `places.ensure_from`, `places.remove` and `places.list` are provider
operations of a `Places` grant. Forking through `ensure_from` additionally requires
[explicit class approval](launch.md#ensure_from); it confers no Store or backup grant. Their provider is the platform host that granted the class, reached
through the launcher's `places` service. Each waits, and its issue and delivery pass the
replay point ([CAP-8](#cap-8-the-replay-point)). [Place classes](launch.md#place-classes)
states what each one answers. A Published class adds `places.publish` and `places.upgrade`, which
are provider operations of the same grant, and the narrowing `places.on`
([Published classes](launch.md#published-classes)). `publish` takes
source and `on` takes the hash of a recipe the host admitted itself, so the sentence below
still holds: no operation takes a recipe or a grant the host did not check.

```hirsel signatures core/places
pub opaque type Places
pub opaque type Seed
pub opaque type PlaceKey: codec + key + send
pub type Reach: codec + send { place: PlaceKey, base: String }
pub type Child: codec + send { key: Bytes, reach: Reach }
pub type Ensured: codec + send = Created(Reach) | Exists(Reach)
pub type Limit: codec + send = Class(u32) | Tenant(u64) | KeyBytes(u32) | SeedBytes(u32) | Templates(u32) | SourceBytes(u64) | ImageBytes(u64) | Memory(u64) | BuildMemory(u64) | TenantBytes(u64) | Cpu | Wall | Rate | Pools(u32) | AssetBytes(u64)
pub type Refused: codec + send = Full(Limit) | Conflict | Gone | Denied | Unavailable | Unpublished | Busy | InDoubt | RequestTooLarge
pub type CutBoundary: codec + key + shareable + send { source_kind: u8, base_ordinal: u64, base_digest: u64, unit: u64, epoch: u64, unit_digest: u64, frame_end: u64 }
pub type CutId: codec + key + shareable + send { store_hi: u64, store_lo: u64, branch: u32, boundary: CutBoundary, root: Inline[u8, 32] }
pub type Forked: codec + send { ensured: Ensured, cut: CutId }
pub type CutMode: codec + send = EvaluateOnly | Promotable(u64, u64)
pub type ForkAt: codec + send = Latest | Version(u64) | At(u64) | Cut(CutId)
pub type TargetMiss: codec + send = Past | Future | NoData | InGap | BelowFloor | VersionAbsent
pub type ForkLimit: codec + send = Limit(Limit) | ForkPhysicalBytes | CutBudget
pub type ForkRefused: codec + send = Full(ForkLimit) | Conflict | Gone | Denied | Unpublished | Busy | Unavailable | SourceMissing | NoHistory | Target(TargetMiss) | Unverified | Damaged | Unsupported | CutMismatch | CutExpired | UnheldGeneration | UnheldBinding
pub opaque type Template: codec + key + send
pub type Tree: codec + send { package: String, grants: List[String], files: List[TreeFile], assets: Option[AssetSet] = None }
pub type TreeFile: codec + send { path: String, content: Bytes }
pub type PinUse: codec + send = NeedsApproval | SuppliedPure
pub type PinRow: codec + send { id: String, root: Inline[u8, 32], usage: PinUse }
pub type Published: codec + send { template: Template, describe: Bytes, pins: List[PinRow] }
pub type PublishRefused: codec + send = Uncompiled(String) | Red(List[String]) | Denied(String) | Invalid(String) | Full(Limit) | Busy | Unavailable
pub type Moved: codec + send = Moved | Current
pub type MoveRefused: codec + send = Unpublished | Unsettled(Bytes) | Failed(String) | Gone | Denied | Full(Limit) | Busy | Unavailable
pub type HeldFate: codec + key + send = Release | Cancel
pub type EntryFate: codec + send { path: Bytes, fate: HeldFate }
pub type Fates: codec + send { all: Option[HeldFate], entries: List[EntryFate] }
```

```hirsel signatures core/places
pub fn ensure(p: Places, key: Bytes, seed: Bytes) -> Result[Ensured, Refused] waits
pub fn ensure_from(p: Places, key: Bytes, seed: Bytes, parent_key: Bytes, at: ForkAt) -> Result[Forked, ForkRefused] waits
pub fn resolve_cut(p: Places, parent_key: Bytes, at: ForkAt, mode: CutMode) -> Result[CutId, ForkRefused] waits
pub fn cut_id_bytes(id: CutId) -> Bytes
pub fn cut_id_of_bytes(raw: Bytes) -> Result[CutId, ForkRefused]
pub fn remove(p: Places, key: Bytes, expected: PlaceKey) -> Result[(), Refused] waits
pub fn list(p: Places, after: Option[PlaceKey], limit: u32) -> Result[List[Child], Refused] waits
pub fn publish(p: Places, tree: Tree) -> Result[Published, PublishRefused] waits
pub fn upgrade(p: Places, key: Bytes, expected: PlaceKey, fates: Fates) -> Result[Moved, MoveRefused] waits

pub fn seed_bytes(s: Seed) -> Bytes
pub fn seed_key(s: Seed) -> Bytes
pub fn seed_place(s: Seed) -> PlaceKey
```

`Places` and `Seed` are plain and `send`. `PlaceKey` is `codec + key + send` and has no
constructor: a program gets one only inside a `Reach` or from its own `Seed`
([CAP-2](#cap-2-capabilities-are-opaque)). No operation takes a group name, a recipe, a
grant, a store path, a listener, a tenant or a memory size, so a `Places` reaches only
children of its own class. `Denied` means the grant was narrowed past this call
([CAP-7](#cap-7-attenuation)). `Unavailable` means the host gave no answer. The call changed
the catalog or it did not, and calling again with the same arguments is safe. `InDoubt`
means the same for a call the owning Hub forwarded and whose answer was lost
([Child calls to the Hub](launch.md#child-calls-to-the-hub)). `Busy` means the host
refused the call for now, and `RequestTooLarge` that the request exceeds the frame the
`places` stream carries.

### CAP-6: No ambient input

No operation without a capability argument observes anything outside its arguments: there
is no ambient clock, randomness, environment, input, thread identity or address, and no
observable hash seed. No value depends on where a block is placed in memory, and no
operation reveals the order in which `Unique` values were made
([MEM-18](memory.md#mem-18-pools-are-library-code)). The `Map` hash seed enters at the
replay point and no value depends on it or on the placement salts and strong placement key derived from it
([SEM-5](semantics.md#sem-5-maps)).

### CAP-7: Attenuation

A capability can be narrowed by its module's functions: a `Dir` to a subdirectory or to
read-only access, a `Net` to a subset of its rules (including its `Tls` rules,
[TLS-3](tls.md#tls-3-authority)), a `Secret` to fewer destination names, an `Env` to fewer
variable names ([env](../../core/std/api/env.md)), an `Exec` to fewer profiles,
argument forms, environment keys or cwd labels
([EXEC-2](exec.md#exec-2-launch-profiles-and-narrowing)). A narrowed
capability never permits more than its source. No operation widens a capability or
combines two into more than either.

`host.read_only(d: Dir) -> Dir` narrows a directory to read-only access without a host effect.

`Tasks` authorizes `task.spawn`, `task.try_spawn`, `task.spawn_unit` and
`task.spawn_unit_on`. Each call takes a `bytes n` argument. Spawn charges the reservation
and task overhead against the spawner's current limit and sets the child's root byte limit
to `n`. The unused reservation returns when the child ends. `spawn` raises `Capacity` on
refusal. `try_spawn`, `spawn_unit` and `spawn_unit_on` return the capacity error with the
spawn input. These limits apply at each spawn. The `task` module has no operation to
narrow a `Tasks` value by child count.
See [CONC-3](tasks.md#conc-3-spawn) and [CONC-15](tasks.md#conc-15-units).

`cores.split(c: Cores, n: u32) -> Result[Cores, Capacity]` attenuates `c` by moving `n`
unlent cores into a new owned `Cores` resource within the same unit, charging
`charge::CORES_HANDLE` (64) bytes against the current limit ([MEM-24](budgets.md#mem-24-logical-charges))
uniformly for every split including `n == 0`. Dropping a split refunds its 64-byte charge
and returns its unlent remainder to its nearest live ancestor. Returning a lent core when a
helper spawned with `task.spawn_unit_on` is joined or cleaned is a refund of previously lent
capacity, never a widening.

`ensure_only` drops both `remove` and `ensure_from`; `without_fork` drops only
`ensure_from`. An excluded call answers `Error(Denied)` before any frame is sent.
`within` keeps only application keys that start with `prefix`. This applies to both the
new and parent keys of `ensure_from`; it also applies to `ensure`, `remove`, `upgrade`
and the children returned by `list`. Narrowing twice keeps both prefixes and never
restores a dropped operation. The prefix is a byte prefix and the test knows nothing of how a
key was built, so a caller that builds composite keys must make them prefix-free: with
keys of the form tenant id followed by session id, `within(sessions, "ab")` also reaches
the sessions of tenant `abc`. In `hirsel.ai/tenants@1`, keys are built only by `keys.join`, which
writes each component length-prefixed, and `keys.prefix` returns the encoded leading
components to narrow by ([TEN-1](tenants.md#ten-1-keys)). `on` keeps one template of an
Published class ([Published classes](launch.md#published-classes)): narrowing to two different templates
leaves none, so `ensure`, `ensure_from`, `list` and `upgrade` then answer `Error(Denied)`
without a host effect, as `upgrade` does through a grant with no template. A Published class
requires `.on` for `ensure_from`; the host checks current and historical template scope.
`in_pool` keeps one manager partition: a label of 1–64 bytes of `[a-z0-9][a-z0-9_-]*`,
compared without trimming or case folding. Every request through the narrowed grant
names it, and every later narrowing keeps it. Narrowing again to the same label changes
nothing. An invalid label, a second different label or an `in_pool` of a delegated grant
leaves a grant that answers `Error(Denied)` to every call before any frame is sent, and so
does `publish` through a partition. The host seats a partition only for a `ScopedPool` class birth; any other
class answers `Denied` to a partitioned request. A `Seed` has no narrowing.

```hirsel signatures core/places
pub fn ensure_only(p: Places) -> Places
pub fn without_fork(p: Places) -> Places
pub fn within(p: Places, prefix: Bytes) -> Places
pub fn on(p: Places, template: Template) -> Places
pub fn in_pool(p: Places, partition: String) -> Places
```

### CAP-8: The replay point

Every input the run did not compute passes one **replay point**: each provider operation's
result, each scheduler choice of [CONC-10](tasks.md#conc-10-event-order), and the entry's
arguments, which include its grants, its root limit and its launch metadata
([launch](launch.md)). The Map hash key is not among them: every run, a replay included,
draws its own from host entropy at entry, no recording holds it, and nothing observable
depends on it ([SEM-5](semantics.md#sem-5-maps), [PROG-11](programs.md#prog-11-map-index)). A provider operation passes the replay point twice: at issue, before any host
effect, and at delivery, before its result reaches the task. Each input enters the run once,
at its own point, and nothing outside the run reaches a value except through such a point,
or through a native foreign call, which is not a replay point and which no recording build reaches
(a contained call reads only values the run computed, [FFI-14](foreign.md#ffi-14-determinism-traps-and-replay))
([FFI-8](foreign.md#ffi-8-a-program-that-reaches-foreign-code-is-never-recorded-replayed-or-reused)).
A scheduler choice is an input; the result of an event is not, since the order and the
run's other inputs determine it, so the same choices give the same `receive`,
`try_receive`, `latest.read` and count. Once issued, an operation delivers exactly one
result ([CONC-7](tasks.md#conc-7-cancellation-points)). Given the same values at the
replay point in the same order, the run behaves identically
([SEM-8](semantics.md#sem-8-determinism)).

A read readiness wait ([NET-1](net.md#net-1-socket-operation-declarations)) is a provider
operation of its own, on the half it names. At issue it passes the half and its deadline;
at delivery it passes only its outcome (ready, `TimedOut`, `Aborted` or an error), with no
bytes, length or capacity. The receive that follows is a separate operation with its own
issue and delivery. Served, issue is the port's `Ready(socket)` call and delivery is its
reply. The wait adds no ordering beyond what these two points already give any receive on
the same half.

The replay point is a position in every run, not a mechanism: a build without recording
machinery has the same points and does nothing at them beyond the operation itself. They
are where a recording build observes each input once (CAP-9). Passing the replay point makes
nothing durable.

### CAP-9: Recording is outside the program

No program operation, type or cause takes, returns, names or reports a recording or a
replay. A **recording** is a trace of a run made without altering the code: the launcher or
the test runner makes it from a **recording build** of the unmodified program, and replay
is a tool run against a recording. Both are specified with the tools
([recording and replay](../recording.md)), with the recording's format, which recordings a
replay accepts, how a replay compares what the run does with what was recorded, and its
verdicts.

Recording is an optional switch, off by default, and independent of every other build
choice. A build without the switch contains no recording machinery. A recording build is
the same program, for the same target and engine at the same optimisation, with that
machinery added; it runs with recording off or on. Coverage is a second such switch, with
the same guarantee ([coverage](../coverage.md)): a coverage build is the same program with
reached flags added that no program operation reads, and it makes the same observations as
the build without it. There is no other build split: no build mode, optimisation level or
debug setting turns recording or coverage on or off, or changes what a program means
([PROG-6](programs.md#prog-6-one-meaning)). For recording, in all three (no switch, the
switch with recording off, and with it on), a run given the same values at the replay point
(CAP-8) in the same order makes the same observations
([SEM-8](semantics.md#sem-8-determinism)): its values, output and outcome, its causes and
their sites, its charges and `Capacity` refusals, its steps and slice ends, its events, and
its provider operations and their arguments. A recording observes the run and decides
nothing in it: it charges no limit, takes no step, adds no event, poll or provider
operation, and changes no delivery. When a recording fails, the run goes on unchanged and
the tool reports it; when a replay diverges, the tool ends that replay and reports where.
Neither reaches the program.

A replay compares the program against the recording it is given, and does not establish
which execution produced it. A recording is a file of the recording user, so any process of
that user can rewrite it, including a child of a run granted `Exec`
([EXEC-8](exec.md#exec-8-exec-at-the-replay-point-and-served-exec)). A deployment that
needs recording integrity against such a child keeps the recording where the child cannot write
it, or does not record that run.

A recording is for diagnosis and testing and makes no durability promise: nothing resumes
from one, and a crash ends it where it falls. The store is the one durability contract: a
commit to a disk store survives any crash once `store.durable` has returned for it
([store](../../core/std/api/store.md)), and nothing else promises that work survives a
crash. `host.sync` and `host.sync_dir` are the host barriers beneath it
([core](core.md#contracts-the-signatures-do-not-state)). A program whose work must survive
a crash without repeating an outside effect wraps each such effect in the store's step
library, which commits a started row before the effect and its result before the result is
used ([runner](../../core/std/api/runner.md#store-triggers)).

**Simulation.** Grant the **model world** simulation provider (CAP-5) to a test that
needs controlled inputs. On the evaluator it is the whole host: `Args`, `Stdout`,
`Stderr`, a virtual `Clock`, `Dir` and its files, a seeded `Random` and a `Net` that grants
nothing until a harness supplies its rules and sockets, each capability parameter of a law or
case bound to a fresh one (`crates/hirsel-core-eval/src/world.rs`). `hirsel test` evaluates
only tests whose parameters are `Clock`, `Random` and `Tasks`
([test engines](cli.md#test-engines)). A test that needs a simulated network serves one
itself with `provide.net` ([`std.sim.net`](../../core/std/api/sim/net.md)), on any engine.
Wire cause number 9 stays retired. Choose a testing or recording tool by what the run needs:

| need | tool |
|---|---|
| a substitute `Clock`, `Args`, `Stdout`, `Stderr` or `Dir` for a test | the model world on the evaluator; natively, a granted scratch directory and the host's streams |
| controlled network input and time | a `std.sim.net` network served with `provide.net`, and a virtual clock, on any engine |
| recording a run and its scheduling, then replaying it with no host | a recording build and replay (above) |
| a program's own record of its calls, for re-execution | ordinary code over the store, as the replay corpus (`core/corpus/m2b/replay`, `m2b.journal`) and the runner's durable replies do |

### CAP-10: Reachability

A value of capability type is reachable by a run's code only:
- from `main`'s parameters, which the run's configuration grants (CAP-4);
- from a `provide.*` call in code that runs at run time, which makes a capability of virtual
  construction (CAP-2, [core](core.md#provide); `core/core/provide.hirsel`);
- by attenuating a capability already reachable (CAP-7), which never permits more than its
  source.

Every other way a value reaches code, through a constant, a closure's environment, decoded
bytes, a type argument or a constant's initialiser, carries no capability that did not come
from one of these three. So a function's authority is what its arguments hold (CAP-3).

Each rule below closes one path by which a capability could appear anywhere else. Each is
checked before any code runs, at the cited checker:

| rule | the path it closes | checker |
|---|---|---|
| [CAP-2](#cap-2-capabilities-are-opaque), [PROG-2](programs.md#prog-2-visibility) | building or opening a capability outside its module: a capability type is opaque | `crates/hirsel-core-front/src/body/values.rs:874`, `crates/hirsel-core-front/src/body/places.rs:588` |
| [CAP-1](#cap-1-authority-is-explicit), calls | reaching the world without a capability: a call that leaves its capability argument out is refused | `crates/hirsel-core-front/src/body/calls.rs:373` |
| CAP-1, constants | a capability in a top-level constant, which code could read without receiving it: a constant whose type holds a capability at any depth, `Option[Dir]` included, is refused at its type | `crates/hirsel-core-front/src/constants.rs:115` |
| [PROG-3](programs.md#prog-3-entry) | authority entering at the entry other than by grant: `main`'s parameters are unmarked capability types or `Args` | `crates/hirsel-core-front/src/body/mod.rs:993` |
| [LANG-14](language.md#lang-14-captures) | a callable value holding authority of its own: an owning closure that captures a value holding a capability is refused | `crates/hirsel-core-front/src/body/closures.rs:1671` |
| [OWN-4](ownership.md#own-4-bounds) with OWN-2's holds sets | a capability hidden inside a type from the rules here: each type's holds set is computed from its fields, and a type parameter holds what its bounds allow, so a `T` without `inert` or `codec` may hold one and every check above sees it | `crates/hirsel-core-front/src/decls.rs:2170`, `crates/hirsel-core-front/src/decls.rs:109` |
| the `codec` and `inert` bounds (OWN-4, [SEM-10](semantics.md#sem-10-codecs)) | a capability built from bytes: `codec` implies `inert`, an empty holds set, so no capability and no type holding one has a codec, a codec type's field that holds one is refused, and no decode (store, wire, tape or `via`) builds authority | `crates/hirsel-core-front/src/decls.rs:2349`, `crates/hirsel-core-front/src/decls.rs:2788` |
| LANG-20's closed list ([language](language.md#lang-20-constants)) | a capability made at compile time: an initialiser has no parameter, so a call that needs a capability is refused by CAP-1, and reaching a `provide` function, or any other function on the closed list, stops the constant's run and refuses it | `crates/hirsel-core-ir/src/ir/closed.rs:6`, `crates/hirsel-core-eval/src/pure.rs:315` |

`runtime.root_limit` (`core/core/runtime.hirsel:2`) is the named exception to CAP-6: it takes
no capability and reads the run's root limit, a number the run's configuration sets. It
returns a `u64`, never a capability, so it confers no authority and leaves the invariant
whole. It is on the closed list, so no constant's value depends on it.

The invariant binds the run's own code. Code behind a `Foreign[I]`
([FFI-4](foreign.md#ffi-4-the-foreign-capability)) and a child an `Exec` grant starts
([EXEC-1](exec.md#exec-1-an-exec-grant-confers-what-its-programs-can-do-and-hirsel-does-not-confine-them))
are outside it: the grant confers what they can do.

### CAP-11: The telemetry sink

`Telemetry` is the capability to write to the telemetry sink of the unit that runs the
code. It is an entry grant (CAP-4), plain like `Clock`, and nothing in a program makes one:
it has no `provide` constructor and no attenuation. The four sink operations of core's
`telemetry` module take it:

```hirsel signatures core/telemetry
pub fn emit[E: plain](t: Telemetry, name: Name, e: E) noalloc
pub fn open(t: Telemetry, span: SpanId) noalloc
pub fn close[E: plain](t: Telemetry, span: SpanId, name: Name, e: E) noalloc
pub fn add(t: Telemetry, c: Cell, n: u64) noalloc
```

**Write-only.** Each operation returns `()` whatever the sink did. No operation reports
whether a record was kept, how full the sink is, a time or a count, and a run with no sink
behaves as a run with one. So a sink operation passes nothing through the replay point
(CAP-8) and is no observation (CAP-9): it charges no limit, admits nothing, takes no
scheduler turn, is no cancellation point and is no provider operation (CAP-5).

**Records.** A record is the held bytes of a `plain` value `e`, at most 240 of them. A call
of `emit` or `close` whose `E` holds more than 240 bytes is refused at the call, and so is
one whose `E` names a type parameter, whose size the call does not fix. A `plain` type
holds no `String`, `Bytes`, `Secret` or other block, so a record cannot carry one
([OWN-4](ownership.md#own-4-bounds)).

```hirsel
fn under(t: Telemetry, n: telemetry.Name, e: Inline[u8, 240]) { telemetry.emit(t, n, e) }
fn over(t: Telemetry, n: telemetry.Name, e: Inline[u8, 241]) { telemetry.emit(t, n, e) }  // refused: CAP-11, 241 bytes
fn open_type[E: plain](t: Telemetry, n: telemetry.Name, e: E) { telemetry.emit(t, n, e) }  // refused: CAP-11, E is a type parameter
```

**Names and spans.** A `Name` is a `u32` id that the program numbers itself; an id is below
2^31, and bit 31 marks a record that reports a failed status. A `SpanId` is a span's eight
bytes read in network order as one word, and zero names no span. `open` stamps a span's
start and `close` appends one record for it; the times are the sink's and never program
values.

**Cells.** `add` adds `n`, wrapping, to the counter `cell` names, and an update is never
dropped. The program numbers its cells itself. A `Counter[D]` names a block of cells keyed
by `D`: `telemetry.dims(c)` is the number of cells it holds, the variant count of `D`, or 1
for a type with no variants, and reads only `c`'s type; `telemetry.dim(d)` is the ordinal,
in declaration order, of the outermost variant of `d`, or 0 for such a type. A variant's
payload enters neither.

```hirsel signatures core/telemetry
pub fn dims[D: key](c: Counter[D]) -> u64 noalloc
pub fn dim[D: key](d: D) -> u64 noalloc
```

**The read side.** `TelemetrySource` is the capability to read every unit's sink. It is a
separate type and no configuration grants one. The host supplies it to the entry of the
toolchain's Telemetry Unit, the `telemetry` package the toolchain ships; any other entry
that declares one is refused (PROG-3), and so is a test (PROG-4). No run started from a
person's configuration holds it.

A process's sinks are its sink region, which the launcher makes and the runtime maps
before any guest code runs; no program makes or attaches a sink
([launch](launch.md#the-telemetry-unit)). A process started without a region has no sink.
The Unit reads the regions the launcher hands it, each held in a region slot. A sink is
numbered: the units from 0, then the tied threads.

`drain` moves whole records out of one sink of the region in `slot`, oldest first, into
the bytes of `into`, and frees their ring space. A record is its two header words and
then its body, each word little-endian. The first header word is `kind | flags << 8 |
body_bytes << 16 | name << 32`. The second is the record's stamp. Event (kind 1) bodies
are the payload. Span (kind 2) bodies start with the start stamp and span id, then the
payload. Flag bit 0 means the start stamp is absent. Loss (kind 3) bodies hold ordinary
and failed drop counts and the first and last drop stamps. Records pad their bodies to
a whole word. A record that does not fit `into` whole stays in
the ring. The result is the number of bytes written, 0 for an empty or absent sink. The
region's writer may be foreign code: a backlog larger than the ring, or a record longer
than any record or than the backlog, ends the drain, and the backlog is discarded and
counted.

`cell` reads one word of a sink's cells and is 0 past their end or when absent. Eight
state words come first: `open_lost`, `cell_lost`, the ordinary and the failed records
dropped and not yet reported by a `Loss` record, the ring bytes in use, the ring bytes,
and the counter and histogram bounds. The counters follow, then 67 words for each
histogram: its sum, its zero count and 65 base-2 buckets. Sink 2^64-1 reads the region:
word 0 is the transfer it is held under (0 for an empty slot), word 1 its process kind,
word 2 its sinks, word 3 the records written with no sink and word 4 the backlogs
discarded. Slot 2^64-1 reads the Unit: word 0 is the number of region slots, word 1 the
present reading of the clock every record's stamp comes from, so a reader can place a
stamp in wall time, and word 2 the processes the launcher started with no region.

```hirsel signatures core/telemetry
pub fn drain[B: plain](s: TelemetrySource, slot: u64, sink: u64, mut into: B) -> u64 noalloc
pub fn cell(s: TelemetrySource, slot: u64, sink: u64, at: u64) -> u64 noalloc
```

