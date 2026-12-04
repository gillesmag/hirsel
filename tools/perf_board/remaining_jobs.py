"""Nightly counters, weekly diagnostics, and matched first-parent bisects."""

from collections import defaultdict
from datetime import datetime, timezone
from decimal import Decimal
from hashlib import sha256
from math import fsum
import os
from pathlib import Path
import re
import shutil
from statistics import median
import subprocess
import sys
from types import SimpleNamespace

if not __package__:
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from perf_board import wire
from perf_board import build_diagnostics as diagnostics
from perf_board.catalog import Catalog
from perf_board.check_jobs import COMPILER, ROOT, SHIPPING_RUNTIME, Result, Unavailable, python, verdict
from perf_board.store import Store

sys.path.insert(0, str(ROOT / "bench/awfy"))
sys.path.insert(0, str(ROOT))
import board_bisect
import board_counters as counters
import build
import receipt
import screen
from perf_compile import load
from perf_language import PINS
import weekly_jobs

place_density = load("place_density", ROOT / "bench/place-density/run.py")

GOALS = {
    "counter-rtp": "RTP",
    "counter-srtp": "SRTP",
    "counter-turn": "TURN",
    "counter-multicore-s0": "Multicore S0",
    "counter-place-churn": counters.CHURN,
}
MINIMUM_RUNS = 3
WEEKLY_STAGES = {
    "weekly-objstore": ("objstore",),
    "weekly-http": ("http",),
    "weekly-game": ("game",),
    "weekly-units": ("fair", "units"),
    "weekly-paired-aa": ("aa-first", "aa-second", "aa-compare"),
}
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


def weekly_rows(job):
    """Use the same inventories and repeats as the manual harnesses."""
    fields = {"seconds": "s", "kernel_seconds": "s", "instructions": "instructions:u",
              "max_rss_kib": "KiB", "ns_per_byte": "ns/B", "cycles_per_byte": "cycles/B",
              "knee_rps": "requests/s", "work_per_s": "work/s", "speedup_vs_w1": "ratio",
              "offer_turns_per_s": "turns/s", "goodput_turns_per_s": "turns/s",
              "cpu_us_per_turn": "us/turn"}
    rows = {}

    def add(label, field, engine, rounds=1, aggregation="single"):
        unit = fields.get(field, "%" if field.endswith("_pct") else "ns")
        rate = field in ("knee_rps", "work_per_s", "speedup_vs_w1", "offer_turns_per_s", "goodput_turns_per_s")
        spec = dict(unit=unit, direction="rate" if rate else "cost", aggregation=aggregation,
                    integer=False, zero=field.endswith("_pct"))
        identifier = key(f"{label}/{field}")
        wire.require(identifier not in rows, f"duplicate weekly row {identifier}")
        rows[identifier] = row_recipe(f"{label}/{field}", {"value": spec}, engine=engine, rounds=rounds)

    if job == "weekly-objstore":
        objstore = load("perf_objstore", ROOT / "bench/objstore/run.py")
        args = SimpleNamespace(mode=None, hirsel=True)
        for mode in objstore.transfer_modes(args):
            for method in ("put", "get"):
                for field in ("ns_per_byte", "cycles_per_byte"):
                    add(f"Objstore/{mode}/{method}", field, "hirsel" if mode in objstore.LANG else "rust",
                        60, "median")
    elif job == "weekly-http":
        sys.path.insert(0, str(ROOT / "bench/http"))
        from services import ROUTES, SERVERS

        for server in SERVERS:
            for route in ROUTES:
                for field in ("knee_rps", "p99_ns_at_50pct", "p99_ns_at_90pct"):
                    # At-load percentiles use ns. The suffix names the offered knee fraction.
                    if field.startswith("p99"):
                        fields[field] = "ns"
                    add(f"HTTP/{server}/{route}", field, server)
    elif job == "weekly-game":
        for case in weekly_jobs.GAME_ROWS:
            for language in counters.multicore.applicable(case, False):
                for width in range(1, 17):
                    metrics = ("seconds", "instructions", "max_rss_kib")
                    if case == "mandelbrot":
                        metrics += ("kernel_seconds",)
                    for field in metrics:
                        add(f"Game/{case}/{language}/w{width}", field, language.lower(), 3, "median")
    elif job == "weekly-units":
        from comparison_units import ARMS, QUANTILES, expected, rejected_row

        for cell in expected(weekly=True):
            row = rejected_row(cell, "no measurement")
            metrics = tuple(row["metrics"]) + (tuple(QUANTILES) if cell[0] == "A1" else ())
            for arm in ARMS:
                for field in metrics:
                    add(f"{row['goal']}/{row['row']}/{arm}", field, arm,
                        1 if cell[0] == "A1" else 3, "median")
    else:
        for stage in ("aa-first", "aa-second"):
            for row in weekly_jobs.AA_ROWS:
                for event in ("instructions", "cycles"):
                    add(f"A/A/{stage}/{row}", f"{event}_spread_pct", "hirsel", 7, "spread")
    return rows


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
    if goal in ("RTP", "SRTP", "TURN"):
        env["HIRSEL_PERF_ARTIFACTS"] = w.prepared_outputs()
    out = w.out / "counter"
    if goal == "RTP":
        counters.rtp_row(collector, out, env)
    elif goal in ("SRTP", "TURN"):
        options = ("--mode", "both") if goal == "SRTP" else ("--counters-only",)
        counters.media_rows(collector, out, env, goal, *options)
    elif goal == "Multicore S0":
        artifacts = {"compiler": w.artifact(COMPILER), "runtime": shipping_runtime(w)}
        counters.multicore_rows(collector, out, env, artifacts)
    else:
        counters.churn_row(collector, out, env, w.toolchain().parent)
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


