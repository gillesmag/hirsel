#!/usr/bin/env python3
"""Size each pool test binary's reservation from what the pool measured.

Three read-only sources, copied to local files:

- each worker's `actions.log` (and `actions.log.1`): the action supervisor's
  row per finished action, with its CPU and wall time, tagging a test run with
  its `TEST_TARGET` (`test=run:<shard index>:root//:<target>`) and operation;
- the scheduler's JSONL trace of per-execution usage events: each operation's
  `peak_memory_kb`, the peak of the PSS
  sampler that enforces memory;
- optionally, the worker executor's journal lines for memory kills
  ("exceeded its memory reservation ... Uuid(<operation>) ... reserved_kb").

  python3 tools/buck2/test_sizes_from_usage.py --usage /tmp/usage-*.log \
    --pss /tmp/trace-*.jsonl --kills /tmp/kills.txt

writes `test-sizes.json` (the evidence); sync.py derives the gitignored
`test_sizes.bzl` (the requests `platforms.bzl` reads) from it. A binary's
shards are one row: they run the same harness.

Use --event-log LOG (repeatable) for a read-only JSON timing report. Build phase
runs from the Buck command start to its recorded build boundary. Queue comes
from the test command. First assertion is an explicit HIRSEL_FIRST_ASSERTION
milestone measured within the test. Completion is the observed result event,
with timeout and missing results reported separately.

CPU: one CPU up to 1.6 sustained cores (total CPU / total wall), otherwise
at most two. One CPU may burst to two; short parallel bursts do not establish a
need for a multi-CPU reservation. No full-run exemption: shard the work instead.

Memory: reserve the largest enforced PSS peak times 1.2, rounded to 64 MiB,
with a 128 MiB floor. Separate guard limits still protect virtual-memory allocation;
the pool's kill threshold (twice the reservation) is not a sizing discount.
Unobserved binaries retain their previous evidence rather than being guessed.
"""

import argparse
from collections import defaultdict
import json
import math
from pathlib import Path
import re

HERE = Path(__file__).resolve().parent
SHARE_CORES = 1.6
GATE_CPUS = 2
MAX_CPUS = 4
MIN_SAMPLES = 20
MIN_WALL_SECONDS = 1.0
KILL_FACTOR = 2
MEMORY_MARGIN = 1.2
ESCALATION = 1.75
MEMORY_STEP_KB = 65536
MIN_MEMORY_KB = 131072
# Targets that must run on the fast worker class (cpu_class in their request).
CPU_CLASSES = {}


def binary(target):
    """A test target's binary: its shards, including its per-case width groups
    (`<binary>-cpus-<N>-shard-<i>`, EXACT_CASE_CPUS), share one row."""
    return re.sub(r"(-cpus-\d+)?-shard-\d+$", "", target)


def runs(paths, since=0, until=float("inf")):
    """Finished pool test runs by binary, and each run's binary by operation."""
    found = defaultdict(list)
    operations = {}
    seen = set()
    for path in paths:
        with Path(path).open() as source:
            for line in source:
                fields = line.rstrip("\n").split("\t")
                if not fields[0].isdigit():
                    continue
                if not since <= int(fields[0]) < until:
                    continue
                row = dict(field.split("=", 1) for field in fields[1:] if "=" in field)
                test = re.fullmatch(r"run:[^:]*:root//:(.*)", row.get("test", ""))
                if not test or not test.group(1).startswith(("hirsel-", "gate-")):
                    continue
                name = binary(test.group(1))
                operations[row.get("op")] = name
                if row.get("event") == "start" or not row.get("wall_ms", "-").isdigit():
                    continue
                key = (row.get("op"), int(fields[0]), row["wall_ms"])
                if key in seen:
                    continue
                seen.add(key)
                found[name].append(dict(
                    end=int(fields[0]),
                    wall=int(row["wall_ms"]) / 1000,
                    cpu=int(row["cpu_usec"]) / 1e6 if row.get("cpu_usec", "-").isdigit() else None,
                    requested_cpu=int(row["requested_cpu"]),
                    requested_kb=int(row["requested_kb"]),
                    # A width group's CPUs are declared, not measured: its runs
                    # count toward the binary's memory, never its CPU request.
                    exact=re.search(r"-cpus-\d+-shard-\d+$", test.group(1)) is not None,
                    op=row.get("op"),
                ))
    return found, operations


