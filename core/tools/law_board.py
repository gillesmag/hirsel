#!/usr/bin/env python3
"""Check, seed, or compare the core workspace's generated law locks and collect S4 counts.

`check` covers every workspace member and fixture projection. Static checks
reuse results by content in the shared test pass store. Each `hirsel laws check`
is single-threaded, so `check` runs up to `--jobs` packages at once, each in its own
scratch and compile store, removed when that package finishes. A shared store gains
nothing (each check's objects differ) and grows to ~11 GB over the workspace. A new package
starts only while load1 is below 24 and MemAvailable is at least 25 GB (host
admission), unless nothing else is running. Each package's output prints as one block
when it finishes; `--progress FILE` also appends `done <package> <status>` lines,
after a `plan <packages...>` line, so a caller that stops the run knows what stayed
unchecked.

`nightly` runs every workspace member's suite against the baseline commit's locks, then
every pinned external library revision under tools/pins from its pinned commit against
the lock that commit carries."""

import argparse
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
from contextlib import contextmanager, nullcontext
from datetime import date
import json
import math
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import time

import external_pins
from law_report import read_test_report, render_timing
import sdk_package
import scratch_owner


ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/toolchain-dist"))
import hcfg

WORKSPACE = ROOT / "core" / "programs"
S4_COUNTS = {
    "transfer/body": {"fetches": 8192, "puts": 8192, "admissions": 4096},
    "sdk/steady/one": {"argumentEncodes": 1, "resultDecodes": 1, "callEncodes": 1,
                       "batchDecodes": 1, "sends": 1, "clones": 0, "logicalWrites": 3},
    "durable/retry": {"executed_cases": 3, "failed_cases": 0},
}
S4_DURABLE = {
    "runner": ("runner@1/runner/test_release_after_durable",),
    "store": ("store@1/store/journal_test_streams", "store@1/store/stream_quota_reopen_lost_response"),
}
SDK_INPUTS = ("//:core-driver-runtime-pic", "//tools/buck2:sdk-node", "//tools/buck2:sdk-typescript",
              "//tools/buck2:sdk-node-types", "//tools/buck2:sdk-undici-types")
FOREIGN_GRANTS = {
    "ffi_laws": ("Foreign=hirsel.ai/ffi_laws@1/laws/Laws",),
    "sqlite": ("Foreign=hirsel.ai/sqlite@1/sqlite/Sqlite",),
}
# Package IDs renamed by aa5cd037. A pre-cutover baseline still covers these laws.
SCOPED_LAW_PACKAGES = frozenset((
    "ffi_laws", "jwtbind",
    "postgres", "spatial", "sqlite", "toml", "tz", "vector",
    "xml", "yaml",
))
STORE_LAWS_MOVED_TO_MANIFEST = (
    "disk_test_page_emission",
    "disk_test_page_location_closure",
    "disk_test_paged_manifest",
    "test_l69_lineage_last_holder_ghost_and_adopt",
)
STORE_LAW_RENAMES = (
    ("expired_cutover_keeps_old_serving", "test_crash_install_expired_cutover"),
    # dcd220f4 retains the staged-edit, replay and Cold cases in L98's four pairs.
    ("test_tiered_tx_reads_see_staged_overlay_and_cold_rows",
     "test_l98_index_residency_pairs_read_the_model"),
)
OLD_REPLAY_TEST = "srtp@1/srtp/replay_reference_model"
REPLAY_TEST = "hirsel.ai/replay_receive_laws@1/laws/replay_reference_model"
SHUTDOWN_SIGNALS = (signal.SIGTERM, signal.SIGINT)
ADMIT_LOAD1 = 24.0
ADMIT_MEM_AVAILABLE_KB = 25 * 1000 * 1000
# A package's law scratch peaks near 400 MB of tmpfs, so four at once keeps the lane's
# /dev/shm under ~2 GiB (measured 2.0 GB peak); all 52 locks check in about 160 s.
CHECK_JOBS = 4


def exit_on_signal(signum, _frame):
    raise SystemExit(128 + signum)