def shipping_runtime(w):
    return w.artifact(SHIPPING_RUNTIME) / "x86_64-unknown-linux-gnu/libhirsel_core_rt.a"


def pinned_runtime(w, path):
    command = python("core/tools/measurement_artifacts.py", "--compiler", w.artifact(COMPILER), "--runtime",
                     shipping_runtime(w), "--compiler-profile", "release")
    with path.open("wb") as output:
        subprocess.run(command, cwd=ROOT, env=w.env, check=True, stdout=output)


WEEKLY_HARNESSES = {
    "weekly-objstore": ("bench/objstore/run.py", "bench/objstore/Cargo.lock"),
    "weekly-http": ("bench/http/run.py", "bench/http/services.py", "bench/http/build.py",
                    "bench/http/go/load/main.go"),
    "weekly-game": ("bench/multicore/run.py", "bench/multicore/build.py"),
    "weekly-units": ("bench/units/fair.py", "bench/units/contract.py", "bench/awfy/comparison_units.py"),
    "weekly-paired-aa": ("bench/awfy/receipt.py", "bench/awfy/receipt_identity.py"),
}


def weekly_pins(job, sha, go):
    inputs = {name: build.sha256(ROOT / name) for name in WEEKLY_HARNESSES[job]}
    pins = {"hirsel": sha, "harness": sha256(wire.canonical(inputs)).hexdigest()}
    if job in ("weekly-http", "weekly-game"):
        pins["go"] = build.sha256(go)
    if job == "weekly-game":
        pins.update(game=weekly_jobs.GAME_REV, goose=PINS["goose"])
    if job == "weekly-paired-aa":
        pins["awfy"] = PINS["awfy"]
    return pins


def weekly(w):
    try:
        cutoff = weekly_jobs.cutoff(datetime.now(timezone.utc))
    except ValueError as error:
        return Result("deferred", reason=str(error))
    if "weekly_cutoff" in w.request:
        cutoff = min(cutoff, datetime.fromisoformat(w.request["weekly_cutoff"]))
        if cutoff <= datetime.now(timezone.utc):
            return Result("timed-out", reason="booked weekly window expired before measurement")
        w.request["host"] = weekly_jobs.host_identity(w.ticket["host_class"], w.job)
    scratch = w.scratch("weekly-scratch")
    scratch.mkdir()
    try:
        return weekly_stages(w, cutoff, scratch)
    finally:
        shutil.rmtree(scratch)


