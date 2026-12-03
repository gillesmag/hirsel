"""Time a packed Place's first status response after idle on a release build."""

import argparse
import http.client
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time

from fleet_deploy_delivery import address, descendants, process, until
from operator_fixture import deploy_fixture, pin_host, submit_fixture

COLD_WAKE_BUDGET_MS = 1_000  # docs/spec/launch.md, Cold-wake budget


def get_status(addr):
    connection = http.client.HTTPConnection(addr, timeout=30)
    start = time.monotonic_ns()
    try:
        connection.request("GET", "/hirsel/status", headers={"Connection": "close"})
        response = connection.getresponse()
        body = response.read()
        elapsed_ms = (time.monotonic_ns() - start) / 1_000_000
    finally:
        connection.close()
    assert response.status == 200 and json.loads(body)["phase"] == "ready", (response.status, body)
    return elapsed_ms


def pack_host_pid(launcher):
    [worker] = [pid for pid, argv in descendants(launcher.pid) if argv and Path(argv[0]).name == "pack_host"]
    return worker


def observe_wake(launcher, addr, status):
    cold = until("group never reported Cold", lambda: cold_status(status()), 120)
    worker = pack_host_pid(launcher)
    elapsed_ms = get_status(addr)
    after = status()
    print(f"cold wake {elapsed_ms:.3f} ms, generation {cold['generation']} -> {after['generation']}, "
          f"pack host PID {worker}", flush=True)
    assert after["health"] == "Serving" and int(after["generation"]) == int(cold["generation"]) + 1, after
    assert pack_host_pid(launcher) == worker, "pack host restarted during wake"
    assert elapsed_ms <= COLD_WAKE_BUDGET_MS, (
        f"cold wake took {elapsed_ms:.3f} ms, budget {COLD_WAKE_BUDGET_MS} ms"
    )
    return elapsed_ms, int(after["generation"]), worker


def parse_wake_log(log_path, generation):
    phases = {}
    launcher_phases = {}
    store_open = None
    if not log_path.is_file():
        return {"phases_ns": phases, "launcher_phases_ns": launcher_phases, "store_open": store_open}
    for line in log_path.read_text().splitlines():
        parts = line.split()
        if not parts:
            continue
        kind = parts[0]
        fields = dict(item.split("=", 1) for item in parts[1:] if "=" in item)
        if int(fields.get("gen", "-1")) != generation:
            continue
        mode = fields.get("mode", "")
        ts_ns = int(fields["ts_ns"])
        if kind == "hirsel-wake-phase":
            phase = fields["phase"]
            if mode == "launcher":
                launcher_phases.setdefault(phase, ts_ns)
            else:
                phases.setdefault(phase, ts_ns)
        elif kind == "hirsel-store-open" and mode != "launcher":
            store_open = {
                "ts_ns": ts_ns,
                "segments_replayed": int(fields["segments_replayed"]),
                "frames_replayed": int(fields["frames_replayed"]),
                "sweep_entries": int(fields["sweep_entries"]),
            }
    return {
        "phases_ns": phases,
        "launcher_phases_ns": launcher_phases,
        "store_open": store_open,
    }


def cold_status(row):
    return row if row["health"] == "Cold" else None


