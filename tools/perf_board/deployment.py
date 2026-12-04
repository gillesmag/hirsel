"""Compose the deployed catalog and dispatch registrations from producer declarations."""

import json
from pathlib import Path
import runpy
import subprocess
import sys
from types import SimpleNamespace

from perf_board.catalog import Catalog
from perf_board.check_jobs import WEEKLY_REPLAY, WEEKLY_SUITES
from perf_canary_feed import catalog as canary_catalog, specs
from perf_schedule import BOAT_POOLS, CANONICAL_TARGETS, PROFILE, kiln_route


ROOT = Path(__file__).resolve().parents[2]
LAW_BATCH_SECONDS = 1800
LAW_SHARD_SECONDS = 120
LAW_PIN_SECONDS = 600
LANGUAGE_SOURCE = ("bench/awfy", "bench/perf-canary", "bench/structures",
                   "core/core", "core/std", "core/programs", "core/tools", "core/langarena",
                   "crates/hirsel-sdk/client", "tools/capped", "tools/lib", "tools/loopback_peer.py", "tools/perf_canary_feed.py",
                   "tools/perf_canary_runner.py",
                   "tools/perf_canary_state.py", "tools/perf_core_lease.py", "tools/perf_producer.py", "tools/perf_board",
                   "tools/perf_sr.py", "tools/toolchain-dist")
WEEK = 7 * 86400


def language_plan(settings):
    sys.path.insert(0, str(ROOT / "bench/awfy"))
    from perf_suites import shard_rows

    suites = {"awfy": ("main",), "langarena": ("main",), "structures": ("main",), "frames": ("main",),
              "compile": ("main", "registry")}
    for suite, shards in suites.items():
        owner = "compiler" if suite == "compile" else "verification"
        for shard in shards:
            placement = "registry" if shard == "registry" else "boat"
            name = f"compile-{shard}" if suite == "compile" else suite
            target = f"//bench/perf-canary:board-{name}"
            interval, offset, seconds, freshness = PROFILE[suite]
            source = LANGUAGE_SOURCE
            if suite == "frames":
                source += ("core/vendor", "crates/hirsel-client/src")
            yield suite, shard, owner, shard_rows(suite, shard), {
                **settings["placements"][placement], "targets": (*CANONICAL_TARGETS, target),
                "interval": interval, "offset": offset, "seconds": seconds, "freshness": freshness,
                "command": ["python3", "source/bench/awfy/perf_suites.py", "measure"],
                "kit": [{"tree": source, "destination": "source"},
                        {"target": target, "destination": "prepared"}],
            }


def sr_plan(settings):
    sys.path.insert(0, str(ROOT / "core/tools"))
    from perf_board.sr_catalog import checkbox_rows, metal_rows, s4_rows, store_contract
    from perf_sr import PROFILES
    import store_bench
    import store_disk_bench as journal

    pins = settings["sr"]["pins"]
    source = (*LANGUAGE_SOURCE, "tools/perf-sr", "tools/perf_schedule.py", "bench/store-transfer")
    layouts = [
        ("store", "r1", "r1", "store-r1", "memory", tuple(f"store/r1/{p}" for p in PROFILES)),
        ("store", "memory", "store", "store-memory", "memory",
         tuple(f"store/{phase.lower()}/{p}" for p in PROFILES for phase in store_bench.EXPECTED if phase != "R1")),
        ("store", "disk", "store", "store-disk", "disk", ("store/r4/release/fsync",)),
        *(("store", p, "store", "store-tmpfs", "tmpfs", tuple(
            f"store/{phase.lower()}/{p}/i{index}" for phase in journal.PHASES for index in journal.phase_indexes(phase)))
          for p in PROFILES),
        ("checkbox", "main", "checkbox", "checkbox", None, tuple(checkbox_rows(pins["checkbox"]))),
    ]
    for suite, shard, profile, placement, storage, rows in layouts:
        policies = ({name: store_contract(name, pins={}) for name in rows} if suite == "store"
                    else checkbox_rows(pins["checkbox"]))
        interval, offset, seconds, freshness = PROFILE[profile]
        route = settings["placements"][placement]
        options = {"contracts": {name: policy["contract"] for name, policy in policies.items()}}
        if storage:
            options["store_storage"] = settings["sr"]["storage"][storage]
        name = "checkbox" if suite == "checkbox" else "store-memory" if storage == "memory" else "store-journal"
        target = f"//bench/perf-canary:board-{name}"
        options.update(sr_kit=target, sr_rows=rows, sr_storage=storage)
        job = dict(route, interval=interval, offset=offset, seconds=seconds, freshness=freshness,
                   targets=(*CANONICAL_TARGETS, target), command=["source/tools/perf-sr"],
                   kit=[{"tree": source, "destination": "source"},
                        {"target": target, "destination": "prepared"}], arguments=options)
        yield suite, shard, policies, job

    for suite, rows in (("metal", metal_rows(settings["sr"]["metal_cells"], pins["metal"])),
                        ("s4", s4_rows(pins["s4"]))):
        interval, offset, seconds, freshness = PROFILE[suite]
        route = settings["placements"][suite]
        job = dict(route, interval=interval, offset=offset, seconds=seconds, freshness=freshness,
                   command=["external"], arguments={"external": True})
        yield suite, "main", rows, job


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
        if suite in WEEKLY_SUITES:
            for shard, policy in spec["shards"].items():
                yield suite, shard, spec["owner"], policy, None
            continue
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
        if suite == "laws" and route.get("resource") == "boat-law" and len(spec["shards"]) > 1:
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
            pool = route.get("resource", route["host"])
            if suite == "place-density" and (pool in BOAT_POOLS or kiln_route(pool, route.get("reservation", {}))):
                job.update(command=[f'source/{meta["worker"]}'], kit=[
                    {"tree": ("bench", "core/tools", "tools"), "destination": "source"},
                    {"target": meta["targets"][0], "destination": "toolchain"},
                ])
            if cadence == "on shared build":
                job |= {"on_build": True, "targets": CANONICAL_TARGETS}
            if suite == "row-bisect":
                job["arguments"] = {"peers": settings["peers"]}
            if "(opt-in)" in cadence or configured.get("enabled") is False:
                job = None
            yield suite, shard, spec["owner"], policy, job


