"""Run the matched Checkbox server arms on a private loopback endpoint."""

import argparse
import importlib.util
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import time

from checkbox_server import CAP, ROOT, private_server

sys.path.insert(0, str(ROOT / "core/tools"))
from bench_cpus import sibling_cpus, smt_activity
from measurement_artifacts import SHIPPING, check, sha256
sys.path.insert(0, str(ROOT / "tools"))
from perf_sr import SESSIONS, utc_now

PLACE_CAPACITY = "1048576"


def rss_snapshot(path):
    rss = next(line for line in path.read_text().splitlines() if line.startswith("Rss:"))
    timestamp = datetime.fromtimestamp(path.stat().st_mtime, timezone.utc).isoformat().replace("+00:00", "Z")
    return int(rss.split()[1]) * 1024, timestamp


def prepare(out, artifacts, *, libraries=ROOT / "core"):
    if artifacts.get("diagnostic") is not False or artifacts.get("runtime_archive_profile") != SHIPPING:
        raise ValueError("Checkbox requires the shipping runtime")
    for path in (artifacts["compiler"], artifacts["runtime"]):
        check(path, artifacts)
    path = ROOT / "core/programs/checkbox/qualify.py"
    spec = importlib.util.spec_from_file_location("checkbox_qualify", path)
    qualify = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(qualify)
    out.mkdir()
    flags = ["--backend", "llvm", "--release", "--runtime", artifacts["runtime"], "--cc",
             ROOT / "tools/buck2/toolchains/llvm-files/bin/hirsel-clang", "--json"]
    with (out / "build.json").open("wb") as log:
        executable = qualify.build(artifacts["compiler"], out, libraries, prefix=(CAP,), flags=flags, stdout=log)
    verdict = json.loads((out / "build.json").read_text())["result"]
    if not verdict["accepted"] or not verdict["native"]["linked"] or verdict.get("stopped"):
        raise ValueError("Checkbox shipping image was refused")
    sdk = qualify.generate(artifacts["compiler"], executable, out)
    wants = out / "wants.bin"
    qualify.write_wants(sdk, wants, prefix=(CAP,))
    return executable, wants


def run(row, engine, out, host, assets, reserved_cpus):
    mode = row.split("/")[1]
    image = Path(assets["image"]).resolve(strict=True)
    loader = Path(assets["loader"]).resolve(strict=True)
    wants = Path(assets["wants"]).resolve(strict=True)
    for name, path in (("image", image), ("client", loader), ("sdk", wants)):
        if sha256(path) != assets["pins"][name].removeprefix("sha256:"):
            raise ValueError(f"Checkbox {name} does not match the prepared kit")
    server_cpu, = host["cpus"]["server"]
    loader_cpu, = host["cpus"]["client"]
    siblings = sibling_cpus((server_cpu, loader_cpu))
    if not host["class"].startswith("boat-") and not set(siblings) <= set(reserved_cpus):
        raise ValueError("Checkbox CPU's SMT siblings were not reserved")
    directory = out / f"{mode}-{engine}"
    directory.mkdir()
    work = directory / "place"
    (work / "data").mkdir(parents=True)
    (work / "web").mkdir()
    with socket.socket() as spare:
        spare.bind(("127.0.0.1", 0))
        port = spare.getsockname()[1]
    if port == 7700:
        raise ValueError("refusing the public Checkbox port")
    address = f"127.0.0.1:{port}"
    if engine == "hirsel":
        command = [image, "--listen", address, "--origin", f"http://{address}"]
    else:
        command = [image, "--listen", address, "--wal", work / "wire.wal",
                   "--n-place", PLACE_CAPACITY, "--wants", wants, "--per-ip-sessions", "20000",
                   "--principal-rate", "1000000000"]
    env = os.environ | {"HIRSEL_MEMORY_LIMIT": "2G", "HIRSEL_JOBS": "1"}
    with smt_activity(siblings, f"{mode}/{engine}") as busy, private_server(
        command, address, directory, env, server_cpu, work,
    ) as pid:
        load = ["taskset", "-c", str(loader_cpu), CAP, loader, mode, "--url", f"ws://{address}/hirsel",
                "--wants", wants, "--clients", str(SESSIONS)]
        if mode == "converge":
            load += ["--toggles", "200", "--pace", "1000"]
        else:
            load += ["--server-pid", str(pid), "--server-snapshots", directory / "snapshots"]
        start = time.monotonic()
        started_at = utc_now()
        result = subprocess.run(load, env=env, capture_output=True, text=True)
        measured_at = utc_now()
        seconds = time.monotonic() - start
        (directory / "client.log").write_text(result.stdout + result.stderr)
    raw = dict(started_at=started_at, measured_at=measured_at, seconds=seconds, smt_busy_percent=busy,
               reason=None if result.returncode == 0 else f"wire-load exited {result.returncode}")
    if mode == "converge":
        match = re.search(r"^Rust converge smoke PASS clients=(\d+) Returned=(\d+) ", result.stdout, re.M)
        raw.update(oracle_ok=result.returncode == 0 and bool(match) and int(match[1]) == SESSIONS,
                   returned=int(match[2]) if match else None)
    elif result.returncode == 0:
        sample = json.loads(result.stdout)
        idle_rss, started_at = rss_snapshot(directory / "snapshots/seeded-idle/smaps_rollup")
        live_rss, measured_at = rss_snapshot(directory / "snapshots/held/smaps_rollup")
        raw.update(oracle_ok=(sample["complete"] is True and sample["drained"] is True
                              and sample["held_session_sockets"] == sample["connections"]),
                   started_at=started_at, measured_at=measured_at,
                   connections=sample["connections"], idle_rss_bytes=idle_rss,
                   live_rss_bytes=live_rss, subscribed=sample["subscribed"])
    return raw, directory


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Prepare the Checkbox shipping server and SDK wants")
    parser.add_argument("artifacts", type=Path)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    prepare(args.out.resolve(), json.loads(args.artifacts.read_text()))
