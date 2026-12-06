#!/usr/bin/env python3
"""Write tools/buck2/leaf_timeouts.bzl: each test leaf's wall budget from its measured history.

A leaf's budget is FACTOR times the longest wall time measured for it or any leaf of its family
(the label without a trailing `-N`, `-shard-N` or host-routed case), at least FLOOR and at most
CEILING seconds.
Shards of one family split similar work, and a leaf seldom has more than a few measurements, so
the family's slowest run guards a shard whose own few runs were fast. A leaf with no measured family gets DEFAULT. The launcher runs
each leaf under tools/buck2/test_supervisor.py with that budget, so a hang becomes a `timeout` red
instead of holding its Buck command until the daemon's idle timeout.

    python3 tools/buck2/leaf_timeouts.py [--history TSV] [--event-log LOG ...]

Measurements come from the host test history (event_logs.test_history) and any Buck test event
logs given, such as the main sentinel's (it records no history rows). The universe is
`full-tests --list` in this checkout.
"""
import argparse
import csv
import math
from pathlib import Path
import re
import subprocess
import sys

import event_logs

ROOT = Path(__file__).resolve().parents[2]
OUTPUT = ROOT / "tools/buck2/leaf_timeouts.bzl"
FACTOR = 3
FLOOR = 600
# The verdict's band for unsplit long paths and unmeasured leaves.
DEFAULT = 1800
# Below the Buck daemon's 3-hour idle timeout (.buckconfig daemon_idle_timeout_s), which a
# longer budget could never reach.
CEILING = 7200
# A shard's index, or a host-routed leaf's case (tools/buck2/test_requirements.bzl host_case_target).
FAMILY = re.compile(r"(-(?:openat2|perf|namespace|file-ring|user-scope))\.[A-Za-z0-9_.]+$|-(?:shard-)?[0-9]+$")


def family(name):
    return FAMILY.sub(r"\1", name)


def budget(seconds):
    return min(CEILING, max(FLOOR, math.ceil(FACTOR * seconds)))


def budgets(universe, measured):
    """{leaf: seconds} for every leaf in universe; measured is {leaf: longest wall seconds}."""
    families = {}
    for name, seconds in measured.items():
        key = family(name)
        families[key] = max(families.get(key, 0), seconds)
    result = {}
    for name in universe:
        seconds = families.get(family(name))
        result[name] = DEFAULT if seconds is None else budget(seconds)
    return result


def history_times(path):
    measured = {}
    for row in event_logs.test_history_rows(path):
        try:
            seconds = float(row["duration_seconds"])
        except (TypeError, ValueError):
            continue
        name = row["target"] + (f"-shard-{row['shard']}" if row["shard"] else "")
        measured[name] = max(measured.get(name, 0), seconds)
    return measured


def event_log_times(paths, buck2):
    measured = {}
    for path in paths:
        for name, result in event_logs.test_results(path, history=event_logs.NoTestHistory(), all_results=True,
                                                    buck2=buck2):
            if result.get("wall_time") is not None:
                measured[name] = max(measured.get(name, 0), result["wall_time"])
    return measured


def render(table):
    lines = ["# Written by tools/buck2/leaf_timeouts.py from measured wall times; regenerate, do not edit.",
             f"# Budget: {FACTOR}x the longest measured wall time of the leaf's family, within "
             f"[{FLOOR}, {CEILING}] s.",
             f"LEAF_TIMEOUT_DEFAULT_S = {DEFAULT}", "", "LEAF_TIMEOUTS_S = {"]
    lines += [f'    "{name}": {seconds},' for name, seconds in sorted(table.items()) if seconds != DEFAULT]
    return "\n".join(lines + ["}", ""])


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--history", type=Path, default=getattr(event_logs.test_history(), "path", None))
    parser.add_argument("--event-log", type=Path, action="append", default=[])
    args = parser.parse_args(argv)
    listed = subprocess.check_output([sys.executable, "-B", str(ROOT / "tools/toolchain-dist/full-tests"), "--list"],
                                     cwd=ROOT, text=True)
    universe = [line.strip().removeprefix("root//:") for line in listed.splitlines() if line.strip()]
    measured = history_times(args.history) if args.history and args.history.exists() else {}
    for name, seconds in event_log_times(args.event_log, ROOT / ".buck2/bin/buck2").items():
        measured[name] = max(measured.get(name, 0), seconds)
    table = budgets(universe, measured)
    OUTPUT.write_text(render(table))
    named = sum(seconds != DEFAULT for seconds in table.values())
    print(f"leaf_timeouts: {len(table)} leaves, {named} from measurements, {len(table) - named} at {DEFAULT} s")
    return 0


if __name__ == "__main__":
    sys.exit(main())
