#!/usr/bin/env python3
"""Build and run native Mac CI tests and stage their cross-built inputs."""

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from contextlib import suppress
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tempfile

RUNTIME_TESTS = ("--lib", (
    "host::tls::tests::platform::system_trust_laws",
    "provider_tests::exec_group_identity_and_early_exit_schedules",
    "provider_tests::exec_release_and_signal_under_transport_backpressure",
    "provider_tests::exec_helper_releases_groups_on_caller_death",
    "provider_tests::exec_provider_tests::exec_provider_runs_in_place_and_uses_directional_pipes",
    "provider_tests::paths_cannot_escape_grants_and_tree_drop_never_follows_links",
    "host::entry::startup_host_tests::sealed_grant_enters_only_with_its_pipe_right",
))
FAST_SUITES = {
    "hirsel-cli": ("--lib", (
        "launcher::supervision_laws::old_readiness_batch_cannot_fire_a_replacement_watch",
        "launcher::supervision_laws::slow_exec_does_not_block_unrelated_start",
    )),
    "hirsel-core-rt": RUNTIME_TESTS,
}
SUITES = {
    "hirsel-guard": ("--lib", (
        "tests::an_eight_mib_limit_cannot_allow_a_nine_mib_allocation",
    )),
    "hirsel-rt-reactor": ("--lib", (
        "reactor::socket_send::tests::socket_send_buffer_law",
    )),
    "hirsel-core-rt": RUNTIME_TESTS,
    "hirsel-native-link": ("--lib", (
        "incremental_link::tests::a_patched_link_is_the_lld_link_of_the_edited_objects",
        "incremental_link::tests::an_edited_static_patches_beside_another_members_static_of_its_index",
        "incremental_link::tests::a_function_body_edit_patches_the_weak_definition_lld_kept",
        "incremental_link::tests::an_edited_weak_copy_lld_did_not_keep_falls_back",
        "native_debug::side::tests::indexed_scalar_positions_match_the_source_map",
        "native_debug::side::tests::link_rebinds_rows_and_inline_calls_without_changing_native_code",
        "module_link::tests::a_link_resolves_each_reference_kind_to_its_laid_out_target",
        "module_link::tests::a_link_resolves_the_aarch64_reference_forms",
        "module_link::tests::a_link_refuses_what_a_module_cannot_hold",
        "module_link::tests::local_data_aarch64_relocations_keep_the_symbol_offset",
        "module_link::tests::local_data_pc32_uses_instruction_end_and_checks_target",
        "module_link::tests::pc32_text_accepts_both_signed_limits_and_refuses_overflow",
    )),
    "hirsel-llvm": ("--lib", (
        "core::target_tests::linux_c_results_execute_with_mixed_fields_padding_and_hfas",
        "core::target_tests::checked_arithmetic_preserves_status_context_and_cause_copies",
        "core::target_tests::wasm32_object_requires_exactly_the_compute_features",
        "core::tests::cancelled_child_inside_isolate_passes_through_and_refunds_cell",
        "core::tests::c_results_and_indirect_calls_match_evaluator",
    )),
    "hirsel-cranelift": ("--test=core_native", (
        "slots_loops_calls_and_c_struct_returns_match_evaluator",
    )),
}

