"""Evaluate time-driven board state with the controller's clock and policy."""

from datetime import datetime

from perf_board import projection, wire
from perf_board.wire import require

SCHEMA = """
CREATE TABLE IF NOT EXISTS freshness (
    series TEXT PRIMARY KEY, initial_due TEXT NOT NULL, state TEXT NOT NULL
);
"""


def series(scope, row, engine, metric, contract):
    return wire.canonical([scope["suite"], scope["shard"], scope["host_class"], scope["epoch"],
                           row, engine, metric, contract]).decode()


def evaluate(db, snapshot, policies, now):
    changed = False
    for scope in snapshot["scopes"]:
        key = (scope["suite"], scope["shard"], scope["host_class"])
        if key not in policies:
            continue
        policy = policies[key]
        wire.object_fields(policy, {"initial_due", "stale_after"})
        due = wire.utc(policy["initial_due"])
        seconds = wire.count(policy["stale_after"], "stale age")
        require(seconds > 0, "stale age must be positive")
        for row, records in scope["rows"].items():
            contract = records["policy"]["contract"]
            for engine, arm in records["arms"].items():
                for metric, observation in arm["metrics"].items():
                    cell = series(scope, row, engine, metric, contract)
                    previous = observation["freshness"]
                    deadline = previous["initial_due"] if previous else due
                    last = observation["last_eligible"]
                    sample = last["sample"] if last is not None and last["sample"]["contract"] == contract else None
                    state = _state(sample, now, deadline, seconds)
                    if previous is None or previous["state"] != state:
                        db.execute("""INSERT INTO freshness VALUES (?,?,?) ON CONFLICT(series)
                            DO UPDATE SET state=excluded.state""", (cell, deadline, state))
                        changed = True
                    details = dict(suite=key[0], shard=key[1], host_class=key[2], row=row, engine=engine, metric=metric,
                                   contract=contract, initial_due=deadline, measured_at=sample["measured_at"] if sample else None)
                    for rule in ("missing-initial", "stale"):
                        event_id = sample["event_id"] if sample else None
                        if projection.transition(db, rule, cell, state == rule, now, details, event_id=event_id):
                            changed = True
    if changed:
        projection.bump(db)


def _state(sample, now, deadline, seconds):
    if sample is None:
        return "missing-initial" if now >= deadline else "pending"
    age = datetime.fromisoformat(now) - datetime.fromisoformat(wire.utc(sample["measured_at"]))
    return "stale" if age.total_seconds() >= seconds else "fresh"