def weekly_stages(w, cutoff, scratch):
    stages = WEEKLY_STAGES[w.job]
    peers = Path(w.request["peers"])
    go = Path(w.request.get("go", peers / f"{weekly_jobs.GO_VERSION}/bin/go"))
    if "game" in stages or "http" in stages:
        if not go.is_file():
            raise Unavailable(f"weekly {weekly_jobs.GO_VERSION} is unavailable")
        version = subprocess.check_output([go, "version"], text=True).split()
        wire.require(version[2:] == [weekly_jobs.GO_VERSION, "linux/amd64"], "wrong weekly Go version")
    run = weekly_jobs.WeeklyRun(w.out / "weekly", peers, go, w.env, scratch)
    if "http_replay" in w.request:
        path = run.out / "http-replay.json"
        path.write_bytes(wire.canonical(weekly_jobs.http_replay(w.request["http_replay"])))
        run.scripts["http"] += ["--replay", path]
    steps = {}
    if w.job in ("weekly-objstore", "weekly-http", "weekly-units"):
        run.env["HIRSEL_PERF_ARTIFACTS"] = w.prepared_outputs()
    if "game" in stages or "aa-first" in stages:
        pinned_runtime(w, run.out / "toolchain.json")
    prep = {"objstore": run.objstore, "aa-first": run.aa, "game": run.game}
    for name in stages:
        seconds = int((cutoff - datetime.now(timezone.utc)).total_seconds())
        if seconds < 1:
            return Result("timed-out", reason="weekly window ended")
        if name == "units":
            from comparison_units import import_rows

            rows = import_rows(run.out / "fair/fair.json", w.ticket["commit"], weekly=True)
            (run.out / "comparison").mkdir()
            (run.out / "comparison/comparison.json").write_bytes(wire.canonical({"rows": rows}))
            steps[name] = 0
        else:
            log = f"{run.out.relative_to(w.out)}/{name}"
            if name in prep:
                with (w.out / f"{log}.log").open("a") as output:
                    prep[name](output)
                seconds = int((cutoff - datetime.now(timezone.utc)).total_seconds())
                if seconds < 1:
                    return Result("timed-out", reason="weekly window ended during preparation")
            steps[name] = w.command(
                run.scripts[name], name=log, timeout=seconds, affinity=None,
                env=run.env | {"HIRSEL_BOARD_HOLD_LOG": "" if name == "fair" else str(run.out / f"{name}.holds")})
        status = steps.get(name, 124)
        if status:
            return verdict(status)
    values = weekly_jobs.metrics(run.out, steps)
    if "objstore" in stages:
        seen = defaultdict(set)
        for raw in weekly_jobs.json_lines(run.out / "objstore/time.jsonl"):
            point = (raw["mode"], raw["method"])
            wire.require(raw["run"] not in seen[point] and raw["requests"] == 8 and raw["event"] == "cycles",
                         f"invalid ObjStore repeat for {point}")
            seen[point].add(raw["run"])
        for mode, method in seen:
            if seen[mode, method] != set(range(60)):
                for metric in ("ns_per_byte", "cycles_per_byte"):
                    values.pop(f"Objstore/{mode}/{method}/{metric}", None)
    if "game" in stages:
        repeated = defaultdict(set)
        for raw in receipt.read(run.out / "game/samples.json"):
            point = raw["case"], raw["language"], raw["width"]
            if raw["status"] == "ok" and raw["instruction_active_percent"] == 100:
                wire.require(raw["repeat"] not in repeated[point], f"duplicate game repeat for {point}")
                repeated[point].add(raw["repeat"])
        for label in list(values):
            _, case, language, width, _metric = label.split("/")
            if repeated[case, language, int(width[1:])] != {1, 2, 3}:
                del values[label]
    rows = configuration(w)
    wire.require(rows == weekly_rows(w.job), "weekly catalog differs from its harness inventory")
    by_id = {key(label): value for label, value in values.items()}
    wire.require(len(by_id) == len(values) and not (by_id.keys() - rows.keys()),
                 "weekly harness emitted undeclared metric IDs")
    path = f"{run.out.relative_to(w.out)}/metrics.json"
    (w.out / path).write_bytes(wire.canonical(values))
    pins = weekly_pins(w.job, w.ticket["commit"], go)
    offered = {}
    if "http" in stages:
        tails = weekly_jobs.http_replay(receipt.read(run.out / "http/knees.json"))
        for pair, row in tails.items():
            for level, trial in row["tails"].items():
                offered[key(f"HTTP/{pair}/p99_ns_at_{level}pct")] = sha256(wire.canonical(trial)).hexdigest()
    for name, recipe in rows.items():
        if name in by_id:
            engine, = recipe["engines"]
            row_pins = pins | {"offered": offered[name]} if name in offered else pins
            # Weekly keys represent per-mode and per-engine observations, not an inferred peer pair.
            sample(w, rows, name, engine, {"value": by_id[name]}, path, pins=row_pins)
    if by_id.keys() != rows.keys():
        missing = sorted(rows.keys() - by_id.keys())
        return Result("partial", len(by_id), len(rows), f"unqualified weekly rows: {', '.join(missing)}")
    return Result("ok", len(by_id), len(rows), complete=True)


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


