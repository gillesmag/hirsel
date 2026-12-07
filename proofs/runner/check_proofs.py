#!/usr/bin/env python3
"""Runner for the Runner models (opt-in, not pre-push).

Checks, in order:
  1. Baselines: RunnerGate.tla under RUNNER-SPEC H1-H4 and V2-V4 with the
     completion-clocked seal, and RunnerCredit.tla under §3.1 "Call credit",
     every invariant, and OldestServed under fairness on the one-item bound;
     no error.
  2. Mutants: every line of mutants.txt must be caught by its named invariant
     or temporal property.
  3. Reachability witnesses: each behaviour the group loop adds (a join
     released with its worker, a commitless answer held behind `seen`, a group
     whose commits span two writes, a group closed while a write is in flight,
     a duplicate answered from a recovered record) and each credit rule (a
     reclaim reduction, a one-item grant above share, a WindowRefused, a running
     forfeit timer) must occur.
  4. Gate traces (TraceRunnerGate.tla): the head's own steps, printed by
     test_runner_gate_trace, must each be a RunnerGate action, and the trace a
     head mutant in mutants.txt printed must be refused. --trace-only runs just
     these; --trace-from-tests takes the trace from a `hirsel test --json` report.

A check passes only on the expected outcome: "pass" needs TLC's "No error has
been found", a mutant or witness needs "Invariant <name> is violated", or for a
temporal property "Temporal property <name> was violated". State counts are
printed, never asserted. TLC lives under ~/.local/opt/fleet-formal
(never in the repo), as for proofs/store and proofs/fleet.
"""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from formal_tools import Checks, tlc_classpath  # noqa: E402

HERE = Path(__file__).resolve().parent
WORKERS = str(min(8, os.cpu_count() or 1))

# Two streams of two positions, six client sends and one crash: both streams
# can commit, join, resend a duplicate and cross a reopen in one behaviour.
# Credit: three connections under two Callers (README.md "Call credit"); credit-live
# gives each one item, small enough for the temporal property; credit-adverse has
# a socket that stops draining and a client that never forfeits. A value starting
# with "<-" substitutes a definition of the module.
CREDIT = {"Caller": "<- TwoCallers", "Queue": "<- Items", "Stalled": "{}", "Rogue": "{}",
          "WCalls": "3", "WBytes": "4", "SP": "3", "Su": "2", "Sig": "1", "Pool": "9", "Ceil": "7",
          "FrameItem": "8"}
BOUNDS = {"gate": {"NStreams": "2", "MaxPos": "2", "MaxSend": "6", "MaxCrash": "1"},
          "credit": CREDIT, "credit-live": {**CREDIT, "Queue": "<- OneItem"},
          "credit-adverse": {**CREDIT, "Stalled": "{1}", "Rogue": "{2}"}}
INVARIANTS = {"RunnerGate": ["NoByteBeforeDurable", "FrontWatermarkGate", "CommitlessAfterSeen", "ReleaseInCommitOrder",
                             "AtMostOnceEffect", "DuplicateEqualsStored"],
              "RunnerCredit": ["Accounting", "Bounds", "NoBypass", "ShareRestored", "Settled"]}
PROPERTIES = {"RunnerGate": [], "RunnerCredit": ["OldestServed"]}
# (name, module, bounds, temporal properties checked with every invariant)
BASELINES = [("gate", "RunnerGate", "gate", []), ("credit", "RunnerCredit", "credit", []),
             ("credit-live", "RunnerCredit", "credit-live", ["OldestServed"]),
             ("credit-adverse", "RunnerCredit", "credit-adverse", [])]
COVERS = [("NoJoinReleased", "RunnerGate", "gate"), ("NoCommitlessHeld", "RunnerGate", "gate"),
          ("NoSplitGroup", "RunnerGate", "gate"), ("NoRunAhead", "RunnerGate", "gate"),
          ("NoRecoveredDuplicate", "RunnerGate", "gate"), ("NoReclaim", "RunnerCredit", "credit"),
          ("NoGrantAboveShare", "RunnerCredit", "credit"), ("NoRefusal", "RunnerCredit", "credit"),
          ("NoTimer", "RunnerCredit", "credit")]


