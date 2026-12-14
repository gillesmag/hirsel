"""Toolchain distribution, core image, fixture cache, and package bundle rules."""

load("@root//tools/toolchain-dist:product.bzl", "BUCK_HOST", "BUILT_HELPERS", "EMBED_RUNTIME_TARGETS", "EXEC_HELPER_TARGETS")
load(":platforms.bzl", "budget_constraint", "pool_budget_name")
load(":exec_sizes.bzl", "SPECIAL_REQUESTS")
load(":rust_rules.bzl", "DIST_BOLT", "SCRATCH_SH")
load(":script_tests.bzl", _HCFG_LIB = "HCFG_LIB")
load(":runtime_archives.bzl", "runtime_target_key", _bundle_runtime = "bundle_runtime")
load("@toolchains//:apple.bzl", "APPLE_TARGETS")
load("@prelude//linking:link_info.bzl", "MergedLinkInfo")
load("@prelude//rust:link_info.bzl", "RustLinkInfo")

PRODUCT_MEMORY_LIMIT = "2G"

# The Linux pool executes x86_64 tools. Cross-assembled ARM64 installations run
# the host x86_64 compiler while shipping the target ARM64 compiler, engine,
# linker, and link kit without executing any foreign-arch binary.
ARM_DIST_CROSS = "root//tools/buck2:dist_floor_arm"
ARM_DIST_BUILDER = "root//tools/buck2:dist-floor-x86_64"
if BUCK_HOST == "x86_64-unknown-linux-gnu":
    DIST_LINK_KIT = select({ARM_DIST_CROSS: "root//tools/buck2/native-toolchain:kit-dist-arm64",
                            "DEFAULT": "root//tools/buck2/native-toolchain:kit"})
else:
    DIST_LINK_KIT = "root//tools/buck2/native-toolchain:kit"

def _arm_cross_dep(dep):
    return select({ARM_DIST_CROSS: (dep, ARM_DIST_BUILDER), "DEFAULT": dep}) if BUCK_HOST == "x86_64-unknown-linux-gnu" else dep

def _arm_cross_option(dep):
    return select({ARM_DIST_CROSS: (dep, ARM_DIST_BUILDER), "DEFAULT": None}) if BUCK_HOST == "x86_64-unknown-linux-gnu" else None

def _arm_cross_value(arm, default = None):
    return select({ARM_DIST_CROSS: arm, "DEFAULT": default}) if BUCK_HOST == "x86_64-unknown-linux-gnu" else default

def _product_rule(product, category, **kwargs):
    request = SPECIAL_REQUESTS[category]
    budget = [budget_constraint(pool_budget_name(*request))]
    product(
        product_jobs = request[0],
        exec_compatible_with = budget,
        **kwargs
    )

def _product_env(ctx):
    return {"HIRSEL_MEMORY_LIMIT": PRODUCT_MEMORY_LIMIT, "HIRSEL_JOBS": str(ctx.attrs.product_jobs), "HIRSEL_NO_RESIDENT": "1"}

def _check_release_inputs(ctx):
    if ctx.attrs.fault_inputs:
        fail("release package includes hirsel_fault_laws: {}".format([dep.label for dep in ctx.attrs.fault_inputs]))

def _fault_inputs(labels):
    # A query follows the configured target's dependency closure. Output selectors
    # such as [x86_64] select a provider and are not part of a query target.
    targets = [label.split("[")[0] for label in labels if label]
    return 'attrfilter(labels, hirsel_fault_laws, deps(set({})))'.format(" ".join(targets))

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
        cmd_args("/bin/sh", "-c", SCRATCH_SH + 'p=$1 c=$2 s=$3 o=$4 n=$5; shift 5; exec python3 "$p" pack "$c" "$s" "$(dirname "$o")" "$scratch" "$n" -- "$@"', "sh",
                 ctx.attrs._programs, ctx.attrs.hirsel[DefaultInfo].default_outputs[0],
                 cmd_args(sources, format = "{}/programs"), archive.as_output(), ctx.attrs.package,
                 [installed[name] for name in sorted(installed)],
                 hidden = [ctx.attrs._hcfg] + ctx.attrs._hcfg_lib + ctx.attrs.llvm_libraries[DefaultInfo].default_outputs),
        env = {"HIRSEL_MEMORY_LIMIT": PRODUCT_MEMORY_LIMIT, "HIRSEL_JOBS": "1", "HIRSEL_NO_RESIDENT": "1"},
        category = "toolchain_packages",
        identifier = ctx.attrs.package,
    )
    installed[ctx.attrs.archive] = archive
    return [DefaultInfo(default_output = archive), ToolchainPackageInfo(archives = installed)]

