"""First-party Rust library, binary, build script, and test rules.

Every first-party target is in the root package, so `srcs` keep their
repository paths inside a compile action and relative `include_str!` paths
resolve as they do under Cargo.

Tests run as Cargo runs them, from their package's directory. Every compiled
path Cargo makes absolute is relative to that directory instead (set with
rustc's `--env-set`, which wins over the absolute sandbox path the prelude
would give): `env!("CARGO_MANIFEST_DIR")` is `../../crates/<crate>`, which
names the crate from any package directory, locally or on the pool, and so do
CARGO_TARGET_TMPDIR and CARGO_BIN_EXE_<name>.
"""

load("@root//tools/toolchain-dist:product.bzl", "BUCK_HOST")
load(":platforms.bzl", "CLIPPY_REQUEST", "PROBE_CPUS", "budget_constraint", "compile_request", "doctest_properties", "dist_compile_request", "floor_exec", "pool_budget_name", "test_budget_name", "test_executor", "test_request", "test_memory_limit")
load(":test_requirements.bzl", "FILE_RING_TEST_CASES", "GATE_TEST_CASES", "HOST_TEST_BINARIES", "NAMESPACE_TEST_CASES", "NATIVE_EXEC_TEST_CASES", "OPENAT2_TEST_CASES", "OPERATOR_ROOT_TEST_CASES", "host_case_target", "PACK_CASE_FILES", "PACK_RECIPE_FILES", "PACK_SUITE", "PARALLEL_TEST_SHARDS", "PERF_TEST_CASES", "PLACE_INSTALL_CASES", "POOL_TEST_CASES", "USER_SCOPE_TEST_CASES")
load(":exec_sizes.bzl", "COMPILE_CLASSES", "COMPILE_REQUESTS")
load(":leaf_timeouts.bzl", "LEAF_TIMEOUTS_S", "LEAF_TIMEOUT_DEFAULT_S")
load(":profile.bzl", "runtime_profile_flags", "workspace_profile_flags")
load(":runtime_archives.bzl", _hirsel_exec_helpers = "hirsel_exec_helpers")
load("@toolchains//:llvm.bzl", "llvm_for_target")
load("@prelude//rust:cargo_package.bzl", "get_reindeer_platforms")
load("@prelude//utils:selects.bzl", "selects")
load("@prelude//rust:rust_toolchain.bzl", "RustToolchainInfo")

def cargo_platforms(values):
    """Use the same target configuration names as Reindeer's external rules."""
    default = [] if type(values.values()[0]) == "list" else None
    return selects.apply(get_reindeer_platforms(), lambda platform: values.get(platform, default))

# Cargo gives integration tests an existing, private scratch directory; this is
# its repository-relative stand-in, created by the test launcher.
TEST_TMPDIR = "buck-out/tmp/cargo-target-tmpdir"
# Work files of an action go in Buck's per-action scratch directory, never in a
# declared output: remote execution uploads every output, and the toolchain
# packages action's work tree alone was 420,500 files and 5.5 GiB, which took
# the worker 431 s to upload. Buck creates the directory empty for each run,
# locally and on RE, and uploads nothing from it. The prefix sets $scratch;
# mkdir covers a worker that drops empty input directories.
SCRATCH_SH = (
    'mkdir -p "$BUCK_SCRATCH_PATH"; scratch="$(cd "$BUCK_SCRATCH_PATH" && pwd)"; ' +
    'export XDG_CACHE_HOME="$scratch/cache" XDG_STATE_HOME="$scratch/state"; '
)

# An integration test's CARGO_BIN_EXE_<name> is compiled in as
# `<BIN_EXE_DIR>/<harness>/<name>`, which the test launcher links to the
# binary the test run carries. With `$(location)` in the harness's flags each
# binary was an input of the harness compile: one harness link waited for
# five whole-compiler links and fetched their 974 MB on its worker, though
# rustc reads only the path.
BIN_EXE_DIR = "buck-out/tmp/cargo-bin-exe"

# `-c hirsel.tests=host` explicitly opts into execution on the invoking host;
# `-c hirsel.tests=focus` uses one CPU unless a target requires an exact count.
TESTS_ON_HOST = read_root_config("hirsel", "tests", "pool") == "host"
DIST_BOLT = read_root_config("hirsel", "dist_bolt", "off")
if DIST_BOLT not in ["off", "link", "use"]:
    fail("hirsel.dist_bolt must be off, link or use")

def request(binary):
    return [str(field) for field in test_request(binary)]

def test_platform(binary):
    """The invoking host, or the measured pool request for `binary`."""
    return [budget_constraint("host" if TESTS_ON_HOST or binary in HOST_TEST_BINARIES else test_budget_name(binary))]

def _from_package(manifest_dir, path):
    """`path`, relative to the repository root, as seen from `manifest_dir`."""
    return "../" * len(manifest_dir.split("/")) + path

def _cargo_env(package_name, crate, version):
    numbers = version.split("-")[0].split(".")
    return {
        "CARGO_CRATE_NAME": crate,
        "CARGO_PKG_NAME": package_name,
        "CARGO_PKG_VERSION": version,
        "CARGO_PKG_VERSION_MAJOR": numbers[0],
        "CARGO_PKG_VERSION_MINOR": numbers[1],
        "CARGO_PKG_VERSION_PATCH": numbers[2],
        # Clippy looks for clippy.toml from CLIPPY_CONF_DIR, else
        # CARGO_MANIFEST_DIR, upwards. The workspace's is at the root, which
        # each Clippy twin carries as a source, as under Cargo; compiled code
        # sees the `--env-set` CARGO_MANIFEST_DIR.
        "CLIPPY_CONF_DIR": ".",
    }

