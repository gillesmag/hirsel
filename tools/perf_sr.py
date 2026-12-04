"""Qualification and publication for Store & Runner perf-board rows."""

from datetime import datetime, timezone
import math
import os
from pathlib import Path
from statistics import mean, median
import subprocess
from tempfile import NamedTemporaryFile
from uuid import UUID, uuid5

from perf_board import wire

try:
    from tools.lib.atomic import utc_now
except ModuleNotFoundError:
    from lib.atomic import utc_now

ROOT = Path(__file__).resolve().parents[1]
WIRE_HOST = ("class", "id", "cpu_model", "core_kind", "cpus", "kernel", "environment")
PROFILES = {"dev": "cranelift", "release": "llvm"}
SHIPPING_RUNTIME = "shipping-release-fat-lto"
SESSIONS = 64
TOGGLES = SESSIONS * 200
S4_CELLS = tuple(f"a{alpha}-{pipeline}-c32" for alpha in ("0", "1.5") for pipeline in ("off", "40"))
DURABLE_ACK = "durable-before-client-ack"


def positive(value):
    return type(value) in (int, float) and math.isfinite(value) and value > 0


def metric(value, unit):
    return {"value": value, "unit": unit}


def refuse(reason):
    return {}, reason


def counters(raw, events):
    counts = raw["counts"]
    return {name: metric(counts[event], unit) for name, event, unit in events
            if type(counts.get(event)) is int and counts[event] > 0 and raw["active"].get(event) == 100}


USER_COUNTERS = (
    ("instructions", "instructions:u", "instructions:u"),
    ("cycles", "cycles:u", "cycles:u"),
)
STORE_COUNTERS = (*USER_COUNTERS, ("cache_misses", "cache-misses:u", "cache-misses:u"),
                  ("dtlb_load_misses", "dTLB-load-misses:u", "dTLB-load-misses:u"))


def store_metrics(row, host, raw, booked_host):
    parts = row.split("/")
    _, workload, profile = parts[:3]
    if (raw["profile"] != profile or raw["backend"] != PROFILES[profile]
            or raw["runtime_profile"] != SHIPPING_RUNTIME or raw["workload"].lower() != workload):
        return refuse("Store profile, backend, shipping runtime or workload mismatch")
    disk = len(parts) == 4 and parts[3] == "fsync"
    storage = "disk" if disk else "tmpfs" if len(parts) == 4 else "memory"
    if not host["class"].endswith(f"-{storage}") or host.get("storage") != storage or raw["storage"] != storage:
        return refuse("Store storage class mismatch")
    if len(parts) == 4 and not disk and parts[3] != f"i{raw['indexes']}":
        return refuse("Store index mode mismatch")
    if workload == "r1" and (not booked_host or host["id"] != booked_host
                             or "i9-13900" not in host["cpu_model"] or host["core_kind"] != "p-core"):
        return refuse("R1 requires a reserved i9-13900 P-core on the booked host")
    if raw.get("oracle_ok") is not True:
        return refuse(raw.get("censored") or "Store READY/DONE or post-phase oracle failed")
    if workload == "r1" and raw.get("done_result") != 5_000_750_000:
        return refuse("R1 checksum mismatch")
    if disk:
        metrics = counters(raw, (("kernel_instructions", "instructions:k", "instructions:k"),))
        if positive(raw.get("wall_ns")):
            metrics["wall_seconds"] = metric(raw["wall_ns"] / 1e9, "s")
    else:
        metrics = counters(raw, USER_COUNTERS if workload == "r1" else STORE_COUNTERS)
    if workload == "r5":
        commits = raw.get("completed_operations")
        instructions = metrics.pop("instructions", None)
        valid_commits = type(commits) is int and commits > 0 and commits % 64 == 0 and commits == raw["done_result"]
        if instructions and valid_commits:
            metrics["instructions_per_commit"] = metric(instructions["value"] / commits, "instructions/commit")
    return metrics, None if metrics else "no fully active Store metric"


