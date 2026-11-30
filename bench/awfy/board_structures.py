#!/usr/bin/env python3
"""The nightly board's Structures rows: hash map, heap, union-find and B-tree, Hirsel against safe Rust.

`run OUT` is the nightly stage (tools/nightly-board.sh): it builds both arms of
bench/structures with the board's pinned measurement compiler and runtime on the
build CPUs, then measures under the board's timing hold, pinned to one measurement
CPU, and writes OUT/structures.json. board.py ingests that file into board.json.

- `<structure>/<case>/100k`: instructions:u around the op loops only. Gated.
- `<structure>/layout`: bytes per entry at full size. Gated.
- `<structure>/<case>/full`: op-loop seconds at full size, median of interleaved
  samples. Trended by the history detector, never gated.
"""
import argparse
from decimal import Decimal
import importlib.util
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys

import build
import receipt
from bench_cpus import cpu_list

ROOT = build.ROOT
GOAL = "Structures"
_spec = importlib.util.spec_from_file_location("structures_bench", ROOT / "bench/structures/structures_bench.py")
bench = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(bench)

ROWS = tuple(row for structure, (cases, _) in bench.STRUCTURES.items()
             for row in (*(f"{structure}/{case}/{size}" for case in cases for size in ("100k", "full")),
                         f"{structure}/layout"))
INSTRUCTIONS, LAYOUT, SECONDS = "instructions", "bytes_per_entry", "seconds"
# Hirsel's side is gated: instructions at the board's +2% limit, layout at any increase (it is exact).
GATED = (INSTRUCTIONS, LAYOUT)
LOOKUP_LIMITS = {f"hashmap/{case}/100k": Decimal("1.15") for case in ("get_hit", "get_miss")}
NOTE = ("Structures rows run bench/structures: instructions:u around the op loops at 100k (gated at +2%), "
        "bytes per entry at full size (gated at any increase) and op-loop seconds at full size (a trend, "
        "never gated). Hashmap get_hit and get_miss at 100k also require Hirsel/Rust instructions <= 1.15.")


def metric_of(name):
    return {"100k": INSTRUCTIONS, "full": SECONDS, "layout": LAYOUT}[name.rsplit("/", 1)[1]]


def side(row, arm):
    if row["metric"] == "instructions:u":
        counter = row["counters"][arm]
        running, active = counter["counter_runtime_ns"], counter["counter_active_percent"]
        # A fully active counter ran for all of its enabled time.
        times = [[running, running]] if active == 100 and running > 0 else [[running, 0]]
        return {INSTRUCTIONS: row[arm], "pmu_times_ns": {"instructions:u": times}}
    if row["metric"] == "op_wall_ns":
        return {SECONDS: row[arm] / 1e9, "samples_ns": row["samples"][arm], "n": row["n"]}
    return {LAYOUT: row[arm], **row["detail"][arm], "n": row["n"]}


def ingest(board, path):
    """Add each Structures row of the stage's structures.json. A missing file leaves them missing."""
    if path is None or not path.is_file():
        return
    evidence = receipt.read(path)
    board.report["structures_environment"] = evidence["environment"]
    for row in evidence["rows"]:
        name = row["row"].removeprefix("structures/")
        if name not in ROWS:
            raise ValueError(f"unexpected Structures row {row['row']}")
        samples = {arm: {"status": "ok", **side(row, arm)} for arm in bench.ARMS}
        if row.get("checksum_equal") is False:
            for sample in samples.values():
                sample["status"] = "checksum-mismatch"
        board.row(GOAL, name, samples, (metric_of(name),))


def recent_values(path, commit):
    """Newest history.sqlite Hirsel value of each gated Structures row measured at another commit."""
    if path is None or not path.exists():
        return {}
    try:
        db = sqlite3.connect(f"{path.resolve().as_uri()}?mode=ro", uri=True)
        try:
            found = db.execute("SELECT samples.row, samples.metric, samples.value FROM samples "
                               "JOIN runs ON runs.name = samples.run WHERE samples.goal = ? AND samples.side = 'hirsel' "
                               "AND runs.commit_sha IS NOT ? ORDER BY runs.started", (GOAL, commit)).fetchall()
        finally:
            db.close()
    except sqlite3.Error as error:
        raise ValueError(f"{path}: {error}") from error
    return {(name, metric): value for name, metric, value in found if metric in GATED and value > 0}