# A first-party binary finds the engine libLLVM (llvm-files/engine, the lock's
# `engine_llvm`) and then the libraries bundled for the pinned tree
# (llvm-files/lib: the engine's libz) in the tree's source directory, from its
# own buck-out location (buck-out/v2/<art|gen>/<cell>/<configuration>/__<target>__/<binary>),
# also when a test runs it with a cleared environment. DT_RPATH, unlike
# DT_RUNPATH, also serves libLLVM's own dependencies. Tests on the pool carry
# both directories (toolchains//:llvm-libraries).
def _llvm_rpath(target):
    tree = "/../../../../../../tools/buck2/toolchains/" + target.tree
    if target.macho:
        return ["-Clink-arg=-Wl,-rpath,@loader_path{}/{}".format(tree, target.engine_dir)]
    base = "$ORIGIN" + tree
    return [
        "-Clink-arg=-Wl,--disable-new-dtags",
        "-Clink-arg=-Wl,-rpath,{}/{}:{}/{}".format(base, target.engine_dir, base, target.library.rsplit("/", 1)[0]),
    ]

LLVM_RPATH = llvm_for_target(_llvm_rpath)

# Line tables were 61% of a whole-compiler executable (128 of 210 MB), which
# every link uploads to the cache and every test run fetches. lld compresses
# them; std's backtraces read zlib sections (zstd ones lose file and line), so
# failing tests keep their locations.
# A resident compiler is named by its linker build ID (reuse.rs
# executable_identity); without the note it hashes the whole executable on
# every load. The bootstrap clang does not pass --build-id by default.
# The pinned static LLD has no zlib. Keep plain sections in the floor links
# and on native ARM64 hosts.
EXECUTABLE_LINK_FLAGS = select({
    "root//tools/buck2:dist_glibc_floor": [],
    "DEFAULT": [] if BUCK_HOST == "aarch64-unknown-linux-gnu" else [
        "-Clink-arg=-Wl,--compress-debug-sections=zlib",
    ],
}) + [
    "-Clink-arg=-Wl,--build-id=sha1",
]

# cargo-fuzz's instrumentation for libFuzzer: an inline 8-bit counter and a PC
# table entry per edge, and compare tracing for its mutator.
DECODER_FUZZ_COVERAGE = [
    "-Cpasses=sancov-module",
    "-Cllvm-args=-sanitizer-coverage-level=4",
    "-Cllvm-args=-sanitizer-coverage-inline-8bit-counters",
    "-Cllvm-args=-sanitizer-coverage-pc-table",
    "-Cllvm-args=-sanitizer-coverage-trace-compares",
]

# The unit harnesses that own a Rust decoder cohort of nightly discovery.
DECODER_FUZZ_HOSTS = [
    "hirsel-pkg-unittest",
    "hirsel-pkg-registry-unittest",
    "hirsel-core-net-unittest",
    "hirsel-data-unittest",
    "hirsel-mod-unittest",
]

def _env_set(key, value):
    return "--env-set={}={}".format(key, value)

def _compile_constraints(name, dist_link = False):
    pool = [budget_constraint(pool_budget_name(*dist_compile_request(name)))]
    dist = floor_exec(pool) if dist_link else pool
    return select({
        "root//tools/buck2:profile_release": [budget_constraint(pool_budget_name(*compile_request("release", name)))],
        "root//tools/buck2:profile_dist": dist,
        "root//tools/buck2:profile_runtime": [budget_constraint(pool_budget_name(*compile_request("release", name)))],
        "root//tools/buck2:profile_profiling": [budget_constraint(pool_budget_name(*compile_request("release", name)))],
        "DEFAULT": [budget_constraint(pool_budget_name(*compile_request("dev", name)))],
    })

def _release_codegen_units(name):
    # A measured release compile's codegen units match its reservation, and a
    # one-CPU compile keeps two: its slot share covers them
    # (action_sizes_from_log.py). Unmeasured targets keep Cargo's defaults.
    parts = name.split("-features-")
    name = parts[0] + parts[1][12:] if len(parts) == 2 else name
    # Core request measurements favor one unit: all 18 product requests save
    # 2.92-4.17K instructions/line; both all-source controls improve. This
    # release-only exception retains the measured compile reservations.
    # The four support libraries add 0.05-0.15K savings per product line.
    # The driver is not in it: its one unit cost a 7:25 RE rlib compile at the
    # head of every driver-changing build, and reservation-sized units take
    # 4:06 while the paired product requests change -0.15..+0.08% marginal
    # instructions/token and the M1 and std corpora -0.1%.
    if name in ["hirsel-core-front", "hirsel-core-materialize", "hirsel-core-ir", "hirsel-core-syntax", "hirsel-core-resolve", "hirsel-core-ids", "hirsel-core-layout"]:
        return ["-Ccodegen-units=1"]
    if name not in COMPILE_REQUESTS["release"] and not (PROBE_CPUS and name in COMPILE_CLASSES["release"]):
        return []
    return ["-Ccodegen-units={}".format(max(2, compile_request("release", name)[0]))]

# A dev compile splits its code into 16 units, Cargo's non-incremental default,
# whatever its reservation: LLVM then spreads the units over the reserved CPUs
# instead of waiting on the largest of two to four. A compile that reserves
# more than one CPU also runs rustc's front end on that many threads. On types
# edits, alternated with the reservation-sized units (median execution): the rc
# rlib 37 -> 20 s, validate 48 -> 35 s, lir 30 -> 22 s, types 15 -> 8.5 s, the
# driver `it` harness 14.5 -> 10 s, rc metadata 8 -> 4 s.
DEV_CODEGEN_UNITS = 16

def _dev_codegen(name):
    cpus = compile_request("dev", name)[0]
    return ["-Ccodegen-units={}".format(DEV_CODEGEN_UNITS)] + (["-Zthreads={}".format(cpus)] if cpus > 1 else [])