_toolchain_package = rule(
    impl = _toolchain_package_impl,
    attrs = {
        "hirsel": attrs.one_of(attrs.configured_dep(), attrs.dep()),
        "package": attrs.string(),
        "archive": attrs.string(),
        "deps": attrs.list(attrs.dep(providers = [ToolchainPackageInfo])),
        "sources": attrs.list(attrs.source()),
        "llvm_libraries": attrs.one_of(attrs.configured_dep(), attrs.dep()),
        "_hcfg": attrs.source(default = "root//tools/toolchain-dist:hcfg.py"),
        "_hcfg_lib": attrs.list(attrs.source(), default = _HCFG_LIB),
        "_programs": attrs.source(default = "root//tools/toolchain-dist:toolchain_programs.py"),
    },
)

def hirsel_toolchain_package(name, hirsel, package, archive, deps):
    sources = native.glob(["core/core/**/*.hirsel", "core/std/**/*.hirsel", "core/std/hirsel.hcfg"], exclude = ["core/std/tests/**"])
    sources += native.glob(["core/programs/{}/**/*.hirsel".format(package)]) + ["core/programs/{}/hirsel.hcfg".format(package)]
    _toolchain_package(name = name, hirsel = _arm_cross_dep(hirsel),
                       llvm_libraries = _arm_cross_dep("toolchains//:llvm-libraries"),
                       package = package, archive = archive, deps = deps, sources = sources)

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
    net = "Net=Listen 127.0.0.1/32 0-65535"
    if ctx.attrs.dedicated:
        net += ";UdpBind 127.0.0.1/32 32000-32000"
    script = ctx.actions.write("seed.sh", [
        "set -eu",
        SCRATCH_SH,
        'absolute() { echo "$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"; }',
        'compiler="$(absolute "$1")"; libraries="$(cd "$2" && pwd)"; testdata="$(cd "$3" && pwd)"; runtime="$(absolute "$4")"',
        'mkdir -p "$5"; cache="$(cd "$5" && pwd)"; work="$scratch"',
        'export LLVM_SYS_231_PREFIX="$(cd "$6" && pwd)" TMPDIR="$work/tmp"; mkdir -p "$TMPDIR"',
        '/bin/sh "$testdata/dev_fixture.sh" "$libraries" "$testdata" "$work/workspace"',
        'dev="$work/workspace/runner/.hirsel-dev"; mkdir -p "$dev/stores/1/app"; cd "$work/workspace"',
        'build() {',
        '  sed "s/DEV_FIXTURE_RELEASE: u64 = 0u64/DEV_FIXTURE_RELEASE: u64 = $1u64/" "$testdata/dev_place.hirsel" > "$work/workspace/runner/dev_place.hirsel"',
        '  XDG_CACHE_HOME="$cache" XDG_STATE_HOME="$cache/state" "$compiler" build "$work/workspace/runner" --store "$dev/compiler" --dir "$dev/stores/1/app"'
        + ' --backend "$2" --source-core --source-std --runtime "$runtime" --libraries "$work/workspace/libraries"'
        + ' --set build.root_limit=1610612736 --set place.n_place=8388608'
        + ' --grant Clock --grant Random --grant Telemetry --grant Tasks --grant Process --grant Stderr --grant "' + net + '"'
        + ' --output "$work/place" > /dev/null',
        '}',
        # Each release the laws install (Fixture::release), and the release
        # persistence_and_fencing reopens with --backend llvm.
        'for release in {}; do build $release cranelift; done'.format("0 1 2 3 4" if ctx.attrs.dedicated else "0 1 2 3"),
        ': ' if ctx.attrs.dedicated else 'build 2 llvm',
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
        "dedicated": attrs.bool(default = False),
        "libraries": attrs.list(attrs.source()),
        "testdata": attrs.list(attrs.source()),
        "_llvm": attrs.dep(default = "root//tools/buck2/native-toolchain:llvm"),
        "_llvm_libraries": attrs.dep(default = "toolchains//:llvm-libraries"),
    },
)

def hirsel_dev_fixture_cache(name, hirsel, runtime, dedicated = False):
    libraries = native.glob(["core/core/**", "core/std/**"])
    for package in ["claim_rule", "runner", "store"]:
        libraries += native.glob(["core/programs/{}/*.hirsel".format(package)]) + ["core/programs/{}/hirsel.hcfg".format(package)]
    libraries += native.glob(["core/programs/runner/tests/*.hirsel", "core/programs/runner/fixtures/**/*.hirsel", "core/programs/runner/refusals/*.hirsel", "core/programs/store/refusals/*.hirsel"])
    libraries += native.glob(["core/programs/runner/observe/*.hirsel"])
    testdata = ["crates/hirsel-cli/src/testdata/" + file for file in ["dev_fixture.sh", "dev_place.hirsel"]]
    _product_rule(_dev_fixture_cache, "dev_fixture_cache", name = name, hirsel = hirsel, runtime = runtime,
                  dedicated = dedicated, libraries = libraries, testdata = testdata, visibility = ["PUBLIC"])

