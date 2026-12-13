"""Offline Cargo metadata checks using the released Apple standard libraries."""

load("@prelude//:artifacts.bzl", "ArtifactGroupInfo")
load("//tools/buck2:platforms.bzl", "special_budget")

def _registry(ctx):
    out = ctx.actions.declare_output("vendor", dir = True)
    command = cmd_args("/usr/bin/python3", ctx.attrs._script, "vendor", out.as_output())
    # Check the patched crate sources the Buck build compiles (third_party.bzl).
    patched = {source.basename: source for source in ctx.attrs._patched}
    archives = {archive.basename: archive for archive in ctx.attrs.crates}
    for name in patched:
        if name not in archives:
            fail("Apple checks have no vendored crate to patch with " + name)
    for archive, checksum in ctx.attrs.crates.items():
        command.add(checksum, patched.get(archive.basename, archive))
    ctx.actions.run(command, category = "apple_check_registry")
    return [DefaultInfo(default_output = out)]

cargo_registry = rule(impl = _registry, attrs = {
    "crates": attrs.dict(attrs.source(allow_directory = True), attrs.string()),
    "_patched": attrs.list(attrs.source(allow_directory = True), default = ["root//third-party:wasmtime-checkpoints"]),
    "_script": attrs.source(default = "root//tools/buck2:apple_action.py"),
})

def _check(ctx):
    stamp = ctx.actions.declare_output("checked")
    clang = ctx.attrs._clang[DefaultInfo].default_outputs[0]
    sysroot = ctx.attrs.sysroot[DefaultInfo].default_outputs[0]
    command = cmd_args(
        "/usr/bin/python3", ctx.attrs._script, "check", stamp.as_output(),
        ctx.attrs._cargo, sysroot, clang, ctx.attrs._registry, ctx.attrs.triple,
        ctx.attrs.check_args,
        hidden = ctx.attrs.srcs + [f for dep in ctx.attrs.filegroups for f in dep[ArtifactGroupInfo].artifacts],
    )
    ctx.actions.run(command, category = "apple_metadata_check", identifier = ctx.attrs.triple)
    return [DefaultInfo(default_output = stamp)]

apple_metadata_check = rule(impl = _check, attrs = {
    "triple": attrs.string(),
    "check_args": attrs.list(attrs.string()),
    "srcs": attrs.list(attrs.source()),
    "filegroups": attrs.list(attrs.dep(providers = [ArtifactGroupInfo])),
    "sysroot": attrs.exec_dep(),
    "_cargo": attrs.source(default = "root//tools/buck2:cargo-check-tool[bin/cargo]"),
    "_clang": attrs.exec_dep(default = "toolchains//:clang"),
    "_registry": attrs.source(default = "root//third-party:apple-check-registry", allow_directory = True),
    "_script": attrs.source(default = "root//tools/buck2:apple_action.py"),
})

def apple_metadata_checks(targets):
    sources = native.glob([
        "crates/**",
        "core/core/**",
        "core/front/**",
        "core/programs/**",
        "core/std/**",
        "core/vendor/**",
        "core/tests/decoder-corpus/**",
        "docs/spec/**",
        "docs/*.md",
        "crates/hirsel-sdk/client/package.json",
        "crates/hirsel-sdk/client/http-subscribe.js",
        "crates/hirsel-sdk/client/http-subscribe.d.ts",
        "crates/hirsel-sdk/client/dist/**",
        "crates/hirsel-sdk/client/protocol/**",
        "tools/native-toolchain/system-libraries.json",
        "tools/native-toolchain/darwin/*.symbols",
        "tools/native-toolchain/ios/libSystem.symbols",
        "tools/native-toolchain/linux/*.symbols",
        ".cargo/config*",
    ]) + [
        "Cargo.lock",
        "Cargo.toml",
        "rust-toolchain.toml",
        "crates/hirsel-pkg-registry/src/public_registry.json",
        "tools/native-toolchain/llvm-23.lock",
        "tools/native-toolchain/native.lock.json",
        "tools/native-toolchain/wasm32/rt/compute-rt.json",
        "//tools/decoder-fuzz:host_target.rs",
        "//tools/buck2/native-toolchain:private_fma.py",
        "//tools/toolchain-dist:product.hcfg",
        "//tools/toolchain-dist:release-trust/root.pub",
        "//tools/toolchain-dist:release-trust/keys.json",
    ]
    checks = []
    for triple, args in targets.items():
        name = "apple-check-" + triple
        apple_metadata_check(
            name = name,
            triple = triple,
            check_args = args,
            srcs = sources,
            filegroups = [
                "//crates/hirsel-llvm/bridge:compiler-source",
                "//crates/hirsel-llvm-lazy/bridge:compiler-source",
            ],
            sysroot = "toolchains//:" + name,
            exec_compatible_with = [special_budget("apple_metadata_check")],
        )
        checks.append(":" + name)
    native.filegroup(name = "apple-check", srcs = {name: name for name in checks})