def _codegen_flags(name):
    return select({
        "root//tools/buck2:profile_release": _release_codegen_units(name),
        "root//tools/buck2:profile_dist": [],
        "root//tools/buck2:profile_runtime": [],
        "root//tools/buck2:profile_profiling": _release_codegen_units(name),
        "DEFAULT": _dev_codegen(name),
    })

_FAULT_CFG = "root//tools/buck2:fault_laws_enabled"
_DISTRIBUTION_FAULT_WORKER = "hirsel-distribution-example-fault-worker"
_FAULT_PROTOCOL = "hirsel-test-platform-fault-protocol"
_FAULT_PACKAGES = ["hirsel-cli", "hirsel-cli-bin", "hirsel-cli-launcher", "hirsel-cli-package", "hirsel-core-rt", "hirsel-driver-tests", "hirsel-launch", "hirsel-pkg", "hirsel-pkg-registry", "hirsel-resolver", "hirsel-rt-host", "hirsel-rt-kernel", "hirsel-rt-reactor", "hirsel-test-platform", "hirsel-test-runner"]

def _flags(manifest_dir, extra = [], host_code = False, target = None):
    if target in [_DISTRIBUTION_FAULT_WORKER, _FAULT_PROTOCOL]:
        extra = extra + ["--check-cfg=cfg(hirsel_fault_laws)", "--cfg=hirsel_fault_laws"]
    elif manifest_dir.rsplit("/", 1)[-1] in _FAULT_PACKAGES:
        extra = extra + ["--check-cfg=cfg(hirsel_fault_laws)"] + select({
            _FAULT_CFG: ["--cfg=hirsel_fault_laws"], "DEFAULT": [],
        })
    if manifest_dir == "crates/hirsel-driver-tests":
        extra = extra + ["--check-cfg=cfg(test)"]
    if manifest_dir in ["crates/hirsel-llvm", "crates/hirsel-llvm-lazy"]:
        extra = extra + ["--check-cfg=cfg(hirsel_lazy_core)"]
    if manifest_dir == "crates/hirsel-llvm-lazy":
        extra = extra + ["--cfg=hirsel_lazy_core"]
    return ["-Zunstable-options", _env_set("CARGO_MANIFEST_DIR", _from_package(manifest_dir, manifest_dir))] + extra + workspace_profile_flags(host_code) + (_codegen_flags(target) if target else []) + runtime_profile_flags(manifest_dir.split("/")[-1].replace("-", "_"))

def _compile_env(package_name, crate, version, build_script):
    env = _cargo_env(package_name, crate, version)
    if package_name == "hirsel-rt-reactor":
        for key, variable in [
            ("send_messages", "HIRSEL_NET_SEND_MESSAGES"),
            ("iovecs", "HIRSEL_NET_IOVECS"),
        ]:
            value = read_root_config("host.net", key)
            if value != None:
                env[variable] = value
    if package_name == "hirsel-llvm-lazy":
        env["OUT_DIR"] = "$(location //crates/hirsel-llvm-lazy/bridge:image)"
    if build_script != None:
        env = selects.apply(build_script, lambda script: env | ({"OUT_DIR": "$(location {})".format(script)} if script else {}))
    return env

# `-c hirsel.clippy=true` (tools/buck2/clippy.py) declares every Rust target's
# Clippy twin `<name>-clippy`: the same rule and attributes on a measured 1 CPU
# platform. Buck2 gives a target one execution platform, so Clippy
# on the target itself reserves its whole compile request. The twin shares its
# target's dependencies and sources: building its `[clippy.txt]` runs Clippy
# and nothing the build has not already run. Without the option the twins do
# not exist, so `buck2 build //...` never compiles them.
CLIPPY_TWINS = read_root_config("hirsel", "clippy", "false") == "true"

# The runtime crates take calls from C: a panic there unwinds into a foreign
# frame, and a disallowed method trusts foreign bytes. Their libraries' Clippy
# twins refuse both; a site that no input reaches expects the lint with its proof.
RUNTIME_CLIPPY_DENY = ["hirsel_core_rt", "hirsel_rt_contained", "hirsel_rt_host", "hirsel_rt_kernel"]
RUNTIME_CLIPPY_LINTS = ["-Dclippy::" + lint for lint in ["disallowed_methods", "expect_used", "missing_safety_doc", "panic", "unreachable", "unwrap_used"]]

def _rust(rule, name, **attrs):
    if name in [_DISTRIBUTION_FAULT_WORKER, _FAULT_PROTOCOL]:
        attrs["labels"] = attrs.get("labels", []) + ["hirsel_fault_laws"]
    elif attrs.get("crate_root", "").split("/")[1:2] in [[package] for package in _FAULT_PACKAGES]:
        attrs["labels"] = attrs.get("labels", []) + select({_FAULT_CFG: ["hirsel_fault_laws"], "DEFAULT": []})
    if attrs.get("crate_root", "").startswith("crates/hirsel-distribution/"):
        trust = ["tools/toolchain-dist/release-trust/" + file for file in ["keys.json", "root.pub"]]
        attrs["srcs"] = selects.apply(attrs["srcs"], lambda paths: [p for p in paths if p not in trust])
        attrs["mapped_srcs"] = {"//tools/toolchain-dist:" + path.removeprefix("tools/toolchain-dist/"): path for path in trust}
    if attrs.get("crate") == "hirsel_core_ids":
        attrs["features"] = attrs.get("features", []) + select({
            "root//tools/buck2:front_observer_enabled": ["front-observer"], "DEFAULT": [],
        })
        if read_root_config("hirsel", "dev_diagnostics", "false") == "true":
            attrs["features"] = attrs["features"] + ["dev-diagnostics"]
        else:
            attrs["features"] = attrs["features"] + select({
                "root//tools/buck2:dev_diagnostics_enabled": ["dev-diagnostics"], "DEFAULT": [],
            })
    rule(name = name, **attrs)
    if CLIPPY_TWINS:
        twin = attrs | dict(exec_compatible_with = [budget_constraint(pool_budget_name(*CLIPPY_REQUEST))], visibility = ["PUBLIC"])
        twin["srcs"] = selects.apply(attrs["srcs"], lambda paths: paths + ["clippy.toml"])
        twin.pop("doctests", None)
        twin.pop("labels", None)
        if rule == native.rust_library and attrs.get("crate") in RUNTIME_CLIPPY_DENY:
            twin["rustc_flags"] = attrs["rustc_flags"] + RUNTIME_CLIPPY_LINTS
        rule(name = name + "-clippy", **twin)