def compare(report, baseline=None, history=None):
    """Gate Hirsel's 100k instructions and layout rows against the baseline row, else the newest history
    value. For hashmap lookup also enforce the same-run Rust ceiling, including on the first run."""
    prior = {}
    if baseline is not None:
        prior = {(row["row"], metric): row["samples"]["hirsel"][metric]
                 for row in baseline["rows"] if row["goal"] == GOAL and row["status"] == "ok"
                 for metric in row["metrics"] if metric in GATED}
    gates = []
    for row in report["rows"]:
        if row["goal"] != GOAL or row["status"] != "ok":
            continue
        for metric in row["metrics"]:
            if metric not in GATED:
                continue
            value = row["samples"]["hirsel"][metric]
            previous = prior.get((row["row"], metric), (history or {}).get((row["row"], metric)))
            limits = []
            if previous is not None:
                percent = receipt.INSTRUCTION_LIMIT if metric == INSTRUCTIONS else 0
                limits.append(Decimal(str(previous)) * (1 + Decimal(percent) / 100))
            if metric == INSTRUCTIONS and row["row"] in LOOKUP_LIMITS:
                limits.append(Decimal(str(row["samples"]["rust"][metric])) * LOOKUP_LIMITS[row["row"]])
            limit = min(limits, default=None)
            status = "baseline-needed" if limit is None else "fail" if Decimal(str(value)) > limit else "pass"
            gates.append(dict(goal=GOAL, row=row["row"], metric=metric, value=value, previous=previous,
                              limit=float(limit) if limit is not None else None, status=status))
    return gates


def finish(report, baseline, history):
    """Gate the report's Structures rows; FAIL (3) on a failed gate, REFUSED on an unreadable baseline."""
    recent = recent_values(history, report["commit"])
    try:
        previous, refused = (receipt.read(baseline) if baseline is not None else None), False
    except receipt.INVALID_RECEIPT as error:
        previous, refused = None, True
        report["structures_refusal"] = str(error)
    gates = report["structures_comparison"] = compare(report, previous, recent)
    return 3 if any(gate["status"] == "fail" for gate in gates) else receipt.REFUSED if refused else 0


def markdown(report):
    gates = report.get("structures_comparison")
    if not gates:
        return []
    lines = ["", "## Structures gates", "", "| Row | Metric | Hirsel | Previous | Limit | Verdict |",
             "| --- | --- | ---: | ---: | ---: | --- |"]
    for gate in gates:
        previous = "" if gate["previous"] is None else f"{gate['previous']:,}"
        limit = "" if gate["limit"] is None else f"{gate['limit']:,.3f}"
        lines.append(f"| {gate['row']} | {gate['metric']} | {gate['value']:,} | {previous} | {limit} | {gate['status']} |")
    return lines


def run(out, build_cpus, measure_cpu, lock, samples):
    """The nightly stage: build on `build_cpus`, then measure on `measure_cpu` under the board's hold."""
    from board import require_comparison_window
    from timing_shield import REGIMES, hold

    os.sched_setaffinity(0, build_cpus)
    work = out / "bundle"
    artifacts = out / "toolchain.json"
    env = build.capped_env(out, "8G", "2")
    subprocess.run([sys.executable, ROOT / "tools/buck2/prepare.py"], env=env, cwd=ROOT, check=True)
    with artifacts.open("wb") as stdout:
        subprocess.run([sys.executable, ROOT / "core/tools/measurement_artifacts.py", "--threads", "2"],
                       env=env, cwd=ROOT, stdout=stdout, check=True)
    bench.prepare(work, artifacts)
    with hold(REGIMES, lock):
        require_comparison_window()
        os.sched_setaffinity(0, {measure_cpu})
        status = bench.measure(work, "perf", samples, measure_cpu, None)
    (out / "structures.json").write_bytes((work / "structures.json").read_bytes())
    return status


def main():
    from timing_shield import BOARD

    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("mode", choices=["run"])
    parser.add_argument("out", type=Path)
    parser.add_argument("--build-cpus", type=cpu_list, required=True)
    parser.add_argument("--measure-cpu", type=int, required=True)
    parser.add_argument("--samples", type=int, default=5)
    parser.add_argument("--lock", type=Path, default=BOARD)
    args = parser.parse_args()
    out = args.out.resolve()
    if out.is_relative_to(ROOT):
        parser.error("use a new evidence directory outside the checkout")
    out.mkdir(parents=True)
    return run(out, set(args.build_cpus), args.measure_cpu, args.lock, args.samples)


if __name__ == "__main__":
    sys.exit(main())
