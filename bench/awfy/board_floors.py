#!/usr/bin/env python3
"""Derive per-row noise floors from A/A counter-tier boards measured at one commit.

The weekly A/A job (tools/board-aa-floors.sh) runs the counter tier several times at one
origin/main commit on the board host and writes floors.json: for each counter row and
numeric metric, the spread between the lowest and highest run as a percentage of the
lowest. The nightly gates do not read it yet; it is the evidence for replacing the fixed
+2% and +5% limits and for gating cycles and cache misses.
"""
import argparse
import json
import os
from pathlib import Path
import sys

import board_counters
import receipt

MINIMUM_RUNS = 3


def numeric(value):
    return type(value) in (int, float) and value >= 0


def derive(reports):
    """Return floors.json for complete A/A runs: same commit, same counter identity."""
    if len(reports) < MINIMUM_RUNS:
        raise ValueError(f"A/A floors need at least {MINIMUM_RUNS} runs, got {len(reports)}")
    first = reports[0]
    for report in reports:
        if (report["commit"], report["counter_identity"]) != (first["commit"], first["counter_identity"]):
            raise ValueError("A/A runs must share one commit and counter identity")
    floors = {}
    unmeasured = []
    for goal, names in board_counters.EXPECTED.items():
        for name in names:
            samples = []
            for report in reports:
                row = next((row for row in report["rows"] if (row["goal"], row["row"]) == (goal, name)), None)
                if row is None or row["status"] != "ok":
                    break
                samples.append(row["samples"]["hirsel"])
            if len(samples) != len(reports):
                unmeasured.append(f"{goal}/{name}")
                continue
            metrics = {}
            for metric in sorted(set.intersection(*(set(sample) for sample in samples))):
                values = [sample[metric] for sample in samples]
                if metric == "status" or not all(numeric(value) for value in values):
                    continue
                low, high = min(values), max(values)
                metrics[metric] = 0.0 if high == low else (100 * (high - low) / low if low else None)
            floors[f"{goal}/{name}"] = metrics
    return {"commit": first["commit"], "counter_identity": first["counter_identity"], "runs": len(reports),
            "floors": floors, "unmeasured": unmeasured}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path, help="floors.json to replace")
    parser.add_argument("runs", type=Path, nargs="+", help="counter-tier board output directories")
    args = parser.parse_args()
    try:
        document = derive([receipt.read(run / "board.json") for run in args.runs])
    except (*receipt.INVALID_RECEIPT, ArithmeticError) as error:
        print(f"board_floors: {error}", file=sys.stderr)
        return 1
    staging = args.out.with_name(f".{args.out.name}.{os.getpid()}")
    staging.write_text(json.dumps(document, indent=2, sort_keys=True) + "\n")
    staging.replace(args.out)
    print(f"{args.out}: {len(document['floors'])} rows, {len(document['unmeasured'])} unmeasured")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