# The distribution compiler's link. dist_link_probe links a small program the
# same way, so tools/ci-dispatch checks an ARM64 link in minutes.
DIST_COMPILER_LINK_FLAGS = select({
    "root//tools/buck2:profile_dist": ["-Clinker-features=-lld"] + select({
        "root//tools/buck2:dist_glibc_floor": [],
        "DEFAULT": ["-Clink-arg=-fuse-ld=bfd"],
    }) + (["-Clink-arg=-Wl,--emit-relocs"] if DIST_BOLT != "off" else []),
    "DEFAULT": [],
})

def dist_link_probe(name, crate_root, srcs):
    """A std::process program linked as the distribution compiler is: its
    profile, link flags and floor link execution (tools/toolchain-dist/link-probe)."""
    _rust(
        native.rust_binary,
        name = name,
        crate = name.replace("-", "_"),
        crate_root = crate_root,
        srcs = srcs,
        edition = "2024",
        rustc_flags = _flags(native.package_name(), EXECUTABLE_LINK_FLAGS + DIST_COMPILER_LINK_FLAGS),
        exec_compatible_with = _compile_constraints(name, dist_link = True),
        visibility = ["PUBLIC"],
    )

def hirsel_library(name, crate, crate_root, srcs, features, deps, manifest_dir, package_name, version, edition, build_script = None, staticlib = False, doctests = False):
    """A workspace library. With `doctests` it is also the test of its
    documentation examples, as `cargo test` runs them (label `doctest`)."""
    if package_name == "hirsel-core-driver":
        driver_srcs = srcs
        srcs = selects.apply(features, lambda enabled: driver_srcs if "native-test-fixtures" in enabled else [
            path for path in driver_srcs if not path.startswith("crates/hirsel-core-driver/tests/support/")
        ])
    elif package_name == "hirsel-core-rt":
        # Only the standalone runtime defines the global allocator in lib.rs.
        runtime_srcs = srcs
        srcs = selects.apply(features, lambda enabled: runtime_srcs if "standalone" in enabled else [
            path for path in runtime_srcs if path != "crates/hirsel-core-rt/src/standalone_allocator.rs"
        ])
    if package_name in ["hirsel-cli", "hirsel-cli-launcher", "hirsel-launch", "hirsel-pkg", "hirsel-rt-host", "hirsel-test-runner"]:
        deps = deps + select({_FAULT_CFG: ["//:hirsel-test-platform"], "DEFAULT": []})
    if package_name == "hirsel-rt-host":
        deps = deps + select({_FAULT_CFG: ["//:hirsel-client"], "DEFAULT": []})
    _rust(
        native.rust_library,
        name = name,
        crate = crate,
        crate_root = crate_root,
        srcs = srcs,
        features = features,
        deps = deps,
        edition = edition,
        env = _compile_env(package_name, crate, version, build_script),
        rustc_flags = _flags(manifest_dir, target = name),
        exec_compatible_with = _compile_constraints(name),
        doctests = doctests,
        doc_remote_execution = doctest_properties() if doctests else None,
        labels = ["doctest"] if doctests else [],
        visibility = ["PUBLIC"],
    )

def hirsel_binary(name, bin_name, crate, crate_root, srcs, features, deps, manifest_dir, package_name, version, edition, build_script = None):
    if name == _DISTRIBUTION_FAULT_WORKER:
        deps = deps + ["//:" + _FAULT_PROTOCOL]
    link_flags = DIST_COMPILER_LINK_FLAGS if name == "hirsel-cli-bin-hirsel" else []
    rpath = [] if package_name == "hirsel-distribution" or bin_name in ("hirsel-pack-host", "hirsel-worker") else LLVM_RPATH
    env = selects.apply(
        _compile_env(package_name, crate, version, build_script),
        lambda env: env | {"CARGO_BIN_NAME": bin_name},
    )
    _rust(
        native.rust_binary,
        name = name,
        crate = crate,
        crate_root = crate_root,
        srcs = srcs,
        features = features,
        deps = deps,
        edition = edition,
        env = env,
        rustc_flags = _flags(manifest_dir, rpath + EXECUTABLE_LINK_FLAGS + link_flags, target = name),
        exec_compatible_with = _compile_constraints(name, dist_link = True),
        visibility = ["PUBLIC"],
    )
    if bin_name == "hirsel-exec-helper" and package_name == bin_name:
        # The same Rust main, archived so the distribution can cross-link it
        # against the pinned desktop link kits.
        archive = name + "-archive"
        hirsel_library(archive, crate, crate_root, srcs, features, deps, manifest_dir, package_name, version, edition)
        _hirsel_exec_helpers(archive)

def native_tool_inputs():
    """The unpacked toolchains a native test reads, as `HIRSEL_TOOLCHAIN_<TARGET>`: the
    launcher sets the variables of `native-toolchain/environment.tsv` from them."""
    return {
        "HIRSEL_TOOLCHAIN_" + name.replace("-", "_").upper(): "root//tools/buck2/native-toolchain:" + name
        for name in ["arm", "qemu", "valgrind", "git", "kit", "glibc_floor"]
    }

