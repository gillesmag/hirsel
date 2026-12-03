"""The executable hirsel.perf/1 JSON contract."""

from datetime import datetime, timezone
import json
import math
import re
from uuid import UUID

try:
    from tools.lib.atomic import canonical_json as canonical, utc_now as now
except ModuleNotFoundError:
    from lib.atomic import canonical_json as canonical, utc_now as now

SCHEMA = "hirsel.perf/1"
SAMPLE_STATUS = {"ok", "failed", "refused", "not-run"}
FINISH_STATUS = SAMPLE_STATUS | {"partial", "timed-out", "deferred", "deferred-capacity", "not-ready", "lost"}
COMMON = {"schema", "kind", "attempt_id", "event_id", "catalog_revision", "suite", "shard", "commit"}
SAMPLE = {"row", "engine", "contract", "cohort", "host", "pins", "started_at", "measured_at",
          "rounds", "failures", "status", "evidence", "metrics"}
FINISH = {"finished_at", "disposition", "sample_event_ids"}
CHECK = {"subject", "observed_at", "started_at", "finished_at", "checked", "expected",
         "outcome", "first_error", "evidence", "complete"}
CHECK_OUTCOMES = {"pending", "running", "ok", "failed", "partial", "timed-out", "deferred",
                  "unavailable", "startup-failed", "zero-seeds", "refused"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def object_fields(value, required, optional=()):
    require(isinstance(value, dict), "expected a JSON object")
    missing = set(required) - value.keys()
    extra = value.keys() - set(required) - set(optional)
    require(not (missing or extra), f"missing fields {sorted(missing)}, unknown fields {sorted(extra)}")


def text(value, name):
    require(isinstance(value, str) and bool(value.strip()) and value.isprintable(), f"invalid {name}")
    return value


def digest(value, name, lengths=(64,)):
    require(isinstance(value, str) and len(value) in lengths and re.fullmatch("[0-9a-f]+", value),
            f"invalid {name} digest")
    return value


def identifier(value):
    require(isinstance(value, str) and re.fullmatch(r"[A-Za-z0-9_.-]+(?:/[A-Za-z0-9_.-]+)*", value)
            and all(part not in {".", ".."} for part in value.split("/")), f"invalid ID {value!r}")
    return value


def uuid(value, name):
    require(isinstance(value, str), f"invalid {name}")
    try:
        parsed = UUID(value)
    except ValueError:
        raise ValueError(f"invalid {name}") from None
    require(str(parsed) == value, f"invalid {name}")
    return value


def utc(value):
    require(isinstance(value, str) and re.fullmatch(
        r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|\+00:00)", value), "expected RFC 3339 UTC")
    try:
        date = datetime.fromisoformat(value.replace("Z", "+00:00"))
    except ValueError:
        raise ValueError(f"invalid UTC timestamp {value!r}") from None
    return date.isoformat(timespec="microseconds").replace("+00:00", "Z")


def count(value, name):
    require(type(value) is int and value >= 0, f"invalid {name} count")
    return value


def number(value, name):
    require((type(value) is int or (type(value) is float and math.isfinite(value))) and value >= 0,
            f"invalid {name} value")
    return value


def _unique_object(pairs):
    value = {}
    for key, item in pairs:
        require(key not in value, f"duplicate JSON field {key!r}")
        value[key] = item
    return value


def _invalid_constant(value):
    raise ValueError(f"invalid JSON number {value}")


def decode(raw):
    return json.loads(raw.decode("utf-8"), object_pairs_hook=_unique_object, parse_constant=_invalid_constant)


def host_fields(host, *, partial=False):
    fields = {"id", "class", "cpu_model", "core_kind", "cpus", "kernel", "environment"}
    object_fields(host, set() if partial else fields, fields if partial else set())
    for key, value in host.items():
        if key == "environment":
            digest(value, key)
        elif key == "cpus":
            require(isinstance(value, dict) and bool(value), "invalid CPUs by role")
            for role, cpus in value.items():
                identifier(role)
                require(isinstance(cpus, list) and bool(cpus), "invalid CPU list")
                for cpu in cpus:
                    count(cpu, "CPU")
                require(len(set(cpus)) == len(cpus), "duplicate CPU in role")
        else:
            text(value, key)


def event(raw):
    value = decode(raw)
    require(isinstance(value, dict) and value.get("schema") == SCHEMA, "unsupported result schema")
    kind = value.get("kind")
    require(kind in ("sample", "finish", "check"), "unknown event kind")
    fields, optional = {
        "sample": (SAMPLE, {"reason", "finished_at", "identity"}),
        "finish": (FINISH, {"reason"}),
        "check": (CHECK, {"laws"}),
    }[kind]
    object_fields(value, COMMON | fields, optional)
    uuid(value["attempt_id"], "attempt ID")
    uuid(value["event_id"], "event ID")
    digest(value["catalog_revision"], "catalog revision")
    digest(value["commit"], "commit", (40,))
    identifier(value["suite"])
    identifier(value["shard"])
    if kind == "sample":
        _sample(value)
    elif kind == "finish":
        _finish(value)
    else:
        check(value)
    return value


def check(value):
    text(value["subject"], "check subject")
    observed = utc(value["observed_at"])
    started = utc(value["started_at"]) if value["started_at"] is not None else None
    finished = utc(value["finished_at"]) if value["finished_at"] is not None else None
    require(started is None or started <= (finished or observed), "invalid check start")
    require(finished is None or finished <= observed, "invalid check end")
    checked = count(value["checked"], "checked")
    expected = value["expected"]
    require(expected is None or checked <= count(expected, "expected"), "checked exceeds expected work")
    outcome = text(value["outcome"], "check outcome")
    require(outcome in CHECK_OUTCOMES, "unknown check outcome")
    require((finished is None) == (outcome in ("pending", "running")), "invalid check terminal state")
    require(type(value["complete"]) is bool and
            (not value["complete"] or outcome in ("ok", "failed")), "invalid check completeness")
    require(outcome != "ok" or value["complete"], "successful check must have completed")
    require(outcome not in ("pending", "zero-seeds") or checked == 0, "unrun check has executed work")
    if value["first_error"] is not None or outcome not in ("pending", "running", "ok"):
        text(value["first_error"], "first error")
    text(value["evidence"], "check evidence")
    if "laws" in value:
        require(value.get("suite") == "laws" and value["complete"], "law history requires a complete laws check")
        reports = value["laws"]
        require(isinstance(reports, list) and reports, "missing law reports")
        tests = 0
        for report in reports:
            object_fields(report, {"package", "tests", "law_count", "witnesses", "tripwires",
                                   "definitions", "reached_outside"})
            text(report["package"], "law package")
            tests += count(report["tests"], "law tests")
            count(report["law_count"], "law count")
            tripwires = report["tripwires"]
            object_fields(tripwires, {"reached", "total"})
            missed = count(tripwires["total"], "tripwire total") - count(tripwires["reached"], "tripwires reached")
            definitions = report["definitions"]
            require(isinstance(definitions, dict), "invalid tripwire definitions")
            require(missed == sum(count(n, "unreached tripwires") for n in definitions.values()),
                    "tripwire counts disagree")
            for definition in definitions:
                text(definition, "tripwire definition")
            outside = report["reached_outside"]
            require(isinstance(outside, list), "invalid outside tripwires")
            for site in outside:
                text(site, "tripwire site")
            witnesses = report["witnesses"]
            require(isinstance(witnesses, list), "invalid law witnesses")
            for witness in witnesses:
                require(isinstance(witness, list) and len(witness) == 4, "invalid law witness")
                definition, site, label, hits = witness
                text(definition, "law test")
                require(isinstance(site, str) and isinstance(label, str), "invalid witness identity")
                count(hits, "witness hits")
        require(tests > 0 and tests == checked, "law reports disagree with checked work")


def _status(value, field, allowed):
    status = text(value[field], field)
    require(status in allowed, f"unknown {field} {status!r}")
    if status != "ok" or "reason" in value:
        text(value.get("reason"), "reason")
    return status


def _sample(value):
    identifier(value["row"])
    identifier(value["engine"])
    digest(value["contract"], "contract")
    identifier(value["cohort"])
    host_fields(value["host"])
    require(isinstance(value["pins"], dict), "expected source or artifact pins")
    for key, pin in value["pins"].items():
        identifier(key)
        digest(pin, f"{key} pin", (40, 64))
    status = _status(value, "status", SAMPLE_STATUS)
    started = value["started_at"]
    measured = value["measured_at"]
    if measured is not None:
        end = utc(measured)
        require(status != "not-run" and utc(started) <= end, "invalid acquisition interval")
    else:
        require(status != "ok", "a successful sample requires measurement time")
        end = utc(value.get("finished_at"))
        require(started is None or utc(started) <= end, "invalid acquisition interval")
    if "finished_at" in value:
        require(utc(value["finished_at"]) >= end, "terminal time precedes the measurement")
    count(value["rounds"], "rounds")
    count(value["failures"], "failures")
    if status == "not-run":
        require(value["rounds"] == 0 and value["failures"] == 0, "non-run sample has completed operations")
    text(value["evidence"], "evidence")
    require(isinstance(value["metrics"], dict), "expected a metrics map")
    require(status == "ok" or not value["metrics"], "unsuccessful samples cannot contain metrics")
    for key, metric in value["metrics"].items():
        identifier(key)
        object_fields(metric, {"value", "unit"})
        number(metric["value"], key)
        text(metric["unit"], "metric unit")
    if "identity" in value:
        require(isinstance(value["identity"], dict), "invalid receipt identity")


def _finish(value):
    utc(value["finished_at"])
    _status(value, "disposition", FINISH_STATUS)
    listing = value["sample_event_ids"]
    require(isinstance(listing, list), "expected sample event ID list")
    for sample_id in listing:
        uuid(sample_id, "sample event ID")
    require(len(set(listing)) == len(listing) and value["event_id"] not in listing, "invalid finish event ID list")