def checkbox_metrics(row, raw):
    if raw.get("oracle_ok") is not True:
        return refuse(raw.get("reason") or "Checkbox workload oracle failed")
    if row == "checkbox/converge/c64":
        if raw.get("returned") != TOGGLES or not positive(raw.get("seconds")):
            return refuse("Checkbox convergence did not return all toggles")
        return {"toggles_per_second": metric(TOGGLES / raw["seconds"], "toggles/s")}, None
    if raw.get("connections") != SESSIONS:
        return refuse("Checkbox RSS requires 64 live sessions")
    if raw.get("subscribed") is not (row == "checkbox/memory-subscribed/c64"):
        return refuse("Checkbox RSS subscription mode mismatch")
    idle, live = raw["idle_rss_bytes"], raw["live_rss_bytes"]
    if not positive(idle) or not positive(live) or live <= idle:
        return refuse("Checkbox idle/live RSS invalid")
    return {"rss_per_session": metric((live - idle) / SESSIONS, "B/session")}, None


def transfer_totals(totals):
    try:
        values = [totals[key] for key in ("count", "sum", "min", "changed")]
    except (KeyError, TypeError):
        return False
    if not all(type(value) is int or (type(value) is str and value.isascii() and value.isdecimal())
               for value in values):
        return False
    count, balance, minimum, changed = map(int, values)
    return count == 100_000 and balance == 100_000_000_000_000 and minimum >= 0 and 0 < changed <= count


def window_metrics(raw, cell, window):
    if (raw.get("cell") != cell or raw.get("window") != window or raw.get("warmup") != 5
            or raw.get("seconds") != 15):
        return refuse("Metal transfer window mismatch")
    if (raw.get("durability") != DURABLE_ACK or raw.get("failures") != 0
            or not transfer_totals(raw.get("totals"))
            or raw["totals"] != raw.get("reopened_totals") or raw.get("interference") != "PASS"):
        return refuse("Metal transfer durability, reopen or oracle failed")
    if window == "place-cpu":
        cpu_us, acks = raw.get("place_cpu_us"), raw.get("acks_through_drain")
        if positive(cpu_us) and type(acks) is int and acks > 0:
            return {"place_cpu_per_ack": metric(cpu_us / acks, "us/ack")}, None
    elif type(raw.get("acks_in_window")) is int and raw["acks_in_window"] > 0:
        return {"tps": metric(raw["acks_in_window"] / raw["seconds"], "transactions/s")}, None
    return refuse("Metal window has no valid acknowledgement count or CPU reading")


def s4_metrics(cell, engine, lineup, rounds):
    """Qualify one engine/cell after the three rotated rounds have reopened."""
    if cell not in S4_CELLS or len(rounds) != 3 or {r["round"] for r in rounds} != {0, 1, 2}:
        return refuse("S4 requires three unique rounds")
    if engine not in lineup or len(set(lineup)) != len(lineup):
        return refuse("S4 engine lineup has duplicate or missing engines")
    for row in rounds:
        if (row["engine"] != engine or row["cell"] != cell or row["warmup"] != 30
                or row["seconds"] != 300 or row["clients"] != 32):
            return refuse("S4 engine, cell or window mismatch")
        if row["position"] != (lineup.index(engine) - row["round"]) % len(lineup):
            return refuse("S4 rotation mismatch")
        if (row.get("durability") != DURABLE_ACK or row.get("durable_readback") is not True
                or (engine == "spacetimedb" and row.get("confirmed_reads") is not True)):
            return refuse("S4 durable acknowledgement contract failed")
        expected = row.get("pre_reopen_totals")
        if (row.get("verify_ok") is not True or row.get("interference") != "PASS"
                or not transfer_totals(row.get("totals")) or not transfer_totals(expected)
                or row.get("reopened_totals") != expected or row.get("failures") != 0):
            return refuse("S4 oracle, interference or post-round reopen failed")
        if not all(positive(row.get(key)) for key in ("tps", "p50_ms", "p99_ms")) or row["p99_ms"] < row["p50_ms"]:
            return refuse("S4 round is missing throughput or ordered HDR percentiles")
    return {"tps": metric(mean(r["tps"] for r in rounds), "transactions/s"),
            "p50": metric(median(r["p50_ms"] for r in rounds), "ms"),
            "p99": metric(median(r["p99_ms"] for r in rounds), "ms")}, None


