"""The pinned LLVM 23.1.5 tree (tools/buck2/bootstrap_llvm.py) as action inputs."""

load("@root//tools/buck2:platforms.bzl", "floor_exec")
load("@root//tools/toolchain-dist:product.bzl", "BUCK_HOST", "HOSTS")
load("@prelude//cxx:cxx_toolchain_types.bzl", "LinkerType")
load("@prelude//toolchains:cxx.bzl", "CxxToolsInfo")

def _llvm_target(triple, cxx_runtime, macho = False):
    host = HOSTS[triple]
    library = host["llvm_library"]
    directory, soname = library.rsplit("/", 1)
    return struct(
        tree = "llvm-files" if triple == BUCK_HOST else "llvm-files-" + triple,
        library = library,
        soname = soname,
        engine_dir = host.get("llvm_engine_dir", directory),
        arch = triple.split("-")[0],
        cxx_runtime = cxx_runtime,
        shared_suffix = ".dylib" if macho else ".so",
        macho = macho,
    )

# The tools in llvm-files run on the build host. The engine and the libraries it
# links run on the compiler's target, including when they are cross-built.
_LLVM_TARGETS = {
    "x86_64": _llvm_target("x86_64-unknown-linux-gnu", "-l:libstdc++.so.6"),
    "aarch64": _llvm_target("aarch64-unknown-linux-gnu", "-l:libstdc++.so.6"),
    "macos": _llvm_target("aarch64-apple-darwin", "-lc++", macho = True),
}

def llvm_for_target(value):
    return select({
        "prelude//os:macos": value(_LLVM_TARGETS["macos"]),
        "DEFAULT": select({
            "prelude//cpu:arm64": value(_LLVM_TARGETS["aarch64"]),
            "DEFAULT": value(_LLVM_TARGETS["x86_64"]),
        }),
    })

def llvm_cxx_runtime_flags():
    return llvm_for_target(lambda target: [target.cxx_runtime])

def llvm_engine_exec():
    return llvm_for_target(lambda target: [] if target.macho else floor_exec())

def llvm_identity_command(target, library):
    if target.macho:
        return ('"$(location toolchains//:llvm)/bin/llvm-objdump" --macho --private-headers ' +
                library + " | awk '$1 == \"uuid\" {gsub(/-/, \"\", $2); print tolower($2)}'")
    return "readelf -n " + library + " | awk '/Build ID:/ {print $3}'"

def _floor_cpp_headers(target):
    if target.macho:
        return []
    include = "tools/buck2/toolchains/" + target.tree + "/sysroot/usr/include"
    return [
        "-nostdinc++",
        "-isystem", include + "/c++/13",
        "-isystem", include + "/" + target.arch + "-linux-gnu/c++/13",
    ]

def _llvm_cpp_headers(target):
    if target.macho or target.arch == "aarch64":
        return []
    sysroot = "tools/buck2/toolchains/" + target.tree + "/sysroot"
    include = sysroot + "/usr/include"
    multiarch = include + "/x86_64-linux-gnu"
    return [
        "-nostdinc++",
        "--sysroot=" + sysroot,
        "-isystem", include + "/c++/13",
        "-isystem", multiarch + "/c++/13",
        "-isystem", include,
        "-isystem", multiarch,
    ]

def llvm_cxx_header_flags():
    return select({
        # LLVM includes <version>, which is absent from GCC 8's headers.
        # Keep the C and link paths pointed at the floor sysroot.
        "root//tools/buck2:dist_glibc_floor": llvm_for_target(_floor_cpp_headers),
        "DEFAULT": llvm_for_target(_llvm_cpp_headers),
    })

def _tree(ctx):
    tree = ctx.actions.copied_dir(ctx.label.name, ctx.attrs.srcs)
    return [DefaultInfo(default_output = tree)]

llvm_tree = rule(impl = _tree, attrs = {"srcs": attrs.dict(attrs.string(), attrs.source())})

def _source_files(ctx):
    return [DefaultInfo(default_outputs = ctx.attrs.srcs)]

# Source files as they are, at their repository paths in an action's inputs:
# a binary's `$ORIGIN`-relative RUNPATH reaches them (tools/buck2/defs.bzl).
source_files = rule(impl = _source_files, attrs = {"srcs": attrs.list(attrs.source())})

