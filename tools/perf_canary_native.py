"""Stage and run the reviewed native probe bundle on the measurement host."""
import argparse
import hashlib
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import time


def sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def stage(bundle, driver):
    manifest = driver.with_name("rows.json")
    if ((bundle / "rows.json").read_bytes() != manifest.read_bytes()
            or sha256(bundle / "probes.py") != sha256(driver)):
        raise RuntimeError("materialized bundle does not match the reviewed probe contract")
    images = {}
    for name in sorted({row.get("image", "vector-bench") for row in json.loads(manifest.read_text())}):
        path = bundle / name
        with path.open("rb") as source:
            if source.read(4) != b"\x7fELF" or not os.access(path, os.X_OK):
                raise RuntimeError(f"canary image is not an executable ELF: {name}")
        images[name] = sha256(path)
    tools = {str(path.relative_to(driver.parents[2])): sha256(path)
             for path in driver.parents[2].glob("core/tools/*.py")}
    tools["loopback_peer.py"] = sha256(driver.parents[2] / "tools/loopback_peer.py")
    tools["canary-launcher"] = sha256(Path(__file__))
    tools["perf"] = subprocess.check_output(["perf", "--version"], text=True).strip()
    tools["python"] = sys.version
    filesystem = subprocess.check_output(["stat", "-f", "-c", "%T", "/dev/shm"], text=True).strip()
    if filesystem != "tmpfs":
        raise RuntimeError("canary probe scratch requires tmpfs")
    return {"inputs": {"rows.json": sha256(manifest), "probes.py": sha256(driver)},
            "images": images, "tools": tools, "mounts": {"/dev/shm": filesystem}}


def measure(path, driver):
    spec = spec_from_file_location("reviewed_canary_probes", driver)
    probes = module_from_spec(spec)
    spec.loader.exec_module(probes)
    request = json.loads(path.read_text())
    cpu, event = request["cpu"], request["pmu"]
    probes.measurement_scope(cpu, event)
    bundle, scratch = map(Path, (request["bundle"], request["scratch"]))
    env = os.environ | {"LC_ALL": "C", "HIRSEL_JOBS": "1", "HIRSEL_MEMORY_LIMIT": "2G"}
    print(json.dumps({"event": "ready"}), flush=True)
    for row in request["rows"]:
        raw = scratch / row["id"]
        raw.mkdir(parents=True)
        start = time.monotonic()
        row_deadline = min(request["deadline"], start + row["deadline_s"])

        def expired():
            return probes.PhaseTimeout(row["id"], row_deadline - start, start)

        result = {"event": "result", "row": row["id"], "raw_path": str(raw / "row.json")}
        receipt = row | {"cpu": cpu, "complete": False}
        try:
            probe = probes.PROBES[row["probe"]]
            receipt.update(probe(row, bundle, raw, env, row_deadline, expired, event), complete=True)
        except probes.PhaseTimeout as error:
            receipt.update(probes.timeout_fields(error))
            result.update(state="timeout", reason=str(error))
        except (OSError, RuntimeError, ValueError, struct.error) as error:
            receipt["censored"] = str(error)
            result.update(state="probe-failure", reason=str(error))
        if receipt["complete"]:
            work = receipt["completed_operations"]
            counter = {"event": event, "value": receipt["instructions"],
                       "runtime_ns": receipt["counter_runtime_ns"],
                       "active_percent": receipt["counter_active_percent"], "cpu": cpu}
            metrics = {"instructions": counter}
            if "mib_per_second" in receipt:
                metrics["throughput"] = round(receipt["mib_per_second"] * work * 1_000_000)
            result.update(state="ok", observed=receipt["observed_oracle"], work=work,
                          metrics=metrics, argv=[row.get("image", "vector-bench"), *row["argv"]])
        elapsed = time.monotonic() - start
        (raw / "row.json").write_text(json.dumps(receipt | {"elapsed_s": elapsed}, indent=2) + "\n")
        print(json.dumps(result | {"elapsed_s": elapsed}), flush=True)
        if sys.stdin.readline().strip() != "continue":
            raise RuntimeError("canary controller did not acknowledge the row")
    print(json.dumps({"event": "done"}), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--bundle", type=Path)
    mode.add_argument("--request", type=Path)
    args = parser.parse_args()
    if args.bundle:
        print(json.dumps(stage(args.bundle, args.driver)))
    else:
        measure(args.request, args.driver)


if __name__ == "__main__":
    main()
