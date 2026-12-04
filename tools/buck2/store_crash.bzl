"""Compile each Store crash entry once and share its executable and uncut trace."""

load(":rust_rules.bzl", "SCRATCH_SH", "request", "test_platform")
load(":platforms.bzl", "test_memory_limit")

def _action(ctx, category, output, args, data = [], env = {}):
    cpus, memory, _ = ctx.attrs.request
    limit = test_memory_limit(None, int(memory))
    llvm = ctx.attrs.llvm[DefaultInfo].default_outputs[0]
    ctx.actions.run(
        cmd_args(
            "/bin/sh", "-ec",
            SCRATCH_SH + 'ulimit -S -d "$1"; shift; export PATH="$LLVM_SYS_231_PREFIX/bin:/usr/bin:/bin" ' +
            'LD_LIBRARY_PATH="$LLVM_SYS_231_PREFIX/lib"; exec /usr/bin/python3 "$@"',
            "store_crash_artifact", str(limit), ctx.attrs.script,
            "--backend", ctx.attrs.backend, "--bridge", ctx.attrs.bridge, "--output", output.as_output(), args,
            hidden = data + [llvm, ctx.attrs.bridge] + ctx.attrs.llvm_libraries[DefaultInfo].default_outputs,
        ),
        env = env | {"HIRSEL_JOBS": cpus, "HIRSEL_MEMORY_LIMIT": "{}K".format(limit),
                     "LLVM_SYS_231_PREFIX": cmd_args(llvm)},
        category = category,
    )

def _impl(ctx):
    executable = ctx.actions.declare_output("store-crash")
    _action(ctx, "store_crash_build", executable, [
        "build", "--compiler", ctx.attrs.compiler, "--runtime", ctx.attrs.runtime,
        "--entry", ctx.attrs.entry, "--corpus", ctx.attrs.corpus, "--limit", str(ctx.attrs.limit),
    ], ctx.attrs.data, {"HIRSEL_CONFIG_EXPORTER": cmd_args(ctx.attrs.exporter)})
    subtargets = {}
    if ctx.attrs.trace_scenarios:
        trace = ctx.actions.declare_output("uncut.json")
        _action(ctx, "store_crash_trace", trace, ["trace", executable, ctx.attrs.trace_scenarios],
                [ctx.attrs.crash_tests, ctx.attrs.case_progress])
        subtargets["trace"] = [DefaultInfo(default_output = trace)]
    return [DefaultInfo(default_output = executable, sub_targets = subtargets)]

_store_crash = rule(impl = _impl, attrs = {
    "backend": attrs.string(),
    "bridge": attrs.source(),
    "case_progress": attrs.source(),
    "compiler": attrs.source(),
    "corpus": attrs.string(),
    "crash_tests": attrs.source(),
    "data": attrs.list(attrs.source()),
    "entry": attrs.string(),
    "exporter": attrs.source(),
    "limit": attrs.int(),
    "llvm": attrs.dep(),
    "llvm_libraries": attrs.dep(),
    "request": attrs.list(attrs.string()),
    "runtime": attrs.source(),
    "script": attrs.source(),
    "trace_scenarios": attrs.list(attrs.string()),
})

def hirsel_store_crash(name, backend, entry, limit, data, corpus = "disk", trace_scenarios = []):
    crash_tests = "core/tools/store_crash_tests.py"
    case_progress = "core/tools/case_progress.py"
    _store_crash(
        name = name,
        backend = backend,
        corpus = corpus,
        entry = entry,
        limit = limit,
        trace_scenarios = trace_scenarios,
        data = data + native.glob(["core/vendor/**", "core/std/**", "core/core/**", "crates/hirsel-core-rt/include/**"]) + [
            "core/tools/store_crash.c", crash_tests, case_progress,
            "core/tools/store_tests.py", "core/tools/std_native.py", "core/tools/contract_exec.py",
            "core/tools/std_contracts.py", "tools/loopback_peer.py", "//tools/lib:hcfg.py", "//tools/lib:__init__.py",
            "//tools/toolchain-dist:hcfg.py",
        ],
        case_progress = case_progress,
        crash_tests = crash_tests,
        script = "core/tools/store_crash_artifact.py",
        compiler = "//:hirsel-cli-bin-hirsel",
        runtime = "//:core-scripted-runtime-pic",
        bridge = "//:core-store-crash-provider[shared]",
        exporter = "//:hirsel-config-export-bin-hirsel-config-export",
        llvm = "//tools/buck2/native-toolchain:llvm",
        llvm_libraries = "toolchains//:llvm-libraries",
        request = request(name),
        exec_compatible_with = test_platform(name),
    )