@contextmanager
def temporary_scratch(prefix, parent):
    # Defer shutdown until the directory is owned or fully removed.
    mask = signal.pthread_sigmask(signal.SIG_BLOCK, SHUTDOWN_SIGNALS)
    try:
        with tempfile.TemporaryDirectory(prefix=prefix, dir=parent) as directory:
            try:
                signal.pthread_sigmask(signal.SIG_SETMASK, mask)
                yield Path(directory)
            finally:
                signal.pthread_sigmask(signal.SIG_BLOCK, SHUTDOWN_SIGNALS)
    finally:
        signal.pthread_sigmask(signal.SIG_SETMASK, mask)


@contextmanager
def package_environment(member, compiler_scratch):
    prefix = f"hirsel-laws-{member.replace('/', '-')}-"
    parent = os.getenv("HIRSEL_LAWS_SCRATCH_DIR", "/dev/shm")
    scratch_owner.sweep_orphaned(prefix, parent)
    with temporary_scratch(scratch_owner.owner_prefix(prefix), parent) as scratch:
        cache = (compiler_scratch or scratch) / "cache"
        yield os.environ | {"TMPDIR": str(scratch), "XDG_CACHE_HOME": str(cache)}


def members(compiler):
    return hcfg.read(WORKSPACE / "hirsel.hcfg", "pkg_v1.Workspace", compiler)["members"]


def lock_packages():
    """Workspace members and checked fixture projections."""
    workspace = hcfg.projected(WORKSPACE / "hirsel.hcfg", "pkg_v1.Workspace")["value"]
    listed = set(workspace["members"])
    tracked = subprocess.check_output(
        ["git", "ls-files", "-z", "--", "core/programs/**/hirsel.laws",
         "core/programs/**/vectors/test.hcfg"], cwd=ROOT, text=True)
    listed.update((ROOT / path).parent.relative_to(WORKSPACE).as_posix()
                   for path in tracked.split("\0") if path)
    return sorted(listed)


def renamed_baseline(text, member, package_name):
    original = text
    if member in SCOPED_LAW_PACKAGES and package_name == f"hirsel.ai/{member}":
        # The first column names the test. A row can also name its owning helper
        # after '@'. Preserve the remainder of each lock line and every row.
        old = re.escape(member)
        text = re.sub(rf"(?m)^{old}(?=@[0-9]+/)|(?<=@){old}(?=@[0-9]+/)", package_name, text)
    if member == "store" and package_name == "store":
        for law in STORE_LAWS_MOVED_TO_MANIFEST:
            old = f"store@1/store/{law}"
            new = f"store@1/manifest/{law}"
            text = re.sub(rf"(?m)^{old}(?= )|(?<=@){old}(?=#)", new, text)
        for old_name, new_name in STORE_LAW_RENAMES:
            old = f"store@1/store/{old_name}"
            new = f"store@1/store/{new_name}"
            text = re.sub(rf"(?m)^{old}(?= )|(?<=@){old}(?=#)", new, text)
    if text == original:
        return text
    header, *rows = text.splitlines()
    return "\n".join((header, *sorted(rows), ""))


def read_baseline(commit, member, locks=None):
    path = (WORKSPACE / member / "hirsel.laws").relative_to(ROOT).as_posix()
    if locks is not None:
        lock = locks / path
        return lock.read_text() if lock.is_file() else None
    present = subprocess.check_output(["git", "ls-tree", commit, "--", path], cwd=ROOT)
    if not present:
        return None
    return subprocess.check_output(["git", "show", f"{commit}:{path}"], cwd=ROOT, text=True)


def moved_replay_row(commit, selected, locks=None):
    # a2d3c603 moved the SRTP property to the shared receive-window package.
    # Transfer its expectation only when the recipient will run this night.
    if commit is None or not {"srtp", "replay_receive_laws"}.issubset(selected):
        return None
    source = read_baseline(commit, "srtp", locks)
    if source is None:
        return None
    rows = [row for row in source.splitlines()[1:] if row.startswith(OLD_REPLAY_TEST + " ")]
    return rows[0] if len(rows) == 1 else None


