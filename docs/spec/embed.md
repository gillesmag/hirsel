# Embedding and Apple mobile targets

Hirsel builds static libraries for embedding and generates Swift bindings packaged in a
static XCFramework. An application uses the versioned C embed ABI to start a Hirsel
program, call its exports, cancel observation and stop the runtime. Apple target records
define the macOS and iOS static-library targets. The iOS simulator is qualified under
[EMB-9](#emb-9-qualification).

## EMB-1: Output kinds

[CLI output kinds](cli.md#output-kinds) defines what `hirsel build` can emit and how
it selects its output. `--emit staticlib` requests a static archive on a target that
admits it. Commands that execute the built program require executable output.
`hirsel sdk swift` builds its own static archives and refuses an explicit `--emit`.
Request validation checks the command and target before installation lookup, front work
or output creation (EMB-8).

**What a static library holds.** A static library contains:

- the program's objects;
- the runtime archive of the target's **embed slot** (EMB-3);
- its manifest (EMB-5) as read-only data behind `hirsel_embed_v3_manifest`;
- the members of the foreign archives the program reaches.

They are packed into one archive, with one member per object, in the order the link would
take them. The archive has no `main` and no process entry. Every global symbol it defines
is an embed ABI export (EMB-4), the library's anchor (below), or a name carrying the build
prefix below. The archive is not linked: there is no final link, and the link kit's only
role for an archive is the import audit below.

**ELF initialization and finalization.** The host linker may retain lifecycle sections
from the toolchain's embed runtime, for work such as CPU detection and random-state
cleanup. They run under the host loader's ordinary rules, obey the host-process boundaries
in EMB-3, and do not enter the Hirsel program or grant authority. [FFI-3](foreign.md#ffi-3-archives-are-admitted-by-their-pin-before-linking)
still refuses these sections in package-supplied foreign archive members before packing;
it does not govern the toolchain runtime or the output archive.

**Symbol hygiene.** A host process may link other Rust or C code. So every global symbol
that a member defines, other than an EMB-4 export or the anchor, is renamed in every member
that defines or references it. The new name is `_hirsel_<b>_<name>` (Mach-O) or
`hirsel_<b>_<name>` (ELF), where `<b>` is the first 16 hexadecimal digits of the build key.
A symbol that no member defines keeps its name: it is an import from the C library or a
framework. References and definitions use the same renamed symbol.

**The anchor.** Each library defines one product symbol, `hirsel_embed_v3_anchor_<b>`, a
one-byte constant. It is defined in the same archive member as every `hirsel_embed_v3_*`
export, and nothing else is defined in that member. `hirsel_product.h`
<!-- doc-ref: planned --> declares `extern const uint8_t hirsel_embed_v3_anchor_<b>;` and
an inline helper `hirsel_embed_v3_require_anchor_<b>()` that reads it through a `volatile`
pointer (`*(const volatile uint8_t *)&hirsel_embed_v3_anchor_<b>`). Every generated
consumer calls that helper on its start path: the Swift `EmbeddedPlace` in EMB-5, or a C host
using `hirsel_product.h` <!-- doc-ref: planned -->. Because the read is `volatile`,
compiler optimization (`-O`, whole-module optimization and LTO) cannot dead-strip the
reference.

The reference forces a lazy archive link to extract that member. Two Hirsel libraries
linked into one host therefore both extract a member defining the same `hirsel_embed_v3_*`
names. The host's link then fails with a duplicate symbol, in either archive order, even
under optimization and even when the two programs have equal binding projections. Without
the observable anchor reference, the linker could resolve the common names from the first
archive alone, extract nothing from the second, and let the second program's bindings start
the first program. Internal symbols never collide, because they carry the build prefix.

**The archiver.** An archive is written by the installation's own `bin/llvm-ar` with
`rcsD`: deterministic, with zero timestamps, owners and modes. It uses the target's format:
`--format=darwin` <!-- doc-ref: external --> for Mach-O targets and
`--format=gnu` <!-- doc-ref: external --> for ELF targets, as the foreign recipe already
does ([foreign](foreign.md)). No host archiver is consulted, and `/usr/bin/libtool` is
never used.

The installation ships `bin/llvm-ar` and `bin/llvm-objcopy` beside `bin/ld.lld`. The
toolchain manifest records the SHA-256 of each, as it records `ld.lld`'s. So a changed
archiver changes the toolchain identity, and with it every key below.

**The import audit.** A static library is not linked, so a reference to a name that the
target's link kit does not export would only fail later, in the host's link. The driver
fails it first. Every symbol left undefined across the archive's members, after the
renaming, must be exported by one of the target's link-kit stubs (EMB-6). A name that no
stub exports refuses the build with `UnlistedImport(name, member)`, subject to two
exceptions for the toolchain's own runtime archive. The final Mach-O linker defines
`___dso_handle` for runtime destructors. Their `___cxa_atexit` reference still requires
a link-kit export. A weak undefined
symbol whose only referrers are members of the toolchain's own runtime archive may
remain undefined. If no library defines it at link time, ELF and Mach-O resolve it to
null. Rust std's optional probes check for null before they call. A reference from
any program or foreign member must resolve even if that reference is weak.

**Product identity.** A cached executable cannot answer an archive request, and
a cached archive cannot answer an executable request. The archive is identified
by its inputs and selected output kind.

**The native target and kind table.** Which native kinds a target builds is one exhaustive table in the
layout crate (`Target::admits(self, OutputKind) -> Result<(), Refusal>`), consulted at
request validation (EMB-8):

| Target | `Executable` | `StaticLibrary` | `Module` |
|---|---|---|---|
| `x86_64-unknown-linux-gnu` | yes | yes | yes |
| `aarch64-unknown-linux-gnu` | yes | yes | yes |
| `aarch64-apple-darwin` | yes | yes | yes |
| `aarch64-apple-ios` | refused: an iOS app is an Xcode-signed bundle, which Hirsel does not produce | yes | prelinked images only (PACK-5) |
| `aarch64-apple-ios-sim` | refused, as above | yes | prelinked images only (PACK-5) |

| Freestanding target | Output kind | Commands |
|---|---|---|
| `wasm32-unknown-unknown` | `wasm` | `build`, `sdk ts` |

The x86-64 Linux and Apple Silicon macOS toolchains both supply the freestanding
WebAssembly target kit.

## EMB-2: Apple target records

The [Apple target records](../../tools/native-toolchain/apple-targets.json)
own the platform and CPU selection. The `apple_deployment_floor` setting selects the minimum
OS for each variant. Toolchain metadata and generated SDKs derive their platform from that
record.

| Field | `macos` | `ios` | `ios-simulator` |
|---|---|---|---|
| `triple` (Hirsel, the only accepted spelling) | `aarch64-apple-darwin` | `aarch64-apple-ios` | `aarch64-apple-ios-sim` |
| `macho_platform` ([Mach-O `LC_BUILD_VERSION`](https://github.com/llvm/llvm-project/blob/main/llvm/include/llvm/BinaryFormat/MachO.h)) | 1 (`PLATFORM_MACOS`) | 2 (`PLATFORM_IOS`) | 7 (`PLATFORM_IOSSIMULATOR`) |
| `platform_version_name` (linker) | `macos` | `ios` | `ios-simulator` |
| `llvm_os` | `macos` | `ios` | `ios` with environment `simulator` |
| `deployment_env` | `MACOSX_DEPLOYMENT_TARGET` | `IPHONEOS_DEPLOYMENT_TARGET` | `IPHONEOS_DEPLOYMENT_TARGET` |
| `swiftpm_platform` | `macOS` | `iOS` | `iOS` |
| `xcframework_slice` | `macos-arm64` | `ios-arm64` | `ios-arm64-simulator` |

The declared floor chooses the CPU and features, the compiler triple and linker
platform, the Mach-O minimum OS, and the platform metadata in the generated Swift
package. [FFI-3](foreign.md#ffi-3-archives-are-admitted-by-their-pin-before-linking)
owns matching foreign object admission. `Dir` confinement at the supported floor
uses the kernel's `O_RESOLVE_BENEATH` check.

## EMB-3: Embedded launch

An **embedded launch** runs a runner program inside a host process that the program does not
own. It makes concrete the [launch](launch.md) rule "an embedded runtime receives its launch
identity from its embedder before entry".

**The embed slot.** Each supported target supplies an embed runtime archive.
The runtime runs within the host process and observes these boundaries:

- It uses the host's allocator (the C library's `malloc`), never its own global allocator.
- It installs one process-wide signal action, for `SIGSEGV` (and `SIGBUS` on Darwin), and
  nothing else process-wide ("Faults and signal stacks" below). A process that makes a
  loader takes the same action for `SIGILL`, `SIGTRAP`, `SIGBUS` and `SIGFPE` as well
  ([PACK-9](packing.md#pack-9-frame-information-and-the-pc-table)), under the same rules;
  a breakpoint trap that reaches the default action is raised again, so the process ends
  with `SIGTRAP`.
- Startup refusals, run stops, Place failures and host-requested or spontaneous teardown
  finish the runtime generation and report through EMB-4.
- Socket and pipe writes leave the host's `SIGPIPE` disposition and host threads' signal
  masks intact. A write to a closed child pipe returns `Reset`
  ([EXEC-5](exec.md#exec-5-wait-and-signal)).
- It reads no environment variable, argument vector or inherited descriptor — neither for
  grants (`Dir`, `Secret` or any other capability), nor for ISA detection, nor during
  startup.
- Its Rust code is built with `panic = "abort"`, so no unwind ever crosses the C boundary.

The generation starts its Unit pool before entering the program. A startup refusal releases
any workers and pollers already created. On stop, the runtime drains admitted host calls,
joins its workers and helpers, and releases their pollers and cached stack mappings before
a subsequent generation starts. An issued foreign `waits` call still has to return.

**Exec in an embedded launch.** On Linux and macOS an embedded launch may hold `Exec` grants
([exec](exec.md)); on iOS EMB-7 refuses them. A standalone Linux run supervises its children in its
own process (EXEC-6, EXEC-7), and to do so it changes that process's state: it becomes a child
subreaper, makes itself non-dumpable, resets an ignored `SIGCHLD`, and kills and reaps
unregistered children its scans find. None of that is admissible in a process the program
does not own. So an embedded launch runs the same Supervisor in a **helper process**, one per
launch, and talks to it over a socket. The host's process state is never changed. There is
one Supervisor implementation; no in-process embedded variant exists.

- **The helper image.** The helper is `hirsel-exec-helper`, an executable the toolchain
  builds from the same sources and release as the runtime archive and ships beside it. It
  carries no set-ID bit, file capability or entitlement of its own.
  A desktop toolchain installs it at `runtime/<target>/<content-hash>/hirsel-exec-helper`
  and records its prefix-relative path by target in `hirsel-core-toolchain.json`'s
  `exec_helpers` map. `hirsel env --json --target TARGET` resolves that target's
  installed path as `exec_helper`.
  Its `main` runs the Supervisor and nothing else; it never runs the host's code, so no
  initializer, lock or startup work of the host's runs in it. A static library has no
  location of its own, so the host names the image: `exec_helper` in `hirsel_embed_config`
  is the helper's absolute path. It is read only when the grant text holds an `Exec` grant.
  On macOS a sandboxed application embeds the helper as nested code, signed with the App
  Sandbox `inherit` entitlement, so it runs inside the host's sandbox.
- **Start.** When the grant text holds an `Exec` grant, `start` loads each grant's policy
  file and pins its images (EXEC-4). It then starts the helper with `posix_spawn`, before the
  place worker exists:
  - the argument vector is the image path alone, and the environment is empty;
  - descriptors 0, 1 and 2 are `/dev/null`, and descriptor 3 is one end of a close-on-exec
    `AF_UNIX` stream socket pair whose other end the runtime keeps. On macOS
    `POSIX_SPAWN_CLOEXEC_DEFAULT` closes every other descriptor at spawn. On Linux the
    helper's `main` closes every descriptor from 4 up with `close_range` before it does
    anything else, and exits with status 2 if it cannot, or if descriptor 3 is not a
    Unix-domain stream socket;
  - every signal is at its default action, the signal mask is empty, and the helper leads
    its own process group, so job-control signals sent to the host's group never reach it.
- **The startup verdict.** The helper starts the Supervisor, which runs EXEC-7's startup
  checks, and answers `READY` with its identity: the release version and a digest of the
  protocol's sources. `start` waits for the answer for at most `start_timeout_ms`. Each of
  the following is a start refusal (`HIRSEL_REFUSED`), with this reason in the startup diagnostic buffer, and the
  helper has been killed if need be and reaped before `start` returns:

  | Case | Reason |
  |---|---|
  | an `Exec` grant and an empty `exec_helper` | `ExecHelper(not supplied)` |
  | `exec_helper` is not an absolute path | `ExecHelper(not an absolute path: P)` |
  | no file at the path | `ExecHelper(missing: P)` |
  | the image may not be executed | `ExecHelper(denied: P)` |
  | an identity other than the runtime's own | `ExecHelper(version: got X, want Y)` |
  | no answer within `start_timeout_ms` | `ExecHelper(no answer)` |
  | the helper ends before it answers | `ExecHelper(ended during startup)` |
  | the Supervisor's startup refusal, such as EXEC-7's | its text, e.g. `Exec requires an unprivileged run` |

- **The protocol.** A frame is a little-endian `u32` length, a tag byte and its fields; a
  string or byte field is a little-endian `u32` length and its bytes. Descriptors travel as
  `SCM_RIGHTS` on the `sendmsg` that carries the frame's first byte, and both ends receive
  them close-on-exec. Neither end's sends raise `SIGPIPE` (`MSG_NOSIGNAL` on Linux,
  `SO_NOSIGPIPE` on Darwin).

  | From | Tag | Fields | Descriptors |
  |---|---|---|---|
  | runtime | `SPAWN` | child id, piped streams, image pin, verified image path, argv, envp | the working directory |
  | runtime | `SIGNAL` | child id, `SIGINT`, `SIGTERM` or `SIGKILL` | |
  | runtime | `RELEASE` | child id | |
  | helper | `READY` | the helper's identity | |
  | helper | `REFUSED` | the refusal's text | |
  | helper | `SPAWNED` / `SPAWN_FAILED` | child id; the errno on failure | the child's pipe ends |
  | helper | `SIGNAL_RESULT` | child id, zero on success or the syscall errno | |
  | helper | `EXITED` / `WAIT_FAILED` | child id; exit code or signal, or the errno | |

  The helper checks the pin again before each spawn (EXEC-4), so a child starts exactly as a
  standalone run's would (EXEC-3).
- **Children.** Every child is the helper's child, never the host's. A piped stream's end
  reaches the runtime by `SCM_RIGHTS`; a stream that is not piped is the helper's
  `/dev/null`, since an embedded launch has no standard streams of its own. A wait parks
  until the single `EXITED` arrives. The helper retains the launch and acknowledges each
  `SIGNAL` with its group syscall outcome. Drop wakes the transport owner to send
  `RELEASE`. The helper releases the group and reaps the leader under EXEC-6.
- **The launch's end.** When the launch's grants close, at `stop` or at a spontaneous end,
  the runtime shuts down its end of the socket. The helper answers with EXEC-6's orderly
  end: it kills and reaps every child, then exits. The runtime reaps the helper before
  `stop` returns: on Linux through a pidfd opened at spawn, so it can never reap a host
  child that reused the helper's pid, and on Darwin with `waitpid` on its pid. A host that
  reaps every child itself, or ignores `SIGCHLD`, may take that status first; the helper is
  gone either way. The helper's exit raises one `SIGCHLD` in the host; that signal is the
  only trace of the helper in the host's process state.
- **Helper death.** If the helper ends unexpectedly, its socket closes. The launch ends with
  the run stop `ExecSupervisor` (`HIRSEL_END_RUN_STOP`), every pending wait returns, and the
  host goes on. On Linux every direct child dies with the helper, by the parent-death signal
  that EXEC-6 arms against the helper's supervisor thread; deeper descendants may keep
  running, as EXEC-6 says of a killed run. On macOS a child has no parent-death signal, so a
  child of a killed helper keeps running until it exits by itself. If the host process dies,
  the helper's socket closes, and the helper performs the orderly end above.
- **Host state.** The runtime never makes the host a child subreaper. It never changes the
  host's dumpable setting, its `SIGCHLD` action or any host thread's signal mask, and it
  never waits for, signals or reaps any process but the helper. A child the host started
  stays the host's to wait for.
- **No build binding.** An embedded `Exec` grant has no build-binding digest (EMB-4 seals no
  launch policy). The grant text `Exec=FILE NAME[,NAME]` and the policy file it names, by an
  absolute path read at `start`, are the authority.
- **What the helper cannot prevent.** A host that forks without exec while a launch runs
  gives the fork a copy of the runtime's socket end, since close-on-exec acts only at exec.
  The helper then sees no close until that fork has also exited or exec'd.

Laws (Linux; the C host links with `-Wl,--wrap=exit,--wrap=_exit`, and a constructor of the
host holds an exclusive file lock for the whole run, so a helper that ran the host's
initializers would never answer):

- a send to the stdin of an exited child under `SIGPIPE = SIG_DFL` returns an error, and the
  host process goes on;
- across a launch that spawns, waits for and releases children, the host's subreaper flag,
  dumpable flag and `SIGCHLD` action are unchanged, a child the host started is neither
  reaped nor signalled, and after `stop` that child is the host's only child and the host
  reaps it;
- `SIGKILL` of the helper kills its running child, ends the launch with `ExecSupervisor`,
  and leaves the host with no child;
- a missing helper refuses `start` with `ExecHelper(missing: P)`, and a helper answering
  another identity refuses it with `ExecHelper(version: ...)`.

**What still ends the host process.** Four cases end the process. Each is stated here with
the reason it cannot be contained, and no other Hirsel outcome may end the host:

1. A Rust panic in the runtime. This is a runtime defect. With `panic = "abort"` and no
   unwinding allowed across the C boundary, there is no frame to recover in.
2. A refused allocation of the runtime's own Rust bookkeeping memory. Rust's
   allocation-failure handler cannot return, and nothing may unwind. Program payload memory
   and stack mappings are allocated fallibly instead, and their refusal is `OutOfBytes` or
   the contained run stop `HostMemory` (below).
3. A crash, abort, stack overflow or refused stack growth in audited native foreign code.
   This is termination by the host
   ([FFI-1](foreign.md#ffi-1-hirsel-trusts-audited-native-code-and-does-not-contain-it)).
   Synchronous foreign thunks may run on a guarded stack (`Stack::call`,
   [FFI-7](foreign.md#ffi-7-host-stack-and-waits)), which the runtime marks as
   **non-recoverable native execution** at the fault boundary. A guard hit or refused
   growth on that stack is never abandoned or recovered; it is forwarded to the host's
   previous fault action. Containing native code would need a process boundary, which iOS
   does not offer.
4. A fault on a host thread, or anywhere outside a guarded Hirsel stack. It is passed to the
   host's previous action, and that action decides.

**Faults and signal stacks.** The runtime installs its fault action once per
process. For an unrelated fault it preserves the host's preceding action,
including its mask, reset behavior and signature, as defined by
[POSIX `sigaction`](https://pubs.opengroup.org/onlinepubs/9799919799/functions/sigaction.html).
A synchronous hardware fault whose preceding action is `SIG_IGN` takes the
default action. POSIX leaves that combination undefined.

The action remains installed after teardown so later handlers can still chain
through it. A subsequent `start` refuses with `FaultHandlerReplaced` if the host
replaced the action. A host that installs a handler after Hirsel must chain to
the action it replaces. Concurrent replacement during the first installation
leaves the order undefined. Only runtime workers use runtime alternate signal
stacks. ABI calls leave host threads' signal stacks unchanged. The runtime
installs no Mach exception port.

**Run stops end the runtime, not the process.** In the embed slot, every
[FAIL-15](failure.md#fail-15-run-stops) run stop ends the **runtime generation** (EMB-4).
Generated code, the runtime and the providers raise a stop the same way as standalone. What
differs is how it ends:

1. **The first stop wins.** The worker that raises a stop records the stop's name as the
   generation's end, unless an end is already recorded.
2. **Its task is abandoned.** It abandons the task it was running, without unwinding,
   cleanup, finalizers or `defer`, as FAIL-15 requires. It does so at a point where that
   task holds no lock (next item).
3. **Workers leave.** It returns to its worker's scheduler, which runs no further task of
   this generation. Every other worker observes the recorded end at its next scheduling
   point (a task switch, a park or a provider completion) — and in pure Hirsel code with no
   `bound steps`, through the embed slot's cooperative step check below — and leaves the
   same way. Pure Hirsel code without a step bound checks for termination every
   `embed_stop_poll_steps` steps. The check does not create a scheduling event or
   a slice end ([MEM-30](budgets.md#mem-30-step-bounds)).
   A provider call blocked in the host finishes, and its result is discarded. Every provider
   wait is bounded by its deadline or by the runtime's cancellation of host waits at a
   generation end, as at a standalone run's end (and `SecTrust` runs on an independently
   owned job, EMB-7, so teardown never blocks on it). Audited native foreign code is the
   one liveness boundary: an issued foreign `waits` call or an unbounded synchronous
   foreign call runs audited native code (FFI-1, FFI-7), Hirsel cannot preempt it, and
   teardown and `stop` wait until it returns.
4. **Teardown.** Once every worker has left Hirsel code **and** every already-admitted host
   ABI call of this generation has finished its last access (the admission barrier in
   EMB-4), the runtime releases every host resource the generation holds. These are its
   stacks (every stack of the ended generation is unmapped whole with `munmap`, never
   retained in a process-static stock), descriptors, handle tables, store and memory, as
   for a stopped run ([foreign](foreign.md#ffi-6-handles): "freed when the run ends, an
   embedded run's included"). This teardown is the runtime's, not Hirsel cleanup.
5. **The host is told.** Session waiters wake. The host can read
   `HIRSEL_END_RUN_STOP` and the stop's name from the terminal record (EMB-4).
   The runtime also makes this record available to a host with no sessions through `stop`.

Each task uses the build's catchable user-stack allowance under
[FAIL-17](failure.md#fail-17-stack-exhaustion). A hard guard fault on a recoverable
Hirsel stack ends the runtime with `Stack`. A growth or mapping refusal ends it with `HostMemory`.
The failed stack is retired and fully released when the generation ends. An unrelated
fault or a fault during non-recoverable foreign execution follows the host action.
The runtime keeps growth faults out of lock-held or native allocator frames so a
recoverable fault can end the generation without abandoning a lock.

**What runs.** The embedded program is a runner program: it declares
`runner = { major = 1 }`. It is launched as one place with
`PlaceConfig.listen = Local(dialing)` (RUNNER-SPEC §14.11), so it binds no socket. The
runtime keeps the Place's `Dialer` and dials one connection per EMB-4 session. The place's
reservation counts each session's dial room, as `local`'s does (§14.11 "Transport").

**Launch inputs.** The host supplies the inputs below in `hirsel_embed_config` (EMB-4). The
target is not among them.

| Input | Meaning |
|---|---|
| `digest` | 32 bytes, or empty. The generated bindings pass the SHA-256 of the static library that the toolchain wrote (EMB-5). It is diagnostic only, as for every launch: the release identity is `revision`, `n_place` and the exports, never the digest. An empty digest is `Unavailable("embedded, not supplied")`. The runtime never hashes `current_exe` or the host's image. |
| `n_place` | The place size, as for every launch. Registration runs under it at `start`: a place that does not fit refuses `start` with `PlaceCapacity(Room)`, with [launch](launch.md#describe-launch)'s registration semantics. |
| `grants` | The grant text, in the grammar `hirsel run` takes, subject to the embedded grant-source restrictions below (no environment, working directory or inherited descriptor for any grant). EMB-7 and EMB-8 define build and start refusals for unsupported grants. A grant outside the program's declared wants is refused at `start`. |
| `dir_bases` | The bases of the launcher-resolved directory forms (below). |
| `exec_helper` | The absolute path of `hirsel-exec-helper`, or empty. Read only when the grant text holds an `Exec` grant ("Exec in an embedded launch" below). |
| `store_dir` | An absolute path to the Place's store directory. The host creates it, and it must persist across launches (on iOS, under Application Support, never under Caches). The runtime opens it once, as the launcher does. |
| `client_bytes` | The bound on the runtime's host-client storage (EMB-4 "Pipe accounting"). Must be at least the read/control progress floor, or `start` refuses with `ClientBytesTooSmall`. |
| `start_timeout_ms` | Positive millisecond bound on `start` reaching Ready (`0` is `HIRSEL_ABI_MISMATCH`). If registration does not reach Ready before expiry, `start` signals generation end (interrupting provider waits and pure Hirsel loops via the embed step check), joins workers, releases resources and refuses with `PlaceTimedOut` (subject only to the native foreign-code liveness boundary above). |

The target is the immutable record of the library's compilation target. The
runtime passes it to the launch internally, and `Welcome.target` reports it. It is never an
embedder value, so a binding cannot claim a target its library was not built for
([launch](launch.md) is amended to match).

The runtime copies every input before `start` returns. Later changes to the host's memory
cannot change the launch.

**Directory grants.** An embedded launch resolves every `Dir` grant before entry. Each
resolved root is a directory opened with `O_DIRECTORY` and pinned as a descriptor before the
place serves its first session. Every program access is relative to that descriptor, as for
any `Dir` grant. The grant sources resolve as follows:

- **An absolute path.** `Dir=` grants write access and `ReadOnlyDir=` grants read
  access. Both use the rules in [launch](launch.md#launcher-resolved-directories).
- **A launcher-resolved form** (`xdg-config:<app>`, `xdg-cache:<app>`, `xdg-data:<app>`,
  `xdg-state:<app>`). It resolves against `dir_bases`, never an environment variable.
  `dir_bases` is UTF-8 text of lines `config=<abs>`, `cache=<abs>`, `data=<abs>` and
  `state=<abs>`, each at most once, each path absolute. A form's directory is
  `<base>/<app>`, with launch.md's name, symlink and creation rules. A form whose base is
  not given refuses `start` with `DirBase(form)`.
- **A relative path, an `env:` source or a descriptor source.** Each refuses `start` with
  `DirSource(grant)`. An embedded runtime has no working directory, environment or
  inherited descriptor to resolve them against.

Two more checks apply:

- **Store overlap.** `store_dir` must not equal, contain or lie inside a granted root.
  Overlap is derived from the directories actually opened and pinned (comparing the opened
  `store_dir` descriptor and each opened `Dir` root descriptor after symlink resolution by
  canonical `(st_dev, st_ino)` parent-chain walk to the filesystem root), never from raw
  input path spellings. If `store_dir` and a granted root resolve to the same directory or
  either lies on the ancestor chain of the other, `start` refuses with
  `StoreOverlapsDir(grant)`, so that a program cannot write its own store's files even
  through a symlink alias.
- **Unavailable directory.** A root that cannot be opened refuses `start` with
  `DirUnavailable(path, errno)`. On iOS this includes a data-protection class that is
  locked while the device is locked.

**Secret and other grant sources.** The no-environment, no-cwd and no-inherited-descriptor
rule applies to every grant form, not only `Dir`:

- A `Secret` grant ([TLS-5](tls.md#tls-5-secrets)) admits `file:<abs>` with an absolute
  path. An `env:<VAR>` source or a relative `file:` path refuses `start` with
  `SecretSource(grant)` before entry, without reading any environment variable.
- Any other grant form that names an environment variable, relative path or inherited
  descriptor refuses `start` before entry the same way.

The generated Swift `EmbeddedPlace.start` resolves the container's directories again at every
start, because an app's container path can change across launches and updates. It passes:

- `data`, `config` and `state` under Application Support;
- `cache` under Caches;
- the store under Application Support, in its own directory.

A program written for the CLI's `xdg-data:<app>` grant therefore runs unchanged, with its
data persistent and its cache disposable.

## EMB-4: The C embed ABI

A Frame Pipe carries complete binary messages between a host client kernel and the
Place's in-process WebSocket server. The host kernel owns Hello, Welcome, credit,
entry placement, calls, subscriptions, Rooms and ordered publication. It runs the
same protocol and capability checks as a remote client. The runtime owns grants,
the Place and RFC 6455 framing. The wire protocol is specified in CLIENT-SPEC.
`HIRSEL_EMBED_ABI` versions the host calling convention independently.

**The eight operations.** The following names have the prefix `hirsel_embed_v3_`.
The generated `hirsel_embed.h` declares their C types.

| Operation | Result and ownership |
|---|---|
| `manifest()` | Returns immutable bytes valid until the linked image unloads, including before startup and after stop. |
| `start(config, runtime, reason)` | Validates the sized config, ABI, fingerprint and input views. Starts the Place and waits for Ready. On success it returns a new runtime generation. On refusal it releases startup resources, zeros the handle and copies a UTF-8 diagnostic to the caller's buffer. |
| `dial(runtime, token, max_frame, session)` | Reserves pipe capacity and creates a generation-scoped session. `token` is the session's bearer token, empty for none: the Place's binding reads it as an upgrade's `Authorization: Bearer <token>` (RUNNER-SPEC "Upgrade credential"), and a session presents no credential any other way. A token over `HIRSEL_DIAL_TOKEN_MAX` (4089) bytes is TOO_LARGE and dials nothing. It returns the Place's configured frame payload limit. Admission to the server is asynchronous. A peer refusal has a terminal record containing the actual HTTP status. |
| `send(session, frame)` | Copies and masks one complete message before returning OK. AGAIN means the outbound slot is occupied. TOO_LARGE means the payload exceeded the limit. Neither consumes input. The caller may immediately reuse its input after OK. |
| `recv(session, buffer)` | Copies the entire head to caller-owned storage and consumes it. AGAIN means the pipe is empty. TOO_SMALL returns the required length and retains the head. ENDED copies a stable terminal record which remains readable until hangup or stop. |
| `wait(session, interests, after_seq, timeout_ms, seq, ready)` | Checks the sequence and level under the pipe lock, then parks. A sequence change, requested ready level, terminal state or timeout returns the current observation. |
| `hangup(session)` | Removes the handle from admission, discards queued data, wakes waiters, and releases the underlying connection. An already admitted receive either copies a whole frame before hangup or observes termination. |
| `stop(runtime, end)` | Returns the generation's terminal record, revokes admission, wakes waiters, joins runtime-owned work and releases the Place. A short output buffer reports its required size before stop commits. |

```c
#define HIRSEL_EMBED_ABI 3
hirsel_status hirsel_embed_v3_start(const hirsel_embed_config *, hirsel_runtime *, hirsel_buffer *reason);
hirsel_status hirsel_embed_v3_stop(hirsel_runtime, hirsel_buffer *end);
hirsel_status hirsel_embed_v3_dial(hirsel_runtime, hirsel_bytes token, uint64_t *max_frame,
                                   hirsel_session *out);
hirsel_status hirsel_embed_v3_hangup(hirsel_session);
hirsel_status hirsel_embed_v3_send(hirsel_session, hirsel_bytes frame);
hirsel_status hirsel_embed_v3_recv(hirsel_session, hirsel_buffer *frame);
hirsel_status hirsel_embed_v3_wait(hirsel_session, uint32_t interests, uint64_t after_seq,
                                   uint32_t timeout_ms, uint64_t *seq, uint32_t *ready);
hirsel_bytes hirsel_embed_v3_manifest(void);
```

A handle consists of a generation number and, for a session, a session number.
Zero denotes an absent handle. Numbers never repeat within their scope. A stale
handle returns STOPPED. One generation may run in a process. A competing start
returns ALREADY_RUNNING. The image-specific anchor makes two linked Places fail
the link in either order (EMB-1).

**Validating arguments.** A host supplies aligned writable outputs and readable,
disjoint input spans for the duration of each operation. An empty span may have a
null pointer. The runtime reads the leading 32-bit config size before accessing
any later field. An undersized struct, nonzero extension bytes, wrong ABI or
fingerprint, invalid view or zero startup timeout returns ABI_MISMATCH.
Startup copies the grant text and opens the resources described in EMB-3.

`hirsel_buffer` has a writable pointer, capacity and output length. Short buffers
receive the required length and no partial data. A refused start is a completed
startup attempt, including when its diagnostic required more space. Copied bytes
remain the caller's across suspension, hangup, stop and restart.

**Readiness.** The sequence starts at one. Pass zero for the first observation,
then pass the last returned sequence. OPEN reports a successful local handshake,
SEND a free outbound slot, RECV a staged head and END a terminal record. End wakes
all interests. The sequence advances on handshake acceptance, outbound completion,
new data and termination. A timeout uses a relative monotonic wait. Time spent
with the process unscheduled counts while the underlying monotonic clock advances.
System sleep follows the platform clock. On resumption the host rechecks the
returned levels. A parked wait holds a reference to the pipe and releases its
generation admission guard before blocking.

**Pipe accounting.** The host supplies the shared byte allowance in `client_bytes`.
Each dial reserves space for one maximum outbound message including masking, one
maximum inbound message, one transport chunk, bounded control and termination
storage, and the local inboxes. Startup refuses an allowance too small for one
pipe. Dial returns FULL when the remaining allowance cannot fund a new pipe.
The decoder pauses at a completed message, including within a fragmented or
coalesced transport read. Consumption resumes it at the next byte. Only one
application send can remain outstanding. Ping handling has separate bounded
control space. A full data slot cannot prevent termination. An admitted copy
owns its bytes until completion, and the account retains the inbox charge while
the runtime drains and releases the connection. A peer or protocol ending releases
the Place client automatically. The host calls hangup even after ENDED to release
its handle and stable End record. The dial reservation is reusable once hangup
and the outstanding inbox releases have both completed. Stop releases all handles.
When a write fails, send and wait with SEND interest return ENDED immediately.
Receive drains earlier data and then reports the precise terminal record.

**Terminal records.** The first two little-endian u32 words are the cause and
code. Remaining bytes are UTF-8 diagnostic text. Causes distinguish host stop,
host hangup, Place failure, run stop, dial refusal, peer close and protocol error.
A peer Close carries its RFC 6455 code, or 1005 when the code is absent.
Invalid UTF-8 in the reason gives 1007. End of stream without a Close carries
1006. Invalid framing, text and oversize input give 1002, 1003 and 1009
respectively. A decoder allocation failure gives 1011. A host-side masking
allocation failure reports HOST_MEMORY without consuming the outbound slot.
The host client maps a refused handshake to transport loss 1006 and preserves
the code from a peer Close. A Place Runner's own Closes reach the host as PEER:
1012 when the Runner retires the wire, as on a generation switch, and 1013
when it refuses work for overload: an exhausted pool, an underfunded bind or
a credit overrun. A Place failure ends every
session with PLACE_FAILED, code 0 and the failure's diagnostic as text.

**Durability and recovery.** A transact outcome released by the Place for a
committed operation implies the Store has made that commit and its predecessors
durable, including a committed domain Error. Reopening the same store after kill
recovers that durable prefix. An operation without an observed outcome may be
wholly present or wholly absent. A fresh client starts with fresh streams and
cannot infer the fate of lost work. Reconnecting a surviving kernel follows its
ordinary session recovery contract.

Suspension preserves process memory, including staged Frames and the client's
session state. Process death loses that memory. A transient write or sync error
can poison an open Store and end the Place. After all owners close, reopening
recovers the durable prefix. An unrecoverable store refuses startup with the Store
diagnostic. Graceful stop signals the Place's Process provider and joins its worker.
The writer finishes an issued group commit, closes the store and releases its lock
before stop returns.

## EMB-5: Swift bindings and the XCFramework

`hirsel sdk swift <program> --output DIR` builds the program as a
static library for every Apple target in the records (EMB-2). It generates Swift bindings
and assembles a Swift package. It takes the build options `hirsel sdk ts` takes.

**The manifest.** Every static-library build computes its program's manifest and embeds it
(returned by `hirsel_embed_v3_manifest`); `sdk swift` reads it from the libraries it built.
A static library cannot run a Describe launch on the build host, and an iOS one cannot run
there at all. So the build runs the Describe launch on the evaluator, with the library's
target's toolchain constants (PROG-6).

The embedded manifest is the ordinary sdk.md manifest, with two changes: `launch.target`
is the library's target, and `launch.digest` is empty. A library cannot contain its own
digest; the digest is the generated bindings' constant (EMB-3). Each entry keeps its
`revision`.

Evaluator and native Describe produce the same binding projection for the
same program, target and configuration.

**The binding projection** is its own format. It is the part of a manifest that a binding
depends on: everything except `launch` and each entry's `revision`. It is a compact UTF-8
JSON object with lexicographically sorted object keys and a final newline, as sdk.md writes
a manifest. Its fields are:

- `version`: the integer `2`;
- `tables`: as in the manifest;
- `entries`: as in the manifest, each without `revision`, including Event payload schemas;
- `hooks`, when present: the manifest’s hook descriptors.

Its bytes are hashed with SHA-256 for `manifest_fp`. The runtime computes the projection
from its embedded manifest with the same function, so the projection excludes the launch digest, `n_place` and entry revisions.

`sdk swift` requires the binding projections of all its libraries to be byte-identical. If
a program registers different entries or codecs on different Apple targets, it refuses with
`TargetDependentEntries(target_a, target_b)` and writes nothing.

**What it writes.**

```text
DIR/
  Package.swift                      swift-tools-version 6.0; platforms from EMB-2
  projection.json                    the binding projection; its SHA-256 is manifest_fp
  manifests/<slice>.json             each slice's ordinary sdk.md manifest, as sdk json writes it
  Sources/<Name>/Place.swift         typed descriptors, codecs and Place configuration
  Sources/<Name>/Entries.swift       manifest fingerprint and per-slice image identity
  Sources/<Name>/EmbeddedPlace.swift lifecycle and session creation
  Sources/<Name>/LocalTransport.swift complete-message transport over EMB-4
  <Name>Core.xcframework/
    Info.plist
    macos-arm64/lib<name>.a
    macos-arm64/Headers/hirsel_embed.h, hirsel_product.h, module.modulemap
    ios-arm64/lib<name>.a
    ios-arm64/Headers/...
    ios-arm64-simulator/lib<name>.a
    ios-arm64-simulator/Headers/...
```

`<slice>` is the record's `xcframework_slice`. `<Name>` is the program's package name in
UpperCamelCase. `hirsel_product.h` declares the library's anchor and its inline
`volatile`-read helper `hirsel_embed_v3_require_anchor_<b>()` (EMB-1), which `EmbeddedPlace`
calls on start.

The driver assembles the XCFramework, not `xcodebuild`. It is a directory of the three
archives, their headers and module maps, and an XML property list. For each library the
list names:

- `LibraryIdentifier`, `LibraryPath` and `HeadersPath`;
- `SupportedArchitectures` (`arm64`);
- `SupportedPlatform`;
- for the simulator, `SupportedPlatformVariant` = `simulator`.

Keys are sorted and there are no timestamps, so the XCFramework is a pure function of its
inputs. The simulator slice is arm64 only; an x86_64 simulator is not a target.
`Package.swift` declares a binary target for the XCFramework and a source target for the
Swift files. Its `platforms` use the EMB-2 deployment floors.

**The Swift surface.** The generated package depends on the adjacent source-only
`hirsel-client-<hash>` package. Embedded and remote Places with identical kernel
sources resolve to the same Swift types and client implementation.
`EmbeddedPlace.start(grants:nPlace:settings:)` selects the compiled target's
digest and allowance, resolves its container directories, and passes the generated
fingerprint to the ABI. The Swift settings for pipe bytes and startup timeout are
listed in the [operator reference](../operator-settings.md#host-embed-client-bytes).

`place.session(credential:)` creates the shared session actor with local
transport. Submitting Open requests capabilities and waits for the handshake.
If the Place refuses Hello with `SubjectTooLong(limit, actual)`, Open and subsequent
pulls throw the same typed handshake refusal. The session retains both byte counts
through the transport Close. A refused Hello produces no session-end publication.
Generated descriptors encode arguments and decode results, including nested
options, domain errors, exact Event payloads and Room state and messages. The host
uses the same `submit`, `next`, `release` and `close` operations with either
transport. A bounded pull publishes a whole unit or returns its required budget.
An intent's Fate and changes in the same batch become visible together.
Detachment and cancellation are client operations. The C runtime holds no Swift
continuation or callback context. Cancelling a task parked in a local transport
receive resumes it at once with `CancellationError`; the connection stays open and
an arriving frame stays staged for the next receive. One reader drives the pipe for
all parked receives and holds no reference to the transport, so releasing the
transport hangs up and ends it. Releasing an `EmbeddedPlace` stops its generation
unless an earlier stop succeeded; a failing stop there is a precondition failure.

**Where it lives.** The header, the generator, the XCFramework assembly and the
`Package.swift` generation live in the Hirsel repository, in the driver beside
`hirsel sdk ts`. Each is a function of facts Hirsel owns: the manifest, the ABI version and
the target records. The application, its Xcode project, signing, entitlements and the device
run live in the host repository (`gillesmag/hirsel-ios`).

## EMB-6: Link-kit rows for iOS

The link kit (`tools/native-toolchain/README.md`, "Link kit") supplies a TextAPI TBD v4 stub set per
iOS variant, generated from Hirsel-authored symbol lists, as the macOS rows are. Nothing is
copied from an Apple SDK, and no Apple file is shipped.

- **Lists.** The two iOS variants use the same symbol allowlist. The libSystem stub
  includes the audited foreign base and the additional imports used by the runtime.
  EMB-7 defines which providers and Security and CoreFoundation imports the allowlist supports.
- **Stubs.** The stubs are `libSystem.tbd`, with install name `/usr/lib/libSystem.B.dylib`,
  and `CoreFoundation.tbd` and `Security.tbd`, with their framework install names. Each has
  `targets` `arm64-ios` (device) or `arm64-ios-simulator` (simulator).

  As on macOS, every stub is linked. The generated `module.modulemap` links the
  `CoreFoundation` and `Security` frameworks for every program, so the host app needs no
  per-program framework list. Both frameworks ship on every iOS device.
- The kit's manifest row for each variant records its floor from EMB-2. The kit digest
  enters every iOS build key, as it does for other targets.
- The import audit (EMB-1) checks a static library's undefined symbols against these stubs.

[EMB-9](#emb-9-qualification) links the complete iOS symbol allowlist against
the device and simulator SDKs.

## EMB-7: Capabilities on iOS

Every capability either has an iOS provider or is refused at the earliest point that can
tell. Two points exist:

- **At build, by reach** (PROG-6, `target.unsupported(why)`). This applies where the
  capability's operations are their own provider functions, so only a program that calls
  them reaches them: `Exec` and the Unix-domain operations. Their iOS arms call
  `target.unsupported`.
- **At embedded start, by grant**, for every refused capability. `start` refuses
  (`HIRSEL_REFUSED`) a grant text with an `Exec` grant or a `Unix` rule. A program that
  never reaches the operation can still be handed such a grant. The refusal says so before
  any work, rather than leaving an unusable grant in place.

A refusal by reach fits only an operation that is its own provider function. A capability
chosen by a run-time value, such as `Trust` (`System | Roots(b)`), is retained by every
program that uses the shared operation, so it cannot be refused by reach. On iOS every such
capability is provided.

Inherited listeners are not a refusal. The standalone entry takes them
(`crates/hirsel-rt-host/src/entry.rs`), and the embedded launch never runs that entry. So an
embedded program sees exactly what a standalone program started without activation sees.

| Capability | iOS | Rule amended |
|---|---|---|
| `Exec` (spawn, wait, signal) | refused at build by reach and at start by grant: "iOS apps cannot create processes". An iOS app has no `posix_spawn` or `fork` that App Review admits. | [exec](exec.md) |
| Inherited listeners (`LISTEN_FDS`, socket activation, raw TCP adoption) | none inherited: the embedded launch takes no descriptor (EMB-3), as a standalone run without activation | [launch](launch.md) |
| Unix-domain sockets (NET-12 to NET-14) | refused at build by reach and at start by grant: "Unix socket naming needs `pthread_fchdir_np`, which iOS does not offer". The macOS provider's directory-relative naming has no public iOS equivalent. | [net](net.md#unix-domain-sockets) |
| NET-18 public-only connect | provided. Before every public-only connect, the provider takes a fresh `getifaddrs` snapshot (after the connect is requested and before it is issued) and classifies the destination against it. There is no change source on iOS, so there is no cached table. | [net](net.md#net-18-public-only-connects) |
| `Dir` grants | provided by the macOS kernel path (EMB-2), with the embedded grant sources of EMB-3 | [launch](launch.md#launcher-resolved-directories) |
| `Trust.System` | provided by Apple's platform verifier (below). `Trust.Roots(pem)` is provided as on every target. | [tls](tls.md) |
| Launch digest | the embedder's value (EMB-3), else `Unavailable`. Never `_NSGetExecutablePath` or `proc_pidinfo`. | [launch](launch.md) |
| DNS resolution | provided, as in an embedding macOS app. An app has no launcher, so the embedded runtime resolves an authorized hostname in-process with `getaddrinfo`. | [net](net.md#net-11-name-resolution) |
| TCP connect and listen, UDP, clocks, files under granted directories, the store | provided, by the Darwin providers. They use only public BSD and Mach interfaces. The device gate qualifies each. | none |

**`Trust.System` on iOS.** iOS gives an app no readable system root store; its public route
to the system roots is [Apple SecTrust](https://developer.apple.com/documentation/security/sectrustevaluatewitherror(_:_:)). `Roots(b)` trusts exactly `b`.

The TLS-1 checks before issue run in this order: socket origin, name, ALPN, `Roots` bundle,
then the TLS-3 rule cover. The cover check includes the rule's trust kind and, for `Roots`,
the exact digest. A `System` handshake under a `Roots=` rule is `Denied` before any provider
call, as on every target.

The handshake's signature checks (CertificateVerify) stay the TLS provider's. So does
everything else in the provider. For a `System` handshake, the provider decides the chain in
two steps.

1. **Its own leaf checks, in this order.**
   - A leaf it cannot parse is `Tls(Certificate(Invalid))`.
   - A leaf not valid for the TLS-1 verified `name` is `Tls(Certificate(NameMismatch))`.
     For an IP literal, the name is matched against IP subject alternative names.
   - A leaf outside its validity at the provider's wall clock is
     `Tls(Certificate(Expired))` or `Tls(Certificate(NotYetValid))`.

   These run before SecTrust, so the three variants that TLS-1 distinguishes never depend
   on which single error Apple's evaluator chooses to report.
2. **Apple's chain decision.** The provider evaluates the chain with SecTrust:
   - It builds a `SecCertificate` for each certificate the peer sent, leaf first, and a
     `SecTrust` over them with `SecPolicyCreateSSL(true, name)`.
   - It sets the verification date to the provider's wall clock
     (`SecTrustSetVerifyDate`).
   - It forbids network fetches (`SecTrustSetNetworkFetchAllowed(false)`).
   - It calls `SecTrustEvaluateWithError`. The chain is accepted if and only if that
     returns true.

   **Fail closed.** If creating the policy, the trust object or a certificate fails, or
   setting the date or the fetch policy returns an error, the handshake fails with
   `Tls(Certificate(Invalid))`, with Apple's status in the diagnostic. It is never
   evaluated with a default date or fetch policy.

   A false result maps by the error's code. The names are the Security framework's
   `errSec*` constants:

   | Code | Result |
   |---|---|
   | `errSecCreateChainFailed`, `errSecNotTrusted` | `Tls(Certificate(UnknownIssuer))` |
   | `errSecHostNameMismatch` | `Tls(Certificate(NameMismatch))` (unreachable after step 1; kept for totality) |
   | `errSecCertificateExpired` | `Tls(Certificate(Expired))` (an intermediate's validity) |
   | `errSecCertificateNotValidYet` | `Tls(Certificate(NotYetValid))` |
   | every other code, revocation and policy codes included | `Tls(Certificate(Invalid))` |

   Every failure carries Apple's code in its diagnostic.

**Blocking, deadlines and cancellation.** `SecTrustEvaluateWithError` blocks. It runs on a
helper thread as an independently heap-owned evaluation job that copies the peer
certificate DER chain, the verified hostname and the verification timestamp before launch,
borrowing zero generation memory, zero `TlsRequest` buffers, zero socket descriptor and
zero rustls session state. The evaluation job runs separately from pipe I/O and ABI callers. The handshake's `until` and cancellation apply while it runs:

- A passed deadline gives `TimedOut`, and a cancellation gives `Aborted`. Both close the
  socket and free the TLS session immediately inside the abort callback, matching
  [TLS-4](tls.md#tls-4-provider-calls) with no double close.
- Generation teardown and `stop` do not block waiting for an outstanding
  `SecTrustEvaluateWithError`, keeping teardown bounded (EMB-3).
- When an aborted or orphaned evaluation eventually returns (including after `stop` and a
  subsequent `start`), it sees its cancellation token is set and drops its own `CF*`
  objects and result without touching generation memory, invoking any callback or closing
  any socket.

A recorded handshake replays its recorded result, whichever verifier produced it.

**What `System` means on iOS.** The evaluator consults the device's current trust settings
at each handshake. There is no root set loaded once per run. User-installed and
MDM-installed roots that the device trusts are trusted, which is what `System` means: the
host's root store.

Hirsel itself checks no revocation, and network fetch is off. But the iOS evaluator still
applies its own local trust policy. That policy may include revocation and distrust data
the system already holds, and its certificate-transparency requirements. A chain that
policy rejects gets the mapped code above, usually `Invalid`.

On macOS, `Trust.System` uses the Keychain roots read through
`rustls-native-certs`, at `crates/hirsel-rt-host/src/os_tls.rs` (`system_roots`; the
variant mapping is `protocol_error`).

## EMB-8: Refusals

**Invariant.** Main never accepts a build request that it cannot fulfil hermetically. Every
request that cannot be fulfilled is refused at one of these points, before any work it would
waste:

| Refusal | Where | Kind |
|---|---|---|
| a command that runs its image given `--emit staticlib`, or `sdk swift` given `--emit` | request validation, first | `Unsupported(command, kind, "this command runs what it builds")` |
| target named in the wrong spelling (`arm64-apple-ios`, or a triple with an OS version suffix) | request validation, where `--target` is resolved | unknown target, listing the accepted triples |
| (target, output kind) not in the EMB-1 table, such as `--emit exe` for an iOS target | request validation, before installation lookup | `Unsupported(target, kind, why)` |
| no embed slot for the target in the installation | installation lookup | `MissingRuntime(target, "embed")` |
| reached `Exec` or Unix operation on iOS (EMB-7) | front, by reach | PROG-6 `target.unsupported(why)` with the reaching path |
| foreign archive member for the wrong platform or a later floor | FFI-3 admission, before the link or archive | the FFI-3 member diagnostic (EMB-2's `macho_platform` and `floor`) |
| import that no link-kit stub exports and neither runtime exception permits | the import audit (EMB-1), before the archive is written | `UnlistedImport(name, member)` |
| bindings whose manifests differ between Apple targets | `hirsel sdk swift`, before output | `TargetDependentEntries(a, b)` |
| arguments that break ABI v3 (EMB-4 "Validating arguments", including `start_timeout_ms == 0`) | the embed ABI, before any read past `size` or registry reservation | `HIRSEL_ABI_MISMATCH` |
| `UnsupportedCpu`, grant outside the program's wants, a grant for a capability EMB-7 refuses on the target, a `Net` `Resolve` rule on Linux (whose embedded runtime has no resolver: `TargetCapabilityUnsupported(linux, Net=RULE: ...)`), `DirBase`, `DirSource`, `DirUnavailable`, `SecretSource`, `StoreOverlapsDir`, an unopenable or unrecoverable store, `ClientBytesTooSmall`, `PlaceCapacity(Room)`, `PlaceTimedOut`, `FaultHandlerReplaced`, `ExecHelper(..)` | the embedded launch's `start` | `HIRSEL_REFUSED`, with the reason in the startup diagnostic buffer |
| refused stack-growth `mprotect` (in `fiber::room` pre-commit or the fault handler) or refused stack/payload mapping (EMB-3) | the embedded runtime | `HIRSEL_END_RUN_STOP` (`"HostMemory"`); the unit and generation abort fail-closed, the host survives, and any failed-growth stack is retired and unmapped whole (`munmap`) |

The last three rows are the only ones after the build. They concern the host's inputs (its
arguments, grants, directories and store) and host-memory availability during execution,
not the build's.

[FFI-3](foreign.md#ffi-3-archives-are-admitted-by-their-pin-before-linking)
uses the variant and floor in EMB-2 for Mach-O archive admission. A device
object cannot link into a simulator archive or vice versa.

## EMB-9: Qualification

The [Mac workflow](../../.github/workflows/mac-ci.yml) owns the simulator and macOS gates.
[Embedding verification](../../tools/tests/embed/VERIFICATION.md) lists their oracles and
the signed-device qualification criteria. The simulator probe packages link a gate-only
runtime archive (Cargo feature `embed-gate`) that adds Pipe controls: a one-shot pause
between an empty receive and its wait, a switch that stops the I/O thread reading the
Place, a byte observer that reports what one pipe holds against its charge, and an
injector that feeds bytes to the pipe's decoder. Shipped archives and CounterGate's size
measurement contain none of them.

## Settings

| Setting | Default | Owner |
|---|---|---|
| `apple_deployment_floor` | 26.0 for each supported Apple variant | EMB-2 |
| `embed_stop_poll_steps` | 65,536 steps | EMB-3 |
| `embed_terminal_reserve` | 8,192 bytes | EMB-4 |

## Deferred designs (not built)

Signed physical-device qualification covers the iOS floor, fault handling under a debugger,
clocks, memory and recovery. See [EMB-9 verification](../../tools/tests/embed/VERIFICATION.md).
