"""Correctness-adjacent producers and historical comparison helpers."""

from collections import defaultdict
from datetime import datetime, timezone
from decimal import Decimal
from hashlib import sha256
from math import fsum
import os
from pathlib import Path
import re
from statistics import median
import sys

if not __package__:
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from perf_board import wire
from perf_board import build_diagnostics as diagnostics
from perf_board.check_jobs import ROOT, Result, Unavailable, python, verdict

sys.path.insert(0, str(ROOT / "bench/awfy"))
sys.path.insert(0, str(ROOT))
import board_counters as counters
import build
import receipt
from perf_compile import load
import weekly_jobs

place_density = load("place_density", ROOT / "bench/place-density/run.py")

GOALS = {"counter-place-churn": counters.CHURN}
COUNTER_UNITS = {
    counters.ALLOCATIONS: "allocations/packet", counters.INSTRUCTIONS: "instructions/packet",
    "instructions": "instructions:u", "seconds": "s", **dict.fromkeys(counters.RESOURCES, "count"),
}


def row_recipe(name, fields, *, engine="hirsel", rounds=1, revision=1):
    recipe = {"name": name, "fields": fields, "engine": engine, "rounds": rounds, "version": revision}
    return dict(contract=sha256(wire.canonical(recipe)).hexdigest(),
                engines={engine: {"hirsel": None}}, metrics=fields, rounds=rounds)


def key(label):
    return wire.identifier(re.sub(r"[^a-zA-Z0-9._/-]+", "-", label).strip("-").lower())


def counter_rows(job):
    """Catalog rows for a single nightly producer. The harness owns the work inventory."""
    goal = GOALS[job]
    result = {}
    for name in counters.EXPECTED[goal]:
        fields = {}
        for metric in counters.fields_for(goal, name, {}):
            policy = {}
            if metric == counters.ALLOCATIONS:
                policy["maximum"] = 0
            if metric in counters.CEILINGS:
                policy["maximum"] = counters.CEILINGS[metric]
            if metric in counters.RELATIVE:
                policy["percent"] = float(receipt.RSS_LIMIT if metric == "peak_rss_kib" else receipt.INSTRUCTION_LIMIT)
            fields[metric] = dict(unit=COUNTER_UNITS[metric], direction="cost", aggregation="single",
                                  integer=metric in counters.RESOURCES, zero=metric == counters.ALLOCATIONS)
            if policy:
                fields[metric]["gate"] = policy
            if metric in counters.RESOURCES:
                fields[f"{metric}_growth"] = dict(unit="count", direction="cost", aggregation="single",
                                                   integer=True, zero=True, gate={"maximum": 0})
        result[key(name)] = row_recipe(f"{goal}/{name}", fields, revision=3)
    return result


def density_rows():
    place = place_density
    fields = {metric: dict(unit=unit or "count", direction="cost", aggregation="mean per Place",
                           integer=False, zero=(metric == "idle_instructions_per_second"))
              for metric, (_, unit) in place.METRICS.items()}
    return {key(place.ROW): row_recipe(place.ROW, fields)}


def configuration(w):
    return w.request["rows"]


def sample(w, rows, row, engine, values, path, *, pins=None, status="ok", reason=None,
           started=None, measured=None):
    recipe = rows[row]
    pins = pins or {"hirsel": w.ticket["commit"]}
    fields = {
        "row": row, "engine": engine, "contract": recipe["contract"], "cohort": w.ticket["cohort"],
        "host": w.request["host"], "pins": pins, "started_at": started or w.started,
        "measured_at": (measured or wire.now()) if status == "ok" else None,
        "rounds": recipe["rounds"] if status == "ok" else 0, "failures": 0,
        "status": status, "evidence": f"{w.evidence}/{path}",
        "metrics": {name: {"value": values[name], "unit": metric["unit"]}
                    for name, metric in recipe["metrics"].items()} if status == "ok" else {},
    }
    if status != "ok":
        fields.update(reason=reason, finished_at=wire.now())
    w.send("sample", **fields)