def baseline_for(commit, member, destination, package_name, replay_row, locks=None):
    if commit is None:
        return []
    text = read_baseline(commit, member, locks)
    if replay_row and member == "srtp":
        text = text.replace(replay_row + "\n", "")
    if replay_row and member == "replay_receive_laws":
        header, *rows = ("hirsel.laws 1\n" if text is None else text).splitlines()
        moved = REPLAY_TEST + replay_row[len(OLD_REPLAY_TEST):]
        moved = moved.replace(f"@{OLD_REPLAY_TEST}#", f"@{REPLAY_TEST}#")
        text = "\n".join((header, *sorted([*rows, moved]), ""))
    if text is None:
        return []
    destination.write_text(renamed_baseline(text, member, package_name))
    return ["--laws-baseline", str(destination)]


def incomplete_lock_rows(package):
    """Rows whose bug/oracle provenance pair is half-written."""
    path = package / "hirsel.laws"
    if not path.is_file():
        return []
    rows = []
    for line in path.read_text().splitlines()[1:]:
        fields = dict(field.split("=", 1) for field in line.split()[1:])
        missing = [name for name in ("bug", "oracle") if fields.get(name) == "-"]
        if len(missing) == 1:
            rows.append(f"{line.split()[0]}: missing {'/'.join(missing)} provenance")
    return rows


def host_admits():
    """The host admission rule: load1 below 24 and at least 25 GB available."""
    try:
        load1 = float(Path("/proc/loadavg").read_text().split()[0])
        meminfo = Path("/proc/meminfo").read_text()
        available = int(re.search(r"^MemAvailable:\s+(\d+) kB", meminfo, re.M)[1])
    except (OSError, TypeError, ValueError):
        return True
    return load1 < ADMIT_LOAD1 and available >= ADMIT_MEM_AVAILABLE_KB


def check_package(args, member, compiler_scratch):
    """One package's lock check: its status and its output lines."""
    package = WORKSPACE / member
    with package_environment(member, compiler_scratch) as env:
        store = (compiler_scratch or Path(env["TMPDIR"])) / "store"
        command = [str(args.compiler), "laws", "check", str(package), "--libraries", str(ROOT / "core"),
                   "--store", str(store), "--test-cache", str(args.test_cache)]
        started = time.monotonic()
        run = subprocess.run(command, cwd=ROOT, env=env, stdout=subprocess.PIPE,
                             stderr=subprocess.STDOUT, text=True, errors="replace")
    incomplete = incomplete_lock_rows(package)
    verdict = f"exit {run.returncode}" if run.returncode else "incomplete rows" if incomplete else "ok"
    lines = [f"{member}: {verdict} ({time.monotonic() - started:.0f}s)", *run.stdout.splitlines(),
             *(f"{member}: {row}" for row in incomplete)]
    return int(verdict != "ok"), lines


def check_packages(args, selected, compiler_scratch):
    """Run every selected lock check, at most `args.jobs` at once under host admission."""
    progress = args.progress.open("a") if args.progress else nullcontext()
    with progress, ThreadPoolExecutor(max_workers=args.jobs) as pool:
        def record(line):
            if args.progress:
                progress.write(line + "\n")
                progress.flush()

        record("plan " + " ".join(selected))
        status = 0
        pending = list(selected)
        running = {}
        while pending or running:
            while pending and len(running) < args.jobs and (not running or host_admits()):
                member = pending.pop(0)
                running[pool.submit(check_package, args, member, compiler_scratch)] = member
            # Re-test admission every two seconds while packages wait for a slot the host refused.
            refused = pending and len(running) < args.jobs
            done, _ = wait(running, timeout=2 if refused else None, return_when=FIRST_COMPLETED)
            for future in done:
                member = running.pop(future)
                result, lines = future.result()
                status |= result
                print("\n".join(lines), flush=True)
                record(f"done {member} {result}")
    return status


def run_test_report(command, env, output, errors):
    output.write_bytes(b"")
    env = env | {"HIRSEL_LAW_REPORT": str(output)}
    with errors.open("w") as stderr:
        start_ns = time.monotonic_ns()
        status = subprocess.run(command, cwd=ROOT, env=env, stdout=stderr, stderr=stderr).returncode
        wall_ns = time.monotonic_ns() - start_ns
    report, phases = read_test_report(output)
    render_timing(report, phases, wall_ns)
    if not report:
        print("  test report incomplete", flush=True)
    return status or int(not report), report


