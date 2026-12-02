"""Compose the deployed catalog and dispatch registrations from producer declarations."""

import json
from pathlib import Path
import subprocess
import sys

from perf_board.catalog import Catalog
from perf_canary_feed import catalog as canary_catalog, specs
from perf_schedule import CANONICAL_TARGETS, PROFILE


ROOT = Path(__file__).resolve().parents[2]
LANGUAGE_SOURCE = ("bench/awfy", "bench/perf-canary", "bench/structures",
                   "core/core", "core/std", "core/programs", "core/tools", "core/langarena",
                   "sdk/client", "tools/capped", "tools/loopback_peer.py", "tools/perf_canary_feed.py",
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


def check_plan(settings, manifest):
    jobs = manifest["jobs"]
    for suite, spec in manifest["catalog"]["suites"].items():
        if suite == "vopr":
            yield suite, "nightly", spec["owner"], spec["shards"]["nightly"], None
            continue
        meta = jobs[suite]
        for shard, policy in spec["shards"].items():
            placement = meta["placement"]
            configured = settings["checks"].get(suite, {})
            route = dict(settings["placements"][configured.get("placement", placement)])
            cadence = meta["cadence"]
            if cadence == "on shared build":
                interval, offset = 1, 0
            elif cadence.startswith("Sat"):
                interval, offset = WEEK, 2 * 86400 + 22 * 3600
            else:
                interval, offset = 86400, 3 * 3600 + 15 * 60
            job = route | dict(seconds=meta["seconds"], interval=interval, offset=offset,
                               targets=meta["targets"], command=[meta["worker"]])
            if cadence == "on shared build":
                job |= {"on_build": True, "targets": CANONICAL_TARGETS}
            if cadence.startswith("Sat") or suite == "row-bisect":
                job["arguments"] = {"peers": settings["peers"]}
            if "(opt-in)" in cadence or configured.get("enabled") is False:
                job = None
            yield suite, shard, spec["owner"], policy, job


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
        host = job["host"] if job else settings["placements"].get(
            "receipt-owner" if suite == "vopr" else "controller")["host"]
        suites.setdefault(suite, {"owner": owner, "shards": {}})["shards"][shard] = dict(policy, hosts=[host])
        if job:
            jobs.append(dict(job, suite=suite, shard=shard, owner=owner))
    suites["canary"] = {"owner": "canary", "shards": {"main": {
        "kind": "perf", "rows": canary_catalog(specs()),
        "hosts": [settings["placements"]["canary"]["host"]],
    }}}
    return Catalog({"hosts": hosts, "suites": suites,
                    "evidence_prefixes": settings.get("evidence_prefixes", [])}), jobs
