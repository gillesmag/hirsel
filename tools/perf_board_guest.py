#!/usr/bin/env python3
"""Validate a booked measurement CPU and run the producer on that affinity."""
import hashlib
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys

from bench_cpus import busy_percent, cpu_ticks, sibling_cpus
from perf_core_lease import kiln_reservation

EVENTS = ("instructions:u", "cycles:u")


def counter_calibration(*, native=False, core_kind=None):
    events = EVENTS
    if native and core_kind.casefold() in ("p", "p-core"):
        events = ("cpu_core/instructions/u", "cpu_core/cycles/u")
    prefix = [] if native else ["sudo", "-n"]
    result = subprocess.run(
        [*prefix, "perf", "stat", "-x", ";", "--no-big-num", "-e", ",".join(events), "--",
         sys.executable, "-c", "sum(range(8_000_000))"],
        text=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=12, check=True,
        env=os.environ | {"LC_ALL": "C"})
    counters = {}
    for line in result.stderr.splitlines():
        fields = line.split(";")
        if len(fields) >= 5 and fields[2] in events:
            count, running, percentage = int(fields[0]), int(fields[3]), float(fields[4])
            if count <= 0 or running <= 0 or percentage != 100.0:
                raise ValueError(f"{fields[2]} is unavailable or multiplexed")
            if fields[2] in counters:
                raise ValueError(f"{fields[2]} appeared twice")
            counters[fields[2]] = {"value": count, "running_ns": running, "active_percent": percentage}
    if set(counters) != set(events):
        raise ValueError("required PMU events were not reported")
    return counters


def calibrate(reservation):
    native = "slice" in reservation and not os.environ.get("HIRSEL_BOAT_VM_ID")
    measures = reservation["cpus"]["measure"]
    setup = reservation["cpus"].get("setup", [])
    if (not measures or len(set(measures)) != len(measures)
            or any(type(cpu) is not int or cpu < 0 for cpu in (*measures, *setup))
            or not (set(measures) | set(setup)) <= os.sched_getaffinity(0)):
        raise ValueError("booked CPUs are outside the guest's affinity")
    siblings = sibling_cpus(measures, setup)
    if reservation.get("no_smt") and siblings and not native:
        raise ValueError("booked CPUs have guest-visible SMT siblings")
    if reservation.get("physical") and os.environ.get("HIRSEL_BOAT_VM_ID"):
        raise ValueError("Boat does not attest that guest CPUs are distinct physical cores")
    reserved = kiln_reservation(reservation, measures, siblings) if native else set(measures) | set(siblings)
    cpuinfo = Path("/proc/cpuinfo").read_text()
    if native and reservation.get("physical") and re.search(r"^flags\s*:.*\bhypervisor\b", cpuinfo, re.M):
        raise ValueError("the booked Kiln host is running in a VM")
    model = re.search(r"^model name\s*:\s*(.*)$", cpuinfo, re.M)
    if not model or model[1] != reservation["cpu_model"]:
        raise ValueError("guest CPU model differs from the booked class")
    if "hostname" in reservation and reservation["hostname"] != socket.gethostname():
        raise ValueError("measurement is running on the wrong reserved host")
    governors = {}
    for cpu in measures:
        setting = Path(f"/sys/devices/system/cpu/cpu{cpu}/cpufreq/scaling_governor")
        governors[cpu] = setting.read_text().strip() if setting.is_file() else "unavailable"
    if "governor" in reservation and set(governors.values()) != {reservation["governor"]}:
        raise ValueError("measurement CPU governor differs from the booked class")
    affinity = os.sched_getaffinity(0)
    counters = {}
    before = cpu_ticks(siblings)
    try:
        for cpu in measures:
            os.sched_setaffinity(0, {cpu})
            counters[cpu] = counter_calibration(native=native, core_kind=reservation["core_kind"])
    finally:
        os.sched_setaffinity(0, affinity)
    busy = busy_percent(before, cpu_ticks(siblings), unobserved=None)
    limit = reservation.get("max_smt_busy_percent", 0)
    if any(value is None or value > limit for value in busy.values()):
        raise ValueError(f"SMT interference on the booked CPU: {busy}")
    return {"cpus": {role: cpus for role, cpus in reservation["cpus"].items() if cpus},
            "reserved_cpus": sorted(reserved),
            "visible_smt_siblings": siblings, "cpu_model": model[1], "kernel": os.uname().release,
            "core_kind": reservation["core_kind"], "governors": governors, "counters": counters,
            "smt_busy_percent": busy}


def run(path):
    request = json.loads(path.read_text())
    if request.get("pool") == "boat-law":
        os.execvp("timeout", ["timeout", "--signal=TERM", "--kill-after=20s", str(request["seconds"]),
                              *request["command"], str(path)])
    try:
        result = calibrate(request["reservation"])
    except (KeyError, OSError, ValueError, subprocess.SubprocessError) as error:
        evidence = Path(request["evidence_output"])
        evidence.mkdir(parents=True, exist_ok=True)
        (evidence / "calibration.json").write_text(json.dumps({"status": "unavailable", "reason": str(error)}))
        print(f"perf reservation unavailable: {error}", file=sys.stderr)
        return 75 if "slice" in request["reservation"] else 69
    vm = os.environ.get("HIRSEL_BOAT_VM_ID", socket.gethostname())
    environment = {key: result[key] for key in ("cpu_model", "core_kind", "kernel", "governors",
                                                "visible_smt_siblings")}
    environment["qualification"] = request["reservation"].get("environment", {})
    host = {key: result[key] for key in ("cpu_model", "core_kind", "kernel", "cpus")}
    host.update({"class": request["host"], "id": vm,
                 "environment": hashlib.sha256(json.dumps(environment, sort_keys=True).encode()).hexdigest()})
    evidence = Path(request["evidence_output"])
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "calibration.json").write_text(json.dumps(result))
    request.update({"host_class": request["host"], "host": host, "measurement_cpu": result["cpus"]["measure"][0],
                    "affinity": result["cpus"]["measure"], "reserved_cpus": result["reserved_cpus"],
                    "calibration": str(evidence / "calibration.json")})
    path.write_text(json.dumps(request))
    # The process and its children start inside the assigned affinity. Workers naming
    # distinct roles may use the other explicitly reserved measurement CPUs.
    os.sched_setaffinity(0, request["affinity"])
    os.execvp("timeout", ["timeout", "--signal=TERM", "--kill-after=20s", str(request["seconds"]),
                          *request["command"], str(path)])


if __name__ == "__main__":
    raise SystemExit(run(Path(sys.argv[1])))