def run_package(args, member, env, commit, compiler_scratch, replay_row=None):
    package = WORKSPACE / member
    inputs = [str(package), "--libraries", str(ROOT / "core")]
    if args.mode == "seed":
        lock_store = (compiler_scratch or Path(env["TMPDIR"])) / "store"
        command = [str(args.compiler), "laws", "write", *inputs, "--store", str(lock_store)]
        status = subprocess.run(command, cwd=ROOT, env=env).returncode
        if status:
            return status

    logs = args.logs / member
    logs.mkdir(parents=True, exist_ok=True)
    command = [str(args.compiler), "test", *inputs,
               "--laws", "--json", "--test-timeout", "300",
               "--test-cache", str(args.test_cache)]
    if compiler_scratch is not None:
        command.extend(["--store", str(compiler_scratch / member)])
    manifest = hcfg.read(package / "hirsel.hcfg", "pkg_v1.Package", args.compiler)
    if hcfg.option(manifest["tests"]) is None:
        command += ['--set', 'tests.root_limit=67108864']
    for grant in FOREIGN_GRANTS.get(member, ()):
        command += ["--grant", grant]
    if args.mode == "seed":
        command.append("--write-laws")
    else:
        baseline = baseline_for(commit, member, logs / "baseline.laws", manifest["name"], replay_row,
                                args.baseline_locks)
        if not baseline:
            print(f"{member}: no previous lock", flush=True)
        # Forced repeats use the same ordinary profile without folding a narrowed baseline.
        baseline_options = baseline
    if args.mode == "seed":
        baseline_options = []
    return run_tests(args, member, command, baseline_options, env, logs)


def run_tests(args, label, command, baseline_options, env, logs):
    """Run a package and, if it used the pass cache, repeat one cached test."""
    status, report = run_test_report(command + baseline_options, env, logs / "tests.jsonl",
                                     logs / "stderr.log")
    regressions = report.get("law_regressions", [])
    empty = status == 2 and report.get("tests") == [] and not regressions
    print(f"{label}: {'no tests' if empty else f'exit {status}'}", flush=True)
    for red in regressions:
        print(f"  {red}", flush=True)
    if args.mode == "nightly":
        cached = sorted(row["definition"] for row in report.get("tests", [])
                        if row.get("source") == "cached")
        if cached:
            test = cached[date.today().toordinal() % len(cached)]
            print(f"  repeat {test}", flush=True)
            repeated, _ = run_test_report(command + ["--exact", test, "--rerun"], env,
                                          logs / "repeat.jsonl", logs / "repeat.stderr")
            status = status or repeated
    return 0 if empty else status


def run_pins(args, compiler_scratch, pins=external_pins.PINS, pinset=None):
    """Build and test every pinned external library revision with this compiler.

    Each member runs from its pinned commit under frozen resolution: its lock must be
    current, and its law rows are compared with the lock that commit carries, which its
    own CI wrote on the agreed compiler. A weaker row is a candidate-only regression."""
    with package_environment("pins", compiler_scratch) as env:
        scratch = compiler_scratch or Path(env["TMPDIR"])
        store = scratch / "pins-packages"
        try:
            members = external_pins.pinned_members(args.compiler, pins)
            if pinset is not None:
                members = [member for member in members if member.pinset == pinset]
                if not members:
                    raise ValueError(f"no external members in {pinset}")
            located = external_pins.materialize(args.compiler, members, scratch / "pins", store, env, pins)
        except (external_pins.PinError, OSError, subprocess.SubprocessError, ValueError) as problem:
            print(f"pins: {problem}", flush=True)
            return 1
        status = 0
        for member, directory in located:
            logs = args.logs / "pins" / member.label
            logs.mkdir(parents=True, exist_ok=True)
            frozen = ["--frozen", "--package-store", str(store)]
            check = subprocess.run([str(args.compiler), "laws", "check", str(directory), *frozen],
                                   cwd=directory, env=env, stdout=subprocess.PIPE,
                                   stderr=subprocess.STDOUT, text=True, errors="replace")
            if check.returncode:
                print(f"{member.label}: laws check exit {check.returncode}", flush=True)
                print(check.stdout, end="", flush=True)
                (logs / "lock-error.log").write_text(check.stdout or f"laws check exit {check.returncode}\n")
                status = 1
            command = [str(args.compiler), "test", str(directory), *frozen,
                       "--json", "--test-timeout", "300", "--test-cache", str(args.test_cache),
                       "--store", str(scratch / "pins-builds" / member.label)]
            baseline = ["--laws-baseline", str(directory / "hirsel.laws")]
            tested = run_tests(args, member.label, command, baseline, env, logs)
            (logs / "exit.json").write_text(json.dumps(tested))
            status |= int(tested != 0)
    return status