def tlc(module, mutant, bounds, checks, tmp):
    tag = f"{module}-{mutant}-{bounds}-{'-'.join(checks) if len(checks) == 1 else 'all'}"
    cfg = Path(tmp) / f"{tag}.cfg"
    lines = ["SPECIFICATION Spec", "CONSTANTS"]
    lines += [f"    {k} {v}" if v.startswith("<-") else f"    {k} = {v}" for k, v in BOUNDS[bounds].items()]
    lines += [f'    Mutant = "{mutant}"', "INVARIANTS"]
    lines += [f"    {i}" for i in checks if i not in PROPERTIES[module]]
    properties = [f"    {i}" for i in checks if i in PROPERTIES[module]]
    lines += ["PROPERTIES"] + properties if properties else []
    cfg.write_text("\n".join(lines) + "\n")
    cmd = ["java", "-Xmx2g", "-XX:+UseParallelGC", "-cp", tlc_classpath(), "tlc2.TLC", "-noGenerateSpecTE",
           "-deadlock", "-workers", WORKERS, "-metadir", str(Path(tmp) / f"meta-{tag}"),
           "-config", str(cfg), f"{module}.tla"]
    t0 = time.monotonic()
    res = subprocess.run(cmd, cwd=HERE, capture_output=True, text=True)
    out = res.stdout + res.stderr
    m = re.search(r"([\d,]+) states generated, ([\d,]+) distinct states found", out)
    stats = (f"{m.group(1)} generated, {m.group(2)} distinct" if m else "no state count") + \
        f", {time.monotonic() - t0:.1f}s"
    violated = re.findall(r"(?:Invariant|Temporal property) (\w+) (?:is|was) violated", out)
    if "Temporal properties were violated" in out:
        violated += [i for i in checks if i in PROPERTIES[module]]
    return "No error has been found" in out, violated, stats, out


TRACE_GREEN = HERE / "traces" / "runner-gate-trace-green.ndjson"
TRACE_TEST = "runner@1/runner/test_runner_gate_trace"


def load_trace(path):
    rows = [json.loads(line) for line in Path(path).read_text().splitlines() if line.strip()]
    if not rows:
        raise SystemExit(f"{path}: empty gate trace")
    return rows


def trace_shape(rows):
    """What a conforming trace must exercise to say anything about the gate. Returns the gaps."""
    gaps = []
    fresh = {r["s"] for r in rows if r["kind"] == "execute" and r["mode"] == "fresh"}
    if len(fresh) < 2:
        gaps.append("fewer than two streams commit")
    modes = {(r["mode"], r.get("held")) for r in rows if r["kind"] == "execute"}
    for mode, held, what in (("join", None, "no join"), ("commitless", True, "no commitless answer waits"),
                             ("commitless", False, "no commitless answer leaves at once")):
        if (mode, held) not in modes:
            gaps.append(what)
    # A flight is set by a seal (at the records committed so far) or by the byte cap, so an
    # acknowledgement that ends at no seal of its open shows a cap.
    commits, seals, capped = 0, set(), False
    for r in rows:
        if r["kind"] == "execute" and r["mode"] == "fresh":
            commits += 1
        elif r["kind"] == "seal":
            seals.add(commits)
        elif r["kind"] == "write_done" and r["acked"] not in seals:
            capped = True
        elif r["kind"] == "reopen":
            commits, seals = r["kept"], {r["kept"]}
    if not capped:
        gaps.append("no acknowledgement ends inside a group (the byte cap never handed one)")
    if not any(r["kind"] == "release" and len(r["rows"]) > 1 for r in rows):
        gaps.append("no group releases more than one row")
    if not any(r["kind"] == "reopen" for r in rows):
        gaps.append("no reopen row")
    return gaps


