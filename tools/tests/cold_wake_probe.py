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
from operator_fixture import group_spec, pin_host, submit_fixture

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


def cold_status(row):
    return row if row["health"] == "Cold" else None


def measure(hirsel, idle_ms, work):
    package = work / "release"
    shutil.copytree("tools/tests/fixtures/store-recovery-release", package)
    code = work / "code"
    args = [hirsel, "build", package, "--entry", "hirsel.ai/recovery_drill@1/main/main",
            "--emit", "recipe", "--backend", "cranelift", "--code-store", code,
            "--dir", "live", "--set", "build.root_limit=2147483648", "--set", "place.n_place=1048576"]
    for grant in ["Net=Listen 127.0.0.0/8 0-65535", "Clock", "Random", "Telemetry", "Tasks", "Process", "Stderr"]:
        args.extend(["--grant", grant])
    env = dict(os.environ, XDG_STATE_HOME=str(work / "operator"), TMPDIR=str(work))
    recipe = subprocess.check_output(args, text=True, cwd=work, env=env).strip()
    assert re.fullmatch("[0-9a-f]{64}", recipe), recipe
    state = work / "host"
    state.mkdir(mode=0o700)
    pin = work / "context.hcfg"
    addr = address()
    launcher = [hirsel, "launcher", "--control", state / "launcher.sock", "--state", state,
                "--set", "host.lifecycle=leader", "--operator-listen", state / "operator.sock",
                "--admission", "tools/tests/fixtures/host-admission.hcfg", "--set", "host.max_places=4"]
    if idle_ms is not None:
        launcher.extend(["--set", f"host.idle_ms={idle_ms}"])
    with process(launcher, env, state / "operator.sock") as host:
        pin_host(state, pin)
        store = work / "web" / "live"
        store.mkdir(parents=True)
        registration = work / "web.hcfg"
        group_spec(registration, "web", addr, store, store.parent)
        deploy_start = time.monotonic()
        deployment = submit_fixture([str(hirsel), "deploy", "--recipe", recipe, "--code-store", str(code),
                                     "--context", str(pin), "--spec", str(registration), "--create",
                                     "--wait", "--json"], env=env)
        print(f"deployed in {time.monotonic() - deploy_start:.3f} s, "
              f"report={deployment['result'].get('report', {})}", flush=True)

        def status():
            result = subprocess.check_output(
                [hirsel, "status", "--group", "web", "--context", pin, "--json"],
                env=env, text=True, stderr=subprocess.PIPE)
            return json.loads(result)["result"]

        observe_wake(host, addr, status)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path, help="directory of a release hirsel-toolchain build")
    parser.add_argument("--idle-ms", type=int, help="override the launcher's default idle interval")
    args = parser.parse_args()
    hirsel = (args.bundle / "hirsel").resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="cold-wake-") as directory:
        measure(hirsel, args.idle_ms, Path(directory))


if __name__ == "__main__":
    main()
