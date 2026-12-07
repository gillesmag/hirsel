#!/usr/bin/env python3
"""Standalone runner for Fleet T1/T2 formal specs and proofs (opt-in, not pre-push).

Checks, by module (--module, a proofs/cells.py cell; --list prints them):
  1. TLC bounded model checks with a witness and a negative control each: FleetMove
     (competing-permit witness, stale-ORIGIN control) and FleetControl (Adopt witness,
     pair-only claim control).
  2. TLC NDJSON trace validation of proofs/fleet/TraceFleetMove.tla against SM1 traces.
  3. Quint typecheck, randomized invariant check, and ITF MBT trace generation on fleet_move.qnt.
  4. Veil (Lean 4) all-N inductive fencing proof in proofs/fleet/FleetMoveVeil.lean.

External toolchains live under ~/.local/opt/fleet-formal and /tmp/ref-veil (never in the repo),
pinned in proofs/formal_tools.py.
"""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import formal_tools  # noqa: E402

HERE = Path(__file__).resolve().parent
TRACE_TEST = "hirsel.ai/fleet@1/laws/sim_sm1_trace_export_ndjson_and_itf"


def run(cmd, cwd):
    print(f"+ {' '.join(str(c) for c in cmd)}", flush=True)
    res = subprocess.run(cmd, cwd=cwd)
    if res.returncode != 0:
        raise SystemExit(res.returncode)


# module: (witness the bounded run must reach, the only invariant its negative control violates)
TLC_MODULES = {
    "FleetMove": ("NoCompetingPermitWinner", "OriginEpochMatchesHead"),
    "FleetControl": ("NoAdoptApplied", "AdoptReplacesWatchedHead"),
}


def check_tlc(module):
    witness, negative = TLC_MODULES[module]
    with tempfile.TemporaryDirectory(prefix="tlc-fleet-") as meta:
        command = ["java", "-Xmx1g", "-XX:+UseParallelGC", "-cp", formal_tools.tlc_classpath(),
                   "tlc2.TLC", "-noGenerateSpecTE", "-deadlock"]
        run([*command, "-workers", "4", "-metadir", f"{meta}/{module}",
             "-config", f"{module}.cfg", f"{module}.tla"], cwd=HERE)
        print(f"PASS {module} bounded exploration", flush=True)
        expect_invariant(command, meta, module, "Witness", witness)
        expect_invariant(command, meta, module, "Negative", negative, exhaustive=True)


def expect_invariant(command, meta, module, config, invariant, exhaustive=False):
    options = ["-continue"] if exhaustive else []
    result = subprocess.run(
        [*command, *options, "-workers", "1", "-metadir", f"{meta}/{module}{config}",
         "-config", f"{module}{config}.cfg", f"{module}.tla"],
        cwd=HERE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
    )
    output = result.stdout
    errors = set(re.findall(r"^Error: (.+)$", output, re.MULTILINE))
    errors.discard("The behavior up to this point is:")
    complete = re.search(r"^\d+ states generated, \d+ distinct states found, 0 states left on queue\.$",
                         output, re.MULTILINE)
    # TLC exits 12 on the first invariant failure, or 0 after exhausting -continue.
    status = result.returncode == 0 and complete if exhaustive else result.returncode == 12
    if not status or errors != {f"Invariant {invariant} is violated."}:
        print(output, file=sys.stderr)
        raise SystemExit(f"{module}{config}: expected exactly the {invariant} violation")
    print(f"PASS {module}{config}: TLC reached {invariant}", flush=True)


def trace_from_tests(report):
    envelope = json.loads(report.read_text())
    body = envelope["result"] if envelope.get("v") == 2 else envelope
    tests = body["tests"]
    rows = [row for row in tests if row.get("definition") == TRACE_TEST]
    if len(rows) != 1:
        raise ValueError(f"expected one result for {TRACE_TEST}")
    row = rows[0]
    if row.get("passed") is not True or row.get("source") != "executed":
        raise ValueError(f"{TRACE_TEST} must pass in a fresh execution")
    return row["stdout"]


def u64(value):
    if type(value) is not int or not 0 <= value < (1 << 64):
        raise ValueError(f"expected a u64, got {value!r}")
    return value


def normalize_trace(trace):
    places = {}
    holders = {}
    seed = None
    for index, line in enumerate(trace.splitlines()):
        try:
            row = json.loads(line)
            if u64(row["index"]) != index:
                raise ValueError(f"expected contiguous index {index}, got {row['index']}")
            if index == 0:
                seed = u64(row["seed"])
            if u64(row["seed"]) != seed:
                raise ValueError(f"expected seed {seed}, got {row['seed']}")
            state = row["state"]
            place = u64(state["place_id"])
            names = holders.setdefault(place, {})

            def holder_name(holder):
                key = (u64(holder["lo"]), u64(holder["hi"]))
                return names.setdefault(key, len(names) + 1)

            state["holder"] = holder_name(state["holder"])
            event = row["event"]
            if event["tag"] in ("Sm1AuthPrimary", "Sm1AuthRecovery"):
                claim = event["value"][1]
            elif event["tag"] == "Sm1SpawnContinue":
                claim = event["value"]
            elif event["tag"] == "Sm1ExecCas":
                claim = event["value"][0]
            else:
                claim = None
            if claim is not None:
                expect = claim["expect"]
                expect["holder"] = holder_name(expect["holder"])
            places.setdefault(place, []).append(row)
        except (KeyError, IndexError, TypeError, ValueError) as error:
            raise ValueError(f"SM1 step {index}: {error}") from error
    if not places:
        raise ValueError("empty SM1 capture")
    return places


