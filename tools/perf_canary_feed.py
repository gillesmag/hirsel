"""Project already-qualified canary observations into the common feed."""
from fractions import Fraction
import json
from pathlib import Path

from perf_canary_state import RUNGS, accept_row
from perf_producer import Producer, digest, metric, row

MANIFEST = Path(__file__).resolve().parents[1] / "bench/perf-canary/rows.json"


def specs():
    return json.loads(MANIFEST.read_text())["rows"]


def metrics_for(spec):
    fields = {}
    for field in spec["metrics"]:
        name, rule, unit = field["name"], field["rule"], field["units"]
        if rule == "scaling":
            fields.update((f"{name}/{rung}", metric("instructions/row")) for rung in RUNGS)
        else:
            normalized = unit.startswith("instructions per ") or rule in ("throughput", "switches")
            units = {"bytes": "B", "KiB": "B", "KiB per Place": "B/Place",
                     "milli MiB/s": "MiB/s"}.get(unit, unit)
            if rule.startswith("instructions-"):
                units = "instructions:u" if spec.get("work") == 1 else f"instructions/{spec['unit']}"
            fields[name] = metric(units, integer=rule != "throughput" and not normalized,
                                  allow_zero=rule in ("switches", "rechecked") or unit in ("fds", "threads"),
                                  direction="rate" if rule == "throughput" else "cost")
    return fields


def row_id(name):
    return name.replace("::", "/")


def catalog(plan):
    return {row_id(spec["id"]): row(("hirsel",), metrics_for(spec), spec, seed_samples=3) for spec in plan}


def values_for(spec, observation):
    values = {}
    for field in spec["metrics"]:
        name, rule, unit = field["name"], field["rule"], field["units"]
        names = (f"{name}/{rung}" for rung in RUNGS) if rule == "scaling" else (name,)
        for key in names:
            value = Fraction(*observation["metrics"][key])
            if unit.startswith("KiB"):
                value *= 1024
            elif rule == "throughput":
                value /= 1000
            values[key] = value.numerator if value.denominator == 1 else float(value)
    return values


def publish(report, ticket, plan, out, evidence, *, submit=None):
    if ticket["suite"] != "canary" or ticket["commit"] != report["candidate_sha"]:
        raise ValueError("canary report does not match its ticket")
    if ticket["purpose"] == "ordinary" and (report["kind"] != "main" or report["trigger"] == "manual"):
        raise ValueError("canary replay needs a diagnostic ticket")
    host = report["host"]
    host_identity = None if host is None else {
        "class": ticket["host_class"], "id": host["host"], "cpu_model": host["cpu_model"],
        "core_kind": "P-core", "cpus": {"measure": host["affinity"], "reserved": host["reserved"]},
        "kernel": host["kernel"], "environment": digest(host),
    }
    producer = Producer(ticket, catalog(plan), out, host_identity, evidence, submit=submit)
    by_id = {spec["id"]: spec for spec in plan}
    pins = {"engine": report["candidate_sha"], "harness": report["contract"]}
    if host is not None and report["infrastructure"] != "contract-mismatch":
        for observation in report["rows"]:
            name = observation["row"]
            if name not in by_id or observation["state"] != "ok":
                continue
            start, end = observation.get("started_at"), observation.get("measured_at")
            if not start or not end:
                raise ValueError(f"{name}: no immutable acquisition timestamp")
            producer.sample(row_id(name), "hirsel", pins, start.replace("+00:00", "Z"), end.replace("+00:00", "Z"),
                            f'{report["id"]}/canary.json', values_for(by_id[name], observation))
    status = report["status"]
    if status == "green":
        disposition = "ok" if report["complete"] and producer.samples else "partial"
    else:
        disposition = {"red": "failed", "warning": "failed", "unbaselined": "not-ready",
                       "contract-mismatch": "not-ready", "host-deferred": "deferred",
                       "deferred-capacity": "deferred-capacity", "not-ready": "not-ready",
                       "timeout": "timed-out", "incomplete": "partial"}.get(
                           status, "partial" if producer.samples else "failed")
    reason = report["reason"] or (status if disposition != "ok" else None)
    if oldest := report.get("oldest_undelivered"):
        pending = f"canary outbox pending since {oldest}"
        reason = f"{reason} · {pending}" if reason else pending
    producer.finish(report["finished"].replace("+00:00", "Z"), reason=reason, disposition=disposition)


def probe_values(spec, receipt, wire_result):
    validated = accept_row(spec, wire_result(receipt))
    if validated["state"] != "ok":
        raise ValueError(validated["reason"])
    return values_for(spec, validated)