# An integration test crate (tests/) is test bodies over libraries that stay at
# the checked O3 with assertions. Its own code is glue: at O0 it compiled 2.4x
# faster (driver `it`, 131 s to 55 s on the pool) and its 60-shard sample ran no
# slower (585 s against 636 s), with the same results. Unit test crates compile
# the library itself and keep O3.
def _test_crate_flags(crate_root):
    if "/tests/" not in crate_root:
        return []
    return select({"root//tools/buck2:profile_checked": ["-Copt-level=0"], "DEFAULT": []})

def hirsel_test(name, crate, crate_root, srcs, features, deps, manifest_dir, package_name, version, edition, build_script = None, bin_exes = {}, data = [], files_env = {}, native_tools = False):
    """A libtest harness (`rustc --test`) and the test that runs it.

    `bin_exes` are the package's binaries, as Cargo's CARGO_BIN_EXE_<name>.
    `data` are the files the test reads at run time.
    """
    harness = name + "-harness"
    bin_exe_dir = "{}/{}".format(BIN_EXE_DIR, harness)
    exes = [_env_set("CARGO_BIN_EXE_" + bin, _from_package(manifest_dir, "{}/{}".format(bin_exe_dir, bin))) for bin in sorted(bin_exes)]
    _rust(
        native.rust_binary,
        name = harness,
        incoming_transition = "root//tools/buck2:fault_law_test_transition" if package_name in ["hirsel-cli", "hirsel-cli-launcher", "hirsel-cli-package", "hirsel-test-platform"] and name.endswith("-unittest") else "root//tools/buck2:test_tool_transition",
        crate = crate,
        crate_root = crate_root,
        srcs = srcs,
        features = features,
        deps = deps,
        edition = edition,
        env = _compile_env(package_name, crate, version, build_script),
        rustc_flags = _flags(manifest_dir, ["--test", _env_set("CARGO_TARGET_TMPDIR", _from_package(manifest_dir, TEST_TMPDIR))] + exes + LLVM_RPATH + EXECUTABLE_LINK_FLAGS, target = harness) + _test_crate_flags(crate_root),
        exec_compatible_with = _compile_constraints(harness),
        visibility = ["PUBLIC"],
    )
    if name == "hirsel-rt-contained-unittest":
        # Explicit release measurements with the same fixtures as the laws.
        native.rust_binary(
            name = "wasm-import-floor",
            incoming_transition = "root//tools/buck2:release_tool_transition",
            crate = crate,
            crate_root = crate_root,
            srcs = srcs,
            features = features,
            deps = deps,
            edition = edition,
            env = _compile_env(package_name, crate, version, build_script),
            rustc_flags = _flags(manifest_dir, ["--test"] + EXECUTABLE_LINK_FLAGS, target = harness),
            exec_compatible_with = _compile_constraints(harness),
            labels = ["gate"],
            visibility = ["PUBLIC"],
        )
    if name == "hirsel-core-rt-unittest":
        # Cross harness is opt-in, not a host test/tool or a shipping archive.
        # Same sources/deps as the ordinary harness, with real ARM cfg/std/link.
        native.rust_binary(
            name = "hirsel-core-rt-aarch64-harness",
            incoming_transition = "root//tools/buck2:aarch64_test_tool_transition",
            crate = crate,
            crate_root = crate_root,
            srcs = srcs,
            features = features,
            deps = deps,
            edition = edition,
            env = _compile_env(package_name, crate, version, build_script),
            rustc_flags = _flags(manifest_dir, ["--test"], target = "hirsel-core-rt-aarch64-harness"),
            exec_compatible_with = _compile_constraints("hirsel-core-rt-aarch64-harness"),
            labels = ["gate"],
            visibility = ["PUBLIC"],
        )
    if name in DECODER_FUZZ_HOSTS:
        # Nightly decoder discovery's libFuzzer hosts (tools/decoder-fuzz): a
        # unit harness's sources and dependencies again, under cfg(fuzzing),
        # with sanitizer coverage in that crate and the pinned libFuzzer
        # runtime. Each is opt-in: no test rule names it, so its different
        # flags key a separate compile that pre-push selection never builds.
        native.rust_binary(
            name = package_name + "-decoder-fuzz",
            incoming_transition = "root//tools/buck2:test_tool_transition",
            crate = crate,
            crate_root = crate_root,
            srcs = srcs,
            mapped_srcs = {"root//tools/decoder-fuzz:host_target.rs": "tools/decoder-fuzz/host_target.rs"},
            features = features,
            deps = deps + ["root//tools/decoder-fuzz:libfuzzer"],
            edition = edition,
            env = _compile_env(package_name, crate, version, build_script),
            # Line tables (after the profile's -Cdebuginfo=0) name each counter's reader line.
            rustc_flags = _flags(manifest_dir, ["--test", "--cfg=fuzzing", _env_set("CARGO_TARGET_TMPDIR", _from_package(manifest_dir, TEST_TMPDIR))] + exes + DECODER_FUZZ_COVERAGE + LLVM_RPATH + EXECUTABLE_LINK_FLAGS, target = harness) + ["-Cdebuginfo=line-tables-only"],
            exec_compatible_with = _compile_constraints(harness),
            labels = ["gate"],
            visibility = ["PUBLIC"],
        )
    common = dict(
        harness = ":" + harness,
        args = [],
        data = data,
        files_env = files_env,
        bin_exes = bin_exes,
        bin_exe_dir = bin_exe_dir,
        llvm = "root//tools/buck2/native-toolchain:llvm",
        llvm_libraries = "toolchains//:llvm-libraries",
        native_tools = native_tool_inputs() if native_tools else {},
        cwd = manifest_dir,
        test_binary = name,
        request = request(name),
        visibility = ["PUBLIC"],
    )
    perf_cases = PERF_TEST_CASES.get(name, [])
    namespace_cases = NAMESPACE_TEST_CASES.get(name, [])
    file_ring_cases = FILE_RING_TEST_CASES.get(name, [])
    user_scope_cases = USER_SCOPE_TEST_CASES.get(name, [])
    host_cases = OPENAT2_TEST_CASES.get(name, []) + perf_cases + namespace_cases + file_ring_cases + user_scope_cases
    pool_cases = POOL_TEST_CASES.get(name, [])
    install_cases = PLACE_INSTALL_CASES.get(name, {})
    if name == PACK_SUITE:
        common["files_env"] = {key: files_env[key] for key in PACK_RECIPE_FILES}
    if install_cases:
        common["files_env"] = {key: value for key, value in files_env.items() if key != "HIRSEL_PLACE_TEST_INSTALL"}
    selection_env = {"HIRSEL_TEST_HOST_CASES": " ".join(host_cases)} if host_cases else {}
    if pool_cases:
        selection_env["HIRSEL_TEST_POOL_CASES"] = " ".join(pool_cases)
    gate_cases = sorted(GATE_TEST_CASES.get(name, {}))
    if gate_cases:
        selection_env["HIRSEL_TEST_GATE_CASES"] = " ".join(gate_cases)
    shard_count = PARALLEL_TEST_SHARDS.get(name, 1)
    sharded = bool(host_cases or pool_cases or shard_count > 1)
    ordinary_targets = []
    for index in range(shard_count):
        target = "{}-shard-{}".format(name, index + 1) if sharded else name
        ordinary_targets.append(":" + target)
        shard_env = dict(selection_env)
        if shard_count > 1:
            shard_env["HIRSEL_TEST_SHARD_COUNT"] = str(shard_count)
            shard_env["HIRSEL_TEST_SHARD_INDEX"] = str(index)
        _rust_test(
            name = target,
            labels = ["local-execution"] if name in HOST_TEST_BINARIES else [],
            exec_compatible_with = test_platform(name),
            pool = not (TESTS_ON_HOST or name in HOST_TEST_BINARIES),
            extra_env = shard_env,
            **common
        )
    isolated_common = {key: value for key, value in common.items() if key != "args"}
    if name == PACK_SUITE:
        isolated_common["files_env"] = {}
    # The Place install is read only by the bodies that install a Place; a
    # listing runs no body and a delegated-cgroup case installs none.
    without_place = dict(isolated_common, files_env = {key: value for key, value in isolated_common["files_env"].items() if key != "HIRSEL_PLACE_TEST_INSTALL"})
    if sharded:
        _rust_test(
            name = name + "-inventory",
            args = ["--list"],
            labels = [],
            exec_compatible_with = test_platform(name),
            pool = not TESTS_ON_HOST,
            **{key: value for key, value in without_place.items() if key != "test_binary"}
        )
    pool_targets = []
    for index, case in enumerate(pool_cases):
        target = "{}-shard-{}".format(name, index + shard_count + 1)
        pool_targets.append(":" + target)
        case_files = common["files_env"]
        if name == PACK_SUITE:
            case_files = {key: files_env[key] for key in PACK_CASE_FILES[case]}
        if case in install_cases:
            case_files = dict(case_files, HIRSEL_PLACE_TEST_INSTALL = install_cases[case])
        _rust_test(
            name = target,
            args = ["--exact", case],
            labels = ["dedicated-pool-case"],
            exec_compatible_with = test_platform(name),
            pool = not TESTS_ON_HOST,
            extra_env = {"HIRSEL_TEST_DEDICATED_CASE": case},
            **dict(isolated_common, files_env = case_files)
        )
    host_targets = []
    openat2_targets = []
    for case in host_cases:
        requirement = "openat2"
        if case in namespace_cases:
            requirement = "namespace"
        elif case in perf_cases:
            requirement = "perf"
        elif case in file_ring_cases:
            requirement = "file-ring"
        elif case in user_scope_cases:
            requirement = "user-scope"
        target = host_case_target(name, requirement, case)
        environment = {"HIRSEL_TEST_DEDICATED_CASE": case}
        if case in NATIVE_EXEC_TEST_CASES:
            environment["HIRSEL_TEST_NATIVE_EXEC"] = "1"
        if case in OPERATOR_ROOT_TEST_CASES:
            environment["HIRSEL_TEST_OPERATOR_ROOT"] = "1"
        if requirement == "namespace":
            environment["HIRSEL_TEST_OWNS_NETNS"] = "1"
        if requirement == "file-ring":
            environment["HIRSEL_TEST_REQUIRE_FILE_RING"] = "1"
        if requirement == "user-scope":
            environment["HIRSEL_TEST_DELEGATED_CGROUP"] = "1"
        host_targets.append(":" + target)
        if requirement == "openat2":
            openat2_targets.append(":" + target)
        _rust_test(
            name = target,
            args = common["args"] + ["--exact", case],
            labels = ["local-execution", "requires-" + requirement],
            exec_compatible_with = [budget_constraint("host")],
            pool = False,
            extra_env = environment,
            **(without_place if requirement == "user-scope" else isolated_common)
        )
    if openat2_targets:
        suite(name = name + "-openat2", tests = openat2_targets, labels = ["local-execution", "requires-openat2"])
    if sharded:
        suite(name = name, tests = host_targets + ordinary_targets + pool_targets)

