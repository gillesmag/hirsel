#!/usr/bin/env python3
"""Run one exact Fleet scale law and require a fresh execution."""
import argparse
import json
from pathlib import Path
import subprocess


ROOT = Path(__file__).resolve().parents[2]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path)
    parser.add_argument("--hosts", type=int, choices=(50, 1000), required=True)
    args = parser.parse_args()
    law = f"hirsel.ai/fleet@1/laws/sim_fleet_scale_{args.hosts}_hosts"
    command = [args.compiler.resolve(), "test", "core/programs/fleet", "--libraries", "core",
               "--release", "--rerun", "--exact", law, "--json"]
    if args.runtime is not None:
        command.extend(("--runtime", args.runtime.resolve()))
    run = subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, text=True)
    print(run.stdout, end="", flush=True)
    run.check_returncode()
    report = json.loads(run.stdout)["result"]
    rows = report["tests"]
    if report["passed"] is not True or len(rows) != 1 or any(
        row["definition"] != law or row["source"] != "executed"
        or row["passed"] is not True or row["status"] != 0
        for row in rows
    ):
        raise SystemExit(f"expected a fresh passing execution of {law}")


if __name__ == "__main__":
    main()