ROOT = Path(__file__).resolve().parents[2]
DRIVER = "hirsel-core-driver"
DRIVER_DIR = ROOT / "crates" / DRIVER
CLI_DIR = ROOT / "crates/hirsel-cli"
ARGS_DIR = ROOT / "crates/hirsel-cli-args"
RUNNER_DIR = ROOT / "crates/hirsel-test-runner"
DRIVER_WORKERS = 2
# A recovery law can build four distinct requests. Each can take 158 seconds
# on the Mac runner even with all checked bodies and native objects cached.
MULTI_BUILD_DEV_CASES = {
    f"native::tests::dev_laws::{case}"
    for case in (
        "package_dev_s1_persistence_and_fencing",
        "package_dev_s1_recovers_after_store_install",
        "package_dev_s1_recovers_before_state_publication_and_after_refused_edits",
        "package_dev_s1_recovers_before_store_install",
        "package_dev_s1_store_ownership",
        "package_dev_releases_held_runs",
    )
}
FAULT_RESOLVER_CASE = "native::tests::cli_replays_resolution_without_resolver"
FAULT_DEV_CASES = {
    case for case in MULTI_BUILD_DEV_CASES
    if "recovers_" in case or case.endswith("::package_dev_releases_held_runs")
}
# The place_starter laws copy the installation place_test_install makes once
# per shard, so these budgets hold each law's own exercise only.
PLACE_STARTER = "native::tests::dev_laws::place_starter::"
PLACE_CASE_SETUP_SECONDS = {
    PLACE_STARTER + "generated_place_serves_authenticated_rows": 660,
    PLACE_STARTER + "workspace_serves_edits_and_restarts": 60,
    PLACE_STARTER + "nested_exec_dies_with_its_caller": 60,
}
COMMAND = "hirsel-driver-tests"
COMMAND_DIR = ROOT / "crates" / COMMAND
LINUX_ONLY = "launcher::laws::cgroup_lifecycle"
COMPILER_IDENTITY_LAW = "a_link_id_is_not_the_compiler"
LINK_KIT = "root//tools/buck2/native-toolchain:kit"
DRIVER_RUNTIMES = {
    "HIRSEL_CORE_RT_ARCHIVE": "hirsel-core-rt-archives",
    "HIRSEL_CORE_RT_SCRIPTED_ARCHIVE": "core-scripted-runtime-archives",
    "HIRSEL_CORE_RT_RECORD_ARCHIVE": "hirsel-core-rt-record-archives",
    "HIRSEL_CORE_RT_OBSERVED_ARCHIVE": "hirsel-core-rt-observed-archives",
    "HIRSEL_CORE_RT_OBSERVED_RECORD_ARCHIVE": "hirsel-core-rt-observed-record-archives",
    "HIRSEL_CORE_RT_PROF_ARCHIVE": "hirsel-core-rt-prof-archives",
    "HIRSEL_CORE_RT_PROF_RECORD_ARCHIVE": "hirsel-core-rt-prof-record-archives",
}


def cargo_executable(command, env, *, test):
    with subprocess.Popen([*command, "--message-format=json"], stdout=subprocess.PIPE,
                          text=True, env=env) as cargo:
        candidates = []
        for line in cargo.stdout:
            event = json.loads(line)
            match event["reason"]:
                case "compiler-message":
                    print(event["message"]["rendered"] or "", end="", flush=True)
                case "compiler-artifact":
                    if event["profile"]["test"] == test and event["executable"]:
                        candidates.append(event["executable"])
        if cargo.wait():
            raise SystemExit(cargo.returncode)
        if len(candidates) != 1:
            raise SystemExit(f"{command}: expected one executable, saw {candidates}")
        return candidates[0]


def build(destination, suites=SUITES):
    harnesses = {}
    for package, (selection, _) in suites.items():
        command = ["cargo", "test", "--locked", "--no-run", "-p", package, selection]
        env = os.environ.copy()
        if package == "hirsel-core-rt":
            command.append("--target=aarch64-apple-darwin")
            env["RUSTC_BOOTSTRAP"] = "1"
            env["RUSTFLAGS"] = f"{env.get('RUSTFLAGS', '')} -Zsanitizer=address"
        harnesses[package] = cargo_executable(command, env, test=True)
    destination.write_text(json.dumps(harnesses) + "\n")


def one_pass(output):
    summary = re.findall(r"^test result: ((?:ok|FAILED)\. .*)$", output, re.MULTILINE)
    return len(summary) == 1 and re.fullmatch(
        r"ok\. 1 passed; 0 failed; 0 ignored; 0 measured; \d+ filtered out;.*", summary[0]) is not None


def run(source, suites=SUITES):
    binaries = json.loads(source.read_text())
    failures = []
    for package, (_, cases) in suites.items():
        for case in cases:
            print(f"{package}: {case}", flush=True)
            try:
                result = subprocess.run([binaries[package], "--exact", case, "--nocapture"],
                                        stdout=subprocess.PIPE, text=True, timeout=300)
                print(result.stdout, end="", flush=True)
                if result.returncode == 0 and one_pass(result.stdout):
                    continue
            except (OSError, subprocess.SubprocessError) as error:
                print(error, flush=True)
            failures.append(case.rsplit("::", 1)[-1])
    with open(os.environ["GITHUB_OUTPUT"], "a") as output:
        print(f"failures={json.dumps(failures)}", file=output)
    return bool(failures)