def diagnostic_changes(store, suite, attempt, out):
    if suite in WEEKLY_STAGES:
        analyze = weekly_changes
    elif suite == "build-diagnostics":
        analyze = build_changes
    else:
        return
    with store.snapshot() as db:
        changes = analyze(db, attempt)
    if changes:
        out.mkdir(parents=True, exist_ok=True)
        (out / "changes.json").write_bytes(wire.canonical(changes))


def aa_observations(db, sha, expected):
    rows = db.execute("""SELECT a.suite, s.row, s.contract, s.cohort, s.attempt_id,
             event.raw, observation.metric, observation.value
        FROM observation JOIN sample s USING (attempt_id, row, engine)
        JOIN event ON event.event_id=s.event_id JOIN attempt a USING (attempt_id)
        WHERE a.commit_sha=? AND a.fenced_at IS NULL AND s.status='ok' AND s.engine='hirsel'
        ORDER BY s.measured_at DESC, s.attempt_id, observation.metric""", (sha,))
    grouped = defaultdict(dict)
    for row in rows:
        if (row["suite"], row["row"]) not in expected:
            continue
        event = wire.decode(row["raw"])
        identity = wire.canonical({"host": event["host"], "pins": event["pins"]})
        key = row["suite"], row["row"], row["contract"], identity
        acquisitions = grouped[key]
        entry = acquisitions.setdefault(row["cohort"], (row["attempt_id"], {}))
        if entry[0] == row["attempt_id"]:
            entry[1][row["metric"]] = wire.decode(row["value"].encode())
    return grouped


def aa_floors(w):
    catalog = Catalog.load(Path(w.request["state"]) / "catalog.json")
    expected = {(job, row)
                for job, suite in catalog.suites.items()
                for shard in suite["shards"].values() for row in shard.get("rows", {})
                if job in GOALS or row.startswith(("compile/registry/", "store/"))}
    wire.require(bool(expected), "A/A needs the counter and Store catalog")
    with Store(w.request["state"]).snapshot() as db:
        groups = aa_observations(db, w.ticket["commit"], expected)
    floors = {}
    for (job, row_id, contract, identity), acquisitions in groups.items():
        if len(acquisitions) < MINIMUM_RUNS:
            continue
        chosen = list(acquisitions.values())[:MINIMUM_RUNS]
        metrics = set.intersection(*(set(values) for _, values in chosen))
        spreads = {}
        for metric in sorted(metrics):
            values = [values[metric] for _, values in chosen]
            low, high = min(values), max(values)
            spreads[metric] = 0.0 if high == low else (100 * (high - low) / low if low else None)
        floors.setdefault(f"{job}/{row_id}", {"contract": contract, "identity": wire.decode(identity),
                                               "attempts": [attempt for attempt, _ in chosen],
                                               "spread_percent": spreads})
    (w.out / "floors.json").write_bytes(wire.canonical(floors))
    if len(floors) != len(expected):
        return Result("partial", len(floors), len(expected),
                      "fewer than three comparable acquisitions for some rows")
    return Result("ok", len(floors), len(expected), complete=True)


