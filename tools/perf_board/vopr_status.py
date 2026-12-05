"""Project completed receipts from the independent VOPR nightly owner."""

import argparse
from datetime import datetime, timezone
from pathlib import Path
from uuid import NAMESPACE_URL, uuid5

from perf_board import wire
from perf_board.store import Store


def status_record(receipt, evidence_prefix):
    if receipt["scope"] != "full":
        return None
    night = wire.identifier(receipt["night"])
    finished = wire.utc(receipt["finished_utc"])
    try:
        started = datetime.strptime(night.split("Z-", 1)[0], "%Y-%m-%dT%H%M%S").replace(tzinfo=timezone.utc)
        started = wire.utc(started.isoformat())
    except ValueError:
        started = None
    seeds = wire.count(receipt["seeds_executed"], "executed seed")
    phase, exit_status = receipt["phase"], receipt["status"]
    complete = seeds > 0 and receipt.get("full_sweep", False)
    if complete:
        outcome = "failed" if exit_status else "ok"
    elif phase == "sweep-deferred":
        outcome = "deferred"
    elif exit_status == 124:
        outcome = "timed-out"
    elif phase in {"checkout", "inventory", "build", "prepare"}:
        outcome = "startup-failed"
    elif seeds == 0:
        outcome = "zero-seeds"
    else:
        outcome = "partial"

    reason = None
    if outcome != "ok":
        if red := receipt.get("first_seed_red"):
            reason = f"{red['law']} {red['script']}" if "script" in red else f"{red['law']} seed {red['seed']}"
        elif reds := receipt.get("deterministic_reds"):
            reason = f"{reds[0]} seed 0"
        elif errors := receipt.get("evidence_errors"):
            reason = " ".join(errors[0].split())
        else:
            reason = f"{phase} (exit {exit_status})"
    attempt = uuid5(NAMESPACE_URL, f"hirsel/vopr/nightly/{night}")
    return dict(subject="nightly", commit=receipt["commit"], attempt_id=str(attempt),
                event_id=str(uuid5(attempt, "receipt")), checked=seeds, expected=None,
                started_at=started, finished_at=finished, observed_at=finished, outcome=outcome,
                first_error=reason, evidence=f"{evidence_prefix.rstrip('/')}/{night}", complete=complete)


def ingest(store, rows, evidence_prefix):
    for receipt in rows:
        if status := status_record(receipt, evidence_prefix):
            store.import_vopr(status)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--state", type=Path, required=True)
    parser.add_argument("--evidence-prefix", required=True)
    parser.add_argument("receipts", type=Path)
    args = parser.parse_args()
    with args.receipts.open("rb") as receipts:
        # The owner appends one newline-terminated receipt under flock. A reader
        # may catch an in-flight append and can pick it up on the next import.
        ingest(Store(args.state), (wire.decode(line) for line in receipts if line.endswith(b"\n")),
               args.evidence_prefix)
    return 0
