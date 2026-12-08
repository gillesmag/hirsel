# Distribution compiler experiments

`product.hcfg` declares the published hosts and their LLVM library paths, the
supported runtime targets and feature variants, and the installed helper
entries and socket names. Stage each host's `hirsel-install-<target>` worker and
`hirsel-launcher-<target>` launcher in the release directory, then run `python3 tools/toolchain-dist/product.py installer
"$RELEASE_TAG" "$RELEASE_DIR" > "$RELEASE_DIR/install.sh"`. The generated script
pins the bootstrap tag and both worker digests. The worker installs the launcher
the signed record names at `bin/hirsel`. `candidate build` and `candidate stage`
qualify the same assets before a record is signed. This reads the checkout's config
projections. For an explicitly local release
build, set `HIRSEL_CONFIG_EXPORTER` to the path printed by
`python3 tools/buck2/bootstrap_config_exporter.py` before running the release
tools.

### Verified kits for Figments

Run on the Linux x86_64 producer with the usual Buck2 pool configuration, a
lane-owned `TMPDIR`, and the shared Hirsel caches. Use full commit SHAs and a
disk-backed output directory. The Figments commit supplies the repin workspace,
including its dependency pins and control and MCP laws.

```sh
python3 tools/toolchain-dist/verified_kit.py "$HIRSEL_SHA" \
  --figments "$FIGMENTS_REPO" --figments-sha "$FIGMENTS_SHA" \
  --output-root "$KIT_ROOT"
```

The producer checks that the Hirsel SHA is in `origin/main` history and runs
the notices check before building the dist kit. The installed compiler binds
`store@1` and `runner@1` offline, records and replays a test to `Sealed`, runs the
Figments fixed-class control law, links the MCP laws with a fresh object store
under the 4 GiB cap, and links two LLVM test batches against the shared cache.

On success, stdout contains one JSON receipt. Use `path`, `version`, `compiler`,
`rev` and `storeFormat` from it in Figments' `hirsel-toolchain.json`. The same
receipt and read-only kit appear together under `<output-root>/<Hirsel SHA>/`.
An identical request verifies the kit digest and returns the receipt. An
existing directory with a mismatched receipt or kit digest causes a refusal.

### First schema 3 catalog publication

`catalog --tool CURRENT migrate-g27 TAG --old-tool PRE_G27 --review REVIEW --key KEY`
advances a reviewed origin snapshot. Binary provenance is the signed record.
Qualification receipts and dated waivers stay with their CI or GitHub evidence.
Use a staged, host-complete schema 3 prerelease or
supply `--envelope SIGNED_CANARY --upload-from SEALED_ASSETS` for the
combined canary path.

The review JSON has these entries.

- `old_verifier` and `new_verifier` each contain the full Git `source` SHA and
  the executable's `sha256`. Record these when building the verifier pair.
  The current verifier's source must match the signed successor commit.
- `successor` contains the exact `tag`, signed `record_sha256` and an
  `install_run` map from every qualified host to the archive SHA-256
  observed by the parallel exact installs.
- `objects` maps the exact commit object address and the affected channel
  object address to `etag`, `sha256` of the full origin body, and `legacy`.
  Use JSON null for the ETag and body digest of a missing object. The
  `legacy` map contains only the reviewed schema 2 selector names and their
  signed record digests. Share one snapshot and ETag across the three slots
  in `releases/v2/channels.json`.

A partial write requires a fresh review of the affected origin objects. A
commit pointer that advanced before a failed channel write now uses the
current verifier. Preserve the existing pointer at any selector whose rank
or order wins, and keep the prior record objects for existing readers.


Each bundle ships `hirsel-exec-helper` for the desktop targets of its runtime
archives. The Linux build links those helpers with the pinned link kit. For
an embedded launch, read `exec_helper` from `hirsel env --json --target TARGET`
and pass the absolute path in `hirsel_embed_config.exec_helper`. If a macOS
app uses App Sandbox, copy the helper into the app as nested code, sign it with
the App Sandbox inherit entitlement, and pass the path of that copy.

