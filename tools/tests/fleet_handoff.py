#!/usr/bin/env python3
"""Run the fixed G-17 Fleet handoff on the Cranelift simulation scheduler."""

import json
import os
from pathlib import Path
import subprocess
import sys


LAW = "hirsel.ai/fleet@1/laws/move_during_pending_deploy_survives_ambiguous_claim"
SEED = 9272
SUMMARY = dict(passed=1, failed=0, timed_out=0, cached=0, not_run=0)


def main():
    # The law launches Places, so it runs the installation that ships the places harness.
    command = [
        str(Path(os.environ["HIRSEL_RUNNER_TEST_INSTALL"]) / "hirsel"), "test", "core/programs/fleet", "--libraries", "core",
        "--runtime", os.environ["HIRSEL_CORE_RT_ARCHIVE"],
        "--cc", str(Path(os.environ["LLVM_SYS_231_PREFIX"]) / "bin/clang"),
        "--backend", "cranelift", "--exact", LAW, "--seed", str(SEED),
        "--locked", "--offline", "--rerun", "--test-timeout", "300", "--json",
    ]
    done = subprocess.run(command, stdout=subprocess.PIPE, text=True)
    if done.returncode == 0:
        try:
            report = json.loads(done.stdout)["result"]
            row, = report["tests"]
            if (report["passed"] is True and all(report["summary"][key] == count for key, count in SUMMARY.items())
                    and row["definition"] == LAW and row["engine"] == "cranelift" and row["seed"] == SEED
                    and row["source"] == "executed" and row["status"] == 0
                    and row["passed"] is True and row["timed_out"] is False and row.get("not_run") is not True):
                print(f"pass executed {LAW} (Cranelift seed {SEED}, one body, zero cached)")
                return 0
        except (KeyError, TypeError, ValueError):
            pass
    print(done.stdout, file=sys.stderr, end="")
    print(f"Fleet handoff seed {SEED} requires one fresh passing Cranelift body (hirsel exit {done.returncode})",
          file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
