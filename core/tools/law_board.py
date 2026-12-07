#!/usr/bin/env python3
"""Run the core workspace's law suites and collect S4 counts.

`workspace` runs every workspace member's suite with `--laws --rerun` and names each red with one
label, written to `--labels` as a JSON list (tier N's ci/nightly compares them with
tools/ci/known-reds.toml):

    law:<package>@<major>/<module>/<law>   a law row that did not pass on a fresh execution
    law:<package>@<major>/<refusal path>   a refusal case that did not refuse as written
    law:<package>@<major>:infra            the member failed with no failing row to name: it
                                           crashed, ran out of memory, or wrote no or a bad report
    law:board:infra                        the board did not finish, or no member completed a
                                           test body

A member that declares no tests (exit 2 with an empty report) is green. The board exits nonzero
iff it names a label. `--part I/N` runs the sorted members `[I - 1 :: N]` and writes the number of
them that completed a test body to `--bodies` instead of judging that itself: a part may hold only
members that declare no tests, so tier N (tools/ci/tiers.py) checks the union of its parts. `nightly` also runs the pinned external revisions declared by
external_pins.COHORTS. `s4` collects the S4 counts."""

import argparse
from contextlib import contextmanager
from datetime import date
import json
import math
import os
from pathlib import Path
import shutil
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
try:
    from tools.lib import hcfg
except ModuleNotFoundError:
    sys.path.insert(0, str(ROOT))
    from tools.lib import hcfg

WORKSPACE = ROOT / "core" / "programs"
S4_COUNTS = {
    "transfer/body": {"fetches": 8192, "puts": 8192, "admissions": 4096},
    "sdk/steady/one": {"argumentEncodes": 1, "resultDecodes": 1, "callEncodes": 1,
                       "batchDecodes": 1, "sends": 1, "clones": 0, "logicalWrites": 4},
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
}
SHUTDOWN_SIGNALS = (signal.SIGTERM, signal.SIGINT)
BOARD_INFRA = "law:board:infra"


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
def removed(path):
    """A Store deleted once its member finishes. Stores reach many GiB."""
    try:
        yield path
    finally:
        shutil.rmtree(path, ignore_errors=True)


def default_compiler_store(env=None):
    source = os.environ if env is None else env
    explicit = source.get("HIRSEL_CACHE_DIR")
    if explicit is not None:
        if not Path(explicit).is_absolute():
            raise ValueError("HIRSEL_CACHE_DIR must be absolute")
        return Path(explicit)
    xdg = source.get("XDG_CACHE_HOME")
    if xdg and Path(xdg).is_absolute():
        base = Path(xdg)
    else:
        base = Path(source.get("HOME") or Path.home()) / ".cache"
    return base / "hirsel/store"


@contextmanager
def package_environment(member, compiler_scratch=None):
    prefix = f"hirsel-laws-{member.replace('/', '-')}-"
    parent = os.getenv("HIRSEL_LAWS_SCRATCH_DIR", "/dev/shm")
    scratch_owner.sweep_orphaned(prefix, parent)
    with temporary_scratch(scratch_owner.owner_prefix(prefix), parent) as scratch:
        yield os.environ | {"TMPDIR": str(scratch)}


def parse_part(spec):
    """A 1-based `I/N` part selector with `1 <= I <= N`."""
    try:
        index, total = (int(value) for value in spec.split("/"))
    except ValueError:
        index = total = 0
    if not 1 <= index <= total:
        raise argparse.ArgumentTypeError(f"invalid part {spec!r}: expected I/N with 1 <= I <= N")
    return index, total


def members(compiler):
    return hcfg.read(WORKSPACE / "hirsel.hcfg", "pkg_v1.Workspace", compiler)["members"]