def _rust_test_impl(ctx):
    binaries = dict(ctx.attrs.bin_exes)
    binaries.update(ctx.attrs.release_bin_exes)
    binaries.update(ctx.attrs.front_observer_bin_exes)
    exes = {bin: dep[DefaultInfo].default_outputs[0] for bin, dep in binaries.items()}
    inputs = ctx.attrs.data + [exe for _, exe in sorted(exes.items())] + [ctx.attrs._test_reporter, ctx.attrs._scratch_owner,
                                                                           ctx.attrs._test_supervisor]
    tools = {name: dep[DefaultInfo].default_outputs[0] for name, dep in ctx.attrs.native_tools.items()}
    inputs += list(tools.values())
    env = {
        "HIRSEL_TEST_BODY": cmd_args(ctx.attrs._body),
        "HIRSEL_TEST_CWD": ctx.attrs.cwd,
        "HIRSEL_TEST_TMPDIR": TEST_TMPDIR,
        "HIRSEL_SCRATCH_OWNER": cmd_args(ctx.attrs._scratch_owner),
        # The launcher runs the leaf under this supervisor with its measured wall budget
        # (leaf_timeouts.bzl); a leaf past it is killed with its process tree and exits 124.
        "HIRSEL_TEST_LEAF_SUPERVISOR": cmd_args(ctx.attrs._test_supervisor),
        "HIRSEL_TEST_TIMEOUT_S": str(LEAF_TIMEOUTS_S.get(ctx.label.name, LEAF_TIMEOUT_DEFAULT_S)),
        # A pool worker's action supervisor can attribute a test run's CPU to
        # these Bazel test variables. They are stable per
        # target and shard, as they are part of the action key.
        "TEST_TARGET": str(ctx.label.raw_target()),
        # Resident PSS sets the reservation. The allocation guard can also
        # include unused thread stacks (TEST_GUARD_LIMITS), without reserving
        # those virtual bytes on the pool.
        "HIRSEL_MEMORY_LIMIT": "{}K".format(test_memory_limit(ctx.attrs.test_binary, int(ctx.attrs.request[1]))),
    }
    if ctx.attrs.llvm:
        llvm = ctx.attrs.llvm[DefaultInfo].default_outputs[0]
        inputs.append(llvm)
        inputs += ctx.attrs.llvm_libraries[DefaultInfo].default_outputs
        env["LLVM_SYS_231_PREFIX"] = cmd_args(llvm)
    env.update(ctx.attrs.extra_env)
    env.update({name: cmd_args(tree) for name, tree in tools.items()})
    if tools:
        inputs.append(ctx.attrs._private_native_inputs)
        env["HIRSEL_PRIVATE_NATIVE_INPUTS"] = cmd_args(ctx.attrs._private_native_inputs)
        inputs.append(ctx.attrs._native_environment)
        env["HIRSEL_NATIVE_ENVIRONMENT"] = cmd_args(ctx.attrs._native_environment)
    if exes:
        env["HIRSEL_TEST_BIN_EXE_DIR"] = ctx.attrs.bin_exe_dir
        env["HIRSEL_TEST_BIN_EXES"] = cmd_args([cmd_args(bin, "=", exe, delimiter = "") for bin, exe in sorted(exes.items())], delimiter = " ")
    if ctx.attrs.test_binary:
        env["HIRSEL_TEST_BINARY"] = ctx.attrs.test_binary
    for name, file in ctx.attrs.files_env.items():
        inputs.append(file)
        env[name] = cmd_args(file)
    if ctx.attrs.pool:
        env["HIRSEL_TEST_POOL"] = "1"
        # The same effective request as the executor, including focus mode.
        # Host-only targets are never measured on the pool and use the launcher's
        # host CPU fallback (min(nproc, 4)) unless extra_env pins HIRSEL_JOBS.
        env["HIRSEL_TEST_CPUS"] = ctx.attrs.request[0]
        env["HIRSEL_TEST_REPORTER"] = cmd_args(ctx.attrs._test_reporter)
    env["HIRSEL_TEST_ACTION_ENV"] = " ".join(sorted(env.keys()))
    env["HIRSEL_DEPOT_INPUTS"] = cmd_args(ctx.actions.write_json("depot-inputs.json", inputs))
    env["HIRSEL_DEPOT_SANDBOX"] = cmd_args(ctx.attrs._depot_sandbox)
    command = cmd_args(ctx.attrs._launcher, "--buck-action", ctx.attrs.harness[RunInfo], ctx.attrs.args, hidden = inputs)
    # Inputs can be built independently of running the test.
    sub_targets = {"inputs": [DefaultInfo(default_output = ctx.attrs.harness[DefaultInfo].default_outputs[0],
                                          other_outputs = inputs)]}
    return [
        DefaultInfo(default_output = ctx.attrs.harness[DefaultInfo].default_outputs[0], sub_targets = sub_targets),
        RunInfo(args = command),
        ExternalRunnerTestInfo(
            type = "rust",
            command = [command],
            env = env,
            labels = ctx.attrs.labels,
            run_from_project_root = True,
            use_project_relative_paths = True,
            default_executor = test_executor(int(ctx.attrs.request[0]), int(ctx.attrs.request[1]), ctx.attrs.request[2]) if ctx.attrs.pool else None,
        ),
    ]

