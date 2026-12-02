"""iOS SDK gate package and symbol fixture rules."""

load("@toolchains//:apple.bzl", "APPLE_TARGETS")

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
