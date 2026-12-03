"""Publish committed observations and the standalone correctness receipt ledger."""

from contextlib import closing
from datetime import datetime
import fcntl
import json
from pathlib import Path
import subprocess
from uuid import NAMESPACE_URL, UUID, uuid5

from perf_board import wire
from perf_board.catalog import Catalog
from perf_board.check_jobs import WEEKLY_SUITES
from perf_board.page import Timing
from perf_board.render import publish
from perf_board.store import Store
from perf_board.vopr_status import ingest
from perf_canary_state import utc
from perf_schedule import Schedule


def vopr_receipts(store, receipts):
    with Path(receipts).open("rb") as source:
        ingest(store, (wire.decode(line) for line in source if line.endswith(b"\n")), "vopr/nightly")


def canary_pending(store, catalog, repository, briefs, activated_at):
    directory = briefs / "fast-perf-canary/perf-inbox"
    if not directory.is_dir():
        return
    with (directory / ".import.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        _import_canary(store, catalog, repository, briefs, activated_at, directory)


def _import_canary(store, catalog, repository, briefs, activated_at, directory):
    from perf_canary_feed import publish as publish_receipt, specs

    pending = sorted(directory.glob("*.json"))
    if not pending:
        return
    shas = subprocess.check_output(["git", "-C", repository, "rev-list", "--first-parent",
                                   "--reverse", "refs/hirsel-perf/main"], text=True).splitlines()
    generations = {commit: index for index, commit in enumerate(shas)}
    host, = catalog.shard("canary", "main")["hosts"]
    plan = specs()
    for path in pending:
        report = json.loads(path.read_text())
        if datetime.fromisoformat(report["finished"]).timestamp() < activated_at:
            path.unlink(missing_ok=True)
            continue
        identifier, sha = report["id"], report["candidate_sha"]
        if sha not in generations:
            continue
        generation = generations[sha]
        attempt = str(uuid5(NAMESPACE_URL, f"hirsel/perf/canary/{identifier}"))
        ticket = store.register_ticket(catalog, attempt, "canary", "main", sha, host, generation,
                                       identifier, ancestors=shas[:generation])
        status = store.terminal(attempt)
        if status["state"] == "finished" and not status["missing_delivery"]:
            path.unlink(missing_ok=True)
            continue
        with store.snapshot() as db:
            claimed = db.execute("SELECT claimed_at FROM attempt WHERE attempt_id=?", (attempt,)).fetchone()[0]
        if claimed is None:
            ticket = store.claim(catalog, "canary", "canary", "main", sha, attempt_id=attempt)
        out = briefs / "fast-perf-canary" / "runs" / identifier / "perf-events"
        # Stage immutable events before submitting the finish. Its delivery list
        # makes an interrupted sample import visible and lets the next tick replay it.
        finish = out / f'{uuid5(UUID(attempt), "finish")}.json'
        if not finish.is_file():
            publish_receipt(report, ticket, plan, out, "fast-perf-canary/runs")
        receipt = store.submit("canary", finish.read_bytes())
        for event in receipt["missing_delivery"]:
            store.submit("canary", (out / f"{event}.json").read_bytes())
        if not store.terminal(attempt)["missing_delivery"]:
            path.unlink(missing_ok=True)


def timings(state, catalog, deployment, now):
    settings, standby = {}, set()
    for item in json.loads((state / "registrations.json").read_text()):
        settings[item["suite"], item["shard"], item["host"]] = item
        if item.get("fallback"):
            slot = item["suite"], item["shard"], item["fallback"]["host"]
            settings[slot] = item
            standby.add(slot)
    with closing(Schedule(state)) as schedule:
        selected = {(row["suite"], row["shard"], row["host"]): row for row in schedule.db.execute("""
            SELECT suite,shard,host,MAX(slot) AS slot FROM dispatch_selection
            WHERE phase='measure' GROUP BY suite,shard,host
        """)}
    for suite, section in catalog.suites.items():
        for shard, policy in section["shards"].items():
            if policy["kind"] == "check":
                continue
            for host in policy["hosts"]:
                slot = suite, shard, host
                if suite in WEEKLY_SUITES:
                    yield slot, Timing(8 * 86400, utc(deployment["activated_at"]), on_demand=True)
                    continue
                config = settings.get(slot, {})
                interval = config.get("interval", 3600 if suite == "canary" else 86400)
                offset = config.get("offset", 0)
                slot_start = now - (now - offset) % interval
                next_slot = max(slot_start, selected[slot]["slot"]) + interval if slot in selected else slot_start + interval
                cadence = "hourly" if interval == 3600 else "six-hourly" if interval == 21600 else "nightly"
                first = deployment["activated_at"]
                initial_due = first + config.get("seconds", interval)
                if slot in standby:
                    yield slot, Timing.for_cadence(cadence, initial_due=utc(initial_due), standby=True)
                else:
                    yield slot, Timing.for_cadence(cadence, initial_due=utc(initial_due), next_due=utc(next_slot))


def publish_live(state, now, *, wait=True, only_if_dirty=False):
    state = Path(state)
    file = state / "publication.json"
    if not file.is_file():
        return
    settings = json.loads(file.read_text())
    store = Store(state)
    if only_if_dirty and not store.publication_pending(settings["page"]):
        return
    catalog = Catalog.load(state / "catalog.json")
    publish(store, catalog, settings["page"], timing=dict(timings(state, catalog, settings, now)),
            evidence_root=state, wait=wait)
