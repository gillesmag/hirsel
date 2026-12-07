"""Phase records and final test results from a law board invocation."""

from collections import Counter
from heapq import nlargest
import json


# Earlier phases take precedence when the compiler and workers overlap. The
# raw intervals retain concurrent work and the full duration of each phase.
TIMING_ORDER = (
    "pass_cache", "codegen", "link", "compile_check", "refusal_cases", "discovery",
    "test_planning", "request_setup", "test_preparation", "body", "worker_startup",
    "worker_preparation", "worker_cleanup", "worker_process", "reporting", "scheduler",
)
STORE_OUTCOMES = ("hit", "miss", "error", "write")
SLOWEST_LOOKUPS = 32


def read_test_report(path):
    """Read the flushed prefix even if the last record was interrupted."""
    report = {}
    phases = []
    with path.open("rb") as stream:
        for number, line in enumerate(stream, 1):
            if not line.endswith(b"\n"):
                break
            row = json.loads(line)
            if row.get("phase") in TIMING_ORDER:
                phases.append(row)
            elif row.get("v") == 2 and isinstance(row.get("result"), dict) and "tests" in row["result"]:
                report = row["result"]
            elif "tests" in row:
                report = row
            else:
                raise ValueError(f"unknown test report record at {path}:{number}: {line[:500]!r}")
    return report, phases


def phase_wall(phases):
    edges = []
    for row in phases:
        phase = row["phase"]
        edges.append((row["start_ns"], phase, 1))
        edges.append((row["end_ns"], phase, -1))
    wall = dict.fromkeys(TIMING_ORDER, 0)
    active = Counter()
    previous = 0
    for stamp, phase, delta in sorted(edges):
        if stamp > previous and active:
            owner = next(name for name in TIMING_ORDER if name in active)
            wall[owner] += stamp - previous
        active[phase] += delta
        if not active[phase]:
            del active[phase]
        previous = stamp
    return wall


def store_by_phase(phases):
    totals = {}
    for row in phases:
        if "store" not in row:
            continue
        store = row["store"]
        phase = totals.setdefault(row["phase"], {
            outcome: Counter() for outcome in STORE_OUTCOMES
        } | {"slowest": []})
        for outcome in STORE_OUTCOMES:
            phase[outcome].update(store[outcome])
        phase["slowest"] = nlargest(
            SLOWEST_LOOKUPS, phase["slowest"] + store["slowest"],
            key=lambda sample: (sample["elapsed_ns"], sample["start_ns"]),
        )
    return totals


def render_timing(report, phases, wall_ns):
    durations = phase_wall(phases)
    counts = Counter(row["phase"] for row in phases)
    total = sum(durations.values())
    parts = [f"{phase}={duration / 1e9:.3f}s" for phase, duration in durations.items() if counts[phase]]
    body_elapsed = sum(row["end_ns"] - row["start_ns"] for row in phases if row["phase"] == "body")
    worker_elapsed = sum(row.get("wall_ms") or 0 for row in report.get("tests", ()))
    print(f"  phases (exclusive wall): {', '.join(parts)}", flush=True)
    store = {outcome: Counter() for outcome in STORE_OUTCOMES}
    for totals in store_by_phase(phases).values():
        for outcome in STORE_OUTCOMES:
            store[outcome].update(totals[outcome])
    work = ", ".join(f"{label}={store[outcome]['count']} "
                     f"({store[outcome]['elapsed_ns'] / 1e9:.3f}s)"
                     for outcome, label in zip(STORE_OUTCOMES, ("hits", "misses", "errors", "writes")))
    print(f"  measured {total / 1e9:.3f}s of {wall_ns / 1e9:.3f}s elapsed"
          f" · store work: {work} · completed bodies {body_elapsed / 1e9:.3f}s"
          f" · test rows {worker_elapsed / 1000:.3f}s"
          f" · {counts['worker_startup'] - counts['body']} bodies without an end timestamp", flush=True)
