#!/usr/bin/env python3
"""Runner for the Runner output-gate model (opt-in, not pre-push).

Checks, in order:
  1. Baseline: RunnerGate.tla under RUNNER-SPEC H1-H4 and V2-V4 with the
     completion-clocked seal, every invariant, no error.
  2. Mutants: every line of mutants.txt must be caught by its named invariant.
  3. Reachability witnesses: each behaviour the group loop adds (a join
     released with its worker, a commitless answer held behind `seen`, a group
     whose commits span two writes, a group closed while a write is in flight,
     a duplicate answered from a recovered record) must occur.

A check passes only on the expected outcome: "pass" needs TLC's "No error has
been found", a mutant or witness needs "Invariant <name> is violated". State
counts are printed, never asserted. TLC lives under ~/.local/opt/fleet-formal
(never in the repo), as for proofs/store and proofs/fleet.
"""

import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from formal_tools import tlc_classpath  # noqa: E402

HERE = Path(__file__).resolve().parent
WORKERS = str(min(8, os.cpu_count() or 1))

# Two streams of two positions, six client sends and one crash: both streams
# can commit, join, resend a duplicate and cross a reopen in one behaviour.
BOUNDS = {"gate": {"NStreams": "2", "MaxPos": "2", "MaxSend": "6", "MaxCrash": "1"}}
INVARIANTS = {"RunnerGate": ["NoByteBeforeDurable", "CommitlessAfterSeen", "ReleaseInCommitOrder",
                             "AtMostOnceEffect", "DuplicateEqualsStored"]}
BASELINES = [("gate", "RunnerGate", "gate")]
COVERS = [("NoJoinReleased", "RunnerGate", "gate"), ("NoCommitlessHeld", "RunnerGate", "gate"),
          ("NoSplitGroup", "RunnerGate", "gate"), ("NoRunAhead", "RunnerGate", "gate"),
          ("NoRecoveredDuplicate", "RunnerGate", "gate")]


def tlc(module, mutant, bounds, invariants, tmp):
    tag = f"{module}-{mutant}-{bounds}-{'-'.join(invariants) if len(invariants) == 1 else 'all'}"
    cfg = Path(tmp) / f"{tag}.cfg"
    lines = ["SPECIFICATION Spec", "CONSTANTS"]
    lines += [f"    {k} = {v}" for k, v in BOUNDS[bounds].items()]
    lines += [f'    Mutant = "{mutant}"', "INVARIANTS"]
    lines += [f"    {i}" for i in invariants]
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
    return "No error has been found" in out, re.findall(r"Invariant (\w+) is violated", out), stats, out


def main():
    failures = []
    started = time.monotonic()
    with tempfile.TemporaryDirectory(prefix="tlc-runner-") as tmp:
        print("== baselines (every invariant holds)", flush=True)
        for name, module, bounds in BASELINES:
            ok, _, stats, out = tlc(module, "none", bounds, INVARIANTS[module], tmp)
            print(f"  {'PASS' if ok else 'FAIL'}  {name}: {stats}", flush=True)
            if not ok:
                failures.append(name)
                print(out[-6000:], file=sys.stderr)

        print("== mutants (each caught by its invariant)", flush=True)
        seeded = caught = 0
        for raw in (HERE / "mutants.txt").read_text().splitlines():
            if not raw.strip() or raw.startswith("#"):
                continue
            module, mutant, bounds, inv = raw.split()[:4]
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
            _, violated, stats, _ = tlc(module, "none", bounds, [inv], tmp)
            hit = inv in violated
            print(f"  {'REACHED' if hit else 'UNREACHED'}  {inv}; {stats}", flush=True)
            if not hit:
                failures.append(f"cover/{inv}")

    print(f"== {'FAILED: ' + ', '.join(failures) if failures else 'all checks passed'} "
          f"({time.monotonic() - started:.0f}s)", flush=True)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