def pss_peaks(paths, operations, cpus=None, exact=frozenset()):
    """Each binary's PSS peaks (KiB) from the scheduler's usage events.

    With `cpus`, only runs within the proposed width count, except the `exact`
    operations: a width group shares the binary's memory request at its
    declared CPUs, so its peaks always count.
    """
    peaks = defaultdict(list)
    fallback = defaultdict(list)
    for path in paths:
        with Path(path).open() as source:
            for line in source:
                event = json.loads(line)
                name = operations.get(event.get("operation"))
                if name and event.get("event") == "usage" and event.get("sampled") and event.get("peak_memory_kb"):
                    fallback[name].append(event["peak_memory_kb"])
                    if cpus is None or event.get("operation") in exact or event.get("effective_cpu", 1) <= cpus[name]:
                        peaks[name].append(event["peak_memory_kb"])
    return defaultdict(list, {name: peaks[name] or values for name, values in fallback.items()})


def kills(path, operations):
    """Each binary's escalated reservations (KiB) after a memory kill."""
    floors = defaultdict(list)
    if path:
        with Path(path).open() as source:
            for line in source:
                line = re.sub(r"\x1b\[[0-9;]*m", "", line)
                kill = re.search(r"Uuid\(([0-9a-f-]+)\), reserved_kb: (\d+)", line)
                name = kill and operations.get(kill.group(1))
                if name:
                    floors[name].append(math.ceil(int(kill.group(2)) * ESCALATION))
    return floors


def guard_stops(path=None):
    """Each binary's memory guard stops: its escalated reservations (KiB) and
    the CPUs a row without runs gets."""
    path = path or HERE / "guard-stops.json"
    if not path.exists():
        return {}
    return {name: ([max(math.ceil(stop["reserved_kb"] * ESCALATION),
                        math.ceil(stop.get("needed_kb", 0) / KILL_FACTOR)) for stop in stops],
                   max(stop.get("cpu_count", 1) for stop in stops))
            for name, stops in json.loads(path.read_text()).items()}


def stopped_row(floors, cpu):
    """A binary the guard stopped before the pool measured it: its floor."""
    return dict(cpu_count=cpu, memory_kb=max([MIN_MEMORY_KB] + [step(f) for f in floors]), cpu_class="",
                runs=0, pss_runs=0, memory_kills=len(floors))


def escalation_floors(paths, operations):
    """Unresolved memory kills retain a floor; completed retries use actual PSS."""
    attempts = defaultdict(list)
    for path in paths:
        with Path(path).open() as source:
            for line in source:
                event = json.loads(line)
                if event.get("event") == "usage" and event.get("operation") in operations:
                    attempts[event["operation"]].append(event)
    floors = defaultdict(list)
    for operation, events in attempts.items():
        # A completed retry establishes its actual peak. Do not turn a
        # geometric retry overshoot into a permanent reservation floor.
        if any(e.get("outcome") == "COMPLETED" for e in events):
            continue
        for event in events:
            if event.get("outcome") == "KILLED_MEMORY":
                floors[operations[operation]].append(math.ceil(
                    event["effective_memory_kb"] * KILL_FACTOR * MEMORY_MARGIN))
    return floors


def percentile(values, p):
    values = sorted(values)
    return values[math.ceil(len(values) * p) - 1]


def high(values, p):
    return percentile(values, p) if len(values) >= MIN_SAMPLES else max(values)


def step(kb):
    return math.ceil(kb / MEMORY_STEP_KB) * MEMORY_STEP_KB


def parallel_fraction(samples):
    """Amdahl's parallel fraction, the median over timed runs of more than one thread."""
    fractions = []
    for s in samples:
        threads = min(s["requested_cpu"], MAX_CPUS)
        if s["cpu"] is None or s["wall"] < MIN_WALL_SECONDS or threads < 2:
            continue
        speedup = min(max(s["cpu"] / s["wall"], 1.0), threads)
        fractions.append((1 - 1 / speedup) / (1 - 1 / threads))
    return percentile(fractions, .5) if fractions else None


