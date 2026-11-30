#!/usr/bin/env python3
"""Measure the room relay's stated throughput (RUNNER-SPEC Rooms).

Builds one release LLVM executable from bench/runner/room-throughput.hirsel inside
the runner package. For each watcher count and message size it first runs the
check mode once (every message reaches every watcher with gap 0), then times the
span between READY and DONE of the timed mode, which runs the same rounds without
the client-side decode. Reports messages/s sent, fan-out bytes/s delivered and relay
rounds/s, as the median of --runs runs.

    python3 bench/runner/room_throughput.py /dev/shm/room-throughput
"""
import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "bench/runner"))
from mint_cost import toolchain  # noqa: E402
sys.path.insert(0, str(ROOT / "core/tools"))
from store_tests import inputs  # noqa: E402

WATCHERS = (1, 8, 64)
# Message size and the place.room_ring_bytes that holds a burst of eight of them.
SIZES = ((1024, 65536), (16384, 262144))


def build(out):
    identity = toolchain(out)
    document = inputs(ROOT, tests=False, package="runner")
    runner = next(p for p in document["packages"] if p["package"]["name"] == "runner")
    runner["sources"].append({
        "file": str(ROOT / "bench/runner/room-throughput.hirsel"),
        "modules": ["runner"],
        "signatures": False,
    })
    manifest = out / "inputs.json"
    manifest.write_text(json.dumps(document))
    subprocess.run([
        identity["compiler"], "build", "--release", "--backend", "llvm",
        "--source-core", "--source-std", "--inputs", manifest,
        "--entry", "runner@1/runner/room_throughput_main", "--set", f"build.root_limit={512 << 20}",
        "--runtime", identity["runtime"], "--cc",
        ROOT / "tools/buck2/toolchains/llvm-files/bin/hirsel-clang",
        "--grant", "Stdout", "--grant", "Stdin",
        "--store", out / "compile-store", "-o", out / "room-throughput",
    ], cwd=ROOT, check=True, env=os.environ | {"HIRSEL_MEMORY_LIMIT": "2G"})


def run(binary, watchers, size, count, mode, ring):
    with subprocess.Popen([binary, str(watchers), str(size), str(count), mode, str(ring)],
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          env=os.environ | {"HIRSEL_MEMORY_LIMIT": "2G"}) as process:
        if process.stdout.readline() != b"READY\n":
            raise RuntimeError(f"no READY: {process.stderr.read()[-2000:]!r}")
        begin = time.perf_counter_ns()
        process.stdin.write(b"x")
        process.stdin.flush()
        done = process.stdout.readline()
        elapsed = time.perf_counter_ns() - begin
        process.stdin.close()
        tail = process.stdout.read().decode()
        code = process.wait()
    if code or not done.startswith(b"DONE "):
        raise RuntimeError(f"{watchers}x{size} {mode}: {code=} {done=} {tail=}")
    return elapsed, int(done.split()[1]), tail.split()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("output", type=Path)
    parser.add_argument("--count", type=int, default=20000)
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--skip-build", action="store_true")
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=True)
    if not args.skip_build:
        build(out)
    binary = out / "room-throughput"
    print("| watchers | message | ring | msgs/s sent | fan-out MB/s | relay rounds/s | rounds/msg |")
    print("|---:|---:|---:|---:|---:|---:|---:|")
    for size, ring in SIZES:
        for watchers in WATCHERS:
            count = max(200, args.count // watchers)
            _, _, summed = run(binary, watchers, size, count, "check", ring)
            if summed != ["SUM", str(count * watchers), "0"]:
                raise RuntimeError(f"{watchers}x{size}: check delivered {summed}")
            spans = []
            for _ in range(args.runs):
                elapsed, relay_rounds, _ = run(binary, watchers, size, count, "time", ring)
                spans.append((elapsed, relay_rounds))
            elapsed, relay_rounds = sorted(spans)[len(spans) // 2]
            seconds = elapsed / 1e9
            msgs = count / seconds
            print(f"| {watchers} | {size} B | {ring} B | {msgs:,.0f} | {msgs * watchers * size / 1e6:,.1f} | "
                  f"{relay_rounds / seconds:,.0f} | {relay_rounds / count:.2f} |", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
