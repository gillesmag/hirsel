# native-toolchain

The pinned LLVM for native code is the 23.1.5 release-branch snapshot at
`a738f2737189bcc1de75c25e8cd1d4b466c9526e`, packaged on 2026-10-28.
The matching source archive and manylinux_2_28 builds are retained at
https://github.com/hirsel-lang/hirsel/releases/tag/toolchain-llvm-23.1.5.

- `llvm-23.lock`: the source archive and compiled assets, with SHA-256 and size
  checks, plus the llvm-sys 231.0.1 version and checksum.
- `install --unpack DIR`: unpack the verified tree without root and print the
  `LLVM_SYS_231_PREFIX` and loader path that select it. `install --source` prints
  the build commands for the pinned source. `install --bolt-tools DIR` unpacks
  the verified post-link tools used to build the distribution.
- `check [--prefix DIR]`: verify the LLVM version, shared library, headers,
  X86, AArch64 and WebAssembly targets, clang and ld.lld versions, and the llvm-sys version
  and checksum in Cargo.lock. Link and execute `fixtures/version.c` with the
  pinned tools.

- `fixtures/`: `version.c` for `check`; `smoke.ll`, `smoke_harness.c` and `smoke.expected`,
  the FFI smoke that `crates/hirsel-llvm/tests/it/native.rs` compiles, links and runs.