def relative_wall(p, cpus):
    return (1 - p) + p / cpus


def size(name, samples, peaks, floors):
    samples = [s for s in samples if not s.get("exact")] or samples
    cores = [s["cpu"] / s["wall"] for s in samples if s["cpu"] is not None and s["wall"] >= MIN_WALL_SECONDS]
    p95 = high(cores, .95) if cores else 0.0
    mean = sum(s["cpu"] for s in samples if s["cpu"] is not None) / sum(s["wall"] for s in samples if s["cpu"] is not None) if cores else 0.0
    wanted = 1 if mean <= SHARE_CORES else min(MAX_CPUS, max(GATE_CPUS, math.ceil(p95)))
    cpu = min(wanted, GATE_CPUS)
    p = parallel_fraction(samples)
    slowdown = round(relative_wall(p, GATE_CPUS) / relative_wall(p, wanted), 2) if p is not None and wanted > GATE_CPUS else None
    peak = max(peaks, default=0)
    memory_kb = max([MIN_MEMORY_KB, step(peak * MEMORY_MARGIN)] + [step(f) for f in floors])
    return dict(
        cpu_count=cpu,
        memory_kb=memory_kb,
        cpu_class=CPU_CLASSES.get(name, ""),
        runs=len(samples),
        timed_runs=len(cores),
        p95_cores=round(p95, 2),
        mean_cores=round(mean, 2),
        parallel_fraction=round(p, 2) if p is not None else None,
        two_cpu_slowdown=slowdown,
        pss_runs=len(peaks),
        pss_peak_mib=round(peak / 1024),
        memory_kills=len(floors),
        mean_wall_seconds=round(sum(s["wall"] for s in samples) / len(samples), 1),
        requested=sorted({f"{s['requested_cpu']}/{s['requested_kb']}" for s in samples}),
        window=[min(s["end"] for s in samples), max(s["end"] for s in samples)],
    )


def write_rows(rows):
    """Keep the measured evidence; sync.py derives the requests Buck2 reads from it."""
    rows = dict(sorted(rows.items()))
    (HERE / "test-sizes.json").write_text(json.dumps(rows, indent=2, sort_keys=True) + "\n")


def requests_bzl(rows) -> str:
    """The gitignored `test_sizes.bzl` that platforms.bzl reads, from the rows."""
    lines = [
        "# @generated by tools/buck2/sync.py from test-sizes.json; do not edit.",
        "# A pool test binary's request, `[cpu, memory_kb, cpu_class]`; its shards share it.",
        "TEST_REQUESTS = {",
    ]
    lines += ['    "{}": [{}, {}, "{}"],'.format(name, r["cpu_count"], r["memory_kb"], r["cpu_class"])
              for name, r in sorted(rows.items())]
    lines.append("}")
    lines += ["TEST_GUARD_LIMITS = {", *['    "{}": {},'.format(name, r["guard_limit_kb"])
               for name, r in sorted(rows.items()) if r.get("guard_limit_kb")], "}"]
    return "\n".join(lines) + "\n"


def elapsed(start, end):
    if start is None or end is None or end < start:
        return None
    return (end[0] - start[0]) + (end[1] - start[1]) / 1e9


def first_assertion(details):
    prefix = 'HIRSEL_FIRST_ASSERTION '
    for line in details.splitlines():
        if line.startswith(prefix):
            try:
                marker = json.loads(line[len(prefix):])
                seconds = marker['elapsed_seconds']
                if marker['name'] and type(seconds) in (int, float) and math.isfinite(seconds) and seconds >= 0:
                    return marker
            except (TypeError, ValueError, KeyError):
                continue
    return None


