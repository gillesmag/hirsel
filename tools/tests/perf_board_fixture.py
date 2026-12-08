"""Clock-controlled receiver fixture for the unified page laws."""

from uuid import uuid4

from perf_board import wire
from perf_board.catalog import Catalog
from perf_board.store import Store

HOST = {"class": "boat", "id": "vm-a", "cpu_model": "EPYC", "core_kind": "physical",
        "cpus": {"measure": [2]}, "kernel": "6.18", "environment": "e" * 64}
INSTRUCTIONS = {"unit": "instructions:u", "direction": "cost", "aggregation": "single", "integer": True, "zero": False}
OWNER = "verification"
LAWS = {"owner": OWNER, "shards": {
    package: {"kind": "check", "hosts": ["boat"], "subjects": [package]} for package in ("std", "store")
}}


def suite(rows):
    return {"owner": OWNER, "shards": {"main": {"kind": "perf", "hosts": ["boat"], "rows": rows}}}


class Feed:
    def __init__(self, base, suites):
        self.now = "2026-11-30T07:59:00Z"
        self.store = Store(base, clock=lambda: self.now)
        classes = {host for section in suites.values() for shard in section["shards"].values()
                   for host in shard["hosts"]}
        self.catalog = Catalog({"hosts": {host: {} for host in sorted(classes)}, "suites": suites})

    def ticket(self, suite, commit, generation, ancestors=(), shard="main", host="boat"):
        attempt_id = str(uuid4())
        self.store.register_ticket(self.catalog, attempt_id, suite, shard, commit, host, generation,
                                   self.now, ancestors=ancestors)
        return self.store.claim(self.catalog, OWNER, suite, shard, commit, host_class=host, attempt_id=attempt_id)

    def submit(self, event):
        return self.store.submit(OWNER, wire.canonical(event))

    @staticmethod
    def event(ticket, kind, **fields):
        booked = {key: ticket[key] for key in ("attempt_id", "catalog_revision", "suite", "shard", "commit")}
        return dict(booked, schema="hirsel.perf/1", kind=kind, event_id=str(uuid4()), **fields)

    def sample(self, ticket, name, engine, measured_at, **values):
        row = self.catalog.shard(ticket["suite"], ticket["shard"])["rows"][name]
        metrics = {key: {"unit": row["metrics"][key]["unit"], "value": value} for key, value in values.items()}
        event = self.event(
            ticket, "sample", row=name, engine=engine, cohort=ticket["cohort"], contract=row["contract"],
            host=HOST | {"class": ticket["host_class"]},
            rounds=row["rounds"], failures=0, started_at=measured_at, measured_at=measured_at, status="ok",
            evidence=f"{ticket['attempt_id']}/{engine}.json",
            pins={"toolchain": ticket["commit"]} if engine == "hirsel" else {}, metrics=metrics,
        )
        self.submit(event)
        return event

    def finish(self, ticket, samples=(), *, disposition="ok", reason=None):
        fields = {"reason": reason} if reason else {}
        self.submit(self.event(ticket, "finish", finished_at=self.now, disposition=disposition,
                               sample_event_ids=[sample["event_id"] for sample in samples], **fields))

    def record_vopr(self, at, *, seeds, outcome):
        complete = outcome == "ok"
        self.store.import_vopr({
            "event_id": str(uuid4()), "attempt_id": str(uuid4()), "commit": "d" * 40, "subject": "nightly",
            "observed_at": at, "started_at": at if complete else None, "finished_at": at,
            "checked": seeds, "expected": 1200, "outcome": outcome, "complete": complete,
            "first_error": None if complete else "Boat capacity", "evidence": f"vopr/{outcome}.json",
        })

    def record_laws(self, timed_out, result):
        passed = self.ticket("laws", timed_out["commit"], 1, shard="std")
        for ticket, outcome, checked, error in ((passed, "ok", 2, None),
                                                (timed_out, result.outcome, 1, result.reason)):
            package = ticket["shard"]
            self.submit(self.event(
                ticket, "check", subject=package, observed_at=self.now, started_at=self.now, finished_at=self.now,
                checked=checked, expected=2, outcome=outcome, complete=outcome == "ok",
                first_error=error, evidence=f"laws/{package}.json",
            ))