def qualify(row, engine, host, raw, booked_host):
    if row.startswith("store/"):
        return store_metrics(row, host, raw, booked_host)
    if row.startswith("checkbox/"):
        return checkbox_metrics(row, raw)
    if row.startswith("metal/"):
        _, cell, window = row.split("/")
        return window_metrics(raw, cell, window)
    if row.startswith("keynote2/"):
        return s4_metrics(row.split("/")[1], engine, raw["lineup"], raw["rounds"])
    raise ValueError(f"unknown S&R row {row}")


def sample_event(ticket, row, engine, host, pins, evidence, raw):
    measured_at = raw.get("measured_at")
    if measured_at is None:
        metrics, reason = refuse(raw.get("reason") or "measurement never reached its terminal marker")
    else:
        metrics, reason = qualify(row, engine, host, raw, ticket.get("host_id"))
    event = envelope(ticket, "sample", f"{row}/{engine}")
    event.update(row=row, engine=engine, host={key: host[key] for key in WIRE_HOST}, pins=pins, evidence=str(evidence),
                 contract=ticket["contracts"][row], cohort=ticket["cohort"],
                 started_at=raw["started_at"], measured_at=measured_at,
                 rounds=len(raw.get("rounds", ())) if row.startswith("keynote2/") else int(measured_at is not None),
                 failures=raw.get("failures", 0), status="refused" if reason else "ok", metrics=metrics)
    if reason:
        event.update(reason=" ".join(reason.split()))
        if measured_at is None:
            event.update(status="not-run", finished_at=raw["finished_at"])
    return event


def envelope(ticket, kind, identity):
    attempt = UUID(ticket["attempt_id"])
    return {key: ticket[key] for key in ("attempt_id", "suite", "shard", "commit", "catalog_revision")} | {
        "schema": wire.SCHEMA, "kind": kind, "event_id": str(uuid5(attempt, identity)),
    }


class Attempt:
    """Store each event before delivery, so dispatch can replay identical bytes."""

    def __init__(self, ticket, spool, submit, *, emitter=None):
        self.ticket = ticket
        self.spool = spool
        self.submit = submit
        self.emitter = emitter
        self.seen = {}
        self.delivery_errors = []
        self.spool.mkdir(parents=True)

    def publish(self, event):
        path = self.spool / (event["event_id"] + ".json")
        payload = wire.canonical(event) + b"\n"
        with NamedTemporaryFile(dir=self.spool) as pending:
            pending.write(payload)
            pending.flush()
            os.fsync(pending.fileno())
            os.link(pending.name, path)
        fd = os.open(self.spool, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)
        try:
            if self.emitter:
                subprocess.run([self.emitter, path], check=True)
            elif self.submit:
                subprocess.run(self.submit, input=payload, check=True)
        except (OSError, subprocess.CalledProcessError) as error:
            self.delivery_errors.append(f"{path}: {error}")

    def sample(self, row, engine, host, pins, evidence, raw):
        event = sample_event(self.ticket, row, engine, host, pins, evidence, raw)
        self.publish(event)
        self.seen[event["event_id"]] = event["status"]

    def finish(self, reason=None):
        event = envelope(self.ticket, "finish", "finish")
        if reason is None and (not self.seen or any(status != "ok" for status in self.seen.values())):
            reason = "one or more measurements did not qualify"
        event.update(finished_at=utc_now(), disposition="failed" if reason else "ok",
                     sample_event_ids=list(self.seen))
        if reason:
            event["reason"] = " ".join(reason.split())
        self.publish(event)
        if self.delivery_errors:
            raise RuntimeError("\n".join(self.delivery_errors))
        return int(reason is not None)
