"""First-party Rust targets, as tools/buck2/sync.py writes them into the root BUCK.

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

load("@root//tools/toolchain-dist:product.bzl", "BUCK_HOST", "BUILT_HELPERS", "EMBED_RUNTIME_TARGETS", "EXEC_HELPER_TARGETS", "RUNTIME_TARGETS")
load(":platforms.bzl", "CLIPPY_REQUEST", "PROBE_CPUS", "budget_constraint", "compile_request", "doctest_properties", "dist_compile_request", "floor_exec", "pool_budget_name", "test_budget_name", "test_executor", "test_request", "test_memory_limit")
load(":test_requirements.bzl", "FILE_RING_TEST_CASES", "HOST_TEST_BINARIES", "NAMESPACE_TEST_CASES", "NATIVE_EXEC_TEST_CASES", "OPENAT2_TEST_CASES", "PERF_TEST_CASES", "POOL_TEST_CASES", "USER_SCOPE_TEST_CASES")
load(":exec_sizes.bzl", "COMPILE_CLASSES", "COMPILE_REQUESTS", "SPECIAL_REQUESTS")
load(":profile.bzl", "runtime_profile_flags", "workspace_profile_flags")
load("@toolchains//:apple.bzl", "APPLE_TARGETS")
load("@toolchains//:llvm.bzl", "linux_llvm_for_target")
load("@prelude//rust:cargo_package.bzl", "get_reindeer_platforms")
load("@prelude//utils:selects.bzl", "selects")
load("@prelude//linking:link_info.bzl", "ArchiveLinkable", "LinkStrategy", "MergedLinkInfo", "ObjectsLinkable")
load("@prelude//rust:rust_toolchain.bzl", "RustToolchainInfo")
load("@prelude//rust:link_info.bzl", "RustLinkInfo", "dfs_dedupe_by_label")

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

def _request(binary):
    return [str(field) for field in test_request(binary)]

def _test_platform(binary):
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
        # CARGO_MANIFEST_DIR, upwards. The workspace has none, so the action's
        # root gives Clippy's defaults, as under Cargo; compiled code sees the
        # `--env-set` CARGO_MANIFEST_DIR.
        "CLIPPY_CONF_DIR": ".",
    }

# A first-party binary finds the engine libLLVM (llvm-files/engine, the lock's
# `engine_llvm`) and then the libraries bundled for the pinned tree
# (llvm-files/lib: the engine's libz) in the tree's source directory, from its
# own buck-out location (buck-out/v2/<art|gen>/<cell>/<configuration>/__<target>__/<binary>),
# also when a test runs it with a cleared environment. DT_RPATH, unlike
# DT_RUNPATH, also serves libLLVM's own dependencies. Tests on the pool carry
# both directories (toolchains//:llvm-libraries).
def _llvm_rpath(tree, host):
    base = "$ORIGIN/../../../../../../tools/buck2/toolchains/" + tree
    return [
        "-Clink-arg=-Wl,--disable-new-dtags",
        "-Clink-arg=-Wl,-rpath,{}/{}:{}/{}".format(base, host["llvm_engine_dir"], base, host["llvm_library"].rsplit("/", 1)[0]),
    ]

LLVM_RPATH = linux_llvm_for_target(_llvm_rpath)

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

def _flags(manifest_dir, extra = [], host_code = False, target = None):
    if manifest_dir in ["crates/hirsel-llvm", "crates/hirsel-llvm-lazy"]:
        extra = extra + ["--check-cfg=cfg(hirsel_lazy_core)"]
    if manifest_dir == "crates/hirsel-llvm-lazy":
        extra = extra + ["--cfg=hirsel_lazy_core"]
    return ["-Zunstable-options", _env_set("CARGO_MANIFEST_DIR", _from_package(manifest_dir, manifest_dir))] + extra + workspace_profile_flags(host_code) + (_codegen_flags(target) if target else []) + runtime_profile_flags(manifest_dir.split("/")[-1].replace("-", "_"))

def _compile_env(package_name, crate, version, build_script):
    env = _cargo_env(package_name, crate, version)
    if package_name == "hirsel-core-net":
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

def _rust(rule, name, **attrs):
    if attrs.get("crate_root", "").startswith("crates/hirsel-distribution/"):
        trust = ["tools/toolchain-dist/release-trust/" + file for file in ["keys.json", "root.pub"]]
        attrs["srcs"] = selects.apply(attrs["srcs"], lambda paths: [p for p in paths if p not in trust])
        attrs["mapped_srcs"] = {"//tools/toolchain-dist:" + path.removeprefix("tools/toolchain-dist/"): path for path in trust}
    if attrs.get("crate") == "hirsel_core_ids":
        attrs["features"] = attrs.get("features", []) + select({
            "root//tools/buck2:front_observer_enabled": ["front-observer"], "DEFAULT": [],
        })
    rule(name = name, **attrs)
    if CLIPPY_TWINS:
        twin = attrs | dict(exec_compatible_with = [budget_constraint(pool_budget_name(*CLIPPY_REQUEST))], visibility = ["PUBLIC"])
        twin.pop("doctests", None)
        twin.pop("labels", None)
        rule(name = name + "-clippy", **twin)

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

# The distribution compiler's link. dist_link_probe links a small program the
# same way, so tools/ci-dispatch checks an ARM64 link in minutes.
DIST_COMPILER_LINK_FLAGS = select({
    "root//tools/buck2:profile_dist": ["-Clinker-features=-lld"] + select({
        "root//tools/buck2:dist_glibc_floor": [],
        "DEFAULT": ["-Clink-arg=-fuse-ld=bfd"],
    }) + (["-Clink-arg=-Wl,--emit-relocs"] if DIST_BOLT != "off" else []),
    "DEFAULT": [],
})

def hirsel_binary(name, bin_name, crate, crate_root, srcs, features, deps, manifest_dir, package_name, version, edition, build_script = None):
    link_flags = DIST_COMPILER_LINK_FLAGS if name == "hirsel-cli-bin-hirsel" else []
    rpath = [] if package_name == "hirsel-distribution" or bin_name == "hirsel-pack-host" else LLVM_RPATH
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
        incoming_transition = "root//tools/buck2:test_tool_transition",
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
    if package_name == "hirsel-core-rt":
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
        request = _request(name),
        visibility = ["PUBLIC"],
    )
    perf_cases = PERF_TEST_CASES.get(name, [])
    namespace_cases = NAMESPACE_TEST_CASES.get(name, [])
    file_ring_cases = FILE_RING_TEST_CASES.get(name, [])
    user_scope_cases = USER_SCOPE_TEST_CASES.get(name, [])
    host_cases = OPENAT2_TEST_CASES.get(name, []) + perf_cases + namespace_cases + file_ring_cases + user_scope_cases
    pool_cases = POOL_TEST_CASES.get(name, [])
    selection_env = {"HIRSEL_TEST_HOST_CASES": " ".join(host_cases)} if host_cases else {}
    if pool_cases:
        selection_env["HIRSEL_TEST_POOL_CASES"] = " ".join(pool_cases)
    sharded = bool(host_cases or pool_cases)
    _rust_test(
        name = name + "-shard-1" if sharded else name,
        labels = ["local-execution"] if name in HOST_TEST_BINARIES else [],
        exec_compatible_with = _test_platform(name),
        pool = not (TESTS_ON_HOST or name in HOST_TEST_BINARIES),
        extra_env = selection_env,
        **common
    )
    isolated_common = {key: value for key, value in common.items() if key != "args"}
    if sharded:
        _rust_test(
            name = name + "-inventory",
            args = ["--list"],
            labels = [],
            exec_compatible_with = _test_platform(name),
            pool = not TESTS_ON_HOST,
            **{key: value for key, value in isolated_common.items() if key != "test_binary"}
        )
    pool_targets = []
    for index, case in enumerate(pool_cases):
        target = "{}-shard-{}".format(name, index + 2)
        pool_targets.append(":" + target)
        _rust_test(
            name = target,
            args = ["--exact", case],
            labels = ["dedicated-pool-case"],
            exec_compatible_with = _test_platform(name),
            pool = not TESTS_ON_HOST,
            extra_env = {"HIRSEL_TEST_DEDICATED_CASE": case},
            **isolated_common
        )
    host_targets = []
    openat2_targets = []
    for index, case in enumerate(host_cases):
        requirement = "openat2"
        if case in namespace_cases:
            requirement = "namespace"
        elif case in perf_cases:
            requirement = "perf"
        elif case in file_ring_cases:
            requirement = "file-ring"
        elif case in user_scope_cases:
            requirement = "user-scope"
        target = "{}-{}-{}".format(name, requirement, index + 1)
        environment = {"HIRSEL_TEST_DEDICATED_CASE": case}
        if case in NATIVE_EXEC_TEST_CASES:
            environment["HIRSEL_TEST_NATIVE_EXEC"] = "1"
        if requirement == "namespace":
            environment["HIRSEL_TEST_OWNS_NETNS"] = "1"
        if requirement == "file-ring":
            environment["HIRSEL_TEST_REQUIRE_FILE_RING"] = "1"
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
            **isolated_common
        )
    if openat2_targets:
        _suite(name = name + "-openat2", tests = openat2_targets, labels = ["local-execution", "requires-openat2"])
    if sharded:
        _suite(name = name, tests = host_targets + [":" + name + "-shard-1"] + pool_targets)

def _rust_test_impl(ctx):
    binaries = dict(ctx.attrs.bin_exes)
    binaries.update(ctx.attrs.release_bin_exes)
    binaries.update(ctx.attrs.front_observer_bin_exes)
    exes = {bin: dep[DefaultInfo].default_outputs[0] for bin, dep in binaries.items()}
    inputs = ctx.attrs.data + [exe for _, exe in sorted(exes.items())] + [ctx.attrs._test_reporter, ctx.attrs._scratch_owner]
    tools = {name: dep[DefaultInfo].default_outputs[0] for name, dep in ctx.attrs.native_tools.items()}
    inputs += list(tools.values())
    env = {
        "HIRSEL_TEST_CWD": ctx.attrs.cwd,
        "HIRSEL_TEST_TMPDIR": TEST_TMPDIR,
        "HIRSEL_SCRATCH_OWNER": cmd_args(ctx.attrs._scratch_owner),
        # The same effective request as the executor, including focus mode.
        "HIRSEL_TEST_CPUS": ctx.attrs.request[0],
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
    qualification_run = read_root_config("hirsel", "qualification_run", "")
    if qualification_run:
        # Give each cut fresh test actions while keeping build actions cacheable.
        env["HIRSEL_QUALIFICATION_RUN"] = qualification_run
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
        env["HIRSEL_TEST_REPORTER"] = cmd_args(ctx.attrs._test_reporter)
    command = cmd_args(ctx.attrs._launcher, ctx.attrs.harness[RunInfo], ctx.attrs.args, hidden = inputs)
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
            # A pool run's passing verdict is cached by its action key (command,
            # environment and inputs), so a rerun on unchanged inputs does not
            # execute; a failure is never cached. The host platform has no cache.
            supports_test_execution_caching = ctx.attrs.pool,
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
        "_launcher": attrs.source(default = "root//tools/buck2:test_launcher.sh"),
        "_scratch_owner": attrs.source(default = "root//tools/buck2:scratch.py"),
        "_test_reporter": attrs.source(default = "root//tools/buck2:test_report.py"),
        "_private_native_inputs": attrs.source(default = "root//tools/buck2:private_native_inputs.py"),
        "_native_environment": attrs.source(default = "root//tools/buck2/native-toolchain:environment.tsv"),
    },
)

def _script_binary_impl(ctx):
    return [DefaultInfo(default_output = ctx.attrs.script), RunInfo(args = cmd_args(ctx.attrs.script))]
_script_binary = rule(impl = _script_binary_impl, attrs = {"script": attrs.source()})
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
def _suite(name, tests, **kwargs):
    _test_suite(name = name, tests = tests, inputs = [test + "[inputs]" for test in tests], **kwargs)
_TOOLS_LIB = ["//tools/lib:__init__.py", "//tools/lib:atomic.py", "//tools/lib:hashutil.py", "//tools/lib:hcfg.py"]
_HCFG_LIB = ["root//tools/lib:__init__.py", "root//tools/lib:hcfg.py"]
def hirsel_script_test(name, script, data, args = [], bin_exes = {}, front_observer_bin_exes = {}, production = False, files_env = {}, host = False, native_tools = False, extra_env = {}, needs_llvm = True):
    """A script harness with the same hermetic inputs as native Rust tests. `files_env` names
    further input files as env vars; `host` runs on the invoking host, never the pool."""
    data = data + [path for path in _TOOLS_LIB if path not in data]
    if script.startswith("tools/tests/"):
        data = data + [path for path in native.glob(["tools/tests/_support/*.py"]) if path not in data]
    if any([path in data for path in ["core/tools/store_tests.py", "core/tools/m1.py", "core/tools/law_board.py", "core/tools/sim_campaign.py"]]) or name in ("test-fmt", "test-check-boundaries", "test-check-target", "test-vopr-failure-groups"):
        if "//tools/toolchain-dist:hcfg.py" not in data:
            data = data + ["//tools/toolchain-dist:hcfg.py"]
        # store_tests reads the packages core/programs pins from the vendored store.
        data = data + [path for path in native.glob(["core/vendor/**"]) if path not in data]
        files_env = dict(files_env, HIRSEL_CONFIG_EXPORTER = "//:hirsel-config-export-bin-hirsel-config-export")
    binary = name + "-script"
    _script_binary(name = binary, script = script)
    _rust_test(
        name = name, harness = ":" + binary,
        args = args, data = data, cwd = ".",
        bin_exes = {} if production else bin_exes, release_bin_exes = bin_exes if production else {}, front_observer_bin_exes = front_observer_bin_exes,
        bin_exe_dir = BIN_EXE_DIR + "/" + name, files_env = files_env, extra_env = extra_env,
        llvm = "root//tools/buck2/native-toolchain:llvm" if needs_llvm else None,
        llvm_libraries = "toolchains//:llvm-libraries" if needs_llvm else None,
        native_tools = native_tool_inputs() if native_tools else {},
        labels = ["gate"],
        exec_compatible_with = [budget_constraint("host")] if host else _test_platform(name),
        pool = not (TESTS_ON_HOST or host),
        request = _request(name),
        visibility = ["PUBLIC"],
    )

PRODUCT_MEMORY_LIMIT = "2G"

# The Linux pool executes x86_64 tools. Product actions that execute the
# cross-built compiler run through the local host's AArch64 binfmt handler.
ARM_DIST_SYSROOT = "root//tools/buck2/native-toolchain:dist-run-sysroot-arm64"
ARM_DIST_CROSS = "root//tools/buck2:dist_floor_arm"
if BUCK_HOST == "x86_64-unknown-linux-gnu":
    ARM_DIST_SYSROOT_DEP = select({ARM_DIST_CROSS: ARM_DIST_SYSROOT, "DEFAULT": None})
    DIST_LINK_KIT = select({ARM_DIST_CROSS: "root//tools/buck2/native-toolchain:kit-dist-arm64",
                            "DEFAULT": "root//tools/buck2/native-toolchain:kit"})
else:
    ARM_DIST_SYSROOT_DEP = None
    DIST_LINK_KIT = "root//tools/buck2/native-toolchain:kit"

def _product_execution(default):
    if BUCK_HOST == "x86_64-unknown-linux-gnu":
        return select({ARM_DIST_CROSS: [budget_constraint("host")], "DEFAULT": default})
    return default

def _dist_environment(ctx, jobs):
    env = {"HIRSEL_MEMORY_LIMIT": PRODUCT_MEMORY_LIMIT, "HIRSEL_JOBS": str(jobs)}
    if ctx.attrs.run_sysroot:
        env["QEMU_LD_PREFIX"] = cmd_args(ctx.attrs.run_sysroot[DefaultInfo].default_outputs[0])
    return env

DIST_ARM_ATTR = {"run_sysroot": attrs.option(attrs.dep(), default = None)}
DIST_SCRATCH_SH = SCRATCH_SH + (
    'if [ -n "${QEMU_LD_PREFIX:-}" ]; then ' +
    'export QEMU_LD_PREFIX="$PWD/$QEMU_LD_PREFIX"; ' +
    'export QEMU_SET_ENV="LD_LIBRARY_PATH=$QEMU_LD_PREFIX/usr/lib/aarch64-linux-gnu"; fi; '
)

def _product_rule(product, category, dist = False, **kwargs):
    request = SPECIAL_REQUESTS[category]
    budget = [budget_constraint(pool_budget_name(*request))]
    if dist:
        kwargs["run_sysroot"] = ARM_DIST_SYSROOT_DEP
    product(
        product_jobs = request[0],
        exec_compatible_with = _product_execution(budget) if dist else budget,
        **kwargs
    )

def _product_env(ctx):
    return {"HIRSEL_MEMORY_LIMIT": PRODUCT_MEMORY_LIMIT, "HIRSEL_JOBS": str(ctx.attrs.product_jobs)}

def _ios_gate_inputs_impl(ctx):
    entries = {}
    views = {}
    bundles = []
    for package in ("SimGate", "SimGateAlternate", "CounterGate"):
        output = ctx.actions.declare_output("sdks/" + package, dir = True)
        # The probe packages link the gate's Pipe controls; CounterGate measures the shipping archive.
        gate = package != "CounterGate"
        ctx.actions.run(
            cmd_args(
                "python3", ctx.attrs.script, package, output.as_output(),
                "--driver", ctx.attrs._driver,
                "--kit", ctx.attrs._kit,
                "--mac-runtime", ctx.attrs._mac_runtime,
                "--mac-embed", ctx.attrs._mac_embed_gate if gate else ctx.attrs._mac_embed,
                "--ios-embed", ctx.attrs._ios_embed_gate if gate else ctx.attrs._ios_embed,
                hidden = ctx.attrs.sources + ctx.attrs._llvm_libraries[DefaultInfo].default_outputs,
            ),
            env = {"HIRSEL_JOBS": "1"},
            category = "ios_swift_package",
            identifier = package,
        )
        bundles.append(output)
        entries[package] = output.project(package)
        views[package] = [DefaultInfo(default_output = entries[package], other_outputs = [output])]

    for target in APPLE_TARGETS.values():
        if target["family"] != "ios":
            continue
        triple = target["triple"]
        name = triple + ".o"
        output = ctx.actions.declare_output(name)
        ctx.actions.run(
            cmd_args("python3", ctx.attrs._link_kit_source, "symbol-fixture",
                     "--llvm", ctx.attrs._llvm, "--kit", ctx.attrs._kit,
                     "--target", triple, "--output", output.as_output()),
            category = "ios_symbol_fixture",
            identifier = triple,
        )
        entries[name] = output

    # SwiftPM resolves the content-addressed kernel next to each Place package.
    kernel_names = [bundle.project("kernel-name") for bundle in bundles]
    result = ctx.actions.declare_output("ios-artifacts", dir = True)

    def assemble(ctx, artifacts, outputs):
        names = [artifacts[name].read_string() for name in kernel_names]
        if any([name != names[0] for name in names]):
            fail("iOS gate packages generated different Swift kernels: " + str(names))
        files = dict(entries)
        files[names[0]] = bundles[0].project(names[0])
        ctx.actions.copied_dir(outputs[result], files)

    ctx.actions.dynamic_output(dynamic = kernel_names, inputs = [], outputs = [result.as_output()], f = assemble)
    return [DefaultInfo(default_output = result, sub_targets = views)]

hirsel_ios_gate_inputs = rule(
    impl = _ios_gate_inputs_impl,
    attrs = {
        "sources": attrs.list(attrs.source()),
        "script": attrs.source(),
        "_driver": attrs.source(default = "//:hirsel-cli-bin-hirsel"),
        "_kit": attrs.source(default = "//tools/buck2/native-toolchain:kit"),
        "_llvm": attrs.source(default = "//tools/buck2/native-toolchain:llvm"),
        "_llvm_libraries": attrs.dep(default = "toolchains//:llvm-libraries"),
        "_link_kit_source": attrs.source(default = "//tools/buck2/native-toolchain:link-kit-source"),
        "_mac_runtime": attrs.source(default = "//:hirsel-core-rt-archives[aarch64-apple-darwin]"),
        "_mac_embed": attrs.source(default = "//:hirsel-core-rt-embed-archives[aarch64-apple-darwin]"),
        "_ios_embed": attrs.source(default = "//:hirsel-core-rt-ios-embed-archives"),
        "_mac_embed_gate": attrs.source(default = "//:hirsel-core-rt-embed-gate-archives[aarch64-apple-darwin]"),
        "_ios_embed_gate": attrs.source(default = "//:hirsel-core-rt-ios-embed-gate-archives"),
    },
)

def _core_image_impl(ctx):
    sources = ctx.actions.symlinked_dir("sources", {f.short_path: f for f in ctx.attrs.srcs})
    image = ctx.actions.declare_output("core-image", dir = True)
    ctx.actions.run(
        cmd_args(ctx.attrs.compiler[RunInfo], "image", "--libraries",
                 cmd_args(sources, format = "{}/core"), "--store", image.as_output(), "--json"),
        env = _product_env(ctx),
        category = "core_image",
    )
    return [DefaultInfo(default_output = image)]

_core_image = rule(
    impl = _core_image_impl,
    attrs = {
        "product_jobs": attrs.int(),
        "compiler": attrs.exec_dep(providers = [RunInfo]),
        "srcs": attrs.list(attrs.source()),
        # Producing a checked library is an explicit integration gate.
        "labels": attrs.list(attrs.string(), default = ["gate"]),
    },
)

def hirsel_core_image(name, **kwargs):
    compiler = name + "-compiler"
    native.configured_alias(name = compiler, actual = "//:hirsel-cli-bin-hirsel", platform = "root//tools/buck2:checked")
    _product_rule(_core_image, "precheck", name = name, compiler = ":" + compiler,
                  visibility = ["PUBLIC"], **kwargs)

def _program_sources(ctx, name, sources):
    # Keep the library root's layout for helpers built from a source workspace.
    return ctx.actions.symlinked_dir(name, {
        src.short_path.removeprefix("core/"): src
        for src in sources
    })

# archives: the archive of a toolchain package and of each toolchain package
# it binds, directly or through another, by archive name.
ToolchainPackageInfo = provider(fields = ["archives"])

def _toolchain_package_impl(ctx):
    # One toolchain package other than std, packed alone from
    # core/programs/<package> as <package>-<major>.hpkg by
    # tools/toolchain-dist/toolchain_programs.py. Its toolchain dependencies
    # come in as their own actions' archives, so each package is its own
    # cached remote action and independent packages pack in parallel.
    sources = ctx.actions.symlinked_dir("library-sources", {
        src.short_path.removeprefix("core/"): src
        for src in ctx.attrs.sources
    })
    archive = ctx.actions.declare_output(ctx.attrs.archive)
    installed = {}
    for dep in ctx.attrs.deps:
        installed.update(dep[ToolchainPackageInfo].archives)
    ctx.actions.run(
        cmd_args("/bin/sh", "-c", DIST_SCRATCH_SH + 'p=$1 c=$2 s=$3 o=$4 n=$5; shift 5; exec python3 "$p" pack "$c" "$s" "$(dirname "$o")" "$scratch" "$n" -- "$@"', "sh",
                 ctx.attrs._programs, ctx.attrs.hirsel[DefaultInfo].default_outputs[0],
                 cmd_args(sources, format = "{}/programs"), archive.as_output(), ctx.attrs.package,
                 [installed[name] for name in sorted(installed)],
                 hidden = [ctx.attrs._hcfg] + ctx.attrs._hcfg_lib + ctx.attrs._llvm_libraries[DefaultInfo].default_outputs),
        env = _dist_environment(ctx, 1),
        category = "toolchain_packages",
        identifier = ctx.attrs.package,
    )
    installed[ctx.attrs.archive] = archive
    return [DefaultInfo(default_output = archive), ToolchainPackageInfo(archives = installed)]

_toolchain_package = rule(
    impl = _toolchain_package_impl,
    attrs = {
        "hirsel": attrs.dep(),
        "package": attrs.string(),
        "archive": attrs.string(),
        "deps": attrs.list(attrs.dep(providers = [ToolchainPackageInfo])),
        "sources": attrs.list(attrs.source()),
        "_llvm_libraries": attrs.dep(default = "toolchains//:llvm-libraries"),
        "_hcfg": attrs.source(default = "root//tools/toolchain-dist:hcfg.py"),
        "_hcfg_lib": attrs.list(attrs.source(), default = _HCFG_LIB),
        "_programs": attrs.source(default = "root//tools/toolchain-dist:toolchain_programs.py"),
    } | DIST_ARM_ATTR,
)

def hirsel_toolchain_package(name, hirsel, package, archive, deps):
    sources = native.glob(["core/core/**/*.hirsel", "core/std/**/*.hirsel"], exclude = ["core/std/tests/**"])
    sources += native.glob(["core/programs/{}/**/*.hirsel".format(package)]) + ["core/programs/{}/hirsel.hcfg".format(package)]
    _toolchain_package(name = name, hirsel = hirsel, package = package, archive = archive, deps = deps, sources = sources,
                       exec_compatible_with = _product_execution([]), run_sysroot = ARM_DIST_SYSROOT_DEP)

def _toolchain_packages_impl(ctx):
    # The archives of the listed toolchain packages and of everything they
    # bind, as one directory of <name>-<major>.hpkg; links only, no action.
    archives = {}
    for dep in ctx.attrs.packages:
        archives.update(dep[ToolchainPackageInfo].archives)
    return [DefaultInfo(default_output = ctx.actions.symlinked_dir("packages", archives))]

hirsel_toolchain_packages = rule(
    impl = _toolchain_packages_impl,
    attrs = {"packages": attrs.list(attrs.dep(providers = [ToolchainPackageInfo]))},
)

def _dev_fixture_cache_impl(ctx):
    # The content store ($XDG_CACHE_HOME/hirsel/store) and the store key that
    # vouches for its code packs (state/hirsel/store.key) after the dev_laws
    # fixture's builds: the workspace dev_fixture.sh lays out, at each release
    # the laws install, built with the flags `hirsel dev` gives its build child
    # (dev.rs Options::read). Its objects are keyed by the compiler and the
    # sources, never by paths, so the dev_laws Fixture copies it in and the dev
    # child's builds find them; the cold build runs here, once per compiler,
    # outside the tests' startup waits.
    libraries = ctx.actions.symlinked_dir("libraries", {
        src.short_path.removeprefix("core/"): src
        for src in ctx.attrs.libraries
    })
    testdata = ctx.actions.symlinked_dir("testdata", {src.basename: src for src in ctx.attrs.testdata})
    cache = ctx.actions.declare_output("cache", dir = True)
    script = ctx.actions.write("seed.sh", [
        "set -eu",
        SCRATCH_SH,
        'absolute() { echo "$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"; }',
        'compiler="$(absolute "$1")"; libraries="$(cd "$2" && pwd)"; testdata="$(cd "$3" && pwd)"; runtime="$(absolute "$4")"',
        'mkdir -p "$5"; cache="$(cd "$5" && pwd)"; work="$scratch"',
        'export LLVM_SYS_231_PREFIX="$(cd "$6" && pwd)" TMPDIR="$work/tmp"; mkdir -p "$TMPDIR"',
        '/bin/sh "$testdata/dev_fixture.sh" "$libraries" "$testdata" "$work/workspace"',
        'dev="$work/workspace/runner/.hirsel-dev"; mkdir -p "$dev/stores/1"; cd "$work/workspace"',
        'build() {',
        '  sed "s/DEV_FIXTURE_RELEASE: u64 = 0u64/DEV_FIXTURE_RELEASE: u64 = $1u64/" "$testdata/dev_place.hirsel" > "$work/workspace/runner/dev_place.hirsel"',
        '  XDG_CACHE_HOME="$cache" XDG_STATE_HOME="$cache/state" "$compiler" build "$work/workspace/runner" --store "$dev/compiler" --dir "$dev/stores/1"'
        + ' --backend "$2" --source-core --source-std --runtime "$runtime" --libraries "$work/workspace/libraries"'
        + ' --set build.root_limit=1610612736 --set place.n_place=8388608'
        + ' --grant Clock --grant Random --grant Telemetry --grant Tasks --grant Process --grant Stderr --grant "Net=Listen 127.0.0.1/32 0-65535"'
        + ' --output "$work/place" > /dev/null',
        '}',
        # Each release the laws install (Fixture::release), and the release
        # persistence_and_fencing reopens with --backend llvm.
        'for release in 0 1 2 3; do build $release cranelift; done',
        'build 2 llvm',
        'mv "$dev/compiler" "$cache/compiler"',
    ])
    llvm = ctx.attrs._llvm[DefaultInfo].default_outputs[0]
    ctx.actions.run(
        cmd_args("/bin/sh", script, ctx.attrs.hirsel[DefaultInfo].default_outputs[0], libraries, testdata,
                 ctx.attrs.runtime[DefaultInfo].default_outputs[0], cache.as_output(), llvm,
                 hidden = ctx.attrs._llvm_libraries[DefaultInfo].default_outputs),
        env = _product_env(ctx),
        category = "dev_fixture_cache",
    )
    return [DefaultInfo(default_output = cache)]

_dev_fixture_cache = rule(
    impl = _dev_fixture_cache_impl,
    attrs = {
        "product_jobs": attrs.int(),
        "hirsel": attrs.dep(),
        "runtime": attrs.dep(),
        "libraries": attrs.list(attrs.source()),
        "testdata": attrs.list(attrs.source()),
        "_llvm": attrs.dep(default = "root//tools/buck2/native-toolchain:llvm"),
        "_llvm_libraries": attrs.dep(default = "toolchains//:llvm-libraries"),
    },
)

def hirsel_dev_fixture_cache(name, hirsel, runtime):
    libraries = native.glob(["core/core/**", "core/std/**"])
    for package in ["runner", "store"]:
        libraries += native.glob(["core/programs/{}/*.hirsel".format(package)]) + ["core/programs/{}/hirsel.hcfg".format(package)]
    libraries += native.glob(["core/programs/runner/tests/*.hirsel", "core/programs/runner/fixtures/*.hirsel", "core/programs/runner/refusals/*.hirsel"])
    libraries += native.glob(["core/programs/runner/observe/*.hirsel"])
    testdata = ["crates/hirsel-cli/src/testdata/" + file for file in ["dev_fixture.sh", "dev_place.hirsel"]]
    _product_rule(_dev_fixture_cache, "dev_fixture_cache", name = name, hirsel = hirsel, runtime = runtime,
                  libraries = libraries, testdata = testdata, visibility = ["PUBLIC"])

def _place_test_install_impl(ctx):
    # The installation the place_starter laws copy: the test compiler, its std
    # product with the test runtime and link kit, the starter's toolchain
    # packages and their package images, as a shipped toolchain holds them.
    # The cold std install runs here, once per compiler, outside the laws'
    # waits; an installation is relocatable, so each law copies it.
    install = ctx.actions.declare_output("install", dir = True)
    script = ctx.actions.write("install.sh", [
        "set -eu",
        SCRATCH_SH,
        'absolute() { echo "$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"; }',
        'compiler="$(absolute "$1")"; runtime="$(absolute "$2")"; kit="$(cd "$3" && pwd)"; packages="$(cd "$4" && pwd)"',
        'mkdir -p "$5"; root="$(cd "$5" && pwd)"',
        'export LLVM_SYS_231_PREFIX="$(cd "$6" && pwd)" TMPDIR="$scratch/tmp"; mkdir -p "$TMPDIR"',
        '"$compiler" std-product --install "$root" --runtime "$runtime" --link-kit "$kit" > /dev/null',
        'cp "$packages"/*.hpkg "$root/core-packages/"',
        '"$compiler" toolchain-images "$root"',
    ])
    llvm = ctx.attrs._llvm[DefaultInfo].default_outputs[0]
    ctx.actions.run(
        cmd_args("/bin/sh", script, ctx.attrs.hirsel[DefaultInfo].default_outputs[0],
                 ctx.attrs.runtime[DefaultInfo].default_outputs[0],
                 ctx.attrs._link_kit[DefaultInfo].default_outputs[0],
                 ctx.attrs.packages[DefaultInfo].default_outputs[0], install.as_output(), llvm,
                 hidden = ctx.attrs._llvm_libraries[DefaultInfo].default_outputs),
        env = _product_env(ctx),
        category = "place_test_install",
    )
    return [DefaultInfo(default_output = install)]

_place_test_install = rule(
    impl = _place_test_install_impl,
    attrs = {
        "product_jobs": attrs.int(),
        "hirsel": attrs.dep(),
        "runtime": attrs.dep(),
        "packages": attrs.dep(),
        "_link_kit": attrs.dep(default = "root//tools/buck2/native-toolchain:kit"),
        "_llvm": attrs.dep(default = "root//tools/buck2/native-toolchain:llvm"),
        "_llvm_libraries": attrs.dep(default = "toolchains//:llvm-libraries"),
    },
)

def hirsel_place_test_install(**kwargs):
    _product_rule(_place_test_install, "place_test_install", **kwargs)

def _darwin_foreign_kit_impl(ctx):
    output = ctx.actions.declare_output("darwin-foreign", dir = True)
    sources = ctx.actions.symlinked_dir("foreign-sources", {src.basename: src for src in ctx.attrs.sources})
    ctx.actions.run(
        cmd_args("python3", ctx.attrs._install, output.as_output(), ctx.attrs._link_kit[DefaultInfo].default_outputs[0],
                 ctx.attrs.llvm_lock, sources, APPLE_TARGETS["macos"]["triple"]),
        category = "darwin_foreign_kit",
    )
    return [DefaultInfo(default_output = output)]

hirsel_darwin_foreign_kit = rule(
    impl = _darwin_foreign_kit_impl,
    attrs = {
        "llvm_lock": attrs.source(),
        "sources": attrs.list(attrs.source()),
        "_install": attrs.source(default = "root//tools/toolchain-dist:darwin_foreign.py"),
        "_link_kit": attrs.dep(default = "root//tools/buck2/native-toolchain:kit"),
    },
)

# An archive whose bytes are a function of the files it holds.
TAR_SH = "tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner --mode=u=rwX,go=rX "

def _dist_compiler(ctx):
    if DIST_BOLT == "use":
        # Keep the build-tree RPATH valid. Install products with the final
        # compiler because BOLT changes its GNU build ID.
        return ctx.actions.copy_file("hirsel", ctx.attrs._bolt_compiler, executable_bit_override = True)
    return ctx.attrs.hirsel[DefaultInfo].default_outputs[0]

DIST_COMPILER_ATTRS = {"_bolt_compiler": attrs.source(default = "root//tools/toolchain-dist:hirsel-bolt")} if DIST_BOLT == "use" else {}
def _std_release_impl(ctx):
    # The release std of the compiler's std image, lowered for one target per
    # action: <image>/release-std as an archive the bundle unpacks into its
    # core-packages, where `std-product --install` finds the side whole and
    # lowers none of it. The side is a function of the compiler and the target
    # alone, so every bundle of one compiler shares these actions.
    triple = ctx.attrs.triple
    archive = ctx.actions.declare_output("std-release/{}.tar".format(triple))
    ctx.actions.run(
        cmd_args("/bin/sh", "-c", "set -eu; " + DIST_SCRATCH_SH +
                 'export TMPDIR="$scratch/tmp"; mkdir -p "$TMPDIR"; ' +
                 '"$1" std-product --store "$scratch/store" --target "$2" > /dev/null; ' +
                 TAR_SH + '-C "$scratch/store" -cf "$3" ' +
                 '$(cd "$scratch/store" && echo */release-std)', "sh",
                 _dist_compiler(ctx), triple, archive.as_output(),
                 hidden = ctx.attrs._llvm_libraries[DefaultInfo].default_outputs),
        env = _dist_environment(ctx, ctx.attrs.product_jobs),
        category = "std_release_prebuild",
        identifier = triple,
    )
    return [DefaultInfo(default_output = archive)]

_std_release = rule(
    impl = _std_release_impl,
    attrs = {
        "product_jobs": attrs.int(),
        "hirsel": attrs.dep(),
        "triple": attrs.string(),
        "_llvm_libraries": attrs.dep(default = "toolchains//:llvm-libraries"),
    } | DIST_COMPILER_ATTRS | DIST_ARM_ATTR,
)

def hirsel_std_release(**kwargs):
    _product_rule(_std_release, "std_release_prebuild", dist = True, **kwargs)

def _toolchain_base_impl(ctx):
    # The installation before its packages and helpers, as one archive: the
    # compiler as `hirsel` with RPATH $ORIGIN/lib, libLLVM and the libraries it
    # loads, ld.lld and the link kit, the runtime archive for each target, and the core and std
    # images, recorded in hirsel-core-toolchain.json. The compiler copies
    # itself in; a request from the installation loads nothing outside it. It
    # reads no toolchain package, so it is built beside them.
    base = ctx.actions.declare_output("base.tar")
    runtime_targets = ctx.attrs.std_release.keys()
    embed_targets = EMBED_RUNTIME_TARGETS.keys() if ctx.attrs.embed_runtime else []
    foreign_kit = ctx.attrs.foreign_kit[DefaultInfo].default_outputs if ctx.attrs.foreign_kit else []
    compute_kit = ctx.attrs.compute_kit[DefaultInfo].default_outputs if ctx.attrs.compute_kit else []
    script = ctx.actions.write("install.sh", [
        "set -eu",
        DIST_SCRATCH_SH,
        'compiler="$1"; base="$2"; kit="$3"; shift 3',
        'root="$scratch/root"; export TMPDIR="$scratch/tmp"; mkdir -p "$root" "$TMPDIR"',
        '"$compiler" core-product --install "$root" > /dev/null',
    ] + (['cp -R "$1" "$root/compute"; shift'] if compute_kit else []) + ([
        'foreign="$1"; shift',
        'mkdir -p "$root/libexec/hirsel"',
        'cp -R "$foreign" "$root/libexec/hirsel/darwin-foreign"',
    ] if foreign_kit else []) + [
        # Each target's release std, prebuilt by its own action.
        'tar -m -C "$root/core-packages" -xf "$1"; shift'
        for _ in runtime_targets
    ] + [
        '"$compiler" std-product --install "$root" --link-kit "$kit" --target "$1" ' +
        " ".join(['--{} "${{{}}}"'.format(slot, i + 2) for i, slot in enumerate(ctx.attrs.runtimes)]) +
        (' --exec-helper "${{{}}}"'.format(len(ctx.attrs.runtimes) + 2) if triple in EXEC_HELPER_TARGETS else '') +
        ' > /dev/null; shift {}'.format(len(ctx.attrs.runtimes) + (2 if triple in EXEC_HELPER_TARGETS else 1))
        for triple in runtime_targets
    ] + [
        '"$compiler" std-product --install "$root" --link-kit "$kit" --target "$1" --embed-runtime "$2" > /dev/null; shift 2'
        for _ in embed_targets
    ] + [
        TAR_SH + '-C "$root" -cf "$base" .',
    ])
    runtimes = []
    for triple in runtime_targets:
        runtimes.append(triple)
        for dep in ctx.attrs.runtimes.values():
            runtimes.append(dep[DefaultInfo].sub_targets[runtime_target_key(triple)][DefaultInfo].default_outputs[0])
        if triple in EXEC_HELPER_TARGETS:
            runtimes.append(ctx.attrs.exec_helpers[DefaultInfo].sub_targets[triple][DefaultInfo].default_outputs[0])
    for triple in embed_targets:
        runtimes.append(triple)
        runtimes.append(ctx.attrs.embed_runtime[DefaultInfo].sub_targets[runtime_target_key(triple)][DefaultInfo].default_outputs[0])
    std_release = [dep[DefaultInfo].default_outputs[0] for dep in ctx.attrs.std_release.values()]
    ctx.actions.run(
        cmd_args("/bin/sh", script, _dist_compiler(ctx), base.as_output(),
                 ctx.attrs.link_kit[DefaultInfo].default_outputs[0], compute_kit, foreign_kit, std_release, runtimes,
                 hidden = ctx.attrs._llvm_libraries[DefaultInfo].default_outputs),
        env = _dist_environment(ctx, ctx.attrs.product_jobs),
        category = "toolchain_base",
    )
    return [DefaultInfo(default_output = base)]

_toolchain_base = rule(
    impl = _toolchain_base_impl,
    attrs = {
        "product_jobs": attrs.int(),
        "hirsel": attrs.dep(),
        "runtimes": attrs.dict(attrs.string(), attrs.dep(), sorted = False),
        "embed_runtime": attrs.option(attrs.dep(), default = None),
        "exec_helpers": attrs.dep(),
        "foreign_kit": attrs.option(attrs.dep(), default = None),
        "std_release": attrs.dict(attrs.string(), attrs.dep(), sorted = False),
        "link_kit": attrs.dep(),
        "compute_kit": attrs.option(attrs.dep(), default = None),
        "_llvm_libraries": attrs.dep(default = "toolchains//:llvm-libraries"),
    } | DIST_COMPILER_ATTRS | DIST_ARM_ATTR,
)

def hirsel_toolchain_base(**kwargs):
    _product_rule(_toolchain_base, "toolchain_base", dist = True, link_kit = DIST_LINK_KIT, **kwargs)

# Unpack a base installation at $root and add the toolchain packages.
INSTALLED_SH = 'mkdir -p "$root"; tar -m -C "$root" -xf "$base"; cp "$packages"/*.hpkg "$root/core-packages/"'

def _toolchain_helpers_impl(ctx):
    # The host programs product.hcfg names, each built by the installed host
    # compiler in its own action: <helper>/<helper> and the debug file the
    # build leaves beside it. They are host programs of the host installation,
    # so every bundle takes the same ones.
    platform_sources = _program_sources(ctx, "platform-sources", ctx.attrs.platform_sources)
    views = {}
    for helper in BUILT_HELPERS:
        output = ctx.actions.declare_output("helpers/" + helper, dir = True)
        ctx.actions.run(
            cmd_args("/bin/sh", "-c", "set -eu; " + DIST_SCRATCH_SH +
                     'base="$1"; packages="$2"; root="$scratch/root"; export TMPDIR="$scratch/tmp"; mkdir -p "$TMPDIR"; ' +
                     INSTALLED_SH + '; exec python3 "$3" helper "$4" "$root" "$5/programs/platform" "$TMPDIR" "$6" "$7"', "sh",
                     ctx.attrs.base[DefaultInfo].default_outputs[0],
                     ctx.attrs.toolchain_packages[DefaultInfo].default_outputs[0],
                     ctx.attrs._programs, ctx.attrs._product, platform_sources, helper, output.as_output(),
                     hidden = [ctx.attrs._hcfg] + ctx.attrs._hcfg_lib),
            env = _dist_environment(ctx, ctx.attrs.product_jobs),
            category = "toolchain_helper",
            identifier = helper,
        )
        views[helper] = [DefaultInfo(default_output = output)]
    return [DefaultInfo(default_outputs = [view[0].default_outputs[0] for view in views.values()], sub_targets = views)]

_toolchain_helpers = rule(
    impl = _toolchain_helpers_impl,
    attrs = {
        "product_jobs": attrs.int(),
        "base": attrs.dep(),
        "toolchain_packages": attrs.dep(),
        "platform_sources": attrs.list(attrs.source()),
        "_product": attrs.source(default = "root//tools/toolchain-dist:product.hcfg"),
        "_hcfg": attrs.source(default = "root//tools/toolchain-dist:hcfg.py"),
        "_hcfg_lib": attrs.list(attrs.source(), default = _HCFG_LIB),
        "_programs": attrs.source(default = "root//tools/toolchain-dist:toolchain_programs.py"),
    } | DIST_ARM_ATTR,
)

def hirsel_toolchain_helpers(**kwargs):
    _product_rule(_toolchain_helpers, "toolchain_helper", dist = True, **kwargs)

def _toolchain_bundle_impl(ctx):
    # The self-contained installation the driver discovers beside itself: its
    # base, the toolchain package archives and the package images the installed
    # compiler checks from them, the helpers in libexec/hirsel (with the
    # profiler, which alone links SQLite), and the platform host embedded in
    # hirsel.
    bundle = ctx.actions.declare_output("hirsel-toolchain", dir = True)
    helpers = ctx.attrs.helpers[DefaultInfo].sub_targets
    embedded = [helpers[name][DefaultInfo].default_outputs[0] for name, embed in BUILT_HELPERS.items() if embed]
    if len(embedded) != 1:
        fail("product.hcfg must name one embedded helper")
    ctx.actions.run(
        cmd_args("/bin/sh", "-c", "set -eu; " + DIST_SCRATCH_SH +
                 'base="$1"; mkdir -p "$2"; root="$(cd "$2" && pwd)"; packages="$3"; objcopy="$4"; retain="$5"; prof="$6"; host="$7"; pack="$8"; shift 8; ' +
                 'export TMPDIR="$scratch/tmp"; mkdir -p "$TMPDIR"; ' +
                 INSTALLED_SH + '; "$root/hirsel" toolchain-images "$root"; mkdir -p "$root/libexec/hirsel"; ' +
                 'for helper in "$@"; do cp -R "$helper/." "$root/libexec/hirsel/"; done; ' +
                 'cp "$retain" "$root/libexec/hirsel/store_retain"; cp "$prof" "$root/libexec/hirsel/prof"; ' +
                 'cp "$pack" "$root/libexec/hirsel/pack_host"; ' +
                 '"$objcopy" --add-section ".hirsel_host=$host" "$root/hirsel"', "sh",
                 ctx.attrs.base[DefaultInfo].default_outputs[0], bundle.as_output(),
                 ctx.attrs.toolchain_packages[DefaultInfo].default_outputs[0],
                 cmd_args(ctx.attrs._clang[DefaultInfo].default_outputs[0], format = "{}/bin/llvm-objcopy"),
                 ctx.attrs.retain_helper[DefaultInfo].default_outputs[0],
                 ctx.attrs.prof_helper[DefaultInfo].default_outputs[0],
                 cmd_args(embedded[0], format = "{}/" + [name for name, embed in BUILT_HELPERS.items() if embed][0]),
                 ctx.attrs.pack_host[DefaultInfo].default_outputs[0],
                 [helpers[name][DefaultInfo].default_outputs[0] for name, embed in BUILT_HELPERS.items() if not embed]),
        env = _dist_environment(ctx, 1),
        category = "toolchain_bundle",
    )
    return [
        DefaultInfo(default_output = bundle),
        RunInfo(args = cmd_args(bundle, format = "{}/hirsel")),
    ]

_toolchain_bundle = rule(
    impl = _toolchain_bundle_impl,
    attrs = {
        "base": attrs.dep(),
        "helpers": attrs.dep(),
        "pack_host": attrs.dep(),
        "retain_helper": attrs.dep(),
        "prof_helper": attrs.dep(),
        "toolchain_packages": attrs.dep(),
        "_clang": attrs.dep(default = "toolchains//:clang"),
    } | DIST_ARM_ATTR,
)


def hirsel_toolchain_bundle(**kwargs):
    _toolchain_bundle(exec_compatible_with = _product_execution([]), run_sysroot = ARM_DIST_SYSROOT_DEP, **kwargs)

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

def runtime_target_key(triple):
    """A runtime target's name in aliases and sub-targets.

    Linux targets keep their architecture, so `[x86_64]` and `[aarch64]` mean
    Linux; any other target is named by its whole triple.
    """
    if triple.endswith("-unknown-linux-gnu"):
        return triple.split("-")[0]
    return triple

def _pic_staticlib_archive(library):
    # The prelude's staticlib subtarget requests a non-PIC archive. Its native
    # static_pic link provider already names the bundled PIC staticlib, with
    # the same profile, assertions, panic policy and dependency feature graph.
    infos = library[MergedLinkInfo]._infos[LinkStrategy("static_pic")]
    for info in infos.traverse():
        for linkable in info.default.linkables:
            if isinstance(linkable, ArchiveLinkable):
                return linkable.archive.artifact
    fail("Rust native static_pic provider has no bundled archive")

def _runtime_without_debug(ctx, library, path):
    stripped = ctx.actions.declare_output(path)
    command = cmd_args(
        "python3", ctx.attrs._parts, "--llvm", ctx.attrs._llvm[DefaultInfo].default_outputs[0],
        "--archive", _pic_staticlib_archive(library), "--stripped", stripped.as_output(),
    )
    # Buck separates native link dependencies from rustc's bundled staticlib.
    # Include their PIC objects so this archive links outside Buck, as Cargo's
    # staticlib does.
    archives = {}
    objects = {}
    thin = {}
    for native in dfs_dedupe_by_label(library[RustLinkInfo].native_link_deps):
        infos = native._infos.get(LinkStrategy("static_pic"))
        if infos == None:
            continue
        for info in infos.traverse():
            for linkable in info.default.linkables:
                if isinstance(linkable, ArchiveLinkable):
                    archives[linkable.archive.artifact] = None
                    for obj in linkable.archive.external_objects:
                        thin[obj] = None
                elif isinstance(linkable, ObjectsLinkable):
                    for obj in linkable.objects or []:
                        objects[obj] = None
                else:
                    fail("runtime staticlib has an unbundled native dependency: {}".format(linkable))
    for archive in archives:
        command.add("--native-archive", archive)
    for obj in objects:
        command.add("--native-object", obj)
    command.add(cmd_args(hidden = list(thin)))
    ctx.actions.run(command, category = "core_runtime_parts", identifier = path.replace("/", "-"))
    return stripped

def _pic_staticlib_impl(ctx):
    archive = _runtime_without_debug(ctx, ctx.attrs.library, "libhirsel_core_rt.a")
    return [DefaultInfo(default_output = archive)]

_pic_staticlib = rule(
    impl = _pic_staticlib_impl,
    attrs = {
        "library": attrs.dep(providers = [MergedLinkInfo, RustLinkInfo]),
        "_parts": attrs.source(default = "//tools/buck2:runtime_parts.py"),
        "_llvm": attrs.dep(default = "toolchains//:clang"),
    },
)

def hirsel_pic_staticlib(name, library):
    _pic_staticlib(name = name, library = library, visibility = ["PUBLIC"])

def _store_retain_impl(ctx):
    runner = _runtime_without_debug(ctx, ctx.attrs.receiver, "store-retain-main.a")
    libraries = ctx.actions.symlinked_dir("retain-sources", {
        source.short_path.removeprefix("core/"): source
        for source in ctx.attrs.sources
    })
    output = ctx.actions.declare_output("store_retain")
    ctx.actions.run(
        cmd_args("/bin/sh", "-c", DIST_SCRATCH_SH + 'exec python3 "$1" store-retain "$2" "$3" "$4" "$5" "$6" "$7" "$scratch" "$8"', "sh",
                 ctx.attrs._programs, ctx.attrs.hirsel[DefaultInfo].default_outputs[0], ctx.attrs._product,
                 libraries, runner, ctx.attrs._kit[DefaultInfo].default_outputs[0],
                 cmd_args(ctx.attrs._llvm[DefaultInfo].default_outputs[0], format = "{}/bin/llvm-ar"),
                 output.as_output(),
                 hidden = [ctx.attrs._hcfg, ctx.attrs._link] + ctx.attrs._hcfg_lib + ctx.attrs._llvm_libraries[DefaultInfo].default_outputs),
        env = _dist_environment(ctx, 1),
        category = "store_retain_link",
    )
    return [DefaultInfo(default_output = output)]

_store_retain = rule(
    impl = _store_retain_impl,
    attrs = {
        "hirsel": attrs.dep(),
        "receiver": attrs.dep(providers = [MergedLinkInfo, RustLinkInfo]),
        "sources": attrs.list(attrs.source()),
        "_hcfg": attrs.source(default = "root//tools/toolchain-dist:hcfg.py"),
        "_hcfg_lib": attrs.list(attrs.source(), default = _HCFG_LIB),
        "_product": attrs.source(default = "root//tools/toolchain-dist:product.hcfg"),
        "_programs": attrs.source(default = "root//tools/toolchain-dist:toolchain_programs.py"),
        "_kit": attrs.dep(default = "root//tools/buck2/native-toolchain:kit"),
        "_link": attrs.source(default = "root//tools/toolchain-dist:link_exec_helper.py"),
        "_llvm": attrs.dep(default = "toolchains//:clang"),
        "_llvm_libraries": attrs.dep(default = "toolchains//:llvm-libraries"),
        "_parts": attrs.source(default = "//tools/buck2:runtime_parts.py"),
    } | DIST_ARM_ATTR,
)

def hirsel_store_retain(**kwargs):
    _store_retain(exec_compatible_with = _product_execution([]), run_sysroot = ARM_DIST_SYSROOT_DEP, **kwargs)

def hirsel_core_runtime_archives(name, library, archive_name, shipped = True, embed = False, host_bundle = False):
    """The Core runtime, in its own archive namespace on every runtime target.

    Use the library's Cargo-resolved dependencies. A test fixture's archives
    (`shipped = False`) link only into tests, so the Darwin import law, which
    holds what a shipped program may import, does not cover them; the Darwin
    sync ban covers every archive.
    """
    platforms = EMBED_RUNTIME_TARGETS if embed else RUNTIME_TARGETS
    archives = {}
    for triple, platform in platforms.items():
        configured = name + "-" + runtime_target_key(triple)
        native.configured_alias(name = configured, actual = library, platform = platform)
        archives[triple] = ":" + configured
    _core_runtime_archives(name = name, archives = archives, archive_name = archive_name,
                           visibility = ["PUBLIC"])
    if host_bundle:
        # Selecting a subtarget of the full archive set still configures every runtime.
        _core_runtime_archives(name = name + "-host", archives = {BUCK_HOST: archives[BUCK_HOST]},
                               archive_name = archive_name)
        _core_runtime_archives(name = name + "-linux", archives = {
            triple: archive for triple, archive in archives.items() if triple.endswith("-unknown-linux-gnu")
        }, archive_name = archive_name)

    darwin = [triple for triple in platforms if triple.endswith("-apple-darwin")]
    if darwin:
        darwin_archives = [":" + name + "[" + runtime_target_key(triple) + "]" for triple in darwin]
        _darwin_sync_ban(
            name = name + "-darwin-sync-ban", archives = darwin_archives,
            request = [str(value) for value in test_request("darwin-sync-ban")],
            exec_compatible_with = [budget_constraint(test_budget_name("darwin-sync-ban"))],
        )
        if shipped:
            _darwin_import_law(
                name = name + "-darwin-import-law", archives = darwin_archives,
                request = [str(value) for value in test_request("darwin-import-law")],
                exec_compatible_with = [budget_constraint(test_budget_name("darwin-import-law"))],
            )

def _darwin_law(ctx, kit, args = []):
    # A law over the Darwin archives: `<law> KIT LLVM ARCHIVE...`.
    command = cmd_args(
        "python3", ctx.attrs._law, kit, ctx.attrs._llvm[DefaultInfo].default_outputs[0],
        args,
        [archive[DefaultInfo].default_outputs[0] for archive in ctx.attrs.archives],
    )
    return [DefaultInfo(), ExternalRunnerTestInfo(
        type = "custom", command = [command], labels = ["gate"],
        run_from_project_root = True, use_project_relative_paths = True,
        supports_test_execution_caching = True,
        default_executor = test_executor(int(ctx.attrs.request[0]), int(ctx.attrs.request[1]), ctx.attrs.request[2]),
    )]

# The Darwin durability ban (STORE-SPEC §3.3c): no member of a Darwin runtime
# archive references fsync or fdatasync. It runs on Linux over the archive
# itself, so it holds for members no Linux test links.
_darwin_sync_ban = rule(
    impl = lambda ctx: _darwin_law(ctx, ctx.attrs._kit),
    attrs = {
        "archives": attrs.list(attrs.dep()),
        "request": attrs.list(attrs.string()),
        "_law": attrs.source(default = "//tools/buck2/native-toolchain:darwin_sync_ban.py"),
        # The law reads its banned names from the link kit's script.
        "_kit": attrs.source(default = "//tools/buck2/native-toolchain:link_kit.py"),
        "_llvm": attrs.dep(default = "//tools/buck2/native-toolchain:llvm"),
    },
)

# The Darwin import law (macOS S7): each Darwin runtime archive, linked from its
# `_hirsel*` roots with -dead_strip against the link kit's stubs, imports only
# names on Hirsel's Darwin allowlists. It runs on Linux with the kit's Mach-O
# ld.lld, so a Darwin import is checked before any Mac links one.
_darwin_import_law = rule(
    impl = lambda ctx: _darwin_law(ctx, ctx.attrs._kit[DefaultInfo].default_outputs[0], [APPLE_TARGETS["macos"]["triple"]]),
    attrs = {
        "archives": attrs.list(attrs.dep()),
        "request": attrs.list(attrs.string()),
        "_law": attrs.source(default = "//tools/buck2/native-toolchain:darwin_import_law.py"),
        "_kit": attrs.dep(default = "//tools/buck2/native-toolchain:kit"),
        "_llvm": attrs.dep(default = "//tools/buck2/native-toolchain:llvm"),
    },
)

def _core_runtime_archives_impl(ctx):
    entries = {}
    views = {}
    for triple, dep in ctx.attrs.archives.items():
        archive = _runtime_without_debug(ctx, dep, triple + "/" + ctx.attrs.archive_name)
        entries[triple + "/" + ctx.attrs.archive_name] = archive
        views[runtime_target_key(triple)] = [DefaultInfo(default_output = archive)]
    return [DefaultInfo(default_output = ctx.actions.symlinked_dir(ctx.label.name, entries), sub_targets = views)]

_core_runtime_archives = rule(
    impl = _core_runtime_archives_impl,
    attrs = {
        "archives": attrs.dict(attrs.string(), attrs.dep()),
        "archive_name": attrs.string(),
        "_parts": attrs.source(default = "//tools/buck2:runtime_parts.py"),
        "_llvm": attrs.dep(default = "toolchains//:clang"),
    },
)

def _exec_helpers_impl(ctx):
    outputs = {}
    views = {}
    kit = ctx.attrs._kit[DefaultInfo].default_outputs[0]
    for triple, dep in ctx.attrs.archives.items():
        archive = _runtime_without_debug(ctx, dep, triple + "/main.a")
        name = triple + "/hirsel-exec-helper"
        binary = ctx.actions.declare_output(name)
        ctx.actions.run(
            cmd_args("python3", ctx.attrs._link, kit, triple, archive, binary.as_output()),
            category = "exec_helper_link",
            identifier = triple,
        )
        outputs[name] = binary
        views[triple] = [DefaultInfo(default_output = binary)]
    return [DefaultInfo(default_output = ctx.actions.symlinked_dir(ctx.label.name, outputs), sub_targets = views)]

_exec_helpers = rule(
    impl = _exec_helpers_impl,
    attrs = {
        "archives": attrs.dict(attrs.string(), attrs.dep(providers = [MergedLinkInfo, RustLinkInfo])),
        "_kit": attrs.dep(default = "root//tools/buck2/native-toolchain:kit"),
        "_link": attrs.source(default = "root//tools/toolchain-dist:link_exec_helper.py"),
        "_parts": attrs.source(default = "//tools/buck2:runtime_parts.py"),
        "_llvm": attrs.dep(default = "toolchains//:clang"),
    },
)

def _hirsel_exec_helpers(archive):
    archives = {}
    for triple, platform in EXEC_HELPER_TARGETS.items():
        name = "hirsel-exec-helper-" + runtime_target_key(triple)
        native.configured_alias(name = name, actual = ":" + archive, platform = platform)
        archives[triple] = ":" + name
    _exec_helpers(name = "hirsel-exec-helpers", archives = archives, visibility = ["PUBLIC"])
    _exec_helpers(name = "hirsel-exec-helpers-host", archives = {BUCK_HOST: archives[BUCK_HOST]})
    _exec_helpers(name = "hirsel-exec-helpers-linux", archives = {
        triple: archive for triple, archive in archives.items() if triple.endswith("-unknown-linux-gnu")
    })


def hirsel_core_driver_native_test(name, data, case_filter = "native::tests::", delegated_cgroup = False, harness = None, cwd = None, owner = "hirsel-core-driver", included = [], files_env = None, exclude = [], included_pool = []):
    harness = harness or owner + "-unittest"
    cwd = cwd or "crates/" + owner
    if files_env == None:
        files_env = {
            "HIRSEL_REQUEST_TEST_HARNESS": "//:hirsel-cli-unittest-harness",
            "HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
            "HIRSEL_CORE_RT_RECORD_ARCHIVE": "//:core-driver-record-runtime-pic",
            # A runtime that writes the logical charge report.
            "HIRSEL_CORE_RT_OBSERVED_ARCHIVE": "//:core-driver-observed-runtime-pic",
            "HIRSEL_CORE_RT_PROF_ARCHIVE": "//:hirsel-core-rt-prof-archives[x86_64]",
            "HIRSEL_CORE_RT_PROF_RECORD_ARCHIVE": "//:hirsel-core-rt-prof-record-archives[x86_64]",
            "HIRSEL_PROF_HELPER": "//:hirsel-prof-bin-hirsel-prof",
        }
        if case_filter == "native::tests::":
            files_env["HIRSEL_CORE_RT_OBSERVED_RECORD_ARCHIVE"] = "//:hirsel-core-rt-observed-record-archives[x86_64]"
            files_env["HIRSEL_CORE_RT_SCRIPTED_ARCHIVE"] = "//:core-scripted-runtime-pic"
            files_env["HIRSEL_CORE_RT_SCRIPTED_RECORD_ARCHIVE"] = "//:core-scripted-record-runtime-pic"
            files_env["HIRSEL_TEST_TAIL_CONTEXT"] = "//crates/hirsel-llvm-lazy/bridge:tail-context-test"
            files_env["HIRSEL_DEV_TEST_DRIVER"] = "//:hirsel-cli-bin-hirsel"
            if owner == "hirsel-core-driver":
                files_env["HIRSEL_TEST_STD_RELEASE"] = "//:std-release-x86_64-unknown-linux-gnu"
            if owner == "hirsel-cli":
                files_env["HIRSEL_DEV_TEST_CACHE"] = "//:dev-fixture-cache"
    if owner == "hirsel-cli" and not delegated_cgroup:
        files_env["HIRSEL_PLACE_TEST_NODE"] = "//tools/buck2:sdk-node[bin/node]"
        files_env["HIRSEL_PLACE_TEST_INSTALL"] = "//:place-test-install"
        files_env["HIRSEL_PLACE_TEST_HOST"] = "//:toolchain-helpers[platform_main]"
    cases = OPENAT2_TEST_CASES.get(name, [])
    common = dict(
        harness = "//:" + harness + "-harness",
        data = data,
        files_env = {} if delegated_cgroup else files_env,
        cwd = cwd,
        llvm = "root//tools/buck2/native-toolchain:llvm",
        llvm_libraries = "toolchains//:llvm-libraries",
        request = _request(harness),
        visibility = ["PUBLIC"],
    )
    if delegated_cgroup:
        _rust_test(
            name = name,
            args = [case_filter, "--ignored", "--exact"],
            labels = ["local-execution", "requires-cgroup"],
            exec_compatible_with = [budget_constraint("host")],
            pool = False,
            test_binary = name,
            **common
        )
        return
    # The shape of hirsel_test's host-routed suites, so tools/test-filter and
    # tools/consumers find this suite's shards and inventory by name.
    _rust_test(
        name = name + "-shard-1",
        args = [case_filter, "--ignored"] + [arg for case in cases + exclude for arg in ["--skip", case]],
        exec_compatible_with = _test_platform(harness),
        pool = not TESTS_ON_HOST,
        test_binary = name,
        **common
    )
    _rust_test(
        name = name + "-inventory",
        args = ["--list"],
        exec_compatible_with = _test_platform(harness),
        pool = not TESTS_ON_HOST,
        **common
    )
    host_targets = []
    for index, case in enumerate(cases):
        target = "{}-openat2-{}".format(name, index + 1)
        environment = {"HIRSEL_TEST_DEDICATED_CASE": case}
        if case in NATIVE_EXEC_TEST_CASES:
            environment["HIRSEL_TEST_NATIVE_EXEC"] = "1"
        host_targets.append(":" + target)
        _rust_test(
            name = target,
            args = ["--include-ignored", "--exact", case],
            labels = ["local-execution", "requires-openat2"],
            exec_compatible_with = [budget_constraint("host")],
            pool = False,
            extra_env = environment,
            test_binary = name,
            **common
        )
    if cases or included:
        _suite(name = name + "-openat2", tests = host_targets + [target + "-openat2" for target in included],
               labels = ["local-execution", "requires-openat2"])
    _suite(name = name, tests = [":" + name + "-shard-1"] + host_targets + included + included_pool)

def hirsel_driver_archive_test(name, data, selection, harness, cwd, ios = False, installed_case = None, driver_companion = None, extra_env = {}):
    gate = name
    if driver_companion:
        name += "-embed"
    common = dict(
        harness = "//:" + harness + "-harness",
        cwd = cwd,
        llvm = "root//tools/buck2/native-toolchain:llvm",
        llvm_libraries = "toolchains//:llvm-libraries",
        exec_compatible_with = [budget_constraint("host")],
        request = _request(harness),
    )
    if installed_case:
        _rust_test(name = name + "-inventory", args = ["--list"], **common)
    files_env = {
        "HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
        "HIRSEL_DEV_TEST_DRIVER": "//:hirsel-cli-bin-hirsel",
        "HIRSEL_ARCHIVE_RUST": "toolchains//:test-rustc",
        "HIRSEL_LINK_KIT": "//tools/buck2/native-toolchain:kit",
        "HIRSEL_TOOLCHAIN_QEMU": "//tools/buck2/native-toolchain:qemu",
    }
    if ios:
        files_env["HIRSEL_IOS_RUNTIMES"] = "//:hirsel-core-rt-ios-embed-archives"
    environment = dict(extra_env)
    if installed_case:
        files_env["HIRSEL_TOOLCHAIN_BUNDLE"] = "//:hirsel-toolchain"
        environment["HIRSEL_TEST_DEDICATED_CASE"] = installed_case
    _rust_test(
        name = name,
        args = selection,
        data = data,
        files_env = files_env,
        extra_env = environment,
        labels = ["local-execution", "requires-openat2"],
        test_binary = name,
        visibility = ["PUBLIC"],
        **common
    )
    if driver_companion:
        name_driver = gate + "-driver"
        _rust_test(
            name = name_driver,
            args = ["--include-ignored", "--exact", driver_companion],
            data = data,
            files_env = files_env,
            labels = ["local-execution", "requires-openat2"],
            test_binary = name_driver,
            visibility = ["PUBLIC"],
            **dict(common, harness = "//:hirsel-core-driver-unittest-harness", cwd = "crates/hirsel-core-driver",
                   request = _request("hirsel-core-driver-unittest"))
        )
        _suite(name = gate, tests = [":" + name, ":" + name_driver], visibility = ["PUBLIC"])

def hirsel_core_llvm_native_test(name, data, selection = None, runtime = "//:core-native-runtime-fixture-pic", binary = "hirsel-llvm-unittest", cwd = "crates/hirsel-llvm", extra_env = {}):
    """CoreIR executable agreement uses the core runtime, with no old std products."""
    _rust_test(
        name = name,
        harness = "//:" + binary + "-harness",
        data = data + [cwd + "/Cargo.toml"],
        files_env = {"HIRSEL_CORE_RT_ARCHIVE": runtime},
        args = selection if selection != None else ["core::", "context::probe_tests::"],
        extra_env = extra_env,
        native_tools = native_tool_inputs(),
        cwd = cwd,
        test_binary = binary,
        llvm = "root//tools/buck2/native-toolchain:llvm",
        llvm_libraries = "toolchains//:llvm-libraries",
        request = _request(binary),
        exec_compatible_with = _test_platform(binary),
        pool = not TESTS_ON_HOST,
        visibility = ["PUBLIC"],
    )