def timing_report(log):
    if __package__:
        from . import event_logs
    else:
        import event_logs

    invocation = {}
    records = event_logs.test_results(log, all_results=True, invocation=invocation,
                                      history=event_logs.NoTestHistory())
    started = invocation.get('started_at')
    build = elapsed(started, invocation.get('build_ended_at'))
    completion = elapsed(started, invocation.get('finished_at'))
    tests = []
    for target, result in records:
        provenance = result['provenance']
        execution = provenance['execution']
        # Cache hits can carry the old execution's queue time and stdout.
        queue = provenance.get('queue_seconds') if execution == 'fresh' else None
        assertion = first_assertion(result['details']) if execution == 'fresh' else None
        result_at = elapsed(started, provenance.get('event_timestamp'))
        status = result['status']
        outcome = ('timed_out' if status == event_logs.TIMED_OUT else
                   'incomplete' if status is None else 'reported')
        row = dict(target=target, execution=execution, status=status, outcome=outcome,
                   queue_seconds=queue, first_assertion=assertion, result_seconds=result_at)
        row['missing'] = [field for field in ('queue_seconds', 'first_assertion', 'result_seconds')
                          if row[field] is None]
        tests.append(row)
    patterns = invocation.get('selected_patterns')
    # A pattern can select child targets. Report absence of a direct result
    # without claiming that the children were missing.
    seen = {target.removeprefix('root//') for target, result in records if result['status'] is not None}
    unmatched = [pattern for pattern in patterns or ()
                 if pattern.removeprefix('root//').removeprefix('//').removeprefix(':') not in seen]
    report = dict(event_log=str(log), sha=invocation.get('git_revision'), selected_patterns=patterns,
                  patterns_without_direct_result=unmatched, build_status=invocation.get('build_status'),
                  build_phase_seconds=build, command_completion_seconds=completion, tests=tests)
    report['missing'] = [field for field in ('sha', 'selected_patterns', 'build_phase_seconds',
                                             'command_completion_seconds') if report[field] is None]
    if not tests:
        report['missing'].append('test_results')
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--since", type=float)
    parser.add_argument("--until", type=float)
    parser.add_argument("--usage", nargs="+", help="copies of the workers' actions.log")
    parser.add_argument("--pss", nargs="+", help="copies of the scheduler's usage-event trace files")
    parser.add_argument("--kills", help="worker executor journal lines for memory kills")
    parser.add_argument("--only", nargs="+", help="refresh only these measured binaries, retaining other evidence")
    parser.add_argument("--event-log", action="append", type=Path, help="report timings from a Buck event log")
    args = parser.parse_args()
    if args.event_log:
        if any(value is not None for value in (args.usage, args.pss, args.kills, args.only, args.since, args.until)):
            parser.error("--event-log reports timings separately from reservation sizing")
        print(json.dumps([timing_report(path) for path in args.event_log], indent=2))
        return
    if not args.usage or not args.pss:
        parser.error("--usage and --pss are required for reservation sizing")
    since = 0 if args.since is None else args.since
    until = float("inf") if args.until is None else args.until
    found, operations = runs(args.usage, since, until)
    cpus = {name: size(name, samples, [], [])["cpu_count"] for name, samples in found.items()}
    exact = {s["op"] for samples in found.values() for s in samples if s["exact"]}
    peaks = pss_peaks(args.pss, operations, cpus, exact)
    floors = kills(args.kills, operations)
    # Scheduler events also cover kills whose executor journal has rotated out.
    # Prefer their retry evidence, without counting the same kill twice.
    for name, reservations in escalation_floors(args.pss, operations).items():
        floors[name] = reservations + [f for f in floors[name] if f > max(reservations)]
    stops = guard_stops()
    if args.only and (missing := set(args.only) - found.keys()):
        parser.error('no measurements for: ' + ', '.join(sorted(missing)))
    rows = json.loads((HERE / "test-sizes.json").read_text())
    rows.update({name: size(name, samples, peaks[name], floors[name])
                 for name, samples in sorted(found.items()) if not args.only or name in args.only})
    for name, (reservations, cpu) in stops.items():
        if name not in rows:
            rows[name] = stopped_row([], 1)
        rows[name]["guard_limit_kb"] = 2 * max(step(f) for f in reservations)
    write_rows(rows)


if __name__ == "__main__":
    main()
