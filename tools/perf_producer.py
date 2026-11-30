"""Publish completed hirsel.perf/1 events without opening the result store."""
from datetime import datetime, timezone
import hashlib
import json
import math
import os
import subprocess
import tempfile
import uuid


def utc():
    return datetime.now(timezone.utc).isoformat(timespec="microseconds").replace("+00:00", "Z")


def encode(value):
    return (json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False) + "\n").encode()


def digest(value):
    return hashlib.sha256(encode(value)).hexdigest()


def write_event(path, payload):
    fd, name = tempfile.mkstemp(dir=path.parent)
    try:
        with os.fdopen(fd, "wb") as stream:
            stream.write(payload)
            stream.flush()
            os.fsync(stream.fileno())
        try:
            os.link(name, path)
        except FileExistsError:
            if path.read_bytes() != payload:
                raise ValueError(f"event {path.name} already exists with different bytes")
        fd = os.open(path.parent, os.O_DIRECTORY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)
    finally:
        os.unlink(name)


class Producer:
    def __init__(self, ticket, catalog, out, host, evidence, *, submit=None, notify=None, emit=None):
        self.ticket = ticket
        self.namespace = uuid.UUID(ticket["attempt_id"])
        self.catalog = catalog
        self.out = out
        self.out.mkdir(parents=True, exist_ok=True)
        self.host = host
        self.evidence = evidence.rstrip("/")
        self.submit = submit
        self.notify = notify
        self.emit = emit
        self.samples = []
        self.failed = []
        self.delivery_errors = []

    def send(self, kind, key, **fields):
        event_id = str(uuid.uuid5(self.namespace, key))
        event = {field: self.ticket[field] for field in ("attempt_id", "suite", "shard", "commit", "catalog_revision")}
        payload = encode(event | dict(schema="hirsel.perf/1", kind=kind, event_id=event_id) | fields)
        path = self.out / f"{event_id}.json"
        write_event(path, payload)
        try:
            if self.notify:
                self.notify(payload)
            if self.emit:
                subprocess.run([self.emit, path], check=True)
            if callable(self.submit):
                self.submit(payload)
            elif self.submit:
                subprocess.run(self.submit, input=payload, check=True)
        except (OSError, subprocess.CalledProcessError) as error:
            self.delivery_errors.append(f"{event_id}: {error}")
        return event_id

    def sample(self, row, engine, pins, start, end, raw, values=None, *, reason=None, rounds=None, identity=None):
        spec = self.catalog[row]
        expected_pin = spec["engines"][engine]["engine"]
        if expected_pin is not None and pins["engine"] != expected_pin:
            raise ValueError(f"{row}/{engine}: engine pin differs from catalog")
        status = "ok" if reason is None else "refused"
        rounds = (spec["rounds"] if status == "ok" else 0) if rounds is None else rounds
        fields = {}
        if status == "ok":
            if rounds != spec["rounds"] or set(values) != set(spec["metrics"]):
                raise ValueError(f"{row}/{engine}: metric or repeat contract differs from catalog")
            for key, value in values.items():
                metric = spec["metrics"][key]
                if (type(value) not in (float, int) or not math.isfinite(value) or value < 0
                        or (not metric["zero"] and value == 0)
                        or (metric["integer"] and type(value) is not int)):
                    raise ValueError(f"{row}/{engine}: invalid {key}")
                fields[key] = {"value": value, "unit": metric["unit"]}
        else:
            self.failed.append(f"{row}/{engine}: {reason}")
        extra = {}
        if identity is not None and status == "ok":
            extra["identity"] = identity
        if reason is not None:
            extra["reason"] = single_line(reason)
        if end is None:
            extra["finished_at"] = utc()
        event = self.send("sample", f"sample/{row}/{engine}", row=row, engine=engine,
                          pins=pins, contract=spec["contract"], cohort=self.ticket["cohort"], host=self.host,
                          started_at=start, measured_at=end, rounds=rounds, failures=int(reason is not None),
                          status=status, evidence=f"{self.evidence}/{raw}", metrics=fields,
                          **extra)
        self.samples.append(event)

    def finish(self, end, *, reason=None, disposition=None):
        if reason is None and self.failed:
            reason = self.failed[0]
        event = self.send("finish", "finish", finished_at=end, sample_event_ids=self.samples,
                          disposition=disposition or ("ok" if reason is None else "failed"),
                          **({"reason": single_line(reason)} if reason is not None else {}))
        if self.delivery_errors:
            raise RuntimeError("events saved for replay; delivery failed: " + "; ".join(self.delivery_errors))
        return event


def single_line(value):
    return " ".join("".join(char if char.isprintable() else " " for char in value).split()) or "acquisition refused"


def metric(unit, *, integer=False, allow_zero=False, direction="cost", aggregation="single", gate=None):
    fields = dict(unit=unit, integer=integer, zero=allow_zero, direction=direction, aggregation=aggregation)
    return fields | ({"trend": True} if gate is None else {"gate": gate})


def row(engines, metrics, recipe, *, rounds=1, pins=None, **policy):
    contract = digest(dict(recipe=recipe, rounds=rounds, metrics=metrics))
    return dict(contract=contract, rounds=rounds, metrics=metrics,
                engines={engine: {"engine": (pins or {}).get(engine)} for engine in engines}, **policy)
