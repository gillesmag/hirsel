# Building and running Hirsel programs

Install a toolchain, build a program or target another platform. Development builds
use Cranelift and release builds use LLVM. See the [language specification](spec/index.md)
for language and capability rules.

## The installation

Choose a verified command for your platform and release in the [install selector](https://hirsel.ai/docs/install/).
Open a new terminal and run `hirsel --version` to verify the version.

Install from the default channel with `curl -fsSL https://hirsel.ai/install.sh | sh`.
Re-run the standalone installer to install a new release. Set `HIRSEL_VERSION`
on the shell side of the pipe to pin the release.

The standalone installer exposes `~/.hirsel/bin/hirsel` by default. Set
`HIRSEL_INSTALL_DIR` on the shell side of the pipe to install at a specific
prefix. Use your package manager for an installation that it owns. The shipped
macOS binaries carry ad-hoc signatures. macOS may enforce quarantine and
Gatekeeper policy on files acquired through a browser.

An installation is a relocatable prefix containing `hirsel`, the published `core` and `std`
images (including prebuilt release standard-library objects), the toolchain packages, target
runtime archives, the bundled native link kit (`link/kit/`), `bin/ld.lld`, `libexec/hirsel/`,
and the LLVM libraries shipped with the compiler. Installed toolchains use the bundled link
kit and do **not** require host C development packages (`libc6-dev` / `libgcc-N-dev`). Host
C development packages are only needed when linking with a custom `--cc` driver outside the
bundled link kit. If any link input is missing, Hirsel names the first missing input before
invoking the linker.

Each signed target archive carries the host payload in the same versioned prefix. It
includes the platform catalog, ingress, the dedicated serving pack host, the certificate
and Fleet helpers, Store and Runner, and the inputs for bounded assembly jobs.
`hirsel-host.json` lists the installed files by role and records the GNU/Linux loader
and shared libraries the machine supplies. Host startup needs no downloads after
the installer verifies and publishes the generation. See the [release contract](spec/release-statements.md#records).

The toolchain packages are package archives in `core-packages/<name>-<major>.hpkg`: `store@1`, `runner@1`, and `platform@1`.

Bind a bundled library by major version in `hirsel.hcfg`, for example
`("runner", Toolchain(package: "runner", major: 1, authority: []))` in `dependencies`.
The installed prefix supplies its toolchain dependencies.

The WebRTC stack, WebTransport, MoQ, SFrame and the media packages are published from the
[realtime repository](https://github.com/hirsel-lang/realtime) as `hirsel.ai/<name>@1`.
[QUIC](https://github.com/hirsel-lang/quic) and [HTTP/3](https://github.com/hirsel-lang/h3)
are published as `hirsel.ai/quic@1` and `hirsel.ai/h3@1`.
Add [`hirsel.ai/cli`](https://github.com/hirsel-lang/cli),
[`hirsel.ai/certs`](https://github.com/hirsel-lang/certs), and
[`hirsel.ai/mcp`](https://github.com/hirsel-lang/mcp) as package dependencies.

See section 2 of [Packages](spec/packages.md). `buck2 build //:hirsel-toolchain` packs
each one from its directory under `core/programs/`, binding its dependencies by major.

`hirsel version` shows the local installation and `hirsel version --json`
reports the same facts for scripts. On a managed prefix, use `hirsel upgrade
--check` to discover a release or `hirsel upgrade --dry-run` to see the asset,
checksum and target prefix. These options leave the installation untouched.
Plain `hirsel upgrade` installs the selected release next to the current one
and switches to it atomically. Programs and language servers already running
keep the release they started from. An interrupted upgrade is completed or
rolled back by the next installer or upgrade in that prefix.

The standalone prefix holds the launcher at `bin/hirsel`, one compiler per
installed release under `toolchains/<tag>/<host>/<archive-sha256>/`, the `env`
and `env.fish` scripts, and installer state in `.install/`. The launcher
selects a compiler, verifies it against the signed release record and runs it.
On a fresh install the installer adds one line sourcing `env` to your shell
startup file (fish, zsh, bash or `.profile`), records the edit, and removes
exactly that line on uninstall. In GitHub Actions it appends `bin` to
`GITHUB_PATH` instead. `hirsel-install install --no-modify-path` leaves startup files alone.

A prefix written by an installer from before the launcher, with `bin/hirsel`
linked to `../current/hirsel`, is not upgraded in place. The installer and
`hirsel upgrade` refuse it unchanged and print the command that installs
Hirsel into a new prefix beside it.

The installer's private worker is `hirsel-install` and the public command is
`hirsel-launcher` (`buck2 build //:hirsel-distribution-bin-hirsel-install
//:hirsel-distribution-bin-hirsel-launcher` on Linux x86_64; `cargo build -p
hirsel-distribution --bin hirsel-install --bin hirsel-launcher` on macOS
arm64). `hirsel-install install` verifies the signed record, installs the
launcher and activates the selected compiler in one transaction, the same one
`hirsel upgrade` runs. `hirsel-install uninstall --quiesced` removes an
installation it owns.
See the [CLI contract](spec/cli.md#toolchain-version-and-upgrade) for exits and
release selection.

`hirsel --version` prints the toolchain version, compiler identity and registered
runtime archive identities by target.
`hirsel env` reports the compiler, installed root, package cache, target and runtime a
request would use; `--json` prints the same as JSON and `--target` selects another
target's runtime.

### Windows 11 with Ubuntu on WSL2

WSL2 is pending a Windows desktop smoke test. Install Ubuntu from PowerShell,
then run the Linux installer inside Ubuntu with a tag that publishes an asset
for the guest architecture. Keep your project and writable Store under `~/src`.
Follow the [PowerShell and Ubuntu steps](FAQ.md#ubuntu-on-wsl2).

### Build a local toolchain with Cargo

Run the installer from a source checkout on Linux x86_64 or macOS 26+ on Apple Silicon.

```sh
tools/install-cargo-toolchain.sh --prefix "$HOME/.local/share/hirsel-cargo"
export PATH="$HOME/.local/share/hirsel-cargo:$PATH"
```

The script uses that prefix by default. Choose a new or empty directory. Run it
with Cargo and the Rust version in `rust-toolchain.toml`, Python 3.12 or later,
and a host C toolchain (a C compiler, development headers and binutils on Linux,
or the Xcode command line tools on macOS). On Linux with Python 3.12 or 3.13,
use libzstd or the `zstd` command to read the pinned C++ header packages.

The installer downloads and verifies the pinned LLVM and link inputs, then
builds and registers the compiler, core and std images, and the base PIC runtime
for the host target. You can use the prefix outside the checkout for
`hirsel check`, `hirsel test` and `hirsel build`. It requires neither Buck2 nor
Debian package tools. Use `buck2 build //:hirsel-toolchain` for the host bundle
with toolchain packages, or `buck2 build //:hirsel-toolchain-dist` for the
distribution bundle with cross-target runtimes.

Checked compilers read internal developer diagnostics. For a release-profile
compiler used in diagnostic measurements, pass `-c hirsel.dev_diagnostics=true`<!-- doc-ref: external -->
to Buck2. Standard release builds ignore these developer environment variables.
To exercise the compiler panic report, set `HIRSEL_DEBUG_FORCE_ICE` to
`parse`, `resolve`, `front`, `ir`, `layout`, `cranelift`, `llvm`, or `link` in a
build with developer diagnostics enabled.

### Compiler identity

The compiler identity is what the compiler is, not where it was built or linked: two
builds of one source tree with the same pins are one compiler on every host, so a
Linux-built cross compiler and a Mac-built native one emit the same bytes for the same
Mac program. The identity keys native objects, the image root and the product caches.

It is a SHA-256 the driver's build script computes over:

- the pins: `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml` (the Rust release),
  `tools/native-toolchain/llvm-23.lock` and `tools/native-toolchain/native.lock.json`
  (the LLVM tree and the link kit), and the toolchain product manifest;
- every file of the driver's crate closure (its path dependencies, normal and build, on
  every target), except each crate's `tests`, `benches` and `examples`;
- hirsel-llvm's C++ bridge, which hirsel-llvm-lazy compiles;
- the generated operator bindings and the bundle for the compiler's target. The bundle
  includes the `core`, `std`, `store` and `runner` sources, the Frame schema, and the
  toolchain package and host settings.

The **checker identity** is the same hash over the bundle every compiler host shares,
without a host's own additions (a Mac compiler's bundle also names its LLVM library). The
checker reads nothing a host adds, so toolchain and package images record the checker
identity and one image key names the same bytes on every host (PKG §10).

It leaves out:

- the build profile (opt level, debug assertions, overflow checks), host C++ compiler
  flags and the Buck or Cargo recipes. These preserve semantics: an assertion either
  holds or stops the compiler, so they change whether it finishes, never what it emits;
- Cargo features. Every first-party feature is a test-only or runtime option
  (`tools/buck2/production-features.json`), and the installed driver enables none;
- the release version. It is not in the binary: the bundle's `hirsel-build.json` stamps
  it, and only `--version`, `hirsel env`, `hirsel version` and documentation links read it;
- the host's libm. The compile-time evaluator uses only `sqrt`, which IEEE 754 rounds
  exactly on every host.

The LLVM engine library and each target's runtime archive are keyed by their own
identities, beside this one. The engine library's key is the content of its file, which
differs by host, so what LLVM lowers (the release std, LLVM units and objects) is cached
per host. When Buck cross-builds the ARM64 Linux distribution, the native x86_64 compiler
generates the release std for both Linux targets. The distribution prebuild uses the
pinned ARM64 engine's file to name the packs the ARM64 installation will read.
A linked program takes no byte of that key: a program's source bindings hash the
std's points, which are all the source note takes from it, not the std's key. A Mach-O's
debug rows name each function. An ELF's debug rows name a part by an alias symbol,
`__hirsel_debug_<key>_<section>`, whose key derives from content the engine file never
enters (what a part's bitcode records, or the instance an object is emitted for), so no
executable differs by the engine file. A resident compiler (`hirsel serve`) is still named by its
executable's link ID, because a client must talk to the same file it would run.

A Mach-O's `LC_UUID` is ld64.lld's digest of the linked image and the ad-hoc code
signature hashes its pages, so both follow from the bytes.

`hirsel help` lists the commands and `hirsel help <command>`, `COMMAND --help` or
`COMMAND -h` prints one command's options. A command name that is not in that list
exits 2 with `hirsel: unknown command`.

## One program, several platforms

Give callers one target-neutral interface. Inside the backend, `match target.os`
**directly** to call the Linux or macOS implementation. Hirsel checks every arm
and keeps only the arm for the build target.
A match on a [run-time value](../core/std/api/target.md) (even a sum variant
created by the backend) does not prune the other platform's calls.

For native code, declare the same foreign interface and give each target its own
archive. Run `hirsel inspect . --foreign-header MODULE` with the foreign module's
full path. The current package must declare the foreign interface. Generate the C
header before building the target archive. For a macOS SDK or system-library
availability refusal, see [Foreign code](spec/foreign.md).

A granted module needs no archive row on a target that reaches none of its
functions. See [`target.os` and foreign reach](../core/std/api/target.md) for the
branching rules and `target.unsupported`.

## Start a program

```sh
hirsel new app
cd app
hirsel check
hirsel test
hirsel run
hirsel build
./program
```

A package is a directory of `.hirsel` files. `check`, `test`, `run` and `build`
default to the current directory. `new` creates a runnable `main`, a test and its
limit in `hirsel.hcfg`. With `--lib` it also creates `lib.hirsel`.
`hirsel check DIR` checks every definition and declaration in it; `--json` prints one
versioned document whose `result` holds the outcome, diagnostics, incomplete features, and
resource refusals; `hirsel build DIR --json` prints the same document with the build's `native`
output added. `hirsel fix DIR` applies the diagnostics' safe fixes and checks again. When the compiler refuses
code it prints a short rule code; `hirsel explain RULE` prints the rule and a refused
example, and `hirsel explain --list` lists them all.

`hirsel fmt PATH...` formats in place. Each path is a file or a directory; a directory
stands for every `.hirsel` file in its tree. `--check` takes the same paths and walks them
the same way. A source refusal prevents writes to the whole batch.
`hirsel fmt --stdin` reads one source from standard input and sends formatted bytes to
standard output. `--check` exits 1 when the input differs from its formatted form (listing
differing paths for a file or directory, and writing no formatted bytes for stdin). Use
`--signatures` for core declarations that omit function bodies.

## Try a local checkout of a published dependency

Suppose `app` depends on the published package `fixture.test/wrap@1`, and
`wrap` has a floor edge to `fixture.test/json@1` tested at `1.0.0`. To try
an unpublished change to `json`, put the checkout next to `app` inside the
workspace and list both directories in the root `hirsel.hcfg`.

```hcfg
pkg_v1.Workspace(members: ["app", "json"])
```

Keep `name: "fixture.test/json"` and major `1` in `json/hirsel.hcfg`. Give
the edited checkout a distinct version such as `1.0.1`. A different content
root can replace the tested root of a floor edge if the member's version is
a release at or above the bound version. For major `0`, the minor version
must also match. The member must satisfy every incoming edge.

Keep the published `wrap` binding in `app/hirsel.hcfg`. Hirsel resolves
`wrap`'s edge to the workspace member by package identity. If `app` also
imports `json` directly, bind that alias with `Path`. The path is relative
to `app/hirsel.hcfg`.

```hcfg
("json", Path(package: "fixture.test/json", major: 1, path: "../json", authority: []))
```

Run `hirsel check app` from the workspace root to check `wrap` against the
checkout and regenerate `hirsel.lock`. Run `hirsel check app --locked` to
verify that the lock records that resolution. Restore the original manifests
and lock when finished with the local checkout.

Offline `hirsel pack` writes exact edges. An exact edge accepts only its
pinned content root. If `wrap` pins a different root, Hirsel refuses the
override and names the exact pin. To use the local checkout, add `wrap` as
a workspace member, make `app`'s binding to `wrap` a `Path` binding, and
make `wrap`'s binding to `json` a `Path` binding too. To keep using a
published `wrap`, republish it with a floor edge that accepts the member's
version. [Workspace resolution](spec/packages.md#5-resolution)

## Build and run

`hirsel build DIR -o OUT` builds a native executable from the definitions `main`
reaches; `hirsel run DIR [-- arguments...]` builds it and runs it. Development builds
default to Cranelift and `--release` to LLVM; `--backend cranelift|llvm` selects the
engine explicitly. On source executables, `--opt-goal speed|size` selects optimized
code independently of release policy and defaults the backend to LLVM. An explicit
Cranelift backend supports both goals. Release builds require a logical root limit in bytes from
`--set build.root_limit=BYTES` or the manifest's `build.root_limit`; without one the build is
refused with both spellings and the development default as a starting value. The limit is an
operator choice that is part of the executable's identity, so a release build never picks one.
Native executable builds emit debug rows and write detached DWARF. On ELF,
`--debug-lines on` also embeds DWARF. On macOS, keep the UUID-matched `.dSYM`.
Failure positions are available in either mode.

```sh
hirsel build app --release --set build.root_limit=1048576 -o hello
hirsel run app --dir . --grant Stdout -- input.txt normal
```

`main` receives its authority as parameters ([entry grants](spec/capabilities.md#cap-4-entry-grants)).
`--dir PATH` grants a confined directory, one per Dir parameter in order, and
`--grant KIND` grants `Clock`, `Random`, `Stdout`, `Stderr`, `Stdin`, `Process`, or
`Tasks`, as well as parameterized rules for `Net` (TCP/UDP/TLS/Resolve and Unix-domain
sockets, [Net sockets](spec/net.md)), `Env` ([Env](../core/std/api/env.md)), `Secret`,
`Cred`, `Foreign`, and `Exec` (run `hirsel help run` for exact syntax). A run missing grants
does not start (guest status 103) and names every ungranted parameter at once, one
``not started: grant `NAME` ...`` line each in parameter order; an ungranted `Foreign`
interface is refused before native code is emitted, one `not granted: Foreign[D]` line per
interface. A built executable run directly, whose `Net` `Resolve`, DNS-named STS `Cred` or
`Compiler` grant needs a service only the launcher supplies, refuses the same way and asks
to be started with `hirsel run` or `hirsel launcher run`
([launcher services](spec/launch.md#launcher-services)). Everything after `--` is passed
to the program as `Args`.

See [program grants in HCFG](spec/hcfg.md#grants) for manifest grants and
their command-line rules. If any `main` parameter lacks a grant, `hirsel build`
exits with status 2 before writing the executable and names each missing
parameter in declaration order. Supply grants through `Program.grants` in
`hirsel.hcfg`, or pass `--dir` and `--grant` when no manifest grants are set.
When assembling with `--recipe`, use a recipe that binds each required grant.
`hirsel run` exits with the guest's status ([PROG-3](spec/programs.md#prog-3-entry)):
0 for `Ok(())`, `s` for `Error(Exit(status: s))` with `s` from 1 to 100, 1 for any
other `Error`, 101 for a failure, 102 for a run stop and 103 when the program could
not start. A `main` that
returns `Error(e)` writes `e` as Hirsel source after `error: `, with every `Secret` shown as `[secret]`; an
`Exit` writes nothing ([program entry](spec/programs.md#prog-3-entry)). For every nonzero
status `run` then adds one stderr line naming the outcome, so
`Error(Serve(Configuration))` ends the run with `error: Serve(Configuration)` and
`hirsel: main returned an error, exit status 1`. A directory grant that cannot be
opened stops the program before `main` with guest status 103 and
``not started: directory grant `PATH` (RESOLVED): ERROR``, where the resolved path
appears for a relative grant.

The installation invokes its own `bin/ld.lld` using the link recipe captured at
packaging. `--cc PROGRAM` selects a C driver to supply another recipe.
`--target aarch64-unknown-linux-gnu` builds for AArch64; `run` and `test` then need
`--emulator QEMU` and `--sysroot DIR` for the AArch64 runtime libraries.

## Record and replay

`hirsel run app --record session.tape [grants] [-- arguments...]` runs the
recording build of `app` with recording on, into a new, owner-only file. The
file may hold bearer tokens and other credentials, so choose a path that does
not exist yet.

```sh
hirsel run app --record session.tape --dir inputs --grant Stdout -- input.json
hirsel tape replay app --tape session.tape
HIRSEL_TAPE_KEY_FILE=/private/tape.key hirsel tape export session.tape --out session.sealed
hirsel tape replay app --tape session.tape --diagnose
hirsel build app --set build.recording=true -o app-rec
hirsel test app --replay
```

Recording is an optional switch, off by default, independent of `--release`
and `--backend`. A build without it has no recording machinery; `build.recording`,
`--record`, `replay` and `test --replay` use a recording build of the same program.
Recording and replay, what a recording holds and the replay verdicts are in
[Recording and replay](recording.md). A recording is for diagnosis and testing.
Work that must survive a crash goes through the store and its step library
([recording is outside the program](spec/capabilities.md#cap-9-recording-is-outside-the-program)).

## Symbolize a runtime panic

The shipping native runtime prints a raw backtrace when `RUST_BACKTRACE=1` or
`RUST_BACKTRACE=full`. Save the panic output and keep the exact executable that
produced it, including its ELF build ID or Mach-O UUID.

```sh
RUST_BACKTRACE=full ./program 2>panic.txt
hirsel prof symbolize panic.txt ./program
```

This works offline. Hirsel checks the image identity, adjusts the return PCs,
and prints functions and source locations, including inline calls when DWARF
records them. It leaves PCs outside the executable unresolved. The native
unwind can stop at the first generated Hirsel frame.

For symbolization, keep the detached DWARF alongside the executable
(`.build-id/` on Linux, `.dSYM` on macOS). On ELF, `--debug-lines on` also
stores the DWARF in the executable for use by the symbolizer.

## Run tests

```sh
hirsel test app
```

`hirsel test` discovers each `@test` function ([test functions](spec/programs.md#prog-4-tests))
in the package and runs each execution in its own process. A package whose
`hirsel.hcfg` has a [`tests: Some(Tests(…))`](spec/hcfg.md#tests) entry, as the scaffold
from `hirsel new` does, runs under that configuration. It refuses a test root limit,
`--dir` or competing `--grant` values on the command line.
Without that entry, `--set tests.root_limit=BYTES` is required and `--dir`
and `--grant` configure capabilities as for `run`. Each test receives only the grants its
parameters take.

`--filter TEXT` selects tests whose full definition path contains TEXT.
`--exact DEFINITION` matches a full path such as `local/app@1/tests/test_twice`. Repeat
`--exact` to select multiple paths. The two selectors are mutually exclusive.
`--test-timeout SECONDS` bounds each test's execution. An earlier failure does
not stop later tests unless `--fail-fast` is given, and no matching test exits 2.
A failing row names the outcome (`returned an error, exit status N`, `failed`,
`stopped`, `did not start` or the terminating signal), then the test's stderr, and
the lines below it repeat the test's stdout and give a `repro:` command that reruns
that test alone at its seed with the same settings. `--failed` reruns what failed last
time and `--list` prints the selection without running it
([selection and scheduling](spec/cli.md#test-selection-and-scheduling)). `--debug` runs
the tests on the recording build and keeps the tape of each failing determined test under
the test cache, with a `replay:` and a `debug:` command below its `repro:` line
([test debugging](spec/cli.md#test-debugging)).
Each row says `cached` or `executed`. See [test rounds and explanation](spec/cli.md#test-rounds-and-explanation)
for pass lookup, forced execution and seed options. Use `-j N` to run tests in parallel.

`hirsel test app --laws` adds a strength column (held, truncated, vacuous, …) beside pass
and fail, each test's `sometimes` counts and the tripwires it reached, and after a full run
the package's tripwires no test reached ([law table](laws.md), [reach](laws.md#tripwire-reach)).
Reach is reported only: it never changes a verdict or the exit status. `--locked` keeps its
package meaning.

Additional CLI commands cover package workflows (`add`, `update`, `audit`, `lock`, `fetch`,
`pack`, `publish`<!-- doc-ref: planned -->, `--locked`, `--offline`, `--frozen`; [Packages](spec/packages.md)), inspection and
profiling (`inspect`, `prof`, `explain primer`; [Profiling](spec/profiling.md)), resident builds
(`serve`, `HIRSEL_NO_RESIDENT`), SDK generation and RPC calls (`sdk ts`, `sdk json`, `sdk swift`,
`call`), and platform hosting (`up`, `launcher`, `deploy`, `op decide`,
`manifest show`; [Launch](spec/launch.md), [CLI](spec/cli.md)).

Run `sudo hirsel up` from a complete installation on a systemd host. Set optional
[host bounds](launch-settings.md#host-max-places) in `/etc/hirsel/host.hcfg`.
The launcher starts the `platform_main` image embedded in the released executable.
[Host startup](spec/launch.md#starting-the-host) describes direct launcher use.

`hirsel store inspect DIR` lists collections and exact row counts.
`hirsel store stats DIR` adds byte charges, journal and pack details, and the
last complete scrub round when available. Both can read alongside a live writer.
`hirsel store verify DIR` checks a copy captured from a stopped store.
`hirsel store verify DIR --release EXE` also checks indexes that the release binds against
their tables. `hirsel store repair DIR --release EXE` repairs those indexes in place with
the store stopped. See [Store checks and repair](../core/programs/store/STORE-SPEC.md#156-hirsel-store-inspect-stats-verify-and-repair-store-14-v2127).

`hirsel store backup` seals an offline or live-host backup into `TARGET` using a backup custody
initialized with `hirsel store custody-init` (under `--custody DIR` or the host's `--state DIR`),
and prints the backup's `pointer <sequence>:<digest>`. `hirsel store restore` plans a fresh child
from a sealed backup. Use `--from BACKUP --custody DIR --target latest --to DIR --plan`
(with `--pointer SEQUENCE:DIGEST` when restoring an older backup or after losing the anchor)
and approve the returned operation with `hirsel op decide`. See [Store backup and restore](../core/programs/store/STORE-SPEC.md#154-hirsel-store-backup-and-hirsel-store-restore).

The WebRTC SFU's `signal.serve_pool` serves rooms over a shared pool of media units
and sockets. `Pool` names the room order and report channels, the unit byte and
queue limits, and timing. See [pooled rooms](spec/webrtc.md#rtc-10-pooled-rooms).

## Compiler resource limits

When a program exceeds an implementation ceiling — parser or resolver nesting depth,
64-bit native layout range, or the per-build monomorphized instance limit (65,536 by
default) — `hirsel check` and `hirsel build` report a resource refusal ([program limits](spec/programs.md))
and exit **2** (rule refusals exit **1**). In `--json` mode the document lists them in
`diagnostics` with kind `resource`. Set `--set build.native.instance_limit=N` to
choose the count for a source-native entry walk in build, run, test, tape replay,
or `hirsel debug bundle`. Recursive type growth keeps its separate bound. See
[internal compiler limits](implementation/compiler-limits.md) for parser guard and stack-budget
details.
