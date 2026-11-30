"""Measure Store's prepared shipping images for the unwired performance feed."""

from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import subprocess

from bench_cpus import cpu_list, sibling_cpus, smt_activity
from measurement_artifacts import sha256
from omap_bench import PHASE_EVENTS, measure
import store_bench
import store_disk_bench as journal
from store_r6 import Manifest


@contextmanager
def affinity(cpus):
    original = os.sched_getaffinity(0)
    os.sched_setaffinity(0, cpus)
    try:
        yield
    finally:
        os.sched_setaffinity(0, original)


def storage_class(grant, row):
    if len(row.split("/")) == 3:
        return {"storage": "memory"}
    mount = json.loads(subprocess.check_output(
        ["findmnt", "--json", "--target", grant, "--output", "FSTYPE,SOURCE,OPTIONS,MAJ:MIN"],
        text=True,
    ))["filesystems"][0]
    if mount["fstype"] == "tmpfs":
        return {"storage": "tmpfs", "filesystem": mount["fstype"], "sync": "journal", "mount": mount}
    if (Path("/sys/dev/block", mount["maj:min"]).exists() and "nobarrier" not in mount["options"].split(",")
            and row.endswith("/fsync")):
        return {"storage": "disk", "filesystem": mount["fstype"], "sync": "fsync", "mount": mount}
    raise ValueError("expected tmpfs or an admitted block device with barriers for the Store grant")


def run(row, out, host, assets, cpu, reserved_cpus):
    _, workload, profile, *detail = row.split("/")
    workload = workload.upper() if not workload.startswith("r8-") else "R8-" + workload[3:]
    binary = Path(assets["image"]).resolve(strict=True)
    grant = Path(assets["grant"]).resolve(strict=True)
    if sha256(binary) != assets["pins"]["image"].removeprefix("sha256:"):
        raise ValueError("Store image digest does not match the prepared kit")
    disk = detail == ["fsync"]
    if disk and not host["class"].startswith("boat-"):
        raise ValueError("Store fsync requires an admitted Boat host")
    storage = storage_class(grant, row)
    if storage["storage"] != host.get("storage"):
        raise ValueError("Store grant is on a different storage class than the lease")
    if any(storage.get(key) != host.get(key) for key in ("filesystem", "sync")):
        raise ValueError("Store filesystem or sync mode differs from the lease")
    siblings = sibling_cpus((cpu,))
    if not host["class"].startswith("boat-") and not set(siblings) <= set(reserved_cpus):
        raise ValueError("Store CPU's SMT siblings were not reserved")
    event_map = {}
    if workload == "R1":
        core_cpus = cpu_list(Path("/sys/bus/event_source/devices/cpu_core/cpus").read_text().strip())
        if cpu not in core_cpus:
            raise ValueError(f"CPU {cpu} is not an Intel P-core")
        event_map = {"cpu_core/instructions/u": "instructions:u", "cpu_core/cycles/u": "cycles:u"}
    events = ",".join(event_map) if event_map else journal.FSYNC_EVENTS if disk else PHASE_EVENTS
    index = int(detail[0][1:]) if detail and not disk else 0
    if detail:
        if ((disk and (profile, workload) != (journal.FSYNC_PROFILE, journal.FSYNC_PHASE))
                or (not disk and (workload not in journal.PHASES or index not in journal.phase_indexes(workload)))):
            raise ValueError("unknown Store journal phase")
        expected = {"R4": 50_635_000, "R5": None}.get(workload, 1_000_000 if workload.startswith("R8") else 100_000)
        deadline = journal.FSYNC_DEADLINE_S if disk else journal.DEADLINES_S[workload]
        argv = [binary, workload, str(index)]
    else:
        expected = store_bench.EXPECTED[workload]
        deadline = None
        argv = [binary, workload]
    tag = row.replace("/", "-")
    env = os.environ | {"HIRSEL_MEMORY_LIMIT": "2G", "HIRSEL_JOBS": "1"}
    if detail:
        env["HIRSEL_UNTIED"] = "1"

    existing = set(grant.glob("store-law-*"))
    before = None

    def before_phase():
        nonlocal before
        directory, = set(grant.glob("store-law-*")) - existing
        before = Manifest(directory)

    with affinity({cpu}), smt_activity(siblings, row) as busy:
        sample = measure(argv, out, env, tag, expected, host_directory=grant, events=events,
                         before_phase=before_phase if workload == "R6" else None,
                         unshielded=True, deadline_s=deadline, phase=workload, perf_board=True)
    for field in ("counts", "active"):
        sample[field] = {event_map.get(name, name): value for name, value in sample[field].items()}
    sample["oracle_ok"] = sample["phase_verified"]
    output = (out / tag / "stdout").read_text()
    if detail:
        # Completion of the workload is independent of the availability of individual counters.
        sample["complete"] = sample["phase_verified"]
        if workload in {"R4", "R5"}:
            journal.journal_result(sample, workload, output)
        else:
            sample["complete"] &= re.search(r"^PACK_BYTES \d+ NEW_PAGES \d+ ACCOUNT \d+$", output, re.M) is not None
        if workload == "R6" and sample["complete"]:
            journal.r6_result(sample, output, before)
        sample["oracle_ok"] = sample["complete"]
    sample.update(profile=assets["profile"], backend=assets["backend"],
                  runtime_profile=assets["runtime_archive_profile"], workload=workload, indexes=index,
                  storage=storage["storage"], mount=storage.get("mount"), smt_busy_percent=busy)
    return sample, out / tag