_rust_test = rule(
    impl = _rust_test_impl,
    attrs = {
        "args": attrs.list(attrs.string(), default = []),
        "bin_exe_dir": attrs.string(default = ""),
        "bin_exes": attrs.dict(attrs.string(), attrs.transition_dep(cfg = "root//tools/buck2:test_tool_transition"), default = {}),
        "front_observer_bin_exes": attrs.dict(attrs.string(), attrs.transition_dep(cfg = "root//tools/buck2:front_observer_tool_transition"), default = {}),
        "release_bin_exes": attrs.dict(attrs.string(), attrs.transition_dep(cfg = "root//tools/buck2:release_tool_transition"), default = {}),
        "cwd": attrs.string(),
        # Environment variables naming input files.
        "files_env": attrs.dict(attrs.string(), attrs.source(), default = {}),
        "extra_env": attrs.dict(attrs.string(), attrs.string(), default = {}),
        "data": attrs.list(attrs.source(), default = []),
        "harness": attrs.transition_dep(cfg = "root//tools/buck2:test_tool_transition", providers = [RunInfo]),
        "labels": attrs.list(attrs.string(), default = []),
        "llvm": attrs.option(attrs.dep(), default = None),
        "llvm_libraries": attrs.option(attrs.dep(), default = None),
        "native_tools": attrs.dict(attrs.string(), attrs.dep(), default = {}),
        "pool": attrs.bool(default = False),
        # A pool run's `[cpu, memory_kb, cpu_class]`, for its executor (platforms.bzl).
        "request": attrs.list(attrs.string(), default = []),
        "test_binary": attrs.string(default = ""),
        "_body": attrs.source(default = "root//tools/buck2:test_body.sh"),
        "_depot_sandbox": attrs.source(default = "root//tools/buck2:depot_sandbox.py"),
        "_launcher": attrs.source(default = "root//tools/buck2:test_launcher.sh"),
        "_scratch_owner": attrs.source(default = "root//tools/buck2:scratch.py"),
        "_test_reporter": attrs.source(default = "root//tools/buck2:test_report.py"),
        "_test_supervisor": attrs.source(default = "root//tools/buck2:test_supervisor.py"),
        "_private_native_inputs": attrs.source(default = "root//tools/buck2:private_native_inputs.py"),
        "_native_environment": attrs.source(default = "root//tools/buck2/native-toolchain:environment.tsv"),
    },
)