def _compiler_pair_impl(ctx):
    # A Buck-built hirsel finds its engine-free worker beside its canonical
    # path, as an installation holds them. Content-based paths would put each
    # output in its own directory; configured paths keep both in one, at the
    # depth of a binary's own output, where hirsel's $ORIGIN LLVM rpath resolves.
    outputs = {}
    for name, dep in [("hirsel", ctx.attrs.hirsel), ("hirsel-worker", ctx.attrs.worker)]:
        out = ctx.actions.declare_output(name, has_content_based_path = False)
        outputs[name] = ctx.actions.copy_file(out, dep[DefaultInfo].default_outputs[0])
    return [DefaultInfo(default_output = outputs["hirsel"], other_outputs = [outputs["hirsel-worker"]],
                        sub_targets = {name: [DefaultInfo(default_output = out)] for name, out in outputs.items()})]

hirsel_compiler_pair = rule(
    impl = _compiler_pair_impl,
    attrs = {"hirsel": attrs.dep(), "worker": attrs.dep()},
)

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
        'mkdir -p "$root/libexec/hirsel"; cp "$7/supervisor" "$root/libexec/hirsel/supervisor"',
        'cp "$8" "$root/libexec/hirsel/pack_host"; cp "$9/store_desk" "$root/libexec/hirsel/store_desk"',
        'cp "${10}/local_bucket" "$root/libexec/hirsel/local_bucket"',
        'cp "${11}/fleet_control" "${12}/fleet_janitor" "$root/libexec/hirsel/"',
        '"$compiler" toolchain-images "$root"',
    ])
    llvm = ctx.attrs._llvm[DefaultInfo].default_outputs[0]
    ctx.actions.run(
        cmd_args("/bin/sh", script, ctx.attrs.hirsel[DefaultInfo].default_outputs[0],
                 ctx.attrs.runtime[DefaultInfo].default_outputs[0],
                 ctx.attrs._link_kit[DefaultInfo].default_outputs[0],
                 ctx.attrs.packages[DefaultInfo].default_outputs[0], install.as_output(), llvm,
                 ctx.attrs._supervisor[DefaultInfo].default_outputs[0],
                 ctx.attrs.pack_host[DefaultInfo].default_outputs[0], ctx.attrs._store_desk[DefaultInfo].default_outputs[0],
                 ctx.attrs._local_bucket[DefaultInfo].default_outputs[0],
                 ctx.attrs._fleet_control[DefaultInfo].default_outputs[0],
                 ctx.attrs._fleet_janitor[DefaultInfo].default_outputs[0],
                 hidden = ctx.attrs._llvm_libraries[DefaultInfo].default_outputs),
        env = _product_env(ctx),
        category = "place_test_install",
    )
    return [DefaultInfo(default_output = install)]