def replay_place(place, rows, cp, work):
    path = work / f"place-{place}.ndjson"
    path.write_text("".join(json.dumps(row) + "\n" for row in rows))
    result = subprocess.run(
        ["java", "-Xmx1g", "-XX:+UseParallelGC", "-cp", cp, "tlc2.TLC",
         "-noGenerateSpecTE", "-workers", "1", "-metadir", str(work / f"meta-{place}"),
         "-config", "TraceFleetMove.cfg", "TraceFleetMove.tla"],
        cwd=HERE, env={**os.environ, "TRACE_FILE": str(path)}, capture_output=True, text=True,
    )
    output = result.stdout + result.stderr
    depth = re.search(r"depth of the complete state graph search is (\d+)", output)
    if result.returncode == 0 and depth and int(depth[1]) == len(rows) + 1:
        return None
    cursors = re.findall(r"^(?:/\\ )?l = (\d+)$", output, re.MULTILINE)
    invariant = re.search(r"Invariant (\w+) is violated", output)
    if cursors and (invariant or "Deadlock reached" in output):
        # A deadlock leaves l at the unconsumed row. An invariant failure
        # happens in the state reached after consuming the offending row.
        cursor = int(cursors[-1])
        rejected = cursor - 1 if invariant else cursor
        if 1 <= rejected <= len(rows):
            row = rows[rejected - 1]
            reason = f"invariant {invariant[1]}" if invariant else "no matching model transition"
            return row["index"], f"Place {place}, {row['event']['tag']}: {reason}"
    print(output, file=sys.stderr)
    raise ValueError(f"Place {place}: TLC did not verify consumption of all {len(rows)} rows")


def check_trace(trace, report):
    try:
        places = normalize_trace(trace_from_tests(report) if report else trace.read_text())
        cp = formal_tools.tlc_classpath()
        with tempfile.TemporaryDirectory(prefix="tlc-fleet-trace-") as work:
            failures = [replay_place(place, rows, cp, Path(work)) for place, rows in places.items()]
        first = min((failure for failure in failures if failure is not None), default=None)
        if first:
            index, reason = first
            raise ValueError(f"first rejected step {index} (zero-based), {reason}")
    except (IndexError, KeyError, OSError, TypeError, ValueError) as error:
        raise SystemExit(f"Fleet law red (SM1 trace): {error}") from error
    print(f"PASS Fleet SM1 trace: {sum(map(len, places.values()))} rows across {len(places)} Place(s)", flush=True)


def check_quint():
    quint = formal_tools.quint()
    run([quint, "typecheck", "fleet_move.qnt"], cwd=HERE)
    run(
        [quint, "run", "fleet_move.qnt",
         "--invariant=all_invariants", "--max-samples=500", "--max-steps=25"],
        cwd=HERE,
    )
    with tempfile.TemporaryDirectory(prefix="quint-fleet-") as out:
        itf = Path(out) / "fleet_mbt.itf.json"
        run(
            [quint, "run", "fleet_move.qnt",
             "--mbt", "--max-samples=10", "--max-steps=12", f"--out-itf={itf}"],
            cwd=HERE,
        )


def check_veil():
    veil = formal_tools.veil()
    target = veil / "Examples" / "FleetMoveVeil.lean"
    shutil.copy2(HERE / "FleetMoveVeil.lean", target)
    run(["lake", "build", "Examples.FleetMoveVeil"], cwd=veil)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    trace = parser.add_mutually_exclusive_group()
    trace.add_argument("--trace", type=Path, help="NDJSON trace for TraceFleetMove")
    trace.add_argument("--trace-from-tests", type=Path, help="JSON report of a fresh three-host SM1 law run")
    parser.add_argument("--trace-only", action="store_true", help="run only the SM1 trace replay")
    checks = formal_tools.Checks.from_args(parser)
    args = parser.parse_args()
    checks.configure(args)
    started = time.monotonic()
    if args.trace_only:
        check_trace(args.trace or HERE / "sample_trace.ndjson", args.trace_from_tests)
        return 0
    for module in TLC_MODULES:
        if checks.want(module, f"tlc/{module}"):
            check_tlc(module)
    if checks.want("FleetMove", "trace"):
        check_trace(args.trace or HERE / "sample_trace.ndjson", args.trace_from_tests)
    if checks.want("Quint", "quint/fleet_move.qnt"):
        check_quint()
    if checks.want("Veil", "veil/FleetMoveVeil.lean"):
        check_veil()
    # Each check exits on its first red, so reaching here means every selected check passed.
    return checks.finish([], started)


if __name__ == "__main__":
    sys.exit(main())