class CounterSink:
    def __init__(self, worker, rows):
        self.worker = worker
        self.rows = rows
        self.seen = set()
        self.checked = 0
        self.reds = []

    def row(self, goal, name, sources, _fields):
        w = self.worker
        row = key(name)
        wire.require(row in self.rows and row not in self.seen, f"unexpected or repeated counter row {goal}/{name}")
        self.seen.add(row)
        values = sources["hirsel"]
        evidence = f"{row}.json"
        path = w.out / evidence
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(wire.canonical(values))
        if values["status"] != "ok":
            sample(w, self.rows, row, "hirsel", {}, evidence, status="failed", reason=values["status"])
            self.reds.append(f"{name}: {values['status']}")
            return
        fields = counters.fields_for(goal, name, values)
        wire.require(all(metric in values and counters.metric_valid(metric, values[metric]) for metric in fields),
                     f"{name}: missing or invalid declared work")
        failures = []
        for metric in fields:
            limit = counters.limit_for(metric, values)
            if limit is not None and Decimal(str(values[metric])) > limit:
                failures.append(f"{name}/{metric}: {values[metric]} exceeds {limit}")
        if goal == counters.CHURN:
            values |= {f"{metric}_growth": max(0, values[metric] - values["starting"][metric]) for metric in fields}
        self.checked += 1
        if failures:
            self.reds.extend(failures)
        # Keep measured counter values for the v2 absolute and ancestor gates.
        # The churn result has per-run resource limits, so its check also carries the leak verdict.
        sample(w, self.rows, row, "hirsel", values, evidence)

    def result(self):
        expected = len(self.rows)
        if self.checked != expected:
            missing = sorted(set(self.rows) - self.seen)
            reason = self.reds[0] if self.reds else "missing rows: " + ", ".join(missing)
            return Result("partial", self.checked, expected, reason)
        if self.reds:
            return Result("failed", self.checked, expected, self.reds[0], complete=True)
        return Result("ok", self.checked, expected, complete=True)


def run_counter(w):
    rows = configuration(w)
    wire.require(rows == counter_rows(w.job), "nightly counter catalog differs from its harness inventory")
    collector = CounterSink(w, rows)
    goal = GOALS[w.job]
    env = w.env | build.capped_env(w.out, "2G", str(counters.JOBS)) | {"LC_ALL": "C"}
    counters.churn_row(collector, w.out / "counter", env, w.toolchain().parent)
    return collector.result()


def density_booking(reservation):
    baseline = receipt.read(place_density.BASELINE)
    if (reservation.get("cpus", {}).get("measure") != baseline["cpus"]
            or reservation.get("cpu", {}).get("model_name") != baseline["cpu_model"]):
        raise Unavailable("Place density booking must match the baseline CPU model and affinity")
    return baseline


def density(w):
    place = place_density
    rows = configuration(w)
    label = key(place.ROW)
    wire.require(rows == density_rows(), "Place density catalog differs from the fixed Place workload")
    host, cpus = w.booked_measurement()
    baseline = density_booking(w.request["reservation"])
    if host["cpu_model"] != baseline["cpu_model"] or not set(cpus) <= os.sched_getaffinity(0):
        raise Unavailable("Place density calibrated CPU identity or affinity differs from the booking")
    path = "place-density.json"
    code = w.command(python("bench/place-density/run.py", "--hirsel", w.toolchain(),
                            "--cpus", ",".join(map(str, cpus)), "--lock", weekly_jobs.BOARD,
                            "--source-commit", w.ticket["commit"], w.out / path), affinity=None)
    if code:
        return verdict(code)
    result = receipt.read(w.out / path)
    wire.require(result["source_commit"] == w.ticket["commit"], "Place density receipt has a foreign SHA")
    comparison = list(place.compare(result, baseline))
    sample(w, rows, label, "hirsel", result["metrics"], path)
    failed = [line for red, line in comparison if red]
    return Result("failed", 1, reason=failed[0], complete=True) if failed else Result("ok", 1, complete=True)


def build_rows():
    metric = dict(unit="s", direction="cost", aggregation="single", integer=False, zero=True)
    return {f"{stem}/{phase}": row_recipe(f"toolchain/{stem}/{phase}", {"build_seconds": metric})
            for stem in diagnostics.BUILD_PHASES for phase in ("execute", "upload")}


def build_diagnostics(w):
    log = Path(w.request["build_event_log"])
    rows = configuration(w)
    wire.require(rows == build_rows(), "build diagnostics catalog differs from the action inventory")
    groups, observed, status = diagnostics.read(log)
    path = "build-actions.json"
    (w.out / path).write_bytes(wire.canonical({"expected": groups, "observed": observed}))
    count = 0
    for stem in (*status["executed"], *status["cached"]):
        records = observed[stem].values()
        executed = [command for command in records if not command["cached"]]
        for phase, duration in (("execute", "wall"), ("upload", "upload")):
            if executed:
                # The sum is action time. It can exceed elapsed time when members pack in parallel.
                start = min(c["end"] - (c["wall"] if phase == "execute" else 0) for c in executed)
                finish = max(c["end"] + (c["upload"] if phase == "upload" else 0) for c in executed)
                started = datetime.fromtimestamp(start, timezone.utc).isoformat()
                measured = datetime.fromtimestamp(finish, timezone.utc).isoformat()
            else:
                started, measured = w.started, wire.now()
            sample(w, rows, f"{stem}/{phase}", "hirsel",
                   {"build_seconds": fsum(command[duration] for command in records)}, path,
                   started=started, measured=measured)
            count += 1
    if status["failed"]:
        return Result("failed", count, len(rows), f"failed build actions: {', '.join(status['failed'])}")
    if status["absent"]:
        return Result("partial", count, len(rows), f"missing build actions: {', '.join(status['absent'])}")
    if status["cached"]:
        return Result("ok", count, len(rows),
                      f"satisfied from cache: {', '.join(status['cached'])}", complete=True)
    return Result("ok", count, len(rows), complete=True)