def run_test_report(command, env, output, errors):
    output.write_bytes(b"")
    env = env | {"HIRSEL_LAW_REPORT": str(output)}
    with errors.open("w") as stderr:
        start_ns = time.monotonic_ns()
        status = subprocess.run(command, cwd=ROOT, env=env, stdout=stderr, stderr=stderr).returncode
        wall_ns = time.monotonic_ns() - start_ns
    try:
        report, phases = read_test_report(output)
    except ValueError as error:
        # One member's unreadable report fails that member, not the members after it.
        print(f"  {error}", flush=True)
        return status or 1, {}
    render_timing(report, phases, wall_ns)
    if not report:
        print("  test report incomplete", flush=True)
    return status or int(not report), report


def package_id(manifest):
    """`name@major` from a package manifest: the prefix of its law definitions."""
    return f"{manifest['name']}@{manifest['version'].split('.')[0]}"


def law_labels(package, status, report):
    """The red labels of one member's fresh `--rerun` run: one per row that did not pass on a fresh
    verdict (executed, or a checked refusal case), else `law:<package>:infra` when the member still
    failed. An empty report with exit 2 is a member that declares no tests."""
    rows = report.get("tests") or []
    if status == 2 and report.get("tests") == []:
        return []
    red = sorted({row.get("definition") or "?" for row in rows
                  if row.get("passed") is not True or row.get("source") not in ("executed", "checked")})
    labels = [f"law:{name}" if name.startswith(f"{package}/") else f"law:{package}/{name}" for name in red]
    return labels or ([f"law:{package}:infra"] if status or not rows else [])


def run_package(args, member, env, compiler_scratch):
    package = WORKSPACE / member
    inputs = [str(package), "--libraries", str(ROOT / "core")]
    logs = args.logs / member
    logs.mkdir(parents=True, exist_ok=True)
    command = [str(args.compiler), "test", *inputs,
               "--laws", "--json", "--test-timeout", "300",
               "--test-cache", str(args.test_cache), "--store", str(compiler_scratch / member)]
    manifest = hcfg.read(package / "hirsel.hcfg", "pkg_v1.Package", args.compiler)
    if hcfg.option(manifest["tests"]) is None:
        command += ['--set', 'tests.root_limit=67108864']
    for grant in FOREIGN_GRANTS.get(member, ()):
        command += ["--grant", grant]
    with removed(compiler_scratch / member):
        if args.mode != "workspace":
            return run_tests(member, command, env, logs)
        status, report = run_test_report(command + ["--rerun"], env, logs / "tests.jsonl",
                                         logs / "stderr.log")
    labels = law_labels(package_id(manifest), status, report)
    print(f"{member}: {'no tests' if status == 2 and not labels else f'exit {status}'}", flush=True)
    for label in labels:
        print(f"  red {label}", flush=True)
    if labels:
        print((logs / "stderr.log").read_text(), file=sys.stderr, end="")
    return labels


def run_tests(label, command, env, logs):
    """Run a package and, if it used the pass cache, repeat one cached test."""
    status, report = run_test_report(command, env, logs / "tests.jsonl", logs / "stderr.log")
    empty = status == 2 and report.get("tests") == []
    print(f"{label}: {'no tests' if empty else f'exit {status}'}", flush=True)
    cached = sorted(row["definition"] for row in report.get("tests", [])
                    if row.get("source") == "cached")
    if cached:
        test = cached[date.today().toordinal() % len(cached)]
        print(f"  repeat {test}", flush=True)
        repeated, _ = run_test_report(command + ["--exact", test, "--rerun"], env,
                                      logs / "repeat.jsonl", logs / "repeat.stderr")
        status = status or repeated
    return 0 if empty else status


