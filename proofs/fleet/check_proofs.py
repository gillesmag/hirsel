#!/usr/bin/env python3
"""Standalone runner for Fleet T1/T2 formal specs and proofs (opt-in, not pre-push).

Checks, by module (--module, a proofs/cells.py cell; --list prints them):
  1. TLC bounded FleetControl checks, with an Adopt witness and a pair-only claim control.
  2. Veil (Lean 4) all-N inductive fencing proof in proofs/fleet/FleetMoveVeil.lean.

External toolchains live under ~/.local/opt/fleet-formal and /tmp/ref-veil (never in the repo),
pinned in proofs/formal_tools.py.
"""

import argparse
import os
from pathlib import Path
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import formal_tools  # noqa: E402
from lean_check import fleet_veil  # noqa: E402
from tlc import Expect, run_tlc  # noqa: E402

HERE = Path(__file__).resolve().parent


def check_control():
    module = "FleetControl"
    witness, negative = "NoAdoptApplied", "AdoptReplacesWatchedHead"
    with tempfile.TemporaryDirectory(prefix="tlc-fleet-") as meta:
        model = HERE / f'{module}.tla'
        for suffix, expect in (('', Expect()), ('Witness', Expect(violation=witness, witness=True)),
                               ('Negative', Expect(violation=negative, continue_after_violation=True))):
            name = module + suffix
            result, outcome = run_tlc(model, HERE / f'{name}.cfg', Path(meta) / name, heap='1g',
                                      workers=1 if suffix else os.environ.get('TLC_WORKERS', '4'), expect=expect)
            if outcome is None:
                print(result.stdout + result.stderr, file=sys.stderr)
                raise SystemExit(f'{name}: TLC did not produce the expected verdict ({expect})')
            if expect.violation:
                print(f'PASS {name}: TLC reached {expect.violation}', flush=True)
            else:
                print(result.stdout, end='', flush=True)
                print(f'PASS {name} bounded exploration', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    checks = formal_tools.Checks.from_args(parser)
    args = parser.parse_args()
    checks.configure(args)
    started = time.monotonic()
    if checks.want("FleetControl", "tlc/FleetControl"):
        check_control()
    if checks.want("Veil", "veil/FleetMoveVeil.lean"):
        fleet_veil()
    return checks.finish([], started)


if __name__ == "__main__":
    sys.exit(main())