def measure(hirsel, idle_ms, work, *, wake_phases=False, json_out=None):
    package = work / "release"
    shutil.copytree("tools/tests/fixtures/store-recovery-release", package)
    code = work / "code"
    args = [hirsel, "build", package, "--entry", "hirsel.ai/recovery_drill@1/main/main",
            "--emit", "recipe", "--backend", "cranelift", "--code-store", code,
            "--dir", "live", "--set", "build.root_limit=2147483648", "--set", "place.n_place=1048576"]
    for grant in ["Net=Listen 127.0.0.0/8 0-65535", "Clock", "Random", "Telemetry", "Tasks", "Process", "Stderr"]:
        args.extend(["--grant", grant])
    env = dict(os.environ, XDG_STATE_HOME=str(work / "operator"), TMPDIR=str(work))
    wake_log = work / "wake-phases.log" if wake_phases else None
    if wake_log is not None:
        env["HIRSEL_WAKE_PHASES"] = str(wake_log)
    recipe = subprocess.check_output(args, text=True, cwd=work, env=env).strip()
    assert re.fullmatch("[0-9a-f]{64}", recipe), recipe
    state = work / "host"
    state.mkdir(mode=0o700)
    pin = work / "context.hcfg"
    addr = address()
    launcher = [hirsel, "dev", "launcher", "--control", state / "launcher.sock", "--state", state, "--operator-listen", state / "operator.sock", "--set", "host.max_places=4"]
    if wake_phases:
        launcher.append("--hirsel-wake-phases")
    if idle_ms is not None:
        launcher.extend(["--set", f"host.idle_ms={idle_ms}"])
    with process(launcher, env, state / "operator.sock") as host:
        pin_host(state, pin)
        store = work / "web" / "live"
        store.mkdir(parents=True)
        binding = deploy_fixture(work / "web-manifest", "web", addr, store, store.parent)
        deploy_start = time.monotonic()
        deployment = submit_fixture([str(hirsel), "deploy", "--recipe", recipe, "--code-store", str(code),
                                     "--context", str(pin), *binding,
                                     "--wait", "--json"], env=env)
        print(f"deployed in {time.monotonic() - deploy_start:.3f} s, "
              f"report={deployment['result'].get('report', {})}", flush=True)

        def status():
            result = subprocess.check_output(
                [hirsel, "status", "--group", "web", "--context", pin, "--json"],
                env=env, text=True, stderr=subprocess.PIPE)
            return json.loads(result)["result"]

        elapsed_ms, generation, worker = observe_wake(host, addr, status)
        if wake_log is not None:
            def has_dispatch():
                parsed = parse_wake_log(wake_log, generation)
                return parsed if "first_dispatch" in parsed["phases_ns"] else None

            parsed = until("wake-phases log did not record first_dispatch", has_dispatch, 5)
            ordered = [
                "child_start",
                "pool_adopted",
                "image_slot_selected",
                "activation_bound",
                "store_open_start",
                "store_manifest_decoded",
                "store_journal_replay_done",
                "front_registered",
                "first_dispatch",
            ]
            t0 = parsed["phases_ns"].get("child_start")
            from_start_us = {}
            deltas_us = {}
            prev = None
            for phase in ordered:
                ts = parsed["phases_ns"].get(phase)
                if ts is not None:
                    if t0 is not None:
                        from_start_us[phase] = round((ts - t0) / 1_000, 3)
                    if prev is not None:
                        deltas_us[f"{prev[0]}_to_{phase}"] = round((ts - prev[1]) / 1_000, 3)
                    prev = (phase, ts)
            launcher_start = parsed["launcher_phases_ns"].get("launcher_start_order")
            if launcher_start is not None and t0 is not None:
                deltas_us["launcher_start_order_to_child_start"] = round((t0 - launcher_start) / 1_000, 3)
            summary = {
                "cold_wake_ms": round(elapsed_ms, 3),
                "generation": generation,
                "pack_host_pid": worker,
                "phases_from_child_start_us": from_start_us,
                "phase_deltas_us": deltas_us,
                "store_open": parsed["store_open"],
                "raw": parsed,
            }
            print("wake phases (us from child_start):", json.dumps(from_start_us), flush=True)
            print("wake phase deltas (us):", json.dumps(deltas_us), flush=True)
            print("store open counters:", json.dumps(parsed["store_open"]), flush=True)
            if json_out is not None:
                json_out.write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path, help="directory of a release hirsel-toolchain build")
    parser.add_argument("--idle-ms", type=int, help="override the launcher's default idle interval")
    parser.add_argument("--wake-phases", action="store_true",
                        help="enable --hirsel-wake-phases and print monotonic phase timeline")
    parser.add_argument("--json-out", type=Path,
                        help="write --wake-phases timeline and store-open counters as JSON")
    args = parser.parse_args()
    hirsel = (args.bundle / "hirsel").resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="cold-wake-") as directory:
        measure(hirsel, args.idle_ms, Path(directory),
                wake_phases=args.wake_phases, json_out=args.json_out)


if __name__ == "__main__":
    main()
