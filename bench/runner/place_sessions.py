#!/usr/bin/env python3
"""Measure a Place's CPU per Room when it serves many small Rooms.

Builds one release LLVM executable from bench/runner/place-sessions.hirsel inside the
runner package. For each ship count it starts the Place (`serve`) on one CPU, joins the
other seat of every Room from a second process (`load`) on another CPU, and reports the
Place process's CPU seconds and instructions over the measured window, whole and per ship.

    python3 bench/runner/place_sessions.py OUT --compiler HIRSEL [--runtime ARCHIVE]
"""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "core/tools"))
from store_tests import inputs, place_fixture  # noqa: E402

GRANTS = ("Tasks", "Stdout", "Clock", "Random", "Telemetry",
          "Net=Listen 127.0.0.0/8 0-65535;Connect 127.0.0.0/8 1-65535")


def build(out, compiler, runtime):
    manifest = inputs(ROOT, tests=False, package="runner")
    manifest["packages"][-1]["sources"].append({
        "file": str(ROOT / "bench/runner/place-sessions.hirsel"), "modules": ["runner"],
        "signatures": False})
    package = place_fixture(out / "fixture", manifest, "runner@1/runner/place_sessions_main", [])
    command = [compiler, "build", *package, "--release", "--backend", "llvm", "--source-core",
               "--source-std", "--store", out / "store",
               "--set", "build.root_limit=1342177280", "-o", out / "place-sessions"]
    if runtime:
        command.extend(["--runtime", runtime.resolve()])
    for grant in GRANTS:
        command.extend(["--grant", grant])
    subprocess.run(command, cwd=out, check=True, env=os.environ | {"HIRSEL_MEMORY_LIMIT": "4G"})


def cpu_seconds(pid):
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


def measure(binary, ships, seconds, place_cpu, load_cpu, perf):
    env = os.environ | {"HIRSEL_MEMORY_LIMIT": "2G"}
    place = subprocess.Popen(["taskset", "-c", place_cpu, binary, "serve", str(ships),
                              str(seconds + 30)], stdout=subprocess.PIPE, env=env)
    try:
        port = place.stdout.readline().split()
        if len(port) != 2 or port[0] != b"PORT":
            raise RuntimeError(f"no PORT from the Place: {port!r}")
        load = subprocess.Popen(["taskset", "-c", load_cpu, binary, "load", port[1].decode(),
                                 str(ships), str(seconds + 4)], stdout=subprocess.PIPE, env=env)
        if load.stdout.readline() != b"JOINED\n":
            raise RuntimeError("the load did not join")
        time.sleep(2)
        instructions = None
        before, begin = cpu_seconds(place.pid), time.monotonic()
        if perf:
            counted = subprocess.run(["perf", "stat", "-x,", "-e", "instructions", "-p",
                                      str(place.pid), "--", "sleep", str(seconds)],
                                     capture_output=True, text=True, check=True)
            instructions = int(re.search(r"^(\d+),", counted.stderr, re.M)[1])
        else:
            time.sleep(seconds)
        cpu, elapsed = cpu_seconds(place.pid) - before, time.monotonic() - begin
        done = load.stdout.readline().split()
        if load.wait() or len(done) != 3 or done[0] != b"DONE":
            raise RuntimeError(f"the load failed: {done!r}")
    finally:
        place.kill()
        place.wait()
    row = {"ships": ships, "cpu_percent": round(100 * cpu / elapsed, 2),
           "cpu_ms_per_ship_second": round(1000 * cpu / elapsed / ships, 3),
           "states": int(done[1]), "state_bytes": int(done[2])}
    if instructions is not None:
        row["instructions_per_second"] = round(instructions / elapsed)
        row["instructions_per_ship_second"] = round(instructions / elapsed / ships)
        row["instructions_per_state_byte"] = round(instructions / max(1, int(done[2])) * (
            seconds + 4) / elapsed, 1)
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("output", type=Path)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path)
    parser.add_argument("--ships", type=int, nargs="+", default=[1, 3, 5, 7, 9])
    parser.add_argument("--seconds", type=int, default=20)
    parser.add_argument("--place-cpu", default="16")
    parser.add_argument("--load-cpu", default="17")
    parser.add_argument("--no-perf", action="store_true")
    parser.add_argument("--skip-build", action="store_true")
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=True)
    if not args.skip_build:
        build(out, args.compiler.resolve(), args.runtime)
    for ships in args.ships:
        print(json.dumps(measure(out / "place-sessions", ships, args.seconds, args.place_cpu,
                                 args.load_cpu, not args.no_perf)), flush=True)


if __name__ == "__main__":
    main()