def sdk_count_row(stdout, error=None):
    row = {"status": "incomplete", "workload": sdk_package.SELECTOR}
    expected = S4_COUNTS["sdk/steady/one"]
    try:
        [evidence] = [json.loads(line) for line in stdout.splitlines() if line.startswith("{")]
        counts = evidence["counts"]
        if (evidence["workload"] != sdk_package.SELECTOR or counts.keys() != expected.keys()
                or any(type(value) is not int or value < 0 for value in counts.values())):
            raise ValueError("wrong workload or missing or invalid counter")
    except (AttributeError, KeyError, TypeError, ValueError) as problem:
        return row | {"reason": f"{error or 'invalid packed SDK count receipt'} ({problem})"}
    row["counts"] = counts
    failures = [f"{metric}={counts[metric]}, expected {target}" for metric, target in expected.items()
                if counts[metric] != target]
    if failures:
        return row | {"status": "failed", "reason": ", ".join(failures)}
    return row | ({"reason": error} if error else {"status": "ok"})


def run_sdk_counts(compiler, logs, env, compiler_scratch, artifacts=None):
    output = logs / "sdk-packed.stdout"
    error = None
    try:
        if artifacts is None:
            targets = subprocess.check_output([ROOT / ".buck2/bin/buck2", "build", "-j4", "--show-json-output",
                                               *SDK_INPUTS], cwd=ROOT, text=True)
            outputs = json.loads(targets)
            artifacts = [ROOT / outputs["root" + target] for target in SDK_INPUTS]
        runtime, node, *tarballs = artifacts
        with output.open("w") as stdout:
            store = compiler_scratch / "sdk" if compiler_scratch is not None else None
            sdk_package.check(ROOT, compiler, runtime, node, tarballs, packed_stdout=stdout,
                              env=env, store=store)
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as problem:
        print(f"Packed SDK check failed: {problem}", file=sys.stderr)
        error = "packed SDK check failed. See the nightly log."
    return sdk_count_row(output.read_text() if output.is_file() else "", error)


def run_durable_counts(compiler, logs, compiler_scratch):
    cases = {}
    problems = []
    for package, expected in S4_DURABLE.items():
        output = logs / f"durable-{package}.json"
        try:
            with package_environment(package, compiler_scratch) as env:
                scratch = compiler_scratch or Path(env["TMPDIR"])
                command = [compiler, "test", WORKSPACE / package, "--libraries", ROOT / "core",
                           "--backend", "cranelift", "--json", "--rerun", "--test-timeout", "300",
                           "--store", scratch / package]
                for case in expected:
                    command += ["--exact", case]
                with output.open("w") as stdout, output.with_suffix(".stderr").open("w") as stderr:
                    status = subprocess.run(command, cwd=ROOT, env=env, stdout=stdout, stderr=stderr).returncode
            tests = json.loads(output.read_text())["tests"]
            if (status not in (0, 1) or sorted(test["definition"] for test in tests) != sorted(expected)
                    or status != int(any(test.get("passed") is not True for test in tests))):
                raise ValueError(f"unexpected cases or exit {status}")
            for test in tests:
                elapsed = test.get("wall_ms")
                if (test["source"] == "executed" and test.get("timed_out") is False
                        and type(elapsed) in (int, float) and 0 <= elapsed < float("inf")
                        and type(test.get("passed")) is bool):
                    cases[test["definition"]] = "ok" if test["passed"] else "failed"
                else:
                    cases[test["definition"]] = "incomplete"
        except (OSError, KeyError, TypeError, ValueError) as problem:
            problems.append(f"{output.name}: {problem}")
    incomplete = [case for expected in S4_DURABLE.values() for case in expected
                  if cases.get(case, "incomplete") == "incomplete"]
    failed = [case for case, status in cases.items() if status == "failed"]
    counts = {"executed_cases": len(cases) - sum(status == "incomplete" for status in cases.values()),
              "failed_cases": len(failed)}
    row = {"workload": "cranelift", "cases": cases, "counts": counts}
    if incomplete:
        problems.append(f"missing executed verdicts for {', '.join(incomplete)}")
    if failed:
        problems.append(f"failed cases: {', '.join(failed)}")
    status = "incomplete" if incomplete else "failed" if counts != S4_COUNTS["durable/retry"] else "ok"
    return row | {"status": status, "reason": ". ".join(problems)}