def weekly_change(values):
    if len(values) < 7:
        return 0, None, None
    old, new = values[:4], values[4:]
    direction = int(min(new) > max(old)) - int(max(new) < min(old))
    return direction, median(old), median(new)


def weekly_changes(db, attempt_id):
    """Apply the weekly change point to distinct comparable v2 acquisitions."""
    rows = db.execute("""SELECT candidates.row, candidates.engine, candidates.metric,
              sample.attempt_id, sample.cohort, sample.measured_at, event.raw, observation.value
        FROM observation candidates JOIN sample current USING (attempt_id, row, engine)
        JOIN attempt selected ON selected.attempt_id=current.attempt_id
        JOIN sample ON sample.row=current.row AND sample.engine=current.engine
            AND sample.contract=current.contract AND sample.status='ok'
            AND sample.measured_at<=current.measured_at
        JOIN attempt ON attempt.attempt_id=sample.attempt_id AND attempt.suite=selected.suite
            AND attempt.shard=selected.shard AND attempt.host_class=selected.host_class
            AND attempt.purpose='ordinary' AND attempt.fenced_at IS NULL
        JOIN event ON event.event_id=sample.event_id
        JOIN observation ON observation.attempt_id=sample.attempt_id AND observation.row=sample.row
            AND observation.engine=sample.engine AND observation.metric=candidates.metric
            AND observation.unit=candidates.unit
        WHERE current.attempt_id=?
        ORDER BY candidates.row, candidates.engine, candidates.metric, sample.measured_at DESC,
                 sample.attempt_id""", (attempt_id,))
    grouped = defaultdict(list)
    for row in rows:
        grouped[row["row"], row["engine"], row["metric"]].append(row)
    changes = []
    for (row, engine, metric), history in grouped.items():
        current = next((item for item in history if item["attempt_id"] == attempt_id), None)
        if current is None:
            continue
        actual = wire.decode(current["raw"])
        cohorts = set()
        values = []
        for entry in (current, *(item for item in history if item is not current)):
            event = wire.decode(entry["raw"])
            comparable_pins = {name: value for name, value in event["pins"].items() if name != "hirsel"}
            current_pins = {name: value for name, value in actual["pins"].items() if name != "hirsel"}
            if event["host"] != actual["host"] or comparable_pins != current_pins or entry["cohort"] in cohorts:
                continue
            cohorts.add(entry["cohort"])
            values.append(wire.decode(entry["value"].encode()))
            if len(values) == 8:
                break
        values.reverse()
        direction, before, after = weekly_change(values[-7:])
        prior, _, _ = weekly_change(values[:-1])
        if direction and direction != prior:
            changes.append(dict(row=row, engine=engine, metric=metric, direction=direction,
                                before=before, after=after))
    return changes


def build_changes(db, attempt_id):
    history = db.execute("""SELECT current.row, c.value AS after, older.value AS before, older.attempt_id,
              sample.measured_at
        FROM sample current JOIN observation c USING (attempt_id,row,engine)
        JOIN attempt selected ON selected.attempt_id=current.attempt_id
        JOIN sample ON sample.row=current.row AND sample.engine=current.engine AND sample.contract=current.contract
            AND (sample.measured_at, sample.attempt_id)<(current.measured_at,current.attempt_id) AND sample.status='ok'
        JOIN attempt a ON a.attempt_id=sample.attempt_id AND a.suite=selected.suite AND a.shard=selected.shard
            AND a.host_class=selected.host_class AND a.fenced_at IS NULL AND a.purpose='ordinary'
        JOIN observation older ON (older.attempt_id,older.row,older.engine,older.metric)=
            (sample.attempt_id,sample.row,sample.engine,c.metric)
        WHERE current.attempt_id=? AND c.metric='build_seconds'
        ORDER BY current.row,sample.measured_at DESC,sample.attempt_id DESC""", (attempt_id,))
    changes, seen = {}, set()
    for row in history:
        name = row["row"]
        if name in seen:
            continue
        seen.add(name)
        before = wire.decode(row["before"].encode())
        after = wire.decode(row["after"].encode())
        difference = abs(after - before)
        if difference >= 30 and 100 * difference > 25 * before:
            changes[name] = {"before": before, "after": after}
    return changes


def diagnostic_changes(store, attempt, out):
    with store.snapshot() as db:
        changes = build_changes(db, attempt)
    if changes:
        out.mkdir(parents=True, exist_ok=True)
        (out / "changes.json").write_bytes(wire.canonical(changes))


def run_remaining(w):
    if w.job in GOALS:
        return run_counter(w)
    return {"place-density": density, "build-diagnostics": build_diagnostics}[w.job](w)
