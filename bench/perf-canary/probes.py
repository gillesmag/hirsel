#!/usr/bin/env python3
"""Run a selected native canary probe and save its row receipts."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile
import time


ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "core/tools"))
from omap_bench import PhaseTimeout, kill_process_group, measure, remaining, timeout_fields, wait_process


def run(argv, raw, env, deadline_at, expired, *, cwd=None):
    raw.mkdir()
    argv = list(map(str, argv))
    (raw / "argv.json").write_text(json.dumps(argv) + "\n")
    remaining(deadline_at, expired)
    with (raw / "stdout").open("w") as stdout, (raw / "stderr").open("w") as stderr:
        process = subprocess.Popen(argv, stdout=stdout, stderr=stderr, env=env, cwd=cwd,
                                   start_new_session=True)
        try:
            code = wait_process(process, deadline_at, expired)
        except BaseException:
            kill_process_group(process)
            raise
    if code:
        raise RuntimeError(f"{argv[0]} exited {code}: {(raw / 'stderr').read_text()[-1000:]}")
    return (raw / "stdout").read_text()


def instructions(path, event):
    rows = [line.split(",") for line in path.read_text().splitlines() if line and not line.startswith("#")]
    if len(rows) != 1 or len(rows[0]) < 5:
        raise RuntimeError(f"expected one {event} counter in {path}")
    count, _, observed, running_ns, active, *_ = rows[0]
    if (observed != event or not count.isdecimal() or int(count) <= 0
            or not running_ns.isdecimal() or int(running_ns) <= 0 or float(active) != 100):
        raise RuntimeError(f"invalid instruction counter: {','.join(rows[0])}")
    return {"instructions": int(count), "counter_event": event,
            "counter_runtime_ns": int(running_ns), "counter_active_percent": float(active)}


def counted(argv, raw, env, deadline_at, expired, event, *, cwd=None):
    perf = raw / "perf.csv"
    output = run(["perf", "stat", "--no-big-num", "--no-scale", "-x,", "-e", event,
                  "-o", perf, "--", *argv], raw, env, deadline_at, expired, cwd=cwd)
    return output, instructions(perf, event)


def vector(row, bundle, raw, env, deadline_at, expired, event):
    argv = [bundle / "vector-bench", *row["argv"]]
    env = env | {"HIRSEL_ISA_CAP": str(row["isa_cap"])}
    expected = row["oracle"]
    verified = run([*argv[:-1], "verify"], raw / "verify", env, deadline_at, expired)
    words = []
    for line in verified.splitlines():
        pair = re.fullmatch(r"(\d+) (\d+)", line)
        if pair is None or pair[1] != pair[2]:
            raise RuntimeError(f"vector verification refused: {line}")
        words.append(int(pair[1]))
    # The fixture uses exact sums of integer products scaled by 2**-12.
    digest = hashlib.sha256(b"".join(struct.pack("<I", word) for word in words)).hexdigest()
    if len(words) != expected["words"] or digest != expected["words_le_sha256"]:
        raise RuntimeError(f"unexpected vector reference: {len(words)} words, {digest}")
    output, counts = counted(argv, raw / "simd", env, deadline_at, expired, event)
    match = re.fullmatch(r"(\d+) (\d+)\n", output)
    if match is None or int(match[1]) == 0 or int(match[2]) != expected["checksum"]:
        raise RuntimeError(f"unexpected vector timing result: {output!r}")
    return counts | {"completed_operations": int(row["argv"][2]), "batch_ns": int(match[1]),
                     "observed_oracle": expected}


def gated(row, bundle, raw, env, deadline_at, expired, event):
    argv = [bundle / row["image"], *row["argv"]]
    with tempfile.TemporaryDirectory(prefix="hirsel-canary-gate-", dir="/dev/shm") as work:
        sample = measure(argv, raw, env, "phase", row["oracle"]["done"], host_directory=Path(work),
                         events=event, unshielded=True, deadline_s=remaining(deadline_at, expired),
                         phase=row["id"], canary=True)
    if sample.get("refusal") == "timeout":
        raise expired()
    if not sample["complete"]:
        raise RuntimeError(sample["censored"] or "gated counter or DONE oracle refused")
    counted_work = row["operations"]
    result = instructions(raw / "phase/perf.csv", event) | {
        "completed_operations": counted_work, "phase_ns": sample["wall_ns"],
        "observed_oracle": {"done": sample["done_result"]},
    }
    if row["probe"] == "doc":
        lines = (raw / "phase/stdout").read_text().splitlines()
        oracle = row["oracle"]
        expected = [f"canonical_bytes {oracle['bytes']}", f"checksum {oracle['checksum']}"]
        if lines[2:] != expected:
            raise RuntimeError(f"Doc validation did not finish: {lines[2:]!r}")
        result["observed_oracle"].update(bytes=oracle["bytes"], checksum=oracle["checksum"])
        result["mib_per_second"] = oracle["bytes"] * counted_work * 1e9 / (sample["wall_ns"] * 2**20)
    return result


PROBES = {"doc": gated, "omap": gated, "vector": vector}


def measurement_scope(cpu, event):
    os.sched_setaffinity(0, {cpu})
    if os.sched_getaffinity(0) != {cpu}:
        raise RuntimeError(f"could not pin canary to CPU {cpu}")
    if event == "cpu_core/instructions/u":
        from bench_cpus import cpu_list

        cpus = Path("/sys/bus/event_source/devices/cpu_core/cpus").read_text().strip()
        if cpu not in cpu_list(cpus):
            raise RuntimeError(f"CPU {cpu} is outside cpu_core PMU mask {cpus}")
    parent = next(line[3:] for line in Path("/proc/self/cgroup").read_text().splitlines()
                  if line.startswith("0::"))
    root = Path("/sys/fs/cgroup")
    scope = root / parent.lstrip("/")
    for group in (scope, *scope.parents):
        if group == root:
            break
        try:
            maximum = (group / "memory.max").read_text().strip()
            swap = (group / "memory.swap.max").read_text().strip()
        except FileNotFoundError:
            continue
        if maximum.isdecimal() and 0 < int(maximum) <= 2 << 30 and swap == "0":
            return
    raise RuntimeError("canary requires a dedicated cgroup with a 2 GiB memory limit and zero swap")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--probe", choices=PROBES, required=True)
    parser.add_argument("--cpu", type=int, required=True)
    parser.add_argument("--event", choices=["instructions:u", "cpu_core/instructions/u"],
                        default="cpu_core/instructions/u")
    args = parser.parse_args()
    measurement_scope(args.cpu, args.event)
    manifest = json.loads((args.bundle / "rows.json").read_text())
    rows = [row for row in manifest if row["probe"] == args.probe]
    if not rows or len({row["id"] for row in rows}) != len(rows):
        parser.error(f"--probe {args.probe} requires unique rows in the bundle")
    env = os.environ | {"LC_ALL": "C", "HIRSEL_JOBS": "1", "HIRSEL_MEMORY_LIMIT": "2G"}
    args.out.mkdir(parents=True)
    incomplete = False
    group_deadline = time.monotonic() + max(row.get("group_deadline_s", row["deadline_s"]) for row in rows)
    for row in rows:
        raw = args.out / row["id"]
        raw.mkdir(parents=True)
        start = time.monotonic()
        seconds = min(row["deadline_s"], max(group_deadline - start, 0))

        def expired():
            return PhaseTimeout(row["id"], seconds, start)

        receipt = row | {"cpu": args.cpu, "raw": str(raw), "instructions": None, "complete": False}
        try:
            receipt.update(PROBES[args.probe](row, args.bundle.resolve(), raw.resolve(), env,
                                              start + seconds, expired, args.event), complete=True)
        except PhaseTimeout as error:
            receipt.update(timeout_fields(error))
        except (OSError, RuntimeError, ValueError, struct.error) as error:
            receipt["censored"] = str(error)
        receipt["elapsed_ns"] = int((time.monotonic() - start) * 1e9)
        (raw / "row.json").write_text(json.dumps(receipt, indent=2) + "\n")
        incomplete |= not receipt["complete"]
    return int(incomplete)


if __name__ == "__main__":
    sys.exit(main())