_place_test_install = rule(
    impl = _place_test_install_impl,
    attrs = {
        "pack_host": attrs.dep(),
        "_local_bucket": attrs.dep(default = "root//:toolchain-helpers[local_bucket]"),
        "_store_desk": attrs.dep(default = "root//:toolchain-helpers[store_desk]"),
        "_fleet_control": attrs.dep(default = "root//:toolchain-helpers[fleet_control]"),
        "_fleet_janitor": attrs.dep(default = "root//:toolchain-helpers[fleet_janitor]"),
        "product_jobs": attrs.int(),
        "hirsel": attrs.dep(),
        "runtime": attrs.dep(),
        "packages": attrs.dep(),
        "_link_kit": attrs.dep(default = "root//tools/buck2/native-toolchain:kit"),
        "_supervisor": attrs.dep(default = "root//:toolchain-helpers[supervisor]"),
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
    # Speed and size executable std products share a store with the packed-module side.
    # The release std of the compiler's std image is lowered for one target per
    # action: <image>/release-std as an archive the bundle unpacks into its
    # core-packages, where `std-product --install` finds the side whole and
    # lowers none of it. The side is a function of the compiler and the target
    # alone, so every bundle of one compiler shares these actions.
    triple = ctx.attrs.triple
    archive = ctx.actions.declare_output("std-release/{}.tar".format(triple))
    consumer = ctx.attrs.consumer_llvm
    identity = ["--consumer-llvm", consumer[DefaultInfo].default_outputs[0]] if consumer else []
    ctx.actions.run(
        cmd_args("/bin/sh", "-c", "set -eu; " + SCRATCH_SH +
                 'export TMPDIR="$scratch/tmp"; mkdir -p "$TMPDIR"; ' +
                 'compiler="$1"; target="$2"; archive="$3"; shift 3; ' +
                 '"$compiler" std-product --store "$scratch/store" --target "$target" "$@" > /dev/null; ' +
                 TAR_SH + '-C "$scratch/store" -cf "$archive" ' +
                 '$(cd "$scratch/store" && echo */release-std)', "sh",
                 _dist_compiler(ctx), triple, archive.as_output(), identity,
                 hidden = ctx.attrs.llvm_libraries[DefaultInfo].default_outputs),
        env = _product_env(ctx),
        category = "std_release_prebuild",
        identifier = triple,
    )
    return [DefaultInfo(default_output = archive)]

_std_release = rule(
    impl = _std_release_impl,
    attrs = {
        "product_jobs": attrs.int(),
        "hirsel": attrs.one_of(attrs.configured_dep(), attrs.dep()),
        "triple": attrs.string(),
        "llvm_libraries": attrs.one_of(attrs.configured_dep(), attrs.dep()),
        "consumer_llvm": attrs.option(attrs.dep(), default = None),
    } | DIST_COMPILER_ATTRS,
)

def hirsel_std_release(hirsel, **kwargs):
    # Generate both target stds with x86_64 tools, using the shipped
    # compiler's LLVM file when naming the ARM64 bundle's packs.
    _product_rule(_std_release, "std_release_prebuild", hirsel = _arm_cross_dep(hirsel),
                  llvm_libraries = _arm_cross_dep("toolchains//:llvm-libraries"),
                  consumer_llvm = _arm_cross_value("toolchains//:engine-llvm"), **kwargs)

def _toolchain_base_impl(ctx):
    _check_release_inputs(ctx)
    # The installation before its packages and helpers, as one archive: the
    # compiler as `hirsel` with RPATH $ORIGIN/lib, libLLVM and the libraries it
    # loads, ld.lld and the link kit, the runtime archive for each target, and the core and std
    # images, recorded in hirsel-core-toolchain.json. The compiler copies
    # itself (or, when cross-assembling ARM64 on x86_64, the target compiler)
    # in; a request from the installation loads nothing outside it. It reads no
    # toolchain package, so it is built beside them.
    base = ctx.actions.declare_output("base.tar")
    runtime_targets = ctx.attrs.std_release.keys()
    embed_targets = EMBED_RUNTIME_TARGETS.keys() if ctx.attrs.embed_runtime else []
    foreign_kit = ctx.attrs.foreign_kit[DefaultInfo].default_outputs if ctx.attrs.foreign_kit else []
    compute_kit = ctx.attrs.compute_kit[DefaultInfo].default_outputs if ctx.attrs.compute_kit else []
    cross = ctx.attrs.host_hirsel != None
    runner = ctx.attrs.host_hirsel[DefaultInfo].default_outputs[0] if cross else _dist_compiler(ctx)
    shipped = [_dist_compiler(ctx)] if cross else []
    consumer_llvm = [ctx.attrs.consumer_llvm[DefaultInfo].default_outputs[0]] if ctx.attrs.consumer_llvm else []
    consumer_compiler_arg = ' --consumer-compiler "$shipped"' if cross else ''
    consumer_llvm_arg = ' --consumer-llvm "$consumer_llvm"' if consumer_llvm else ''
    script = ctx.actions.write("install.sh", [
        "set -eu",
        SCRATCH_SH,
        'compiler="$1"; base="$2"; kit="$3"; shift 3',
    ] + (['shipped="$1"; shift'] if cross else []) + (['consumer_llvm="$1"; shift'] if consumer_llvm else []) + [
        'root="$scratch/root"; export TMPDIR="$scratch/tmp"; mkdir -p "$root" "$TMPDIR"',
        '"$compiler" core-product --install "$root"' + consumer_compiler_arg + ' > /dev/null',
    ] + (['cp -R "$1" "$root/compute"; shift'] if compute_kit else []) + ([
        'foreign="$1"; shift',
        'mkdir -p "$root/libexec/hirsel"',
        'cp -R "$foreign" "$root/libexec/hirsel/darwin-foreign"',
    ] if foreign_kit else []) + [
        # Each target's release std, prebuilt by its own action.
        'tar -m -C "$root/core-packages" -xf "$1"; shift'
        for _ in runtime_targets
    ] + [
        '"$compiler" std-product --install "$root"' + consumer_compiler_arg + consumer_llvm_arg + ' --link-kit "$kit" --target "$1" ' +
        " ".join(['--{} "${{{}}}"'.format(slot, i + 2) for i, slot in enumerate(ctx.attrs.runtimes)]) +
        (' --exec-helper "${{{}}}"'.format(len(ctx.attrs.runtimes) + 2) if triple in EXEC_HELPER_TARGETS else '') +
        ' > /dev/null; shift {}'.format(len(ctx.attrs.runtimes) + (2 if triple in EXEC_HELPER_TARGETS else 1))
        for triple in runtime_targets
    ] + [
        '"$compiler" std-product --install "$root"' + consumer_compiler_arg + consumer_llvm_arg + ' --link-kit "$kit" --target "$1" --embed-runtime "$2" > /dev/null; shift 2'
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
    hidden = list(ctx.attrs._llvm_libraries[DefaultInfo].default_outputs)
    if ctx.attrs.host_llvm_libraries:
        hidden.extend(ctx.attrs.host_llvm_libraries[DefaultInfo].default_outputs)
    ctx.actions.run(
        cmd_args("/bin/sh", script, runner, base.as_output(),
                 ctx.attrs.link_kit[DefaultInfo].default_outputs[0], shipped, consumer_llvm,
                 compute_kit, foreign_kit, std_release, runtimes,
                 hidden = hidden),
        env = _product_env(ctx),
        category = "toolchain_base",
    )
    return [DefaultInfo(default_output = base)]

_toolchain_base = rule(
    impl = _toolchain_base_impl,
    attrs = {
        "product_jobs": attrs.int(),
        "hirsel": attrs.dep(),
        "host_hirsel": attrs.option(attrs.configured_dep(), default = None),
        "host_llvm_libraries": attrs.option(attrs.configured_dep(), default = None),
        "consumer_llvm": attrs.option(attrs.dep(), default = None),
        "runtimes": attrs.dict(attrs.string(), attrs.dep(), sorted = False),
        "embed_runtime": attrs.option(attrs.dep(), default = None),
        "exec_helpers": attrs.dep(),
        "foreign_kit": attrs.option(attrs.dep(), default = None),
        "std_release": attrs.dict(attrs.string(), attrs.dep(), sorted = False),
        "link_kit": attrs.dep(),
        "compute_kit": attrs.option(attrs.dep(), default = None),
        "fault_inputs": attrs.query(),
        "_llvm_libraries": attrs.dep(default = "toolchains//:llvm-libraries"),
    } | DIST_COMPILER_ATTRS,
)

def hirsel_toolchain_base(fault_test = False, **kwargs):
    if fault_test:
        if read_root_config("hirsel", "fault_packaging_test", "false") != "true":
            return
    _product_rule(
        _toolchain_base,
        "toolchain_base",
        host_hirsel = _arm_cross_option(kwargs["hirsel"]),
        host_llvm_libraries = _arm_cross_option("toolchains//:llvm-libraries"),
        consumer_llvm = _arm_cross_value("toolchains//:engine-llvm"),
        link_kit = DIST_LINK_KIT,
        fault_inputs = _fault_inputs([kwargs.get(name) for name in ["hirsel", "exec_helpers", "embed_runtime", "foreign_kit", "compute_kit"]] +
                                     kwargs["runtimes"].values() + kwargs["std_release"].values() +
                                     ["root//tools/buck2/native-toolchain:kit"]),
        **kwargs
    )

# Unpack a base installation at $root and add the toolchain packages.
INSTALLED_SH = 'mkdir -p "$root"; tar -m -C "$root" -xf "$base"; cp "$packages"/*.hpkg "$root/core-packages/"'

def _toolchain_helpers_impl(ctx):
    # The host programs product.hcfg names, each built by the installed host
    # compiler in its own action: <helper>/<helper> and the debug file the
    # build leaves beside it. They are host programs of the host installation,
    # so every bundle takes the same ones. Buck2 empties an action's scratch only
    # before that action runs again, so each helper deletes its own (about 2 GB: the
    # unpacked base and the compiler's cache) or a local build keeps all of them.
    platform_sources = _program_sources(ctx, "platform-sources", ctx.attrs.platform_sources)
    target = [ctx.attrs.target] if ctx.attrs.target else []
    views = {}
    for helper in BUILT_HELPERS:
        output = ctx.actions.declare_output("helpers/" + helper, dir = True)
        ctx.actions.run(
            cmd_args("/bin/sh", "-c", "set -eu; " + SCRATCH_SH +
                     'base="$1"; packages="$2"; root="$scratch/root"; export TMPDIR="$scratch/tmp"; mkdir -p "$TMPDIR"; ' +
                     INSTALLED_SH + '; programs="$3"; product="$4"; sources="$5"; name="$6"; out="$7"; shift 7; ' +
                     'python3 "$programs" helper "$product" "$root" "$sources/programs/platform" "$TMPDIR" "$name" "$out" "$@"; ' +
                     'rm -rf "$scratch"', "sh",
                     ctx.attrs.base[DefaultInfo].default_outputs[0],
                     ctx.attrs.toolchain_packages[DefaultInfo].default_outputs[0],
                     ctx.attrs._programs, ctx.attrs._product, platform_sources, helper, output.as_output(), target,
                     hidden = [ctx.attrs._hcfg] + ctx.attrs._hcfg_lib),
            env = _product_env(ctx),
            category = "toolchain_helper",
            identifier = helper,
        )
        views[helper] = [DefaultInfo(default_output = output)]
    return [DefaultInfo(default_outputs = [view[0].default_outputs[0] for view in views.values()], sub_targets = views)]

_toolchain_helpers = rule(
    impl = _toolchain_helpers_impl,
    attrs = {
        "product_jobs": attrs.int(),
        "base": attrs.one_of(attrs.configured_dep(), attrs.dep()),
        "toolchain_packages": attrs.one_of(attrs.configured_dep(), attrs.dep()),
        "target": attrs.option(attrs.string(), default = None),
        "platform_sources": attrs.list(attrs.source()),
        "_product": attrs.source(default = "root//tools/toolchain-dist:product.hcfg"),
        "_hcfg": attrs.source(default = "root//tools/toolchain-dist:hcfg.py"),
        "_hcfg_lib": attrs.list(attrs.source(), default = _HCFG_LIB),
        "_programs": attrs.source(default = "root//tools/toolchain-dist:toolchain_programs.py"),
    },
)

def hirsel_toolchain_helpers(base, toolchain_packages, **kwargs):
    _product_rule(_toolchain_helpers, "toolchain_helper", base = _arm_cross_dep(base),
                  toolchain_packages = _arm_cross_dep(toolchain_packages),
                  target = _arm_cross_value("aarch64-unknown-linux-gnu"), **kwargs)

def _toolchain_bundle_impl(ctx):
    _check_release_inputs(ctx)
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
    cross = ctx.attrs.host_hirsel != None
    host_hirsel = [ctx.attrs.host_hirsel[DefaultInfo].default_outputs[0]] if cross else []
    hidden = list(ctx.attrs.host_llvm_libraries[DefaultInfo].default_outputs) if ctx.attrs.host_llvm_libraries else []
    ctx.actions.run(
        cmd_args("/bin/sh", "-c", "set -eu; " + SCRATCH_SH +
                 'base="$1"; mkdir -p "$2"; root="$(cd "$2" && pwd)"; packages="$3"; objcopy="$4"; retain="$5"; prof="$6"; host="$7"; pack="$8"; worker="$9"; shift 9; ' +
                 ('host_compiler="$1"; shift; ' if cross else '') +
                 'export TMPDIR="$scratch/tmp"; mkdir -p "$TMPDIR"; ' +
                 INSTALLED_SH + '; ' + ('"$host_compiler"' if cross else '"$root/hirsel"') + ' toolchain-images "$root"; mkdir -p "$root/libexec/hirsel"; ' +
                 'for helper in "$@"; do cp -R "$helper/." "$root/libexec/hirsel/"; done; ' +
                 'cp "$retain" "$root/libexec/hirsel/store_retain"; cp "$prof" "$root/libexec/hirsel/prof"; ' +
                 'cp "$pack" "$root/libexec/hirsel/pack_host"; cp "$worker" "$root/hirsel-worker"; ' +
                 '"$objcopy" --add-section ".hirsel_host=$host" "$root/hirsel"', "sh",
                 ctx.attrs.base[DefaultInfo].default_outputs[0], bundle.as_output(),
                 ctx.attrs.toolchain_packages[DefaultInfo].default_outputs[0],
                 cmd_args(ctx.attrs._clang[DefaultInfo].default_outputs[0], format = "{}/bin/llvm-objcopy"),
                 ctx.attrs.retain_helper[DefaultInfo].default_outputs[0],
                 ctx.attrs.prof_helper[DefaultInfo].default_outputs[0],
                 cmd_args(embedded[0], format = "{}/" + [name for name, embed in BUILT_HELPERS.items() if embed][0]),
                 ctx.attrs.pack_host[DefaultInfo].default_outputs[0],
                 ctx.attrs.compiler_worker[DefaultInfo].default_outputs[0],
                 host_hirsel,
                 [helpers[name][DefaultInfo].default_outputs[0] for name, embed in BUILT_HELPERS.items() if not embed],
                 hidden = hidden),
        env = {"HIRSEL_MEMORY_LIMIT": PRODUCT_MEMORY_LIMIT, "HIRSEL_JOBS": "1", "HIRSEL_NO_RESIDENT": "1"},
        category = "toolchain_bundle",
    )
    output = bundle
    if ctx.attrs.commit:
        stamped = ctx.actions.declare_output("hirsel-toolchain-stamped", dir = True)
        ctx.actions.run(
            cmd_args(
                "/bin/sh",
                "-c",
                'set -eu; mkdir -p "$2"; cp -RPp "$1/." "$2/"; chmod u+w "$2"; '
                + 'python3 -c \'import hashlib, json, pathlib, sys; '
                + 'root, commit = pathlib.Path(sys.argv[1]), sys.argv[2]; '
                + 'digest = hashlib.sha256((root / "hirsel").read_bytes()).hexdigest(); '
                + '(root / "hirsel-build.json").write_text(json.dumps({"version": "0.0.0-dev", "commit": commit, "hirsel_sha256": digest}) + "\\n")\' '
                + '"$2" "$3"',
                "sh",
                bundle,
                stamped.as_output(),
                ctx.attrs.commit,
            ),
            category = "toolchain_stamp",
        )
        output = stamped
    return [
        DefaultInfo(default_output = output),
        RunInfo(args = cmd_args(output, format = "{}/hirsel")),
    ]

_toolchain_bundle = rule(
    impl = _toolchain_bundle_impl,
    attrs = {
        "base": attrs.dep(),
        "commit": attrs.string(default = ""),
        "helpers": attrs.dep(),
        "host_hirsel": attrs.option(attrs.configured_dep(), default = None),
        "host_llvm_libraries": attrs.option(attrs.configured_dep(), default = None),
        "pack_host": attrs.dep(),
        "compiler_worker": attrs.dep(),
        "retain_helper": attrs.dep(),
        "prof_helper": attrs.dep(),
        "toolchain_packages": attrs.one_of(attrs.configured_dep(), attrs.dep()),
        "_clang": attrs.dep(default = "toolchains//:clang"),
        "fault_inputs": attrs.query(),
    },
)

def hirsel_toolchain_bundle(toolchain_packages, **kwargs):
    commit = read_root_config("hirsel", "commit", "") if kwargs.get("name") == "hirsel-toolchain" else ""
    _toolchain_bundle(
        host_hirsel = _arm_cross_option("//:hirsel-cli-bin-hirsel"),
        host_llvm_libraries = _arm_cross_option("toolchains//:llvm-libraries"),
        toolchain_packages = _arm_cross_dep(toolchain_packages),
        fault_inputs = _fault_inputs([kwargs[name] for name in ["base", "helpers", "pack_host", "compiler_worker", "retain_helper", "prof_helper"]] +
                                     [toolchain_packages]),
        commit = commit,
        **kwargs
    )

def _store_retain_impl(ctx):
    runner = _bundle_runtime(ctx, ctx.attrs.receiver, "store-retain-main.a", "host")
    libraries = ctx.actions.symlinked_dir("retain-sources", {
        source.short_path.removeprefix("core/"): source
        for source in ctx.attrs.sources
    })
    output = ctx.actions.declare_output("store_retain")
    target = [ctx.attrs.target] if ctx.attrs.target else []
    ctx.actions.run(
        cmd_args("/bin/sh", "-c", SCRATCH_SH + 'retain="$1"; compiler="$2"; product="$3"; libs="$4"; runner="$5"; kit="$6"; ar="$7"; out="$8"; shift 8; exec python3 "$retain" link "$compiler" "$product" "$libs" "$runner" "$kit" "$ar" "$scratch" "$out" "$@"', "sh",
                 ctx.attrs._retain, ctx.attrs.hirsel[DefaultInfo].default_outputs[0], ctx.attrs._product,
                 libraries, runner, ctx.attrs._kit[DefaultInfo].default_outputs[0],
                 cmd_args(ctx.attrs._llvm[DefaultInfo].default_outputs[0], format = "{}/bin/llvm-ar"),
                 output.as_output(), target,
                 hidden = [ctx.attrs._hcfg, ctx.attrs._link, ctx.attrs._programs] + ctx.attrs._hcfg_lib + ctx.attrs.llvm_libraries[DefaultInfo].default_outputs),
        env = {"HIRSEL_MEMORY_LIMIT": PRODUCT_MEMORY_LIMIT, "HIRSEL_JOBS": "1", "HIRSEL_NO_RESIDENT": "1"},
        category = "store_retain_link",
    )
    return [DefaultInfo(default_output = output)]

_store_retain = rule(
    impl = _store_retain_impl,
    attrs = {
        "hirsel": attrs.one_of(attrs.configured_dep(), attrs.dep()),
        "receiver": attrs.dep(providers = [MergedLinkInfo, RustLinkInfo]),
        "sources": attrs.list(attrs.source()),
        "target": attrs.option(attrs.string(), default = None),
        "_hcfg": attrs.source(default = "root//tools/toolchain-dist:hcfg.py"),
        "_hcfg_lib": attrs.list(attrs.source(), default = _HCFG_LIB),
        "_product": attrs.source(default = "root//tools/toolchain-dist:product.hcfg"),
        "_programs": attrs.source(default = "root//tools/toolchain-dist:toolchain_programs.py"),
        "_retain": attrs.source(default = "root//tools/toolchain-dist:store_retain.py"),
        "_kit": attrs.dep(default = "root//tools/buck2/native-toolchain:kit"),
        "_link": attrs.source(default = "root//tools/toolchain-dist:link_exec_helper.py"),
        "_llvm": attrs.dep(default = "toolchains//:clang"),
        "llvm_libraries": attrs.one_of(attrs.configured_dep(), attrs.dep()),
        "_parts": attrs.source(default = "//tools/buck2:runtime_parts.py"),
    },
)

def hirsel_store_retain(hirsel, **kwargs):
    _store_retain(hirsel = _arm_cross_dep(hirsel), llvm_libraries = _arm_cross_dep("toolchains//:llvm-libraries"),
                  target = _arm_cross_value("aarch64-unknown-linux-gnu"), **kwargs)
    _store_retain_darwin_program(
        name = kwargs["name"] + "-darwin-program",
        hirsel = hirsel,
        sources = kwargs["sources"],
        runtime = "//:hirsel-core-rt-archives[" + APPLE_TARGETS["macos"]["triple"] + "]",
    )

def _store_retain_darwin_program_impl(ctx):
    libraries = ctx.actions.symlinked_dir("retain-sources", {
        source.short_path.removeprefix("core/"): source
        for source in ctx.attrs.sources
    })
    llvm = ctx.attrs._llvm[DefaultInfo].default_outputs[0]
    output = ctx.actions.declare_output("store-retain-program.a")
    ctx.actions.run(
        cmd_args("/bin/sh", "-c", SCRATCH_SH +
                 'retain="$1"; compiler="$2"; product="$3"; libs="$4"; llvm="$5"; parts="$6"; runtime="$7"; out="$8"; target="$9"; ' +
                 'python3 "$retain" adapter "$compiler" "$product" "$libs" "$llvm/bin/llvm-ar" "$scratch" "$scratch/store.a" "$target" && ' +
                 'exec python3 "$parts" --llvm "$llvm" --archive "$runtime" --native-archive "$scratch/store.a" --output "$out" --role program', "sh",
                 ctx.attrs._retain, ctx.attrs.hirsel[DefaultInfo].default_outputs[0], ctx.attrs._product,
                 libraries, llvm, ctx.attrs._parts, ctx.attrs.runtime[DefaultInfo].default_outputs[0],
                 output.as_output(), APPLE_TARGETS["macos"]["triple"],
                 hidden = [ctx.attrs._hcfg, ctx.attrs._programs] + ctx.attrs._hcfg_lib + ctx.attrs._llvm_libraries[DefaultInfo].default_outputs),
        env = {"HIRSEL_MEMORY_LIMIT": PRODUCT_MEMORY_LIMIT, "HIRSEL_JOBS": "1", "HIRSEL_NO_RESIDENT": "1"},
        category = "store_retain_darwin_program",
    )
    return [DefaultInfo(default_output = output)]

_store_retain_darwin_program = rule(
    impl = _store_retain_darwin_program_impl,
    attrs = {
        "hirsel": attrs.dep(),
        "sources": attrs.list(attrs.source()),
        "runtime": attrs.dep(),
        "_hcfg": attrs.source(default = "root//tools/toolchain-dist:hcfg.py"),
        "_hcfg_lib": attrs.list(attrs.source(), default = _HCFG_LIB),
        "_product": attrs.source(default = "root//tools/toolchain-dist:product.hcfg"),
        "_programs": attrs.source(default = "root//tools/toolchain-dist:toolchain_programs.py"),
        "_retain": attrs.source(default = "root//tools/toolchain-dist:store_retain.py"),
        "_llvm": attrs.dep(default = "toolchains//:clang"),
        "_llvm_libraries": attrs.dep(default = "toolchains//:llvm-libraries"),
        "_parts": attrs.source(default = "//tools/buck2:runtime_parts.py"),
    },
)