The `//tools/buck2:dist` platform and Cargo `--profile dist` use fat LTO and
one codegen unit. The hourly canary builds with `build --thin-lto`
(`hirsel.dist_lto=thin`) and links ThinLTO instead; profiled releases stay fat. The CLI already uses mimalloc v3 (`mimalloc 0.1.52`,
`libmimalloc-sys 0.1.49`, Buck2's v3/static.c fixup). Developer dev/release,
test tools, build scripts, proc macros and native runtime profiles stay unchanged.
No target CPU, panic policy or hot/cold linker grouping is changed.

PGO instruments Rust code, including third-party Rust libraries. The C mimalloc
fixup stays unchanged. Both passes use the same dist platform, resource requests,
fat LTO, strip setting and crate metadata: Buck2's `_metadata` keys symbols by
target and configuration hash. `hirsel.dist_pgo=generate|use` changes action
flags and inputs, not that platform. `profile.profdata` is a declared, ignored
Buck2 source, so its content participates in remote action keys. A checkout lock
serializes profile writers. Do not edit the tree between PGO passes.

Training counts differ from run to run (about 0.02%, from the compiler's own
scheduling), so two builds that each train produce different compilers. A
release therefore never trains. `build --train-profile DIR` instruments, trains
and merges once and writes `DIR/<sha256>.profdata`; `build --pgo
DIR/<sha256>.profdata` takes that file as a pinned input and refuses one whose
bytes do not hash to its name. `--pgo` without a profile is refused: a build
that trains cannot be reproduced, so it is not offered.

Training checks the retained native hello source and builds it with Cranelift and LLVM. Each command uses tools/capped and must return zero with a nonempty `.profraw`. The default CPU is 8; timing cores 12-15 and 28-31 are refused. The program cache is disabled. The matching profile tools come from the pinned Rust llvm-tools archive. `--llvm-profdata` can select an installed matching tool.

The PGO pipeline retains the existing tsrs training structure: instrument, run ordinary source commands, require nonempty profiles, merge, and rebuild with matching symbol metadata.

Set `RELEASE_TAG` for bundle builds. Use an explicit unpublished tag, such as
`v0.0.0-local`, for local builds. The final bundle writes the tag into
the compiler's reserved version slot and records the same version in
`hirsel-build.json` before hashing. The untagged compiler, release std,
and other build actions remain reusable across versions. Apple Silicon
bundles re-sign and verify the stamped compiler before sealing.

To include the signed offline documentation sidecar (`share/hirsel/docs/manifest.v1`,
`index.zst`, and `sections/*.zst`), pass `--docs-signing-key KEY` (or set
`HIRSEL_DOCS_SIGNING_KEY`) with the host-held Ed25519 `Role::Record` PKCS#8 DER key.
On the signing host, `cut pre`/`cut canary` reuse `--key` (and `canary` reuses
`~/.config/hirsel/hirsel-release-rolling.der`) automatically, `linux_cut.build_host`
forwards the key to `build` and runs `pack-release --require-signed-docs --verifier
hirsel-release` so release packing refuses any omitted, tampered, or unverified
sidecar, and `smoke` exercises `hirsel docs search` when the sidecar is present.
GitHub Actions candidate workflows (`release.yml`, `_dist-pipeline.yml`,
`release-macos.yml`) hold no signing key by design and therefore require no new CI
secret.

An unprofiled Linux bundle links on Kiln against the pinned glibc 2.28
sysroot. The profiled build and training use `--local` inside the pinned
manylinux_2_28 image, where the system glibc is 2.28. Source
`linux-release-setup.sh` inside that image before running either command.

`tools/toolchain-dist/build --pgo DIR/<sha256>.profdata --bolt DIR/<sha256>.fdata`
rewrites the PGO-use compiler with the same BOLT options and release workloads
as the engine library, from a pinned BOLT profile. BOLT's training counts
differ from run to run like PGO's (about 0.008%), so, as with PGO, a release
never trains: `--train-profile DIR` writes the BOLT profile beside the PGO one,
trained on the PGO-use compiler that profile builds, and `--bolt` refuses bytes
that do not hash to the name. A BOLT profile is valid only for the exact binary
it was trained on, so `--bolt` requires `--pgo` and the two must come from one
`--train-profile` run at the same source. Training and every build print `dist: BOLT input sha256`; the
digests match when the profile fits. `hirsel-build.json` records
`profdata_sha256` and `fdata_sha256`. Install the pinned tools with
`tools/native-toolchain/install --bolt-tools DIR` and put `DIR/bin` on PATH.
The bundle builds its installed package products after the rewrite, using the
resulting compiler and its build ID. Training instruments the compiler in
16 MiB address groups and merges the profiles. The compiler's DWARF is
decompressed for the rewrite and compressed again for the distribution. The
work directory (`--work`, default `OUTPUT-work`) keeps `bolt/hirsel` (BOLT's input) and
`bolt/hirsel.bolt` (its output). Before the rewrite is kept, BOLT's input and
output each build every M1 program, which the profile never sees (it trains on
the release std and cold LangArena only); the build fails unless each program's
`.text` is byte-identical, and both sides' user CPU time is printed, ungated.
The nightly board builds with `DIST_BOLT=off`, so it never measures this
compiler; the benchmarks page in the separate hirsel-site repository says so. The
compiler is rewritten with `--bolt-info=0`: BOLT's note records its command line, which names temporary
directories. Given one input and one profile, the rewrite is byte-identical.

The aarch64 Linux compiler is not BOLTed. rustc's `aarch64-unknown-linux-gnu`
target links every executable with `--fix-cortex-a53-843419`, which patches
erratum-prone ADRP sequences at their linked addresses; BOLT moves that code and
cannot keep the workaround, and Cortex-A53 hosts (Raspberry Pi 3 and many boards)
are supported. There `--train-profile` writes only the PGO profile, `--bolt` is
refused, and `hirsel-build.json` records no `fdata_sha256`.

The ARM64 link gates run first. `build-linux` starts with `build --check-link
generate` (Nightly: `off`), which links the compiler as the job's first build does,
then runs the glibc gate on it and, on a host whose compiler is BOLTed
(`product.py compiler_bolted`), `llvm-bolt -instrument`. Before any of that,
`tools/ci-dispatch` runs `link-probe/check` on the dispatching machine: Buck2
cross-links a small `std::process` program for `//tools/buck2:dist-aarch64`
with the compiler's dist link flags and the floor sysroot, runs the same glibc
gate, and, when the ARM64 compiler is BOLTed, the pinned ARM64 llvm-bolt in the
release image under qemu. The probe carries one Cortex-A53 erratum 843419 site,
so a link that applies the workaround always shows the veneer BOLT refuses.

After Buck preparation, run `tools/toolchain-dist/link-probe/check --floor` to
link the probe on Kiln with the `dist-floor-x86_64` and `dist-floor-aarch64`
platforms. They use the pinned Debian glibc 2.28 sysroots, GCC startup and
runtime objects, libstdc++ 8 libraries, and the pinned LLD. The LLVM bridge uses
the existing pinned libstdc++ 13 headers against those sysroots. The ARM64 link
also takes the outlined atomic routines from the pinned Arm GNU toolchain.

The stable release workflow starts with a fast `plan` job for the version,
host matrix, notices, installer and compute size gates. It runs the full Linux
suite and calls `_dist-pipeline.yml` for the Linux build, assembly and smoke.
Nightly calls the same workflow with profiles off. Stable Linux builds run
in the pinned manylinux image on clean GitHub runners. Release validation
verifies the published archive checksum before the stable reproducibility
build with the published profiles.

The signing host cuts a prerelease with
`tools/toolchain-dist/cut pre TAG --commit SHA --key KEY`. SHA must be the head
of origin's `release/X.Y.Z` branch, and origin must not have TAG yet. Before any
tag exists the cut judges the main sentinel's finished test cycle at SHA
(`state.json` `tests_finished`) instead of running the Buck tests again, then
runs the release gates and the workspace law board at SHA and builds and smokes
both hosts. It refuses when no finished cycle is at SHA (naming the latest
finished one), when the cycle there is still running or was superseded, and
when that cycle did not run the whole universe (`nightly` leaves included) in
every one of its chunks with a verdict for each leaf. Only that
green verdict pushes the annotated tag, through `tools/ci-dispatch release.yml
TAG --push-tag` from the builder checkout at SHA, so the tag records a passed
gate and a red never burns a version. Without `--key` the cut stops after
pushing the tag. A red leaf or law passes only when it has a ticketed
entry in `tools/ci/known-reds.toml`, matched as `ci/sentinel` matches it; the
pre-release notes list each allowed red with its ticket and owner. Any other red
fails the cut. Stable releases stay strict: every red fails.
A canary checks notices and both exact clean install-and-run results.
Prerelease and canary builds cross-link
both Linux compilers on Kiln with `dist-floor-x86_64` and `dist-floor-aarch64`.
The signing host uses AArch64 binfmt for actions that run the target compiler.
The host checks the glibc floor and smokes a clean container for each
architecture before it publishes. Stable promotion takes `--stable-run RUN` and checks
the full green release and attested exact Linux inventory before it signs a
pointer. Signing keys remain on that host.

The ready-candidate controller runs on the signing host. Start with a
prepared controller checkout and state owned by the signing user. The
`cut prepare COMMIT TAG` (canary) and `cut pre TAG --commit SHA` commands
persist the exact request before building. Run the same command after an
interruption. It keeps two builder worktrees, retains completed host stages,
and marks the candidate ready only after both exact installer smokes pass.
Use `cut status TAG` for the stored result. The prerelease path requires the
sentinel's complete test cycle at SHA and the workspace law board's labels, with
every red in the known-reds baseline.

`cut warm` refreshes canary candidates from origin/main. It resumes the
active generation and coalesces main updates that arrived while it ran. The builder cools down
an identical reported gate or build failure for six hours while its tracked
inputs match. Explicit exact preparations can retry it immediately.
Install the separate `hirsel-release-prepare` user service and timer from
`deploy/toolchain-canary` with the controller at
`~/.local/share/hirsel-release-controller`. A main-push notifier may start
the same service. The preparation service has no signing operation. Set
`HIRSEL_RELEASE_TOOL` to a trusted verifier for the first warm run. The
controller derives the rolling version floor from the signed channels,
and publication refuses a canary that sorts at or below signed pre.

Use `cut canary --key KEY` to promote the newest unexpired ready
ancestor of main. It requests the current head if none is ready.
`--commit SHA` requires that exact source and retains its real wait time.
`cut pre TAG --commit SHA` continues an exact preparation. Until TAG is on
origin a run at another commit discards the old request and its evidence. Once
TAG is on origin only its own ready candidate at the same commit resumes it, and
any other tag is refused. `cut promote TAG --key KEY`
resumes one exact ready candidate, including a partially uploaded GitHub
draft whose inventory matches. Use `cut stage-assets TAG` to pre-upload
ready canary assets or prepare the exact prerelease draft. After
promotion the controller runs a public install on both Linux hosts and
records request-to-install and commit-to-install elapsed time.
`cut probe TAG` measures the local sealed candidate through the same
clean installer, without publication.

For a host-complete prerelease, prepare the exact Darwin artifacts alongside
Linux. Import the successful artifact-only workflow with
`cut stage-darwin TAG RUN`, then use `cut stage-assets TAG --all-hosts` to
create an unpublished draft. The draft's identity covers the two Linux
archives and the Darwin archive, including their split checksum inventories.
Use `cut pre TAG --commit SHA --all-hosts --key KEY` or
`cut promote TAG --all-hosts --key KEY` when the all-host release is approved.

For `v0.4.5-pre` and later prereleases, staging or publishing requires
`stranger-cold-start` on the signing host. It runs the shell installer and
Homebrew in separate Linux containers. The shell installer uses the existing
candidate authority. Homebrew uses a local copy of the tap formula whose archive
URLs and checksums select the sealed candidate. Each install must report the
requested version, create and test a Place, sign in and save and read a note with
the host's Chrome for Testing pair, then add decimal from `https://pkg.hirsel.ai`
and check the same project. The controller retains `stranger-staged.json` with
the release inventory and observed results.

After publication and tap refresh, run
`tools/toolchain-dist/stranger-cold-start TAG --receipt /path/to/stranger-public.json`.
This uses the tagged GitHub installer and the public tap. Once the install guide
selects the tag, repeat with `--installer-url https://hirsel.ai/install.sh` and a
separate receipt for the guide's route.

Dispatch `release-macos.yml` for an existing tag, or dispatch it with
`candidate_tag` and `candidate_commit` on an exact source ref while Linux
builds. Apple Silicon qualification can finish before Linux publication.
Once the signed Linux tag exists, the signing host verifies the exact
source ref, commit, version, host inventory and attestations before
attaching the Mac assets. The original Linux archives, checksums and
signed record digest remain available.

The `assemble` job renders `install.sh` after both native workers are staged
and seals the release inventory. Both hosts test those same script bytes before
publication. Post-publication validation fetches the published installer and
its sums. Scheduled validation also compares the served bytes with the published
asset named by the site's `X-Hirsel-Bootstrap-Tag` response header.

`NOTICES.md` at the repository root is the distribution's notice inventory. It is
generated, never edited: `tools/toolchain-dist/notices.py --write [--bundle DIR]`
derives it from Cargo.lock, Cargo metadata, the Buck link graph,
`tools/native-toolchain/llvm-23.lock` and the locked LLVM source archive.
`--bundle DIR` additionally checks an installation before writing. The archive is
`HIRSEL_LLVM_SOURCE_ARCHIVE`, or the copy under `$XDG_CACHE_HOME/hirsel/llvm-source`,
downloaded from `source_url` and checked against `source_sha256` when absent.
`notice-sources.json` classifies shipped files in `files`. The compiler,
runtime archives and Exec helper name their workspace packages and link roots. The LLVM library,
linker and archive tools name their native pins. A native pin's notices are the
LLVM source tree's license and copyright-bearing files (`native_text_rule`) and the texts of the C and C++
runtimes it links statically. The manylinux_2_28 build host's AlmaLinux
runtime notices and the pinned link kit's source notices are in `licenses/`.

`//:gate-distribution-notices` fails when a crate Cargo.lock
reaches from the shipped workspace packages has no row, when a native row is
not its llvm-23.lock pin, when a vendored text changed, or when the built
installation has a file no `files` class covers or a native file that is not
its pin. A dependency change therefore lands with `notices.py --write`.

Release packaging writes `notices/manifest.json`, `notices/crates/`,
`notices/rust/`, `notices/native/`, `notices/adapted-source/` and a copy of
`NOTICES.md` beside the compiler. Copy or archive the **whole output
directory**, including `notices/`. The GitHub release workflow archives that
directory and publishes it with `SHA256SUMS` and `install.sh`. The installer
puts Hirsel in `~/.hirsel` and exposes a single `hirsel` symlink on `PATH`.
The bare Buck `hirsel-toolchain-dist` target is a build artifact; use
`tools/toolchain-dist/build` for the redistributable output. Packaging recomputes
the whole inventory, refuses when `NOTICES.md` differs, and refuses a bundle
`check_bundle` does not cover.

`notices.py` walks the compiler's and the runtime's configured Buck link edges
and identifies crate archives from source edges, then joins them to locked Cargo
metadata. It excludes build scripts and proc-macro executables, and inventories
linked inputs before dead-code elimination. It reads license-file inputs and all
upstream LICENSE/COPYING/COPYRIGHT/NOTICE files (including nested C and assembly
licenses), plus full text files with embedded copyright or SPDX notices,
from Cargo's cached archives after checking their Cargo.lock SHA-256.
Run Cargo metadata to populate an absent cache. Missing archives, declared
license files, required native texts or Rust notices fail packaging and remove
the incomplete output. No license text is synthesized from a package name or
SPDX identifier. All supplied alternatives are retained without electing an
alternative; a missing Cargo license expression is reported as a manifest gap.
`required_texts` names the explicitly required mimalloc v3 and
ring/BoringSSL/fiat/once_cell texts.

For listed Wasmtime workspace crates that omit their license, packaging fetches
the upstream root license at the exact Git revision recorded in the locked
archive. It checks the crate's source path and declared license, then verifies
the license bytes against the pinned SHA-256. Run
`python3 tools/toolchain-dist/notices.py --check-crates` after Buck preparation
to check both release link graphs and the inventory without building the bundles.

The manifest records the pinned archive provenance, license expressions,
upstream text paths and hashes, source/build-input hashes, and every bundled
file's hash. It has no timestamps, checkout paths or host identifiers. Notice
collection checks that existing file bytes did not change; compiler identity,
ordinary std products remain untouched. `hirsel-build.json` records the
notice manifest hash and a canonical digest of the `core-packages` file map.
The product selects an inventory version and declares its release-specific additions in `product.hcfg`. The build and installer
share `crates/hirsel-distribution/src/tree/host-inventory-v1.hcfg`, which fixes the
minimum role memberships, file kinds and host ABIs for v1. The build writes
`hirsel-host.json` using this contract and the target's installed registration. The archive digest in the release record signs this inventory too.
It lists the platform and catalog, ingress, serving pack host, certificates, Fleet,
storage, and assembly inputs. The assembly role owns the compiler, linker, kit and
host runtime archives. The serving pack role names only `libexec/hirsel/pack_host`.
The launcher starts it on a private order stream with no inherited compiler environment.

Linux x86-64 and arm64 use glibc 2.28 and the system
`libc.so.6`, `libdl.so.2`, `libgcc_s.so.1`, `libm.so.6`, `libpthread.so.0`,
`librt.so.1`, `libstdc++.so.6` and `libz.so.1`.
The x86-64 loader is `/lib64/ld-linux-x86-64.so.2`. The arm64 loader is
`/lib/ld-linux-aarch64.so.1`. These paths and SONAMEs are part of the signed inventory.

Every packaged build renames the prefix and uses the compiler there to create
a project, compile a std-using program with both native backends, and check
both executables' stdout. It restores the prefix after both runs pass and
removes the bundle on failure.

Run `tools/toolchain-dist/build --check-fresh PREFIX` on a host with `readelf`
and `bwrap`. The gate checks bundled ELF symbol versions, loaders, and shared
library names against the declared floor. It then mounts the bundle read-only in an empty
Linux root with just the loader and runtime libraries. From that root it runs
`hirsel new demo && cd demo && hirsel test && hirsel run && hirsel build`, then
executes `./program` and checks the package. It also opens a host operator socket from an
empty state directory in that network-isolated root. The installation's link kit provides
the CRT and link-time libraries.

## The macOS bundle

Buck2 produces the Darwin runtime archives as part of the Linux bundle. On Linux,
export them from an unpacked bundle built at the same commit:

```sh
python3 tools/toolchain-dist/product.py export-runtimes aarch64-apple-darwin \
  /tmp/hirsel-linux /tmp/darwin-runtime-archives
```

Copy that directory to an Apple Silicon Mac with rustup. From a checkout of the
same commit, run:

```sh
RELEASE_TAG=v0.0.0-local tools/toolchain-dist/build --host aarch64-apple-darwin \
  --runtime-archives /tmp/darwin-runtime-archives --output /tmp/hirsel-darwin
```

`darwin_host.py` builds the compiler and Exec helper in Cargo's `dist` profile
against the pinned LLVM tree and generates the Darwin link kit's text stubs. It
installs the six standalone runtime archives and the embedded archive from
`--runtime-archives`. The bundle ships `hirsel`, the linker and archive tools, and `lib/libLLVM.23.1.dylib` from the pinned
tree, the runtimes, Exec helper and link kit for `aarch64-apple-darwin` only, the core and std
images, the toolchain packages and the helpers in `libexec/hirsel/`. The last two
come from `toolchain_programs.py`, which Buck2's bundle runs too. The Mac's system
linker links every host tool (`hirsel` and `libexec/hirsel/store_retain`) against the SDK.
The link kit's stubs hold only the names a Hirsel program may import, so they link the
programs the compiler builds and never a host tool. The Store retain Darwin import
law links the compiled Store adapter and Core runtime against those stubs. The
sync ban also scans the full Rust Store retain host archive. Every Mach-O is
built with `MACOSX_DEPLOYMENT_TARGET` from `link_kit.DARWIN_FLOOR` and carries an
ad-hoc signature. The bundle includes `notices/` and `hirsel-build.json` with the
version, compiler, core package and notice digests. Its crate notices cover the compiler,
runtime and Exec helper's Darwin link inputs.

The manual macOS workflow builds these archives during macOS qualification.
It tests the installation and runs the native smoke on Apple Silicon. Linux
cuts ship the Linux runtimes and have no dependency on this workflow.

The build then checks the bundle, as
`tools/toolchain-dist/build --host aarch64-apple-darwin --check-fresh PREFIX` does
for any unpacked bundle. Each Mach-O's load commands must match its file class:

| File | Linked libraries | LC_RPATH | Other |
|---|---|---|---|
| `hirsel` | libSystem, CoreFoundation, Security | none | |
| `libexec/hirsel/store_retain` | a subset of the compiler's libraries | none | a host tool, linked like the compiler |
| `bin/ld.lld` | libSystem, libc++, libz, `@rpath/libLLVM.23.1.dylib` | `@loader_path/../lib` | same bytes as the pinned tree |
| `bin/llvm-ar`, `bin/llvm-objcopy` | libSystem, libc++, `@rpath/libLLVM.23.1.dylib` | `@loader_path/../lib` | same bytes as the pinned tree |
| `lib/libLLVM.23.1.dylib` | libSystem, libc++, libz | none | id `@rpath/libLLVM.23.1.dylib`, same bytes as the pinned tree |
| the other `libexec/hirsel/*` and the programs the check builds | a subset of the link kit's libraries | none | no initializer entries |
| `<program>.dSYM/.../DWARF/<program>` beside those | nothing | none | MH_DSYM with its program's UUID, unsigned |
| `core-packages/<std>/native/o/**` | nothing | none | MH_OBJECT, unsigned; the final link sets its platform version |

Every signed image is a thin arm64 file with LC_UUID, minos at the
floor, no segment whose maximum protection is both writable and executable, and a
signature that passes `codesign -v --strict`; a Mach-O of no class fails.
Without `MACOSX_DEPLOYMENT_TARGET`, rustc 1.99 stamps minos 11.0. The check then packs the bundle,
unpacks it into an empty read-only prefix and runs the fresh-machine sequence above
under `env -i` (PATH holding only the prefix, `/usr/bin` and `/bin`), then builds
the relocation program on both backends and checks every program it built.

`tools/toolchain-dist/check-repro --tag TAG --archive hirsel-TAG-x86_64-unknown-linux-gnu.tar.gz
--pgo <sha256>.profdata --bolt <sha256>.fdata --output DIR` rebuilds the tag in a
fresh local checkout with separate Buck2 state, from the release's own pinned
profiles, and keeps the bundle under `DIR/rebuilt`. It compares every archive
member with the rebuild: paths, kinds, permission bits, link targets and bytes,
reporting the first differing byte offset in each changed file, starting at zero.
Two rebuilds that agree with each other say nothing about what ships, so the
archive is always one side. Run it inside the release image, as the `repro` job does.
It then builds the host release std and compute runtime at 1, 2 and 8 jobs.
It compares release std paths and bytes, checks each `compute-rt.a`
against the shipped archive, and compares the scratch build stores by their visible
keys and exact payload bytes.
`check-repro --output DIR --std-jobs PREFIX` runs this jobs comparison with an
installed bundle and the checkout's pinned LLVM tools. Linux CI passes its
build-tree compiler and supplies the shipped kit with `--compute-kit`.
Pass `--llvm-source` to reuse a local copy of the pinned source archive.

Prior art: Rust release packaging at rust-lang/rust
`a7c37f9f0ee5e93396106e9de20f4a86b4154e63`,
`src/bootstrap/src/core/build_steps/dist.rs:678-697`, installs generated HTML
copyright inventories and the accompanying REUSE license directory. We retain
the pinned toolchain's `COPYRIGHT-library.html` and its complete `licenses/`
directory for the linked Rust libraries, instead of the compiler-wide inventory
for an unshipped rustc executable. Crate text selection follows the upstream
archive and its Cargo license-file declaration; ring 0.17.14 `LICENSE:1-9`
explicitly points to BoringSSL, ISC and once_cell texts. This differs from a
single chosen-license report: keeping all upstream texts preserves multiple
licenses and nested native notices without making a legal-policy choice.

Focused checks:

```sh
.buck2/bin/buck2 test //:gate-distribution-notices
python3 tools/tests/native_toolchain.py
```

For Wasmtime archives that omit `LICENSE`, `notice-sources.json` specifies the
upstream package paths and license checksum. The notice generator uses the VCS
revision from each locked archive and verifies the upstream license text against
that checksum. The manifest records each omission, checksum and upstream URL.