def bisect_candidates(store):
    with store.snapshot() as db:
        incidents = list(db.execute("""SELECT i.id, c.row, c.attempt_id, c.baseline_attempt_id, a.commit_sha
            FROM incident i JOIN sample s ON s.event_id=i.candidate_event_id
            JOIN comparison c ON (c.attempt_id,c.row)=(s.attempt_id,s.row)
            JOIN attempt a ON a.attempt_id=c.attempt_id
            WHERE i.rule='baseline' AND i.closed_at IS NULL AND c.metric='instructions'
                AND c.verdict='regression' AND a.suite IN ('awfy','langarena')
            ORDER BY i.id"""))
    for entry in incidents:
        suite, _, name = entry["row"].partition("/")
        workload = f"{suite}/{name.replace('/', '::')}" if suite == "arena" else entry["row"]
        claim = {"row": workload, "catalog_row": entry["row"], "candidate_attempt": entry["attempt_id"],
                 "baseline_attempt": entry["baseline_attempt_id"]}
        try:
            comparable_regression(store, claim, entry["commit_sha"])
        except (KeyError, TypeError, ValueError):
            continue
        yield entry["id"], entry["commit_sha"], claim


def bisect(w):
    incident = w.request["regression"]
    try:
        good, bad, row = comparable_regression(Store(w.request["state"]), incident, w.ticket["commit"])
    except (KeyError, TypeError, ValueError) as error:
        return Result("refused", reason=str(error))
    peers = Path(w.request["peers"])
    code = w.command(python("bench/awfy/board_bisect.py", w.out / "bisect",
                            "--alert", w.out / "bisect.txt", "--awfy", peers / "awfy",
                            "--langarena", peers / "langarena", "--good", good, "--bad", bad, "--row", row,
                            "--job-class", "perf"), affinity=None)
    return verdict(code)


def comparable_regression(store, incident, commit):
    """Verify a claimed comparable instruction red against both immutable observations."""
    from receipt_identity import match_rows

    hint = incident["row"]
    row_id = incident.get("catalog_row", hint)
    screen.workload(hint)
    metric = "instructions"
    found = []
    with store.snapshot() as db:
        decision = db.execute("""SELECT verdict, baseline_attempt_id FROM comparison
            WHERE attempt_id=? AND row=? AND metric=?""",
                              (incident["candidate_attempt"], row_id, metric)).fetchone()
        wire.require(decision is not None and decision["verdict"] == "regression" and
                     decision["baseline_attempt_id"] == incident["baseline_attempt"],
                     "bisect requires a confirmed regression against the frozen row anchor")
        for attempt_id in (incident["baseline_attempt"], incident["candidate_attempt"]):
            sample_row = db.execute("""SELECT a.commit_sha, a.host_class, a.suite, a.purpose, a.fenced_at,
                        event.raw, o.value FROM observation o JOIN sample s USING (attempt_id, row, engine)
                    JOIN event ON event.event_id=s.event_id JOIN attempt a USING (attempt_id)
                    WHERE o.attempt_id=? AND o.row=? AND o.engine='hirsel' AND o.metric=? AND s.status='ok'""",
                                    (attempt_id, row_id, metric)).fetchone()
            wire.require(sample_row is not None and sample_row["purpose"] == "ordinary" and
                         sample_row["fenced_at"] is None, "bisect requires two ordinary, unfenced observations")
            found.append((sample_row, wire.decode(sample_row["raw"])))
    (baseline, left), (candidate, right) = found
    wire.require(candidate["commit_sha"] == commit and baseline["commit_sha"] != commit,
                 "bisect must target the selected SHA against a different ancestor")
    wire.require((baseline["suite"], baseline["host_class"], left["contract"]) ==
                 (candidate["suite"], candidate["host_class"], right["contract"]), "bisect contract differs")
    wire.require("identity" in left and "identity" in right, "bisect requires verified runtime receipt identities")
    match_rows(hint, left["identity"], right["identity"])
    wire.require(Decimal(candidate["value"]) * 100 >
                 Decimal(baseline["value"]) * (100 + Decimal(receipt.INSTRUCTION_LIMIT)),
                 "bisect requires an instruction regression")
    return baseline["commit_sha"], commit, hint


def run_remaining(w):
    if w.job in GOALS:
        return run_counter(w)
    if w.job in WEEKLY_STAGES:
        return weekly(w)
    return {"place-density": density, "counter-aa": aa_floors, "row-bisect": bisect,
            "build-diagnostics": build_diagnostics}[w.job](w)