- `build-static-lld DIR`, `lld-ports.patch`: build the toolchain image's
  `bin/ld.lld` (the lock's `static_lld` record). See below.
- `darwin/<library>.symbols` and `linux/<library>.symbols`: the audited FFI-3 imports
  for each supported library. See Link kit.
- `build-libllvm DIR ARTIFACTS`, `engine_llvm.py`: build the compiler's engine libLLVM
  (the lock's `engine_llvm` record) and guard it. See below.

## Freestanding compute compiler tools

The distribution build installs the compute runtime archive `compute-rt.a` and
its surface `compute-rt.json` under `PREFIX/compute`. Compute lowers through the
compiler's own LLVM and links with the installation's `bin/ld.lld -flavor wasm`.
The native and Compute links share the pinned executable. On Darwin its
installed libLLVM dylib also contributes to the Compute toolchain identity.

To stage the Compute inputs in a prefix that already contains the native
linker, run `tools/native-toolchain/build-compute-kit LLVM_PREFIX PREFIX WORK`,
where LLVM_PREFIX holds the pinned clang that builds the runtime. The kit is the
same on every host. Buck2 builds the runtime from the locked LLVM
source and checks the installed kit with `test-wasm32-compute-dx`.

## Static ld.lld

The distributed `static_lld` pin contains the ELF and Mach-O ports.
The current `build-static-lld` recipe builds the ELF, Mach-O and Wasm ports
from the locked source archive with `lld-ports.patch`. It enables the X86,
AArch64 and WebAssembly targets and builds Release without assertions,
linked `-static-pie` and stripped. It loads no library, so each link skips
the dynamic loader's work for libLLVM (about 18 M instructions per run). It is a static
PIE rather than plain `-static` because a `-static` binary's start-up registers
`.eh_frame` and libgcc then classifies every FDE (about 10 M instructions). The
product runs it as a child, and the toolchain
identity hashes it by content like every other recipe file.

To rebuild it, run `build-static-lld DIR` in the manylinux_2_28 x86-64 image
with its GCC Toolset and glibc-static installed. Upload `DIR/ld.lld` to the
`asset_pool` release under the printed asset name, then replace the
`static_lld` record in `llvm-23.lock`. `tools/buck2/bootstrap_llvm.py` fetches that
asset, verifies its SHA-256 and size, and places it as `bin/ld.lld`. Nothing rebuilds
it per land.

On AArch64 run the producer in the native manylinux_2_28 container. It uses the
compiler and static PIE startup files from the same Arm GNU archive, pinned in
`native.lock.json`. Its package check links actual ELF, Mach-O and Wasm objects
before printing the `static_lld_aarch64` record.

The former LLVM 21 GitHub binary archive was static-only. `check` continues to
require a shared libLLVM; binary archives are not a fallback.

## Engine libLLVM

`build-libllvm` builds a libLLVM 23.1.5 for the compiler alone from the locked source
archive with profile guidance, ThinLTO, X86, AArch64, WebAssembly and zlib. It starts
with an IR-instrumented library,
`engine_llvm.py train`, which builds the training programs through it (the LangArena
suite, every M1 program and the documents layout family, all generated from the
repository's own input helpers), and the profile-guided link.
On x86-64, `bolt.py` instruments that link, merges profiles from the release std and cold
LangArena builds, then rewrites the original library using rustc's
x86-64 opt-dist layout options. Both instrumentation and rewriting use the
linked symbols and relocations. The engine collects counters in 16 MiB text
regions to fit the 8 GiB cap and uses one merged profile for the rewrite.
On ARM64, lld applies `--fix-cortex-a53-843419` at the final shared-library link.
The `engine` stage keeps that layout and checks the stripped library for an lld
erratum veneer. The `guard` stage checks it again before qualification.

The guard builds the training programs and four held-out ones (the graph and json
layout families and the M2b table and dispatch_cross_package workloads). It compares
the host's retained distribution build with the new engine through the same compiler.
Every executable must have byte-identical `.text`. The candidate/stock warm
instruction geomean must be below 1 and at or below the host's previous
`engine_llvm_guard` ratio when it has one. `engine_llvm_guard_source` pins the compiler and workloads
that set this ratio. Changes in how Hirsel builds and caches std affect the ratio.
Before training or running the guard, set `HIRSEL_MEASURE_CPU` to a CPU in
the process's affinity mask.

Build each Linux engine in the manylinux_2_28 image for its architecture.
`build-libllvm DIR ARTIFACTS bootstrap` builds the stock shared library, headers,
clang and LLVM tools. For `instr` and `opt`, set `CC` and `CXX` to the bootstrap
compilers and supply the same snapshot's lld and TableGen. The `profile-runtime`
stage installs the matching compiler-rt archive and verifies that clang can
generate a profile that llvm-profdata reads.
`bolt-tools` builds llvm-bolt, its instrumentation runtime and merge-fdata from
the optimized build tree. Upload the printed archive and update the `bolt_tools`
record in the lock. These tools are used at build time.

On Ubuntu 24.04, build the release compiler and shipping runtime at
`engine_llvm_guard_source` with `core/tools/measurement_artifacts.py`. Use its JSON as
`ARTIFACTS` and set `HIRSEL_LLVM_PROFILE_SOURCE` to that checkout. Run `train` on the
host with the instrumented library and the same snapshot's llvm-profdata. Place the
merged `llvm.profdata` in `DIR` for the container's `opt` stage. Run `engine` on the
host with the optimized library in `DIR/opt/lib`. On x86-64 also provide
`DIR/bolt-install/bin` or the verified BOLT tools on PATH, and release
compiler/runtime artifacts from the checkout whose sources will train BOLT.
Run `guard` on the staged library with the historical compiler and workloads.
It verifies the reference deb and
enforces a 2 GiB memory cgroup with no swap. Upload the qualified library under
the printed name and update the engine record in the lock. AArch64 uses the
`_aarch64` records for its build tools, engine and measured guard ratio. Its
historical compiler must use the build configuration recorded in
`guard-arm64.patch`. The workloads emit x86-64 code at that compiler revision.
The ARM guard loads the retained Debian Snapshot libLLVM 23.1.5-1 with its
pinned libxml2 and Z3 on Ubuntu 24.04. The x86 guard uses its original retained
apt.llvm.org package.

The bootstrap places the stock library in the tree's `lib/` and the optimized
library in its `engine/`. The compiler's RPATH selects the engine while clang
and the LLVM tools select the stock library. The installation ships the
engine, the static linker, and the dynamic inputs of the pinned link kit.

A Linux host takes the kit's static linker for all targets, including
`aarch64-apple-darwin`.

## Linux ARM64 producer inputs

Run `build-libllvm DIR /dev/null bootstrap` and `build-static-lld DIR` on
Ubuntu 24.04 ARM in the native manylinux_2_28 container. The bootstrap archive
contains the stock library, clang, headers and LLVM tools. The static linker
uses the pinned native Arm GNU compiler and static PIE sysroot. Its producer
checks an ELF, Mach-O and Wasm link before printing the asset record.

On the Ubuntu 24.04 ARM measurement host, `build-libllvm DIR /dev/null reference`
extracts the retained Debian Snapshot libllvm23 23.1.5-1 and its pinned
libxml2 and Z3 dependencies. apt.llvm.org rotated the matching ARM package out
of its Noble archive. The x86-64 comparator still uses its retained
apt.llvm.org package. The comparator runs on the measurement host. The
bootstrap and linker run at glibc 2.28.

## Darwin host

A Mac-hosted compiler uses the `darwin_llvm` archive, built from the same
pinned source by `build-libllvm-darwin DIR` on an Apple Silicon Mac with the
Xcode command line tools, cmake and ninja. It holds `lib/libLLVM.23.1.dylib`
(named `@rpath/libLLVM.23.1.dylib`, no search path of its own), its
`libLLVM-23.dylib` alias, `bin/ld.lld` with the ELF and Mach-O ports of lld,
`bin/llvm-config`, `bin/llvm-ar` and `bin/llvm-objdump` (the bridge build
scripts' archiver and LC_UUID reader), and the `llvm` and `llvm-c` headers.
Each tool loads the dylib through its one search path, `@loader_path/../lib`, so the
installer can copy `bin/ld.lld` and `lib/libLLVM.23.1.dylib` from this prefix
into an installation unchanged. The build is a plain Release (no profile, LTO
or BOLT) whose minos is the link kit's `DARWIN_FLOOR`; it checks each Mach-O's
loaded libraries (libSystem, libc++ and libz only), search paths, minos and ad
hoc signature, and that no build path is left in ld.lld or the dylib. On a Mac,
`tools/buck2/bootstrap_llvm.py` materializes this archive as the tree that
`.cargo/config.toml` names as `LLVM_SYS_231_PREFIX`. The same bootstrap
adds clang, its resource directory and `ld64.lld` from the upstream LLVM
macOS arm64 release pinned as `darwin_clang`. C-driver links use the macOS
SDK for system headers and libraries.

## Publishing LLVM build inputs

Create each `toolchain-llvm-*` release from its existing tag with
`gh release create "$tag" --verify-tag --prerelease --latest=false`. Upload the
pinned assets to that release. The tag keeps its direct download URLs, while
GitHub excludes the release from its latest-release endpoint.

## Pool execution inputs

`BUCK` downloads the locked LLVM bootstrap archive and static linker,
Arm GNU 14.3.Rel1 (including its Linux sysroot), Debian's static AArch64 qemu
Ubuntu's Valgrind 3.22.0 with a matching libc 2.39 loader and debug symbols,
and Ubuntu noble's git 2.43, which links the pool image's libc, zlib and pcre2;
the test launcher puts it first on PATH with its exec path and templates.
`native.lock.json` pins the additional archives by SHA-256 and byte size.
`python3 tools/buck2/sync.py` generates `pins.bzl` from these locks.
The pool unpacks the archives and resolves symlinks before Buck2 hashes the
output directories. Execution uses read-only action inputs inside the pool's
networkless sandbox, with its private `/tmp`.

The release named by `asset_pool` in `llvm-23.lock` retains the Debian and Ubuntu
packages used by qemu, Valgrind and the link kit. When updating a distro pin,
verify the package's SHA-256 and byte size, upload it under its original
basename, then put the release download URL and the verified values in
`native.lock.json`. Use Debian or Ubuntu snapshots to recover pinned versions
that disappear from the distro mirrors. Keep existing release assets available
for older commits.

## Link kit

`native.lock.json`'s `link_kit` pins the inputs of the link kit
(`//tools/buck2/native-toolchain:kit`, `../buck2/native-toolchain/link_kit.py`),
used for links from an installed compiler:

- Debian's glibc 2.28-10+deb10u1 `libc6` and `libc6-dev` and Linux 4.19
  `linux-libc-dev` for amd64 and arm64, plus the amd64 glibc 2.36 static archives,
  retained in the asset pool;
- LLVM 23.1.5's `libunwind` and `compiler-rt` from its combined source archive;
- Zig's `lib/libc/glibc/abilists` and `lib/libc/darwin/libSystem.tbd` at `bff490a2`.

The installed compiler links ordinary Linux images as static PIE. The static
startup objects (`rcrt1.o`, `crti.o`, `crtn.o`) and libc archives come from
Debian 2.36-9+deb12u14 on x86-64 and the Arm GNU Toolchain 14.3.rel1 sysroot
on arm64. The link uses PIC inputs and the static LLVM unwinder. It roots
`__cxa_thread_atexit_impl` because Rust std references it weakly. Images
whose closure includes an FFI-3 native archive use the dynamic recipe.
Contained Wasm adds no native archive to that closure.

For the dynamic recipe the kit holds `Scrt1.o`, `crti.o`, `crtn.o` and `libc_nonshared.a`
from glibc 2.28 unchanged; stub DSOs for libc, libm, libpthread, libdl, librt,
libutil, libresolv and the loader generated (Zig's `.symver` technique) from
the 2.28 libraries' public versioned symbols with their kinds, sizes, bindings
and default versions, cross-checked against abilists; `crtbeginS.o`/`crtendS.o`
from compiler-rt's `crtbegin.c`/`crtend.c`; and a static `libunwind.a` built with
LLVM's own static configuration against the 2.28 headers. `manifest.json`
records each file's SHA-256, source and flags, the clang and lld versions and
the SHA-256 of `ld.lld` and libLLVM; `digest` (the manifest's SHA-256) is the
kit's identity and enters every build ID. The runtime archive's own
`compiler_builtins` provides every compiler builtin, and the kit supplies the C unwind personality for static glibc.

Each desktop list names its install name or soname, floor and audited symbols.
Darwin names use Mach-O spelling. A class reference lists its literal symbol,
and does not implicitly admit a metaclass. ELF names use `@@` for the default
version and `@` for a non-default version. ELF object rows give their size in bytes.
An installed link names optional stubs only when a reached archive declares them.
The libSystem and glibc runtime stubs also satisfy the runtime's own imports.
The separate audited base list excludes entry points that load libraries by name.
Security is a runtime input for Trust.System and has no audited list.

The [registry](system-libraries.json) supplies the desktop admission names and
install names. The Zig pin checks the curated libSystem list. On the Mac with
Xcode's **26.0** SDK selected, run this from the checkout root (uv supplies PyYAML):

```sh
uv run --script tools/buck2/native-toolchain/darwin_symbols.py --sdk "$(xcrun --sdk macosx26.0 --show-sdk-path)"
```

This regenerates only declarable libraries. The generator checks the SDK version,
follows private and umbrella reexports, and gives direct exports of an admitted
library priority over copies found through another umbrella. It reports the unique
owner of `NSMutableData` and links literal arm64 references to `_realpath` and
`_umask` without rewriting libSystem. Use `--check` to verify the committed files
byte for byte. Commit only the generated `.symbols`.

`:glibc_floor` unpacks the same `libc6` packages as
`<triple>/` loader and library directories for running executables at the
floor through that loader (never a link input).

The iOS rows (`aarch64-apple-ios`, `aarch64-apple-ios-sim`) each hold `libSystem.tbd`,
`CoreFoundation.tbd` and `Security.tbd` from `ios/<library>.symbols` (EMB-6). Both rows
take their platform and floor from the Apple target records. `libSystem` drops the macOS
symbols for operations excluded by EMB-7. The frameworks cover the iOS SecTrust verifier.
For each variant, generate the SDK-link fixture from a built kit:

```sh
python3 tools/buck2/native-toolchain/link_kit.py symbol-fixture \
  --llvm "$LLVM" --kit "$KIT" --target "$TRIPLE" --output "$OBJECT"
```

The object has a retained reference to every export. Link it as a dylib with the
variant's iOS SDK and both frameworks to check the lists against Apple (EMB-9).

```sh
.buck2/bin/buck2 test //tools/buck2/native-toolchain:proof
```

The proof runs clang's version command, links and runs C with the pinned lld,
builds a static AArch64 executable and runs it directly with the input qemu
(no binfmt), links an arm64 Mach-O against the kit's Darwin stubs and checks its
floor, load commands, signature and imports (that an `fsync` import fails to link,
and that only a Keychain read loads Security.framework), then checks the C executable with the input Valgrind and
`VALGRIND_LIB`. It checks the pinned clang/lld versions, requires output markers from both
executables and an explicit zero-error Valgrind summary, then requires
Valgrind to refuse a planted 32-byte leak with exit 97. For iOS it reads the device
verifier object's undefined symbols with `llvm-nm`, checks the EMB-7 removals, and
links the reference object for each variant against the corresponding kit stubs.
A skipped step fails.
Run it after a pin or unpacking change, so the change exercises the tools on a
worker.

Valgrind's declared libc/debug dependency is included in its input tree.
The proof's C executable selects that loader and library directory, and
Valgrind finds the matching symbols beside each ELF in its standard `.debug/`
directory, by the original debuglink and build ID. Absolute
Debian usrmerge links are resolved inside the archive namespace before copying;
the unpack host's loader can never satisfy one of those links.