def _tools(ctx):
    # RUNPATH reaches the bundled libraries; the whole tree is a hidden input.
    # fixed-build-date pins SOURCE_DATE_EPOCH for each compile and link.
    llvm = ctx.attrs.tree[DefaultInfo].default_outputs[0]
    clang = cmd_args(ctx.attrs.fixed_build_date, llvm.project("bin/hirsel-clang"), hidden = llvm)
    clangxx = cmd_args(ctx.attrs.fixed_build_date, llvm.project("bin/hirsel-clang++"), hidden = llvm)
    if ctx.attrs.x86_cross_sysroot:
        flags = cmd_args(
            "--target=x86_64-unknown-linux-gnu",
            cmd_args("--sysroot=", ctx.attrs.x86_cross_sysroot, delimiter = ""),
        )
        clang = cmd_args(clang, flags)
        clangxx = cmd_args(clangxx, flags)
    if ctx.attrs.arm and not ctx.attrs.floor_sysroot:
        arm = ctx.attrs.arm[DefaultInfo].default_outputs[0]
        sysroot = ctx.attrs.arm_sysroot[DefaultInfo].default_outputs[0] if ctx.attrs.arm_sysroot else arm.project("aarch64-none-linux-gnu/libc")
        flags = cmd_args(
            "--target=aarch64-unknown-linux-gnu",
            cmd_args("--sysroot=", sysroot, delimiter = ""),
            cmd_args("--gcc-toolchain=", arm, delimiter = ""),
            hidden = arm,
        )
        clang = cmd_args(clang, flags)
        clangxx = cmd_args(clangxx, flags)
    if ctx.attrs.floor_sysroot:
        arch = ctx.attrs.floor_arch
        sysroot = ctx.attrs.floor_sysroot[DefaultInfo].default_outputs[0]
        multiarch = arch + "-linux-gnu"
        flags = cmd_args(
            "--target=" + arch + "-unknown-linux-gnu",
            cmd_args("--sysroot=", sysroot, delimiter = ""),
            cmd_args("--gcc-install-dir=", sysroot.project("usr/lib/gcc/" + multiarch + "/8"), delimiter = ""),
        )
        clang = cmd_args(clang, flags)
        clangxx = cmd_args(clangxx, flags)
    linker = clang
    if ctx.attrs.darwin_sysroot:
        sysroot = ctx.attrs.darwin_sysroot[DefaultInfo].default_outputs[0]
        flags = cmd_args("--target=" + ctx.attrs.darwin_target, "-isysroot", sysroot)
        clang = cmd_args(clang, flags)
        clangxx = cmd_args(clangxx, flags, cmd_args(sysroot.project("libc++.cfg"), format = "--config={}"))
        ld64 = ctx.actions.copy_file("ld64.lld", llvm.project("bin/ld.lld"))
        linker = cmd_args(clang, "-fuse-ld=lld", cmd_args(ld64, format = "--ld-path={}"))
    if ctx.attrs.floor_sysroot:
        linker = cmd_args(clang, cmd_args("--ld-path=", llvm.project("bin/ld.lld"), delimiter = ""))
        if ctx.attrs.arm:
            # GCC 8 predates the ARM outlined atomic routines. Rust puts C
            # dependencies in a final response file, before this static archive.
            arm = ctx.attrs.arm[DefaultInfo].default_outputs[0]
            atomics = arm.project("lib/gcc/aarch64-none-linux-gnu/14.3.1/libgcc.a")
            linker = cmd_args(
                "sh", "-c", 'atomics="$1"; shift; exec "$@" "$atomics"', "arm-floor-link",
                atomics, linker, "-Wl,--fix-cortex-a53-843419",
            )
    if ctx.attrs.arm_sysroot:
        # The cross GCC's libgcc_s requires newer glibc than the distribution.
        # Rust passes C archives in a final response file. BFD must see libgcc
        # after them to extract ARM outlined atomic helpers missing in floor libgcc_s.
        linker = cmd_args(
            "sh", "-c", 'exec "$@" -lgcc', "arm-dist-link",
            clang, cmd_args("-L", sysroot.project("lib/aarch64-linux-gnu"), delimiter = ""),
        )
    return [
        DefaultInfo(),
        CxxToolsInfo(
            compiler = clang,
            compiler_type = "clang",
            cxx_compiler = clangxx,
            asm_compiler = clang,
            asm_compiler_type = "clang",
            rc_compiler = None,
            cvtres_compiler = None,
            archiver = cmd_args(llvm.project("bin/hirsel-llvm-ar"), hidden = llvm),
            archiver_type = "gnu",
            # The C driver: Rust links need no libstdc++, which a minimal
            # worker image does not carry for linking.
            linker = linker,
            linker_type = LinkerType("darwin" if ctx.attrs.darwin_sysroot else "gnu"),
        ),
    ]

llvm_cxx_tools = rule(impl = _tools, attrs = {
    "tree": attrs.exec_dep(),
    "x86_cross_sysroot": attrs.option(attrs.source(allow_directory = True), default = None),
    "arm": attrs.option(attrs.exec_dep(), default = None),
    "darwin_target": attrs.option(attrs.string(), default = None),
    "darwin_sysroot": attrs.option(attrs.exec_dep(), default = None),
    "fixed_build_date": attrs.source(),
    "arm_sysroot": attrs.option(attrs.exec_dep(), default = None),
    "floor_arch": attrs.option(attrs.string(), default = None),
    "floor_sysroot": attrs.option(attrs.exec_dep(), default = None),
})
