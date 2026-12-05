"""Script harness test rules with hermetic inputs."""

load(":platforms.bzl", "budget_constraint")
load(":rust_rules.bzl", "BIN_EXE_DIR", "TESTS_ON_HOST", "native_tool_inputs", _request = "request", _rust_test = "rust_test", _test_platform = "test_platform")

def _script_binary_impl(ctx):
    return [DefaultInfo(default_output = ctx.attrs.script), RunInfo(args = cmd_args(ctx.attrs.script))]

_script_binary = rule(impl = _script_binary_impl, attrs = {"script": attrs.source()})

_TOOLS_LIB = ["//tools/lib:__init__.py", "//tools/lib:atomic.py", "//tools/lib:hashutil.py", "//tools/lib:hcfg.py"]
HCFG_LIB = ["root//tools/lib:__init__.py", "root//tools/lib:hcfg.py"]

def hirsel_script_test(name, script, data, args = [], bin_exes = {}, front_observer_bin_exes = {}, production = False, files_env = {}, host = False, native_tools = False, extra_env = {}, needs_llvm = True, labels = []):
    """A script harness with the same hermetic inputs as native Rust tests. `files_env` names
    further input files as env vars; `host` runs on the invoking host, never the pool."""
    data = data + [path for path in _TOOLS_LIB if path not in data]
    # Every script that gives a run a private store key pairs it with a private cache.
    if "core/tools/scratch_xdg.py" not in data:
        data = data + ["core/tools/scratch_xdg.py"]
    if script.startswith("tools/tests/"):
        data = data + [path for path in native.glob(["tools/tests/_support/*.py"]) if path not in data]
    if any([path in data for path in ["core/tools/store_tests.py", "core/tools/m1.py", "core/tools/law_board.py", "core/tools/sim_campaign.py"]]) or name in ("test-fmt", "test-check-boundaries", "test-check-target", "test-vopr-failure-groups"):
        if "//tools/toolchain-dist:hcfg.py" not in data:
            data = data + ["//tools/toolchain-dist:hcfg.py"]
        # store_tests reads the packages core/programs pins from the vendored store.
        data = data + [path for path in native.glob(["core/vendor/**"]) if path not in data]
        files_env = dict(files_env, HIRSEL_CONFIG_EXPORTER = "//:hirsel-config-export-bin-hirsel-config-export")
    if "core/std/hirsel.hcfg" in data or "core/tools/contract_exec.py" in data or "core/tools/m1.py" in data:
        if "core/std/hirsel.hcfg" not in data:
            data = data + ["core/std/hirsel.hcfg"]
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
        labels = ["gate"] + labels,
        exec_compatible_with = [budget_constraint("host")] if host else _test_platform(name),
        pool = not (TESTS_ON_HOST or host),
        request = _request(name),
        visibility = ["PUBLIC"],
    )