def trace_tlc(path, tmp, locate=True):
    """(conforms, first unmatched row or None, rows, stats) for one gate trace."""
    rows = load_trace(path)
    streams = max(r["s"] for r in rows if "s" in r)
    # A client's position starts at 1 and moves on at each advance row.
    reached = {s: 1 + sum(r["kind"] == "advance" and r["s"] == s for r in rows) for s in range(1, streams + 1)}
    consts = {"NStreams": streams,
              "MaxPos": max([r["p"] for r in rows if "p" in r] + list(reached.values())),
              "MaxSend": sum(r["kind"] == "resend" for r in rows),
              "MaxCrash": sum(r["kind"] == "crash" for r in rows), "Mutant": '"none"'}
    tag = f"trace-{Path(path).stem}"
    cfg = Path(tmp) / f"{tag}.cfg"
    cfg.write_text("SPECIFICATION TraceSpec\nCONSTANTS\n" +
                   "".join(f"    {k} = {v}\n" for k, v in consts.items()) +
                   "INVARIANTS\n    TraceUnfinished\n")
    cmd = ["java", "-Xmx1g", "-XX:+UseParallelGC", "-cp", tlc_classpath(), "tlc2.TLC", "-noGenerateSpecTE",
           "-deadlock", "-workers", "1", "-metadir", str(Path(tmp) / f"meta-{tag}"),
           "-config", str(cfg), "TraceRunnerGate.tla"]
    t0 = time.monotonic()
    res = subprocess.run(cmd, cwd=HERE, capture_output=True, text=True,
                         env={**os.environ, "TRACE_FILE": str(Path(path).resolve())})
    out = res.stdout + res.stderr
    m = re.search(r"([\d,]+) distinct states found", out)
    stats = f"{len(rows)} rows, {m.group(1) if m else '?'} distinct states, {time.monotonic() - t0:.1f}s"
    if "Invariant TraceUnfinished is violated" in out:
        return True, None, rows, stats
    if "No error has been found" not in out:
        print(out[-4000:], file=sys.stderr)
        return False, None, rows, f"TLC did not finish, {stats}"
    return False, first_unmatched(path, rows, tmp) if locate else None, rows, stats


def first_unmatched(path, rows, tmp):
    """The first row no RunnerGate action admits: the end of the shortest refused prefix. Silent
    steps keep TLC's search depth from naming it."""
    lo, hi = 0, len(rows)
    while lo + 1 < hi:
        mid = (lo + hi) // 2
        prefix = Path(tmp) / f"{Path(path).stem}-prefix-{mid}.ndjson"
        prefix.write_text("".join(json.dumps(r) + "\n" for r in rows[:mid]))
        if trace_tlc(prefix, tmp, locate=False)[0]:
            lo = mid
        else:
            hi = mid
    return hi


def row_name(rows, stuck):
    r = rows[stuck - 1]
    return f"row {stuck} ({r['kind']}): {json.dumps({k: r[k] for k in r if k != 'kind'})}"


def trace_from_tests(report, tmp):
    """The trace a fresh run of the trace law printed, from `hirsel test --json`."""
    try:
        envelope = json.loads(Path(report).read_text())
        body = envelope.get("result") or {} if envelope.get("v") == 2 else envelope
        tests = body.get("tests", [])
    except (OSError, ValueError) as e:
        raise SystemExit(f"{report}: no test report ({e})")
    rows = [t for t in tests if t.get("definition") == TRACE_TEST]
    if len(rows) != 1:
        raise SystemExit(f"{report}: no {TRACE_TEST} row")
    row = rows[0]
    if not row.get("passed"):
        raise SystemExit(f"{TRACE_TEST} failed: {row.get('stderr', '')[-2000:]}")
    if row.get("source") != "executed" or not row.get("stdout", "").strip():
        raise SystemExit(f"{TRACE_TEST} did not run fresh (source {row.get('source')}): no trace")
    path = Path(tmp) / "runner-gate-trace-run.ndjson"
    path.write_text(row["stdout"])
    return path


def head_mutants():
    """(mutant, trace) for each mutants.txt line of a head mutant: its recorded trace must be refused."""
    out = []
    for raw in (HERE / "mutants.txt").read_text().splitlines():
        if raw.strip() and not raw.startswith("#") and raw.split()[0] == "TraceRunnerGate":
            out.append((raw.split()[1], HERE / raw.split()[2]))
    return out


