"""Native driver, archive, and LLVM test macros."""

load(":platforms.bzl", "budget_constraint")
load(":test_requirements.bzl", "NATIVE_EXEC_TEST_CASES", "OPENAT2_TEST_CASES", "host_case_target")
load(":rust_rules.bzl", "TESTS_ON_HOST", "native_tool_inputs", _request = "request", _rust_test = "rust_test", _suite = "suite", _test_platform = "test_platform")

def hirsel_core_driver_native_test(name, data, case_filter = "native::tests::", delegated_cgroup = [], harness = None, cwd = None, owner = "hirsel-core-driver", included = [], files_env = None, exclude = [], included_pool = []):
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
    if delegated_cgroup:
        files_env = {}
    if owner == "hirsel-cli":
        files_env["HIRSEL_TEST_SUPERVISOR"] = "//:toolchain-helpers[supervisor]"
    cases = OPENAT2_TEST_CASES.get(name, [])
    common = dict(
        harness = "//:" + harness + "-harness",
        data = data,
        files_env = files_env,
        cwd = cwd,
        llvm = "root//tools/buck2/native-toolchain:llvm",
        llvm_libraries = "toolchains//:llvm-libraries",
        request = _request(harness),
        visibility = ["PUBLIC"],
    )
    if delegated_cgroup:
        _rust_test(
            name = name,
            args = delegated_cgroup + ["--ignored", "--exact"],
            labels = ["local-execution", "requires-cgroup"],
            exec_compatible_with = [budget_constraint("host")],
            pool = False,
            test_binary = name,
            **common
        )
        return
    # The shape of hirsel_test's host-routed suites, so tools/test-filter and
    # tools/consumers find this suite's shards and inventory by name.
    skips = [arg for case in cases + exclude for arg in ["--skip", case]]
    _rust_test(
        name = name + "-shard-1",
        args = [case_filter, "--ignored"] + skips,
        extra_env = {"HIRSEL_TEST_SUITE_ARG_COUNT": str(2 + len(skips))},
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
    for case in cases:
        target = host_case_target(name, "openat2", case)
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

def hirsel_driver_archive_test(name, data, selection, harness, cwd, ios = False, installed_case = None, driver_companion = None, extra_env = {}, x86_64_floor = False, linux_embed = False):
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
    if x86_64_floor:
        files_env["HIRSEL_X86_64_FLOOR_SYSROOT"] = "//tools/buck2/native-toolchain:dist-sysroot-amd64"
    if linux_embed:
        files_env["HIRSEL_CORE_RT_ARCHIVE"] = "//:hirsel-core-rt-embed-archives-linux[x86_64]"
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