def weekly_job(settings, suite):
    from perf_board.check_jobs import JOBS
    from perf_schedule import Job

    if suite not in WEEKLY_REPLAY:
        raise ValueError(f"{suite} has no manual or release replay")
    spec = JOBS[suite]
    placement = settings["checks"].get(suite, {}).get("placement", spec.placement)
    route = settings["placements"][placement]
    if route.get("resource", route["host"]) != "controller" or route.get("reservation"):
        raise ValueError(f"{suite} requires the controller timing shield and fixed CPU topology")
    return Job(suite, "main", **route, interval=WEEK, offset=0, seconds=spec.seconds, targets=spec.targets,
               owner="verification", command=["tools/perf-check-worker"], arguments={"peers": settings["peers"]})


def compose(settings):
    hosts = settings["hosts"]
    manifest = json.loads(subprocess.check_output([ROOT / "tools/perf-check-worker", "--manifest"]))
    suites, jobs = {}, []

    def book(suite, shard, owner, rows, job):
        """Book the shard on its host class and, when the deployment names one, its fallback class."""
        classes = [job["host"]]
        placement = settings["fallbacks"].get(f"{suite}/{shard}")
        if placement is not None:
            route = settings["placements"][placement]
            job = dict(job, fallback={key: route[key] for key in ("host", "resource", "reservation")})
            classes.append(route["host"])
        suites.setdefault(suite, {"owner": owner, "shards": {}})["shards"][shard] = {
            "kind": "perf", "rows": rows, "hosts": classes}
        jobs.append(dict(job, suite=suite, shard=shard, owner=owner))

    for suite, shard, owner, rows, job in language_plan(settings):
        book(suite, shard, owner, rows, job)
    for suite, shard, rows, job in sr_plan(settings):
        book(suite, shard, "store-runner", rows, job)
    for suite, shard, owner, policy, job in check_plan(settings, manifest):
        if suite in WEEKLY_REPLAY:
            host = weekly_job(settings, suite).host
        elif job:
            host = job["host"]
        else:
            placement = "receipt-owner" if suite == "vopr" else "controller"
            host = settings["placements"][placement]["host"]
        suites.setdefault(suite, {"owner": owner, "shards": {}})["shards"][shard] = dict(policy, hosts=[host])
        if job:
            jobs.append(dict(job, suite=suite, shard=shard, owner=owner))
    suites["canary"] = {"owner": "canary", "shards": {"main": {
        "kind": "perf", "rows": canary_catalog(specs()),
        "hosts": [settings["placements"]["canary"]["host"]],
    }}}
    return Catalog({"hosts": hosts, "suites": suites,
                    "evidence_prefixes": settings.get("evidence_prefixes", [])}), jobs