def run_pins(args, compiler_scratch, cohorts=external_pins.COHORTS, pinset=None):
    """Build and test every pinned external library revision with this compiler.

    Each member runs from its pinned commit under frozen resolution: its package lock
    must be current."""
    with package_environment("pins", compiler_scratch) as env, \
            removed(compiler_scratch / "pins-packages") as store, removed(compiler_scratch / "pins") as checkouts:
        try:
            members = external_pins.pinned_members(args.compiler, cohorts)
            if pinset is not None:
                members = [member for member in members if member.pinset == pinset]
                if not members:
                    raise ValueError(f"no external members in {pinset}")
            located = external_pins.materialize(args.compiler, members, checkouts, store, env, cohorts)
        except (external_pins.PinError, OSError, subprocess.SubprocessError, ValueError) as problem:
            print(f"pins: {problem}", flush=True)
            return 1
        status = 0
        for member, directory in located:
            logs = args.logs / "pins" / member.label
            logs.mkdir(parents=True, exist_ok=True)
            frozen = ["--frozen", "--package-store", str(store)]
            command = [str(args.compiler), "test", str(directory), *frozen,
                       "--laws", "--json", "--test-timeout", "300", "--test-cache", str(args.test_cache)]
            with removed(compiler_scratch / "pins-builds" / member.label) as build:
                tested = run_tests(member.label, command + ["--store", str(build)], env, logs)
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
        with output.open("w") as stdout, removed(compiler_scratch / "sdk") as store:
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
            with package_environment(package, compiler_scratch) as env, \
                    removed(compiler_scratch / package) as store:
                command = [compiler, "test", WORKSPACE / package, "--libraries", ROOT / "core",
                           "--backend", "cranelift", "--json", "--rerun", "--test-timeout", "300",
                           "--store", store]
                for case in expected:
                    command += ["--exact", case]
                with output.open("w") as stdout, output.with_suffix(".stderr").open("w") as stderr:
                    status = subprocess.run(command, cwd=ROOT, env=env, stdout=stdout, stderr=stderr).returncode
            tests = json.loads(output.read_text())["result"]["tests"]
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
        # A failed producer's own cause outranks the parse error of the evidence it never printed.
        return row | {"reason": error or f"invalid fixed transfer evidence ({problem})"}
    row["counts"] = counts
    row["observations"] = observations
    failures = [f"{metric}={counts[metric]}, expected {target}" for metric, target in expected.items()
                if counts[metric] != target]
    if failures:
        return row | {"status": "failed", "reason": ", ".join(failures)}
    if evidence["status"] == "failed":
        return row | {"status": "failed",
                      "reason": evidence.get("reason") or error or "fixed transfer producer reported failure"}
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
        # The producer reads its sources and helpers from this checkout; the fixture holds only built
        # inputs, and a dispatched fixture is a dereferenced copy outside any checkout.
        command = [sys.executable, ROOT / "bench/store-transfer/producer.py",
                   "--compiler", compiler, "--runtime", fixture / "libhirsel_core_rt.a",
                   "--node", fixture / "node/bin/node", "--typescript", fixture / "typescript.tgz",
                   "--node-types", fixture / "node-types.tgz", "--undici-types", fixture / "undici-types.tgz",
                   "--out", Path(env["TMPDIR"]) / "transfer-producer",
                   "--compile-store", scratch / "transfer-compile-store"]
        with output.open("w") as stdout, output.with_suffix(".stderr").open("w") as stderr, \
                removed(scratch / "transfer-compile-store"):
            status = subprocess.run(command, cwd=ROOT, stdout=stdout, stderr=stderr, env=env).returncode
        if status:
            lines = output.with_suffix(".stderr").read_text(errors="replace").split("\n")
            cause = next((line.strip() for line in reversed(lines) if line.strip()), "no stderr")
            error = f"fixed transfer producer exit {status}: {cause[:300]}. See the nightly log."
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
            rows["transfer/body"] = run_transfer_counts(compiler, logs, env, compiler_scratch, transfer)
    if "sdk/steady/one" in subjects:
        with package_environment("sdk", compiler_scratch) as env:
            rows["sdk/steady/one"] = run_sdk_counts(compiler, logs, env, compiler_scratch, sdk)
    if "durable/retry" in subjects:
        rows["durable/retry"] = run_durable_counts(compiler, logs, compiler_scratch)
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("nightly", "workspace", "s4"))
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--logs", type=Path, required=True)
    parser.add_argument("--test-cache", type=Path,
                        default=default_compiler_store())
    parser.add_argument("--labels", type=Path, help="workspace: write the red labels here as a JSON list")
    parser.add_argument("--compiler-scratch", type=Path, default=Path.home() / ".cache/hirsel-scratch",
                        help="Disk directory for the run's Stores, each deleted when its member "
                             "finishes. A law's TMPDIR uses HIRSEL_LAWS_SCRATCH_DIR or /dev/shm.")
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument("--packages", nargs="+", help="Run these nightly members alone")
    selection.add_argument("--pinset", help="Run only this nightly external cohort")
    parser.add_argument("--part", type=parse_part, metavar="I/N",
                        help="workspace: run only the sorted members [I - 1 :: N]")
    parser.add_argument("--bodies", type=Path,
                        help="workspace --part: write the count of members that completed a test body here")
    args = parser.parse_args()
    if args.packages is not None and args.mode != "nightly":
        parser.error("--packages requires nightly")
    if args.pinset is not None and args.mode != "nightly":
        parser.error("--pinset requires nightly")
    if args.labels is not None and args.mode != "workspace":
        parser.error("--labels requires workspace")
    if args.part is not None and args.mode != "workspace":
        parser.error("--part requires workspace")
    if (args.part is None) != (args.bodies is None):
        parser.error("--part and --bodies go together")
    args.compiler = args.compiler.absolute()
    args.test_cache = args.test_cache.absolute()
    args.logs = args.logs.absolute()
    # Stores grow to many GiB, so they stay on disk, never in the tmpfs TMPDIR.
    parent = args.compiler_scratch.absolute()
    parent.mkdir(parents=True, exist_ok=True)
    scratch_owner.sweep_orphaned("law-board-", parent)
    status = 0
    with temporary_scratch(scratch_owner.owner_prefix("law-board-"), parent) as compiler_scratch:
        if args.mode == "s4":
            rows = collect_s4(args.compiler, args.logs, compiler_scratch)
            args.logs.mkdir(parents=True, exist_ok=True)
            (args.logs / "s4.json").write_text(json.dumps(rows, indent=2, sort_keys=True) + "\n")
            if not rows:
                print("s4: collected no subjects", file=sys.stderr)
                return 1
            bad = {subject: row for subject, row in rows.items() if row.get("status") != "ok"}
            for subject, row in bad.items():
                reason = row.get("reason") or row.get("status", "unknown")
                print(f"s4 {subject}: {row.get('status', 'unknown')}: {reason}", file=sys.stderr)
            return 1 if bad else 0
        if args.pinset is not None:
            return run_pins(args, compiler_scratch, pinset=args.pinset)
        selected = members(args.compiler)
        if args.packages is not None:
            requested = set(args.packages)
            unknown = sorted(requested.difference(selected))
            if unknown:
                raise SystemExit(f"unknown workspace member(s): {', '.join(unknown)}")
            selected = [member for member in selected if member in requested]
        if args.part is not None:
            index, total = args.part
            selected = sorted(selected)[index - 1::total]
        if args.mode == "workspace":
            def publish(found):
                if args.labels is not None:
                    args.labels.write_text(json.dumps(found, indent=1) + "\n")
            # Until the board finishes, its list ends in law:board:infra: a board cut off at any
            # member keeps the reds it already named and is never green.
            labels = []
            publish([BOARD_INFRA])
            for member in selected:
                with package_environment(member, compiler_scratch) as env:
                    labels += run_package(args, member, env, compiler_scratch)
                publish(labels + [BOARD_INFRA])

            def tests(member):
                try:
                    return read_test_report(args.logs / member / "tests.jsonl")[0].get("tests")
                except ValueError:
                    return None
            bodies = sum(bool(tests(member)) for member in selected)
            if args.bodies is not None:
                args.bodies.write_text(f"{bodies}\n")
            elif not bodies:
                print("workspace: no completed test bodies", file=sys.stderr)
                labels.append(BOARD_INFRA)
            publish(labels)
            return int(bool(labels))
        for member in selected:
            with package_environment(member, compiler_scratch) as env:
                status |= int(run_package(args, member, env, compiler_scratch) != 0)
        if args.packages is None:
            status |= run_pins(args, compiler_scratch)
    return status


if __name__ == "__main__":
    for signum in SHUTDOWN_SIGNALS:
        signal.signal(signum, exit_on_signal)
    sys.exit(main())