def export_driver_inputs(destination, part, release_runtimes=None):
    """Export one part of the driver inputs; the two parts' directories merge into one."""
    archives = {}
    if part == "packages":
        built = buck_outputs("root//:place-starter-packages")
        destination.mkdir(parents=True)
        shutil.copytree(ROOT / built["root//:place-starter-packages"], destination / "place-packages")
        return
    targets = {name: f"root//:{name}[aarch64-apple-darwin]" for name in DRIVER_RUNTIMES.values()}
    if release_runtimes is not None:
        sys.path.insert(0, str(ROOT / "tools/toolchain-dist"))
        from product import load, runtime_slots

        macos = "aarch64-apple-darwin"
        archives = {
            slot: f"root//:hirsel-core-rt{config['buck_suffix']}-archives[{macos}]"
            for slot, config in runtime_slots(load(), macos).items()
        }
    built = buck_outputs(LINK_KIT, *dict.fromkeys([*targets.values(), *archives.values()]))
    destination.mkdir(parents=True)
    shutil.copytree(ROOT / built[LINK_KIT], destination / "kit")
    for name, target in targets.items():
        shutil.copyfile(ROOT / built[target], destination / f"{name}.a")
    if release_runtimes is not None:
        release_runtimes.mkdir()
        for slot, target in archives.items():
            shutil.copyfile(ROOT / built[target], release_runtimes / f"{slot}.a")


def buck_outputs(*targets):
    return json.loads(subprocess.check_output(
        [ROOT / ".buck2/bin/buck2", "build", "-j4", "--show-json-output", *targets], cwd=ROOT, text=True,
    ))