def check_traces(green, tmp, failures):
    print("== gate traces (TraceRunnerGate: the head against RunnerGate)", flush=True)
    ok, stuck, rows, stats = trace_tlc(green, tmp)
    gaps = trace_shape(rows)
    print(f"  {'PASS' if ok and not gaps else 'FAIL'}  {Path(green).name} conforms: {stats}", flush=True)
    if not ok:
        failures.append("trace/green")
        if stuck:
            print(f"        no RunnerGate action admits {row_name(rows, stuck)}", flush=True)
    for gap in gaps:
        failures.append("trace/green-shape")
        print(f"        vacuous trace: {gap}", flush=True)
    heads = head_mutants()
    refused = 0
    for mutant, path in heads:
        ok, stuck, rows, stats = trace_tlc(path, tmp)
        refused += not ok
        print(f"  {'REFUSED' if not ok else 'ADMITTED'}  head mutant {mutant} ({path.name}): {stats}", flush=True)
        if stuck:
            print(f"        no RunnerGate action admits {row_name(rows, stuck)}", flush=True)
        if ok:
            failures.append(f"trace/{mutant}")
    print(f"  {refused}/{len(heads)} head mutants refused", flush=True)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--trace", default=str(TRACE_GREEN), help="gate NDJSON trace that must conform")
    ap.add_argument("--trace-from-tests", metavar="JSON",
                    help=f"take the trace from a `hirsel test --json` report of {TRACE_TEST}")
    ap.add_argument("--trace-only", action="store_true", help="run only the gate trace checks")
    checks = Checks.from_args(ap)
    args = ap.parse_args()
    checks.configure(args)
    failures = []
    started = time.monotonic()
    with tempfile.TemporaryDirectory(prefix="tlc-runner-") as tmp:
        if args.trace_only or checks.want("RunnerGate", "traces"):
            check_traces(trace_from_tests(args.trace_from_tests, tmp) if args.trace_from_tests else args.trace,
                         tmp, failures)
        if args.trace_only:
            print(f"== {'FAILED: ' + ', '.join(failures) if failures else 'all checks passed'} "
                  f"({time.monotonic() - started:.0f}s)", flush=True)
            return 1 if failures else 0
        print("== baselines (every invariant holds)", flush=True)
        for name, module, bounds, props in BASELINES:
            if not checks.want(module, f"baseline/{name}"):
                continue
            ok, _, stats, out = tlc(module, "none", bounds, INVARIANTS[module] + props, tmp)
            print(f"  {'PASS' if ok else 'FAIL'}  {name}: {stats}", flush=True)
            if not ok:
                failures.append(name)
                print(out[-6000:], file=sys.stderr)

        print("== mutants (each caught by its invariant)", flush=True)
        seeded = caught = 0
        for raw in (HERE / "mutants.txt").read_text().splitlines():
            if not raw.strip() or raw.startswith("#") or raw.split()[0] == "TraceRunnerGate":
                continue
            module, mutant, bounds, inv = raw.split()[:4]
            if not checks.want(module, f"mutant/{mutant}"):
                continue
            seeded += 1
            _, violated, stats, _ = tlc(module, mutant, bounds, [inv], tmp)
            hit = inv in violated
            caught += hit
            print(f"  {'CAUGHT' if hit else 'SURVIVED'}  {module}/{mutant} by {inv}; {stats}", flush=True)
            if not hit:
                failures.append(f"{module}/{mutant}")
        print(f"  {caught}/{seeded} mutants caught", flush=True)

        print("== reachability witnesses", flush=True)
        for inv, module, bounds in COVERS:
            if not checks.want(module, f"cover/{inv}"):
                continue
            _, violated, stats, _ = tlc(module, "none", bounds, [inv], tmp)
            hit = inv in violated
            print(f"  {'REACHED' if hit else 'UNREACHED'}  {inv}; {stats}", flush=True)
            if not hit:
                failures.append(f"cover/{inv}")

    return checks.finish(failures, started)


if __name__ == "__main__":
    sys.exit(main())
