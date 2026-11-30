"""The pinned LLVM 23.1.5 tree (tools/buck2/bootstrap_llvm.py) as action inputs."""

load("@root//tools/toolchain-dist:product.bzl", "BUCK_HOST", "HOSTS")
load("@prelude//cxx:cxx_toolchain_types.bzl", "LinkerType")
load("@prelude//toolchains:cxx.bzl", "CxxToolsInfo")

# Kiln executes the tools in llvm-files. A cross-built compiler loads the
# libraries for its own architecture, including when run from a copied tree.
def linux_llvm_for_target(value):
    configs = {"aarch64": "prelude//cpu:arm64", "x86_64": "DEFAULT"}
    return select({
        configs[target.split("-")[0]]: value(
            "llvm-files" if target == BUCK_HOST else "llvm-files-" + target,
            host,
        )
        for target, host in HOSTS.items()
        if host["platform"].startswith("Linux-")
    })

# The ARM C++ driver already receives its selected GNU toolchain and sysroot
# in _tools. Adding the bootstrap's native include paths would override both.
def llvm_cxx_header_flags():
    tree = "llvm-files" if BUCK_HOST == "x86_64-unknown-linux-gnu" else "llvm-files-x86_64-unknown-linux-gnu"
    sysroot = "tools/buck2/toolchains/" + tree + "/sysroot"
    include = sysroot + "/usr/include"
    multiarch = include + "/x86_64-linux-gnu"
    return select({
        "prelude//cpu:arm64": [],
        "DEFAULT": [
            "-nostdinc++",
            "--sysroot=" + sysroot,
            "-isystem", include + "/c++/13",
            "-isystem", multiarch + "/c++/13",
            "-isystem", include,
            "-isystem", multiarch,
        ],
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
    if ctx.attrs.arm:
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
    if ctx.attrs.darwin_target:
        # No SDK: -nostdlibinc keeps the build host's headers out, and the one
        # Apple header the runtime's C needs is darwin_include's.
        flags = cmd_args(
            "--target=" + ctx.attrs.darwin_target,
            "-nostdlibinc",
            cmd_args("-isystem", ctx.attrs.darwin_include),
        )
        clang = cmd_args(clang, flags)
        clangxx = cmd_args(clangxx, flags)
    linker = clang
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
            linker_type = LinkerType("gnu"),
        ),
    ]

llvm_cxx_tools = rule(impl = _tools, attrs = {
    "tree": attrs.exec_dep(),
    "x86_cross_sysroot": attrs.option(attrs.source(allow_directory = True), default = None),
    "arm": attrs.option(attrs.exec_dep(), default = None),
    "darwin_target": attrs.option(attrs.string(), default = None),
    "darwin_include": attrs.option(attrs.source(allow_directory = True), default = None),
    "fixed_build_date": attrs.source(),
    "arm_sysroot": attrs.option(attrs.exec_dep(), default = None),
})