def build_driver(destination, inputs):
    options = ["--locked", "--profile", "checked", "-p", DRIVER]
    env = os.environ.copy()
    fault_env = dict(env, RUSTFLAGS=f"{env.get('RUSTFLAGS', '')} --cfg hirsel_fault_laws")
    harness = cargo_executable(["cargo", "test", *options, "--lib", "--no-run"], env, test=True)
    cli = ["--locked", "--profile", "checked", "-p", "hirsel-cli"]
    cli_harness = cargo_executable(["cargo", "test", *cli, "--lib", "--no-run"], env, test=True)
    package = cargo_executable(
        ["cargo", "test", "--locked", "--profile", "checked", "-p", "hirsel-cli-package", "--lib", "--no-run"],
        fault_env, test=True,
    )
    launcher = cargo_executable(
        ["cargo", "test", "--locked", "--profile", "checked", "-p", "hirsel-cli-launcher", "--lib", "--no-run"],
        env, test=True,
    )
    operator = cargo_executable(
        ["cargo", "test", "--locked", "--profile", "checked", "-p", "hirsel-cli-operator", "--lib", "--no-run"],
        env, test=True,
    )
    runner = cargo_executable(
        ["cargo", "test", "--locked", "--profile", "checked", "-p", "hirsel-test-runner", "--lib", "--no-run"],
        env, test=True,
    )
    grammar = cargo_executable(
        ["cargo", "test", "--locked", "--profile", "checked", "-p", "hirsel-cli-args", "--lib", "--no-run"],
        env, test=True,
    )
    cli_bin = ["--locked", "--profile", "checked", "-p", "hirsel-cli-bin"]
    identity = cargo_executable(
        ["cargo", "test", *cli_bin, "--test", "compiler_identity", "--no-run"], env, test=True,
    )
    integrations = {
        suite: cargo_executable(
            ["cargo", "test", "--locked", "--profile", "checked", "-p", package,
             "--test", suite, "--no-run"], env, test=True,
        )
        for package, suites in ((COMMAND, ("command", "record", "native")),
                                ("hirsel-check-tests", ("check", "link")))
        for suite in suites
    }
    compiler = cargo_executable(["cargo", "build", *cli_bin, "--bin", "hirsel"], env, test=False)
    pack_host = cargo_executable(["cargo", "build", *cli_bin, "--bin", "hirsel-pack-host"], env, test=False)
    subprocess.run(
        ["cargo", "rustc", "--locked", "--profile", "checked", "-p", "hirsel-core-rt", "--lib",
         "--features", "testing,memcheck,charge-observation,record", "--crate-type", "staticlib"],
        check=True, env=env,
    )
    subprocess.run(["cargo", "build", "--locked", "--profile", "checked",
                    "-p", "hirsel-store-retain"], check=True, env=env)
    checked = Path(compiler).parent
    destination.mkdir(parents=True)
    files = {
        "harness": harness, "cli": cli_harness, "launcher": launcher, "operator": operator, "package": package, "grammar": grammar, "runner": runner, **integrations, "compiler_identity": identity, "compiler": compiler,
        "scripted_record": checked / "libhirsel_core_rt.a", "pack_host": pack_host,
    }
    for name, path in files.items():
        shutil.copy2(path, destination / name)
    # The cross-built kit's linker is a Linux executable.
    llvm = Path(env["LLVM_SYS_231_PREFIX"])
    kit = inputs / "kit"
    linker = kit / "ld.lld"
    linker.unlink()
    linker.symlink_to(llvm / "bin/ld.lld")
    subprocess.run(
        ["python3", ROOT / "tools/toolchain-dist/store_retain.py", "link",
         compiler, ROOT / "tools/toolchain-dist/product.hcfg", ROOT / "core",
         checked / "libhirsel_store_retain.a", kit, llvm / "bin/llvm-ar",
         checked / "store-retain-work", destination / "store-retain"],
        check=True, env=dict(env, HIRSEL_JOBS="1"),
    )
    with tempfile.TemporaryDirectory(prefix="hirsel-ci-platform-host-") as scratch:
        work = Path(scratch)
        install = work / "install"
        runtime = inputs / f"{DRIVER_RUNTIMES['HIRSEL_CORE_RT_ARCHIVE']}.a"
        helper_env = dict(env, HIRSEL_JOBS="1", HIRSEL_CORE_RT_ARCHIVE=str(runtime),
                          HIRSEL_LINK_KIT=str(kit))
        place_test_install(compiler, inputs, install, helper_env, pack_host)
        for name, folder in (("platform_main", "platform-host"), ("supervisor", "supervisor"),
                             ("store_desk", "store_desk"), ("local_bucket", "local_bucket"),
                             ("fleet_control", "fleet_control"), ("fleet_janitor", "fleet_janitor")):
            subprocess.run(
                ["python3", ROOT / "tools/toolchain-dist/toolchain_programs.py", "helper",
                 ROOT / "tools/toolchain-dist/product.hcfg", install,
                 ROOT / "core/programs/platform", work / folder, name, destination / folder],
                check=True, env=helper_env,
            )

    fault_cli = cargo_executable(["cargo", "test", *cli, "--lib", "--no-run"], fault_env, test=True)
    fault_resolver = cargo_executable(
        ["cargo", "test", "--locked", "--profile", "checked", "-p", COMMAND,
         "--test", "native_laws", "--no-run"], fault_env, test=True,
    )
    fault_compiler = cargo_executable(["cargo", "build", *cli_bin, "--bin", "hirsel"], fault_env, test=False)
    subprocess.run(
        ["cargo", "rustc", "--locked", "--profile", "checked", "-p", "hirsel-core-rt", "--lib",
         "--features", "standalone", "--crate-type", "staticlib"], check=True, env=fault_env,
    )
    for name, file in (("fault-cli", fault_cli), ("fault-compiler", fault_compiler),
                       ("fault-resolver", fault_resolver),
                       ("fault-runtime.a", Path(fault_compiler).parent / "libhirsel_core_rt.a")):
        shutil.copy2(file, destination / name)


