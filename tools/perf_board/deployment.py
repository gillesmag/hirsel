"""Compose the deployed catalog and dispatch registrations from producer declarations."""

import json
from pathlib import Path
import runpy
import subprocess
from types import SimpleNamespace

from perf_board.catalog import Catalog
from perf_schedule import BOAT_LAW_POOL, CANONICAL_TARGETS, PROFILE, kiln_route


ROOT = Path(__file__).resolve().parents[2]
LAW_BATCH_SECONDS = 1800
LAW_SHARD_SECONDS = 120
LAW_PIN_SECONDS = 600
LANGUAGE_SOURCE = ("bench/awfy", "bench/perf-canary", "bench/structures",
                   "core/core", "core/std", "core/programs", "core/tools", "core/langarena",
                   "crates/hirsel-sdk/client", "tools/capped", "tools/lib", "tools/loopback_peer.py",
                   "tools/perf_core_lease.py", "tools/perf_producer.py", "tools/perf_board",
                   "tools/perf_sr.py", "tools/toolchain-dist")


def _law_batches(entries, capacity):
    return runpy.run_path(str(ROOT / "tools/boat-dispatch"))["batches"](entries, capacity)


def pack_law_shards(shards, *, batch_seconds=LAW_BATCH_SECONDS,
                    shard_seconds=LAW_SHARD_SECONDS, pin_seconds=LAW_PIN_SECONDS):
    """Pack serial law shards into minimal Boat VM batches via boat-dispatch.batches()."""
    entries = [
        SimpleNamespace(
            lane=shard,
            seconds=min(batch_seconds, pin_seconds if shard.startswith("pins/") else shard_seconds),
        )
        for shard in sorted(shards)
    ]
    groups = sorted(_law_batches(entries, batch_seconds), key=lambda group: min(item.lane for item in group))
    packed = []
    for index, group in enumerate(groups, 1):
        ordered = sorted(group, key=lambda item: item.lane)
        subjects = [subject for item in ordered for subject in shards[item.lane]["subjects"]]
        arguments = {
            "law_subjects": [item.lane for item in ordered],
            "law_subject_members": {item.lane: list(shards[item.lane]["subjects"]) for item in ordered},
            "law_subject_seconds": {item.lane: item.seconds for item in ordered},
            "batch_seconds": batch_seconds,
        }
        packed.append((f"batch-{index}", {"kind": "check", "subjects": subjects}, arguments))
    return packed


def check_plan(settings, manifest):
    jobs = manifest["jobs"]
    for suite, spec in manifest["catalog"]["suites"].items():
        if suite == "vopr":
            yield suite, "nightly", spec["owner"], spec["shards"]["nightly"], None
            continue
        meta = jobs[suite]
        placement = meta["placement"]
        configured = settings["checks"].get(suite, {})
        route = dict(settings["placements"][configured.get("placement", placement)])
        if suite == "place-density" and configured.get("enabled") is not False:
            from perf_board.remaining_jobs import density_booking

            reservation = route.get("reservation")
            if reservation or configured.get("enabled") is True:
                density_booking(reservation or {})
            else:
                configured = configured | {"enabled": False}
        cadence = meta["cadence"]
        pool = route.get("resource", route["host"])
        if pool == "boat" or (pool == BOAT_LAW_POOL and suite != "laws"):
            raise ValueError("the board dispatches only nightly Laws to Boat")
        if suite == "laws" and pool == BOAT_LAW_POOL and len(spec["shards"]) > 1:
            interval, offset, batch_seconds, _ = PROFILE["laws"]
            for shard, policy, arguments in pack_law_shards(spec["shards"], batch_seconds=batch_seconds):
                job = route | dict(seconds=meta["seconds"], interval=interval, offset=offset,
                                   targets=meta["targets"], command=[meta["worker"]], arguments=arguments)
                if "(opt-in)" in cadence or configured.get("enabled") is False:
                    job = None
                yield suite, shard, spec["owner"], policy, job
            continue
        for shard, policy in spec["shards"].items():
            if cadence == "on shared build":
                interval, offset = 1, 0
            else:
                interval, offset = 86400, 3 * 3600 + 15 * 60
            job = route | dict(seconds=meta["seconds"], interval=interval, offset=offset,
                               targets=meta["targets"], command=[meta["worker"]])
            if suite == "place-density" and kiln_route(pool, route.get("reservation", {})):
                job.update(command=[f'source/{meta["worker"]}'], kit=[
                    {"tree": ("bench", "core/tools", "tools"), "destination": "source"},
                    {"target": meta["targets"][0], "destination": "toolchain"},
                ])
            if cadence == "on shared build":
                job |= {"on_build": True, "targets": CANONICAL_TARGETS}
            if "(opt-in)" in cadence or configured.get("enabled") is False:
                job = None
            yield suite, shard, spec["owner"], policy, job


def compose(settings):
    hosts = settings["hosts"]
    manifest = json.loads(subprocess.check_output([ROOT / "tools/perf-check-worker", "--manifest"]))
    checks = {}
    for suite, spec in manifest["catalog"]["suites"].items():
        shards = {name: policy for name, policy in spec["shards"].items() if policy["kind"] == "check"}
        if shards:
            checks[suite] = spec | {"shards": shards}
    manifest["catalog"]["suites"] = checks
    suites, jobs = {}, []

    for suite, shard, owner, policy, job in check_plan(settings, manifest):
        if job:
            host = job["host"]
        else:
            placement = "receipt-owner" if suite == "vopr" else "controller"
            host = settings["placements"][placement]["host"]
        suites.setdefault(suite, {"owner": owner, "shards": {}})["shards"][shard] = dict(policy, hosts=[host])
        if job:
            jobs.append(dict(job, suite=suite, shard=shard, owner=owner))
    return Catalog({"hosts": hosts, "suites": suites,
                    "evidence_prefixes": settings.get("evidence_prefixes", [])}), jobs