def transfer_count_row(stdout, error=None):
    row = {"status": "incomplete", "workload": "keynote2-distinct-account-pairs-v1",
           "observations": dict.fromkeys(("instructions_per_transfer", "steps", "copy_bytes", "backing_allocations"))}
    expected = S4_COUNTS["transfer/body"]
    try:
        evidence = json.loads(stdout)
        counts = evidence["counts"]
        observations = evidence["observations"]
        if (evidence["status"] not in ("ok", "failed") or evidence["workload"] != row["workload"]
                or counts.keys() != expected.keys() or observations.keys() != row["observations"].keys()
                or any(type(value) is not int or value < 0 for value in counts.values())
                or any(value is not None and (type(value) not in (int, float) or not 0 <= value < math.inf)
                       for value in observations.values())):
            raise ValueError("wrong workload, evidence status, counts or observations")
    except (AttributeError, KeyError, TypeError, ValueError) as problem:
        return row | {"reason": f"{error or 'invalid fixed transfer evidence'} ({problem})"}
    row["counts"] = counts
    row["observations"] = observations
    failures = [f"{metric}={counts[metric]}, expected {target}" for metric, target in expected.items()
                if counts[metric] != target]
    if failures:
        return row | {"status": "failed", "reason": ", ".join(failures)}
    if evidence["status"] == "failed":
        return row | {"reason": error or "fixed transfer producer reported failure"}
    return row | ({"reason": error} if error else {"status": "ok"})


def run_transfer_counts(compiler, logs, env, scratch, fixture=None):
    output = logs / "transfer.stdout"
    error = None
    try:
        if fixture is None:
            target = "root//:bench-store-transfer"
            targets = subprocess.check_output([ROOT / ".buck2/bin/buck2", "build", "-j4", "--show-json-output",
                                               target], cwd=ROOT, text=True)
            fixture = ROOT / json.loads(targets)[target]
        command = [sys.executable, fixture / "producer.py",
                   "--compiler", compiler, "--runtime", fixture / "libhirsel_core_rt.a",
                   "--node", fixture / "node/bin/node", "--typescript", fixture / "typescript.tgz",
                   "--node-types", fixture / "node-types.tgz", "--undici-types", fixture / "undici-types.tgz",
                   "--out", Path(env["TMPDIR"]) / "transfer-producer",
                   "--compile-store", scratch / "transfer-compile-store"]
        with output.open("w") as stdout, output.with_suffix(".stderr").open("w") as stderr:
            status = subprocess.run(command, cwd=ROOT, stdout=stdout, stderr=stderr, env=env).returncode
        if status:
            error = f"fixed transfer producer exit {status}. See the nightly log."
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as problem:
        print(f"fixed transfer producer failed: {problem}", file=sys.stderr)
        error = "fixed transfer producer failed. See the nightly log."
    return transfer_count_row(output.read_text() if output.is_file() else "", error)