def seed_dev_cache(compiler, cache, env, *, dedicated=False):
    testdata = ROOT / "crates/hirsel-cli/src/testdata"
    with tempfile.TemporaryDirectory(prefix="hirsel-ci-dev-") as directory:
        work = Path(directory)
        subprocess.run(["/bin/sh", testdata / "dev_fixture.sh", ROOT / "core", testdata, work],
                       check=True)
        dev = work / "runner/.hirsel-dev"
        (dev / "stores/1/app").mkdir(parents=True)
        source = (testdata / "dev_place.hirsel").read_text()
        net = "Net=Listen 127.0.0.1/32 0-65535"
        if dedicated:
            net += ";UdpBind 127.0.0.1/32 32000-32000"
        for release, backend in [(i, "cranelift") for i in range(4)] + [(4, "cranelift") if dedicated else (2, "llvm")]:
            (work / "runner/dev_place.hirsel").write_text(source.replace(
                "DEV_FIXTURE_RELEASE: u64 = 0u64", f"DEV_FIXTURE_RELEASE: u64 = {release}u64",
            ))
            subprocess.run(
                [compiler, "build", work / "runner", "--store", dev / "compiler",
                 "--dir", dev / "stores/1/app", "--backend", backend, "--source-core", "--source-std",
                 "--runtime", env["HIRSEL_CORE_RT_ARCHIVE"], "--libraries", work / "libraries",
                 "--set", "build.root_limit=1610612736", "--set", "place.n_place=8388608",
                 "--grant", "Clock", "--grant", "Random", "--grant", "Telemetry",
                 "--grant", "Tasks", "--grant", "Process", "--grant", "Stderr",
                 "--grant", net, "--output", work / "place"],
                check=True, cwd=work, env=dict(env, XDG_CACHE_HOME=str(cache),
                                               XDG_STATE_HOME=str(Path(cache) / "state")),
            )
        shutil.move(dev / "compiler", Path(cache) / "compiler")


def place_test_install(compiler, inputs, install, env, pack_host):
    # The installation //:place-test-install makes on Linux, from this compiler.
    subprocess.run(
        [compiler, "std-product", "--install", install, "--runtime", env["HIRSEL_CORE_RT_ARCHIVE"],
         "--link-kit", env["HIRSEL_LINK_KIT"]],
        check=True, env=env, stdout=subprocess.DEVNULL,
    )
    for package in (inputs / "place-packages").glob("*.hpkg"):
        shutil.copyfile(package, install / "core-packages" / package.name)
    helpers = install / "libexec/hirsel"
    helpers.mkdir(parents=True, exist_ok=True)
    shutil.copy2(pack_host, helpers / "pack_host")
    subprocess.run([compiler, "toolchain-images", install], check=True, env=env, stdout=subprocess.DEVNULL)


def driver_inventory(harness, env, *flags, cwd=DRIVER_DIR):
    listed = subprocess.check_output([harness, "--list", *flags], cwd=cwd, env=env, text=True)
    rows = [line for line in listed.splitlines() if line]
    names = {line.removesuffix(": test") for line in rows[:-1] if line.endswith(": test")}
    summary = re.fullmatch(r"(\d+) tests?, 0 benchmarks", rows[-1]) if rows else None
    if not summary or int(summary[1]) != len(names) or len(names) != len(rows) - 1:
        raise SystemExit(f"Invalid {DRIVER} inventory: {listed!r}")
    return names


def driver_cases(harness, env, *, cwd=DRIVER_DIR):
    all_cases = driver_inventory(harness, env, cwd=cwd)
    ignored = driver_inventory(harness, env, "--ignored", cwd=cwd)
    if not ignored <= all_cases or not all_cases - ignored or LINUX_ONLY in all_cases:
        raise SystemExit(f"Unexpected Mac driver inventory. {LINUX_ONLY} must be Linux-only, "
                         "and the default cases must be a nonempty partition.")
    print(f"Platform exclusion: {LINUX_ONLY} (Linux cgroups)")
    print(f"::group::{len(ignored)} explicitly ignored driver tests")
    for case in sorted(ignored):
        print(case)
    print("::endgroup::", flush=True)
    return sorted(all_cases - ignored)


def run_driver_case(harness, env, case, *, cwd=DRIVER_DIR):
    command = [harness, "--exact", case, "--test-threads=1"]
    timeout = 720 if case in MULTI_BUILD_DEV_CASES else 300
    if setup := PLACE_CASE_SETUP_SECONDS.get(case):
        timeout += setup
        env = dict(env, RUST_TEST_NOCAPTURE="1")
    with tempfile.TemporaryFile(mode="w+t", encoding="utf-8", errors="replace") as log:
        with subprocess.Popen(command, cwd=cwd, env=env, stdout=log,
                              stderr=subprocess.STDOUT, start_new_session=True) as process:
            try:
                status = process.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                # A compiler worker can still be writing when its law times out.
                with suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGKILL)
                process.wait()
                status = "timeout"
        log.seek(0)
        output = log.read()
    if status == 0 and one_pass(output):
        return None
    return f"{case} (exit {status})\n{output}"


