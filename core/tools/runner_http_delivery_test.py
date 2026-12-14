#!/usr/bin/env python3
"""Run Runner HTTP delivery and keyed record-and-replay laws."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile
import sys


ROOT = Path(__file__).resolve().parents[2]
try:
    from tools.lib import hcfg
except ModuleNotFoundError:
    sys.path.insert(0, str(ROOT))
    from tools.lib import hcfg

RUNNER = ROOT / "core/programs/runner"
NET = "Net=Listen 127.0.0.0/8 0-65535;Connect 127.0.0.0/8 0-65535"


def run(command, *, expected=None, json_output=False):
    env = dict(os.environ)
    if expected is not None:
        env["HIRSEL_L15_BODY_RUNS"] = str(expected)
    result = subprocess.run(
        command, cwd=ROOT, env=env, text=True, capture_output=True,
    )
    if result.returncode:
        output = result.stdout + result.stderr or "(no stdout or stderr)\n"
        raise RuntimeError(f"{shlex.join(map(str, command))} exited {result.returncode}\n{output}")
    if json_output:
        doc = json.loads(result.stdout)
        if isinstance(doc, dict) and doc.get("v") == 2 and isinstance(doc.get("result"), dict):
            return doc["result"]
        return doc
    return result.stderr


def runner_fixture_sources(work, compiler):
    libraries = work / "libraries"
    programs = libraries / "programs"
    programs.mkdir(parents=True)
    for library in ("core", "std"):
        (libraries / library).symlink_to(ROOT / "core" / library, target_is_directory=True)
    source = programs / "runner"
    declared = hcfg.package(RUNNER, compiler)
    tests = declared["tests"]["sources"]
    existing = declared["sources"]
    test_packages = [Path(dep["path"]).name for dep in declared["tests"]["dependencies"].values()
                     if "path" in dep]
    hcfg.workspace(programs, ["runner", "store", "claim_rule", *test_packages])
    for path in ["hirsel.hcfg", *existing, *tests]:
        (source / path).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(RUNNER / path, source / path)
    for package in ("store", "claim_rule", *test_packages):
        shutil.copytree(RUNNER.parent / package, programs / package,
                        ignore=shutil.ignore_patterns(".hirsel-core"))
    manifest_file = source / "hirsel.hcfg"
    sources = ", ".join(f"({json.dumps(path)}, {json.dumps(module)})" for path, module in (tests | existing).items())
    manifest = manifest_file.read_text()
    start = manifest.index("\n    sources: [")
    dependencies = manifest.index("\n    dependencies: [", start)
    tests_start = manifest.index("\n    tests: Some(", dependencies)
    test_deps = ""
    if test_packages:
        deps_start = manifest.index("dependencies: Some([", tests_start) + len("dependencies: Some([")
        test_deps = manifest[deps_start:manifest.index("\n        ]),", deps_start)]
    main_deps = manifest[dependencies:tests_start]
    close = main_deps.rindex("\n    ],")
    manifest_file.write_text(manifest[:start] + f"\n    sources: [{sources}]," +
                             main_deps[:close] + test_deps + main_deps[close:] + "\n)\n")
    return source, libraries


def fixture(work, compiler, cc, runtime):
    source, libraries = runner_fixture_sources(work, compiler)
    directory = work / "disk"
    directory.mkdir()
    binary = work / "restart"
    run([
        compiler, "build", source, "--entry", "runner@1/runner/l15_process",
        "--backend", "cranelift", "--libraries", libraries, "--source-std",
        "--cc", cc, '--set', 'build.root_limit=67108864', "--dir", directory,
        "--grant", "Clock", "--grant", "Random", "--grant", "Telemetry", "--grant", "Tasks", "--grant", NET,
        *runtime, "-o", binary,
    ])
    for phase, expected in (("cut", 3), ("recover", 0)):
        trace = run([binary, phase], expected=expected)
        if f"L15 body runs: {expected}\n" not in trace:
            raise RuntimeError(f"L15 {phase} trace missing")
        print(f"L15 {phase} | {expected} body runs")


def keyed_claim_rebuild(work, compiler, runtime, engine, cc):
    work.mkdir()
    source, libraries = runner_fixture_sources(work, compiler)
    directory = work / "disk"
    directory.mkdir()
    command = [
        compiler, "build", source, "--entry", "runner@1/runner/keyed_http_claim_deploy",
        "--backend", engine, "--libraries", libraries, "--set", "build.recording=true",
        "--cc", cc, '--set', 'build.root_limit=67108864', "--dir", directory,
        "--grant", "Random", "--grant", "Telemetry", "--grant", "Tasks", "--grant", NET,
    ]
    if runtime is not None:
        command.extend(["--runtime", runtime])
    before = work / "before"
    run([*command, "-o", before])
    run([before, "seed"])

    claim = source / "runner-keyed-http-law.hirsel"
    changed = claim.read_text()
    for old, new in (
        ('fn keyed_http_other_token() -> Bytes {\n    b"other"', 'fn keyed_http_other_token() -> Bytes {\n    b"new-helper"'),
        ('token == b"held"', 'token == b"new-direct"'),
    ):
        if changed.count(old) != 1:
            raise RuntimeError(f"expected one claim fixture edit for {old!r}")
        changed = changed.replace(old, new)
    claim.write_text(changed)
    after = work / "after"
    run([*command, "-o", after])
    run([after, "replay"])
    print(f"{engine} runner | rebuilt claim replays from the seeded Store")
    for variant in DEPLOY_REFUSALS:
        run([after, "refuse", variant])
        print(f"{engine} runner | {variant} install refused, prior activation reopens")


DEPLOY_REFUSALS = ("keyed-function", "keyed-headers", "retired-function", "retired-headers")


KEYED_REPLAY_CASES = {
    "runner": (
        "keyed_http_webhook_history",
        "keyed_http_horizon_at_deciding_admission",
        "keyed_http_claim_route_and_alias",
        "keyed_http_open_requires_claim_mint",
        "quiet_reopen_recovers_bound_claims_once",
        "test_upkeep_rest_at_max_store_time",
    ),
    "store": (
        "claim_expires_from_its_reply",
        "dropped_claim_time_survives_reopen_before_sweep",
    ),
}


MAX_WALL_MS = 2**64 - 1
WEBHOOK_WALL_MS = 1614265330000

STORE_WALL_READS = {
    "claim_expires_from_its_reply": (
        ("first admission", 0, 100),
        ("ownerless admission", 0, 200),
        ("reply", 0, 200),
        ("one before expiry", 0, 249),
        ("replacement at expiry", 0, 250),
        ("admission at floor", 1, 200),
        ("reply after rollback", 1, 100),
        ("duplicate after rollback", 1, 100),
        ("last finite admission", 2, MAX_WALL_MS - 51),
        ("last finite reply", 2, MAX_WALL_MS - 51),
        ("first never admission", 3, MAX_WALL_MS - 50),
        ("first never reply", 3, MAX_WALL_MS - 50),
        ("max admission", 4, MAX_WALL_MS),
        ("max reply", 4, MAX_WALL_MS),
        ("never admission", 5, MAX_WALL_MS),
        ("never reply", 5, MAX_WALL_MS),
        ("never duplicate", 5, MAX_WALL_MS),
        ("live quota refusal", 5, MAX_WALL_MS),
        ("sweep keeps never", 5, MAX_WALL_MS),
        ("open names never orphan", 5, MAX_WALL_MS),
    ),
    "dropped_claim_time_survives_reopen_before_sweep": (
        ("orphan admission", 0, 100),
        ("bound admission", 0, 100),
        ("orphan reply", 0, 100),
        ("open before expiry", 0, 149),
        ("open at expiry", 0, 150),
        ("orphan sweep after rollback", 0, 149),
        ("bound neighbor sweep after rollback", 0, 149),
    ),
}


def expect_wall_reads(name, events, expected):
    reads = [(clock, value) for kind, clock, value in events if kind == "wall"]
    if reads != [(clock, value) for _, clock, value in expected]:
        raise RuntimeError(f"{name} clock reads {reads}, expected {expected}")


def executed_laws(verdict, names):
    laws = [row for row in verdict["tests"] if not row.get("refusal")]
    if (not verdict["passed"] or sorted(row["definition"] for row in laws) != sorted(names)
            or any(row["source"] != "executed" or not row["passed"] for row in laws)):
        raise RuntimeError(f"expected executed HTTP laws {sorted(names)}: {verdict}")
    return laws


def test_stderr(outputs, test):
    seed = f".{test['seed']}" if test.get("seed") is not None else ""
    return (Path(outputs) / f"{test['definition']}{seed}.stderr").read_text()


def check_keyed_clock(test, stderr):
    name = test["definition"].rsplit("/", 1)[-1]
    events = []
    for line in stderr.splitlines():
        fields = line.split()
        if fields and fields[0] in ("wall", "mono", "sleep"):
            kind, clock, value = fields
            events.append((kind, int(clock), int(value)))
    if name == "test_upkeep_rest_at_max_store_time":
        lines = stderr.splitlines()
        begin = lines.index("mono 0 37471")
        end = lines.index("mono 0 37472", begin + 1)
        if "read_at" in lines[begin:end] or "read_at" not in lines[end:]:
            raise RuntimeError(f"{name} expected zero idle reads and a subsequent manual read")
    elif name in STORE_WALL_READS:
        expect_wall_reads(name, events, STORE_WALL_READS[name])
    elif name == "keyed_http_webhook_history":
        expected_freshness = [WEBHOOK_WALL_MS, WEBHOOK_WALL_MS, 1614265630999,
                              1614265631000, *([WEBHOOK_WALL_MS] * 7)]
        expect_wall_reads(name, (e for e in events if e[1] == 1),
                          [("Date", 1, WEBHOOK_WALL_MS)] * 20)
        expect_wall_reads(name, (e for e in events if e[1] == 2),
                          [("freshness", 2, value) for value in expected_freshness])
    elif name == "quiet_reopen_recovers_bound_claims_once":
        interval = 10**9
        arms = []
        for event, following in zip(events, events[1:]):
            if event[:2] == ("mono", 0) and following == ("sleep", 0, event[2] + interval):
                arms.append(event[2])
        if arms != [0, interval, 2 * interval]:
            raise RuntimeError(f"{name} recovery timer set reads {arms}")


def keyed_clock_linker(work):
    obj = work / "clock.o"
    run(["cc", "-c", "-fPIC", RUNNER / "tests/http_keyed_clock_trace.c",
         "-I", ROOT / "crates/hirsel-core-rt/include", "-o", obj])
    llvm = os.environ.get("LLVM_SYS_231_PREFIX")
    linker = Path(llvm) / "bin/clang" if llvm else "cc"
    wrapper = work / "cc-clock"
    wrapper.write_text(f'#!/bin/sh\nexec {shlex.quote(str(linker))} "$@" {shlex.quote(str(obj))}'
                       " -Wl,--wrap=hirsel_core_provide_clock -Wl,--wrap=hirsel_core_host_clock"
                       " -Wl,--wrap=hirsel_core_host_at -Wl,--wrap=hirsel_core_host_sleep_until\n")
    wrapper.chmod(0o755)
    return wrapper


def keyed_replay(compiler, runtime, engine, cc, work):
    for package, cases in KEYED_REPLAY_CASES.items():
        command = [compiler, "test", RUNNER.parent / package, "--libraries", ROOT / "core",
                   "--backend", engine, "--replay", "--rerun", "--cc", cc, "-j", "1", "--json",
                   "--test-outputs", work / "test-outputs" / package]
        if runtime is not None:
            command.extend(["--runtime", runtime])
        names = {f"{package}@1/{package}/{name}" for name in cases}
        for name in sorted(names):
            command.extend(["--exact", name])
        verdict = run(command, json_output=True)
        laws = executed_laws(verdict, names)
        for test in laws:
            check_keyed_clock(test, test_stderr(work / "test-outputs" / package, test))
        print(f"{engine} {package} | {len(laws)} keyed replay laws")
    keyed_claim_rebuild(work, compiler, runtime, engine, cc)


def delivery_linker(work):
    obj = work / "trace.o"
    run([
        "cc", "-c", "-fPIC", RUNNER / "tests/http_delivery_trace.c",
        "-I", ROOT / "crates/hirsel-core-rt/include", "-o", obj,
    ])
    cc = work / "cc"
    cc.write_text('#!/bin/sh\nexec cc "$@" ' + shlex.quote(str(obj)) +
                  " -Wl,--wrap=hirsel_core_os_run_with_sources"
                  " -Wl,--wrap=hirsel_core_os_run_without_digest"
                  " -Wl,--wrap=hirsel_core_os_run_with_units\n")
    cc.chmod(0o755)
    return cc


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    parser.add_argument("--runtime", type=Path, help="ordinary runtime for an uninstalled compiler")
    parser.add_argument("--keyed-replay", action="store_true")
    parser.add_argument("--record-runtime", type=Path)
    args = parser.parse_args()
    compiler = args.compiler.resolve()
    prepared_llvm = ROOT / "tools/buck2/toolchains/llvm-files"
    if (args.runtime or args.record_runtime) and prepared_llvm.is_dir():
        # An uninstalled compiler links with the prepared LLVM, not an installed toolchain's.
        os.environ.setdefault("LLVM_SYS_231_PREFIX", str(prepared_llvm))
    if args.keyed_replay:
        if args.runtime:
            parser.error("--keyed-replay takes --record-runtime")
        runtime = args.record_runtime.resolve() if args.record_runtime else None
        with tempfile.TemporaryDirectory(prefix="hirsel-http-keyed-") as temp:
            cc = keyed_clock_linker(Path(temp))
            with ThreadPoolExecutor(max_workers=2) as pool:
                jobs = [pool.submit(keyed_replay, compiler, runtime, engine, cc, Path(temp) / engine)
                        for engine in ("cranelift", "llvm")]
                for job in jobs:
                    job.result()
        return
    if args.record_runtime:
        parser.error("--record-runtime requires --keyed-replay")
    runtime = ["--runtime", args.runtime.resolve()] if args.runtime else []
    with tempfile.TemporaryDirectory(prefix="hirsel-http-l15-") as temp:
        work = Path(temp)
        cc = delivery_linker(work)
        verdict = run([
            compiler, "test", RUNNER, "--backend", "cranelift", "--source-std", *runtime,
            "--libraries", ROOT / "core", "--filter", "/test_l15", "--cc", cc, "-o", work / "l15-programs", "-j", "4", "--json", "--rerun",
            "--test-outputs", work / "l15-outputs",
        ], expected=3, json_output=True)
        test, = executed_laws(verdict, {"runner@1/runner/test_l15"})
        if "L15 body runs: 3\n" not in test_stderr(work / "l15-outputs", test):
            raise RuntimeError(f"L15 trace missing from test verdict {verdict}")
        print("L15 | 3 body runs, bounded expiry and retirement")
        joined = run([
            compiler, "test", RUNNER, "--backend", "cranelift", "--source-std", *runtime,
            "--libraries", ROOT / "core", "--filter", "/keyed_http_join_on_cold_read", "--cc", cc, "-o", work / "l17-programs", "-j", "4", "--json", "--rerun",
            "--test-outputs", work / "l17-outputs",
        ], expected=2, json_output=True)
        test, = executed_laws(joined, {"runner@1/runner/keyed_http_join_on_cold_read"})
        if "L15 body runs: 2\n" not in test_stderr(work / "l17-outputs", test):
            raise RuntimeError(f"L17 trace missing from test verdict {joined}")
        print("L17 | 2 body runs, one per claim")
        fixture(work, compiler, cc, runtime)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        raise SystemExit(f"HTTP law exit {error.returncode}\n{error.stdout}\n{error.stderr}") from error