def collect_s4(compiler, logs, compiler_scratch, *, sdk=None, transfer=None, subjects=None):
    logs.mkdir(parents=True, exist_ok=True)
    if subjects is None:
        subjects = S4_COUNTS
    rows = {}
    if "transfer/body" in subjects:
        with package_environment("transfer", compiler_scratch) as env:
            rows["transfer/body"] = run_transfer_counts(
                compiler, logs, env, compiler_scratch or Path(env["TMPDIR"]), transfer)
    if "sdk/steady/one" in subjects:
        with package_environment("sdk", compiler_scratch) as env:
            rows["sdk/steady/one"] = run_sdk_counts(compiler, logs, env, compiler_scratch, sdk)
    if "durable/retry" in subjects:
        rows["durable/retry"] = run_durable_counts(compiler, logs, compiler_scratch)
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("check", "seed", "nightly", "s4"))
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--commit")
    parser.add_argument("--baseline-locks", type=Path,
                        help="Read the selected baseline's lock files from a dispatched source kit")
    parser.add_argument("--logs", type=Path)
    user_cache = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    parser.add_argument("--test-cache", type=Path,
                        default=user_cache / "hirsel/core-packages/test-results")
    parser.add_argument("--compiler-scratch", type=Path,
                        help="Parent directory for build stores and caches. Law scratch uses "
                             "HIRSEL_LAWS_SCRATCH_DIR or /dev/shm.")
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument("--packages", nargs="+",
                           help="Check these workspace members or fixtures, or run these nightly members alone")
    selection.add_argument("--pinset", help="Run only this nightly external cohort")
    parser.add_argument("--jobs", type=int, default=CHECK_JOBS,
                        help=f"For check, how many packages run at once (default {CHECK_JOBS})")
    parser.add_argument("--progress", type=Path,
                        help="For check, append the plan and each finished package to this file")
    args = parser.parse_args()
    if args.mode != "check" and args.logs is None:
        parser.error("--logs is required for seed, nightly and s4")
    if args.baseline_locks is not None and (args.mode != "nightly" or args.commit is None):
        parser.error("--baseline-locks requires a nightly --commit")
    if args.packages is not None and args.mode not in ("check", "nightly"):
        parser.error("--packages requires check or nightly")
    if args.pinset is not None and args.mode != "nightly":
        parser.error("--pinset requires nightly")
    if args.progress is not None and args.mode != "check":
        parser.error("--progress requires check")
    if args.jobs < 1:
        parser.error("--jobs takes a positive count")
    args.compiler = args.compiler.absolute()
    args.test_cache = args.test_cache.absolute()
    if args.logs is not None:
        args.logs = args.logs.absolute()
    commit = None
    if args.baseline_locks is not None:
        if re.fullmatch(r"[0-9a-f]{40}", args.commit) is None or not args.baseline_locks.is_dir():
            parser.error("a dispatched baseline needs a full commit SHA and a lock directory")
        args.baseline_locks = args.baseline_locks.resolve()
        commit = args.commit
    elif args.commit:
        commit = subprocess.check_output(
            ["git", "rev-parse", "--verify", f"{args.commit}^{{commit}}"], cwd=ROOT, text=True,
        ).strip()
    builds = nullcontext()
    if args.compiler_scratch is not None:
        builds = temporary_scratch("hirsel-law-builds-", args.compiler_scratch.absolute())
    status = 0
    with builds as compiler_scratch:
        if args.mode == "s4":
            collect_s4(args.compiler, args.logs, compiler_scratch)
            return 0
        if args.pinset is not None:
            return run_pins(args, compiler_scratch, pinset=args.pinset)
        selected = lock_packages() if args.mode == "check" else members(args.compiler)
        # The moved law's prior row depends on the full manifest, even when this
        # invocation owns only one shard of the current selection.
        replay_row = moved_replay_row(commit, selected, args.baseline_locks) if args.mode == "nightly" else None
        if args.packages is not None:
            requested = set(args.packages)
            unknown = sorted(requested.difference(selected))
            if unknown:
                raise SystemExit(f"unknown law-lock package(s): {', '.join(unknown)}")
            selected = [member for member in selected if member in requested]
        if args.mode == "check":
            print(f"laws check: {len(selected)} package(s), {min(args.jobs, len(selected))} at once",
                  flush=True)
            return check_packages(args, selected, compiler_scratch)
        for member in selected:
            with package_environment(member, compiler_scratch) as env:
                status |= int(run_package(args, member, env, commit, compiler_scratch, replay_row) != 0)
        if args.mode == "nightly" and args.packages is None:
            status |= run_pins(args, compiler_scratch)
    return status


if __name__ == "__main__":
    for signum in SHUTDOWN_SIGNALS:
        signal.signal(signum, exit_on_signal)
    sys.exit(main())