def rust_test(**kwargs):
    """Exported wrapper keeping `_rust_test` as the Buck2 rule type name."""
    _rust_test(**kwargs)

def _test_suite_impl(ctx):
    inputs = []
    for dep in ctx.attrs.inputs:
        inputs.extend(dep[DefaultInfo].default_outputs)
        inputs.extend(dep[DefaultInfo].other_outputs)
    return [DefaultInfo(sub_targets = {"inputs": [DefaultInfo(other_outputs = inputs)]})]

# `buck2 test <suite>` runs the targets in its built-in `tests` attribute.
_test_suite = rule(impl = _test_suite_impl, attrs = {
    "labels": attrs.list(attrs.string(), default = []),
    "inputs": attrs.list(attrs.dep(), default = []),
})

def suite(name, tests, **kwargs):
    _test_suite(name = name, tests = tests, inputs = [test + "[inputs]" for test in tests], **kwargs)

def _workspace_build_script_run_impl(ctx):
    # Lay the declared workspace files out at their repository paths, so the
    # script finds them from CARGO_MANIFEST_DIR as it does under Cargo.
    inputs = {f.short_path: f for f in ctx.attrs.inputs}
    inputs.update(ctx.attrs.input_paths)
    tree = ctx.actions.symlinked_dir("workspace", inputs)
    out_dir = ctx.actions.declare_output("OUT_DIR", dir = True)
    script = ctx.actions.write(
        "run.sh",
        [
            "set -eu",
            'tree="$(cd "$1" && pwd)"; script="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"; mkdir -p "$3"; out="$(cd "$3" && pwd)"',
            'cd "$tree/{}"'.format(ctx.attrs.manifest_dir),
            'CARGO_MANIFEST_DIR="$tree/{}" OUT_DIR="$out" "$script" > /dev/null'.format(ctx.attrs.manifest_dir),
        ],
    )
    target = ctx.attrs._rust_toolchain[RustToolchainInfo].rustc_target_triple
    target_os = "macos" if target.endswith("-apple-darwin") else "ios" if "-apple-ios" in target else "linux"
    ctx.actions.run(
        cmd_args("/bin/sh", script, tree, ctx.attrs.script[RunInfo], out_dir.as_output()),
        env = {
            "CARGO_PKG_NAME": ctx.attrs.package_name,
            "CARGO_PKG_VERSION": ctx.attrs.version,
            "TARGET": target,
            "CARGO_CFG_TARGET_OS": target_os,
            "HOST": BUCK_HOST,
            "PROFILE": "debug",
        } | {"CARGO_FEATURE_" + f.upper().replace("-", "_"): "1" for f in ctx.attrs.features},
        category = "build_script_run",
        allow_cache_upload = True,
    )
    return [DefaultInfo(default_output = out_dir)]

_workspace_build_script_run = rule(
    impl = _workspace_build_script_run_impl,
    attrs = {
        "features": attrs.list(attrs.string(), default = []),
        "inputs": attrs.list(attrs.source()),
        "input_paths": attrs.dict(attrs.string(), attrs.source(), default = {}),
        "manifest_dir": attrs.string(),
        "package_name": attrs.string(),
        "_rust_toolchain": attrs.toolchain_dep(default = "toolchains//:rust"),
        "script": attrs.exec_dep(providers = [RunInfo]),
        "version": attrs.string(),
    },
)

def hirsel_build_script(name, crate_root, srcs, deps, inputs, features, manifest_dir, package_name, version, edition, input_paths = {}, compile_features = None):
    """A Cargo build script: compiled once, then run over its declared inputs.

    Its output directory is the library's OUT_DIR. Cargo rerun directives are
    discarded: they contain sandbox paths and directory traversal order, and
    Buck2 already tracks the declared inputs. Any other directives a script
    needs must be translated here.
    """
    _rust(
        native.rust_binary,
        name = name + "-bin",
        incoming_transition = "root//tools/buck2:host_transition",
        crate = "build_script_build",
        features = features if compile_features == None else compile_features,
        crate_root = crate_root,
        srcs = srcs,
        deps = deps,
        edition = edition,
        env = _cargo_env(package_name, "build_script_build", version),
        rustc_flags = _flags(manifest_dir, host_code = True, target = name + "-bin"),
        exec_compatible_with = _compile_constraints(name + "-bin"),
    )
    _workspace_build_script_run(
        name = name,
        script = ":" + name + "-bin",
        inputs = inputs + [manifest_dir + "/Cargo.toml"],
        input_paths = input_paths,
        features = features,
        manifest_dir = manifest_dir,
        package_name = package_name,
        version = version,
    )