def run_driver(source, inputs, shard=0, shards=1):
    source = source.resolve()
    inputs = inputs.resolve()
    kit = inputs / "kit"
    (kit / "manifest.json").resolve(strict=True)
    scripted_record = (source / "scripted_record").resolve(strict=True)
    node = shutil.which("node")
    if node is None:
        raise SystemExit("The place starter law requires Node")
    env = dict(os.environ, HIRSEL_JOBS="1", HIRSEL_LINK_KIT=str(kit),
               HIRSEL_DEV_TEST_DRIVER=str(source / "compiler"),
               HIRSEL_PACKAGE_FAULT_COMPILER=str(source / "fault-compiler"),
               HIRSEL_RESOLVER_FAULT_COMPILER=str(source / "fault-compiler"),
               HIRSEL_REQUEST_TEST_HARNESS=str(source / "cli"),
               HIRSEL_PACK_HOST_TEST_HELPER=str(source / "pack_host"),
               HIRSEL_CORE_RT_SCRIPTED_RECORD_ARCHIVE=str(scripted_record),
               HIRSEL_STORE_RETAIN=str((source / "store-retain").resolve(strict=True)),
               HIRSEL_PLACE_TEST_NODE=node,
               HIRSEL_TEST_SUPERVISOR=str((source / "supervisor").resolve(strict=True)),
               HIRSEL_PLACE_TEST_HOST=str((source / "platform-host").resolve(strict=True)),
               HIRSEL_PLACE_TEST_PACKAGES=str((inputs / "place-packages").resolve(strict=True)))
    for variable, name in DRIVER_RUNTIMES.items():
        env[variable] = str((inputs / f"{name}.a").resolve(strict=True))
    checks = ROOT / "crates/hirsel-check-tests"
    harnesses = {
        "harness": DRIVER_DIR,
        "cli": CLI_DIR,
        "launcher": CLI_DIR.with_name("hirsel-cli-launcher"),
        "operator": CLI_DIR.with_name("hirsel-cli-operator"),
        "package": CLI_DIR.with_name("hirsel-cli-package"),
        "grammar": ARGS_DIR,
        "runner": RUNNER_DIR,
        "command": COMMAND_DIR,
        "record": COMMAND_DIR,
        "native": COMMAND_DIR,
        "check": checks,
        "link": checks,
    }
    ordinary_cases = [
        (case, source / harness, cwd)
        for harness, cwd in harnesses.items()
        for case in driver_cases(source / harness, env, cwd=cwd)
    ]
    fault_cases = set(driver_cases(source / "fault-cli", env, cwd=CLI_DIR))
    if missing := FAULT_DEV_CASES - fault_cases:
        raise SystemExit(f"Fault dev laws missing from the Mac harness: {sorted(missing)}")
    resolver = source / "fault-resolver"
    if FAULT_RESOLVER_CASE not in driver_cases(resolver, env, cwd=COMMAND_DIR):
        raise SystemExit(f"Resolver law missing from the Mac harness: {FAULT_RESOLVER_CASE}")
    all_cases = sorted(ordinary_cases
                       + [(case, source / "fault-cli", CLI_DIR) for case in FAULT_DEV_CASES]
                       + [(FAULT_RESOLVER_CASE, resolver, COMMAND_DIR)])
    cases = all_cases[shard::shards]
    if not cases:
        raise SystemExit(f"Empty shard {shard} of {shards} for {len(all_cases)} driver cases")
    with tempfile.TemporaryDirectory(prefix="hirsel-ci-dev-cache-") as cache:
        env["HIRSEL_DEV_TEST_CACHE"] = cache
        package_dev = any(
            case.startswith("native::tests::dev_laws::")
            and case.rsplit("::", 1)[-1].startswith("package_dev_")
            for case, _, _ in cases
        )
        if package_dev:
            seed_dev_cache(source / "compiler", cache, env)
        install = Path(cache) / "place-install"
        env["HIRSEL_PLACE_TEST_INSTALL"] = str(install)
        uses_place_install = any(case.startswith((PLACE_STARTER, "native::tests::dev_laws::zero_drop::", "launcher::spawn::tests::"))
                                 or case in (
                                     "launcher::laws::assembly_with_a_place_module_is_served_by_the_pack_host",
                                     "fleet_dev::laws::installed_local_bucket_reopens_named_snapshot",
                                 ) for case, _, _ in cases)
        if package_dev or uses_place_install:
            place_test_install(source / "compiler", inputs, install, env, source / "pack_host")
            libexec = install / "libexec/hirsel"
            for helper in ("supervisor", "store_desk", "local_bucket", "fleet_control", "fleet_janitor"):
                shutil.copy2(source / helper / helper, libexec / helper)
        if any(case in FAULT_DEV_CASES for case, _, _ in cases):
            fault_runtime = str((source / "fault-runtime.a").resolve(strict=True))
            fault_cache = Path(cache) / "fault-cache"
            fault_cache.mkdir()
            fault_install = Path(cache) / "fault-install"
            law_compiler = source / "fault-compiler"
            law_env = dict(env, HIRSEL_CORE_RT_ARCHIVE=fault_runtime)
            seed_dev_cache(law_compiler, fault_cache, law_env, dedicated=True)
            place_test_install(law_compiler, inputs, fault_install, law_env, source / "pack_host")
            for helper in ("supervisor", "store_desk", "local_bucket", "fleet_control", "fleet_janitor"):
                shutil.copy2(install / "libexec/hirsel" / helper, fault_install / "libexec/hirsel" / helper)
            env.update(HIRSEL_DEV_FAULT_CACHE=str(fault_cache), HIRSEL_PLACE_FAULT_INSTALL=str(fault_install),
                       HIRSEL_DEV_FAULT_RUNTIME=fault_runtime)
        failures = 0
        # Some tests launch the driver or mutate process state. Give each
        # case its own harness and keep APFS contention below the host CPU count.
        with ThreadPoolExecutor(max_workers=DRIVER_WORKERS) as pool:
            jobs = {
                pool.submit(run_driver_case, executable, env, case, cwd=cwd): case
                for case, executable, cwd in cases
            }
            for job in as_completed(jobs):
                case = jobs[job]
                failure = job.result()
                if failure:
                    failures += 1
                    print(f"FAIL {failure}", flush=True)
                else:
                    print(f"PASS {case}", flush=True)
    print(f"{len(cases) - failures}/{len(cases)} default driver tests passed "
          f"(shard {shard + 1}/{shards}, inventory {len(all_cases)}).")
    if shard != 0:
        return bool(failures)
    failure = run_driver_case(source / "compiler_identity", env, COMPILER_IDENTITY_LAW, cwd=CLI_DIR.with_name("hirsel-cli-bin"))
    if failure:
        print(f"FAIL {failure}", flush=True)
    else:
        print(f"PASS {COMPILER_IDENTITY_LAW}", flush=True)
    return bool(failures or failure)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("build", "run", "export-driver-inputs",
                                            "build-driver", "run-driver"))
    parser.add_argument("path", type=Path)
    parser.add_argument("inputs", type=Path, nargs="?")
    parser.add_argument("--release-runtimes", type=Path)
    parser.add_argument("--part", choices=("packages", "runtimes"))
    parser.add_argument("--fast", action="store_true")
    parser.add_argument("--shard", type=int, default=0)
    parser.add_argument("--shards", type=int, default=1)
    args = parser.parse_args()
    if (args.command in ("build-driver", "run-driver")) != (args.inputs is not None):
        parser.error("build-driver and run-driver require a driver inputs directory")
    if (args.part is not None) != (args.command == "export-driver-inputs"):
        parser.error("export-driver-inputs requires --part, and only it takes one")
    if args.release_runtimes is not None and args.part != "runtimes":
        parser.error("--release-runtimes requires export-driver-inputs --part runtimes")
    if args.fast and args.command not in ("build", "run"):
        parser.error("--fast requires build or run")
    if not 0 <= args.shard < args.shards:
        parser.error("shard must be in 0..shards")
    match args.command:
        case "build":
            build(args.path, FAST_SUITES if args.fast else SUITES)
        case "run":
            return run(args.path, FAST_SUITES if args.fast else SUITES)
        case "export-driver-inputs":
            export_driver_inputs(args.path, args.part, args.release_runtimes)
        case "build-driver":
            build_driver(args.path, args.inputs)
        case "run-driver":
            return run_driver(args.path, args.inputs, args.shard, args.shards)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
