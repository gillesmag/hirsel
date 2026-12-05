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
from scratch_xdg import scratch_xdg
from operator_fixture import deploy_fixture, pin_host, release_artifact, submit_fixture

COLD_WAKE_BUDGET_MS = 1_000  # docs/spec/launch.md, Cold-wake budget


def ready_reply(addr):
    connection = http.client.HTTPConnection(addr, timeout=30)
    start = time.monotonic_ns()
    try:
        connection.request("GET", "/hirsel/status", headers={"Connection": "close"})
        response = connection.getresponse()
        body = response.read()
        end = time.monotonic_ns()
    finally:
        connection.close()
    assert response.status == 200, (response.status, body)
    reply = json.loads(body)
    assert reply["phase"] == "ready", reply
    return start, end, reply


def get_status(addr):
    start, end, _ = ready_reply(addr)
    return (end - start) / 1_000_000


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


def wake_records(log_path):
    if not log_path.is_file():
        return
    for line in log_path.read_text().splitlines():
        parts = line.split()
        if not parts or parts[0] not in ("hirsel-wake-phase", "hirsel-store-open"):
            continue
        yield parts[0], dict(item.split("=", 1) for item in parts[1:] if "=" in item)


def parse_wake_log(log_path, generation):
    phases = {}
    launcher_phases = {}
    store_open = None
    for kind, fields in wake_records(log_path):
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


def packed_deploy_cold_repeat_phase_budget(hirsel, recipe, code, pin, state, host, work, env, wake_log):
    def status(group):
        response = subprocess.check_output(
            [hirsel, "status", "--group", group, "--context", pin, "--json"], env=env, text=True,
        )
        return json.loads(response)["result"]

    def opens(worker, path):
        # strace -ff writes a file per thread. The pack host handles Start
        # orders on its contained worker thread.
        pattern = re.compile(rf', "{re.escape(str(path))}",.* = [0-9]+$', re.M)
        traces = (work / f"opens.{task.name}" for task in Path(f"/proc/{worker}/task").iterdir())
        return sum(len(pattern.findall(trace.read_text())) for trace in traces if trace.is_file())

    children = []
    commands = []
    rows = []
    replies = []
    for group in ("first", "second"):
        addr = address()
        store = work / group / "live"
        store.mkdir(parents=True)
        binding = deploy_fixture(work / f"{group}-manifest", group, addr, store, store.parent)
        command = [str(hirsel), "deploy", "--recipe", recipe, "--code-store", str(code),
                   "--context", str(pin), *binding, "--wait", "--json"]
        commands.append(command)
        submitted_at = time.monotonic_ns()
        submit_fixture(command, env=env)
        deployed_at = time.monotonic_ns()
        requested_at, replied_at, reply = ready_reply(addr)
        replies.append(reply)
        row = status(group)
        assert row["group"] == group and row["health"] == "Serving" and row["store_id"], row
        assert row["recipe"] == recipe, row
        rows.append(row)
        worker = pack_host_pid(host)

        def dispatched():
            phases = [fields for kind, fields in wake_records(wake_log)
                      if kind == "hirsel-wake-phase" and fields["mode"] == "packed"
                      and int(fields["pid"]) == worker and fields["group"] == group
                      and fields["gen"] == row["generation"]]
            return phases if any(p["phase"] == "first_dispatch" for p in phases) else None

        phases = until("packed child did not dispatch its request", dispatched, 5)
        # image_slot_selected is emitted after both stage and publish have succeeded.
        completed = [int(p["ts_ns"]) for p in phases if p["phase"] == "image_slot_selected"]
        assert len(completed) == 1 and submitted_at <= completed[0] <= replied_at, phases
        directory = [p["phase"] for p in phases if p["phase"].startswith("directory_")]
        adoption = {p["phase"]: int(p["ts_ns"]) for p in phases if p["phase"] in ("child_start", "pool_adopted")}
        recipe_opens = opens(worker, state / "code" / "recipes" / recipe)
        module = state / "objects" / "modules" / row["assembly"]
        assert release_artifact(state, reply["digest"]) == module, (row, reply)
        module_opens = opens(worker, module)
        children.append({
            "group": group, "generation": row["generation"], "store_id": row["store_id"],
            "pack_host_pid": worker, "directory": directory, "adoption_ns": adoption,
            "recipe_open_total": recipe_opens,
            "module_open_total": module_opens, "deploy_ms": (deployed_at - submitted_at) / 1e6,
            "first_verified_reply_ms": (replied_at - submitted_at) / 1e6,
            "request_to_reply_ms": (replied_at - requested_at) / 1e6,
        })

    assert len({c["pack_host_pid"] for c in children}) == 1, children
    assert rows[0]["store_id"] != rows[1]["store_id"] and rows[0]["assembly"] == rows[1]["assembly"], rows
    assert replies[0] == replies[1], replies
    assert [c["recipe_open_total"] for c in children] == [1, 1], children
    # One cold module read, digest, parse and binding directory; the second Store
    # starts from the first generation's checked directory.
    assert [c["module_open_total"] for c in children] == [1, 1], children
    assert [c["directory"] for c in children] == [["directory_built"], ["directory_hit"]], children

    before = list(wake_records(wake_log))
    repeated = submit_fixture(commands[1], env=env)
    assert repeated["outcome"]["kind"] == "AlreadyAt", repeated
    assert status("second")["generation"] == rows[1]["generation"]
    assert list(wake_records(wake_log)) == before, "AlreadyAt created another wake timeline"
    assert opens(worker, state / "code" / "recipes" / recipe) == 1
    assert opens(worker, state / "objects" / "modules" / rows[1]["assembly"]) == 1
    return {
        "recipe_verifications": 1, "stages": 2, "publishes": 2, "matching_replies": 2,
        "module_reads_per_start": [1, 0], "children": children, "idempotent_outcome": "AlreadyAt",
    }


def measure(hirsel, idle_ms, work, *, wake_phases=False, json_out=None, cold_repeat=False):
    package = work / "release"
    shutil.copytree("tools/tests/fixtures/store-recovery-release", package)
    code = work / "code"
    args = [hirsel, "build", package, "--entry", "hirsel.ai/recovery_drill@1/main/main",
            "--emit", "recipe", "--backend", "cranelift", "--code-store", code,
            "--dir", "live", "--set", "build.root_limit=2147483648", "--set", "place.n_place=1048576"]
    for grant in ["Net=Listen 127.0.0.0/8 0-65535", "Clock", "Random", "Telemetry", "Tasks", "Process", "Stderr"]:
        args.extend(["--grant", grant])
    product = dict(os.environ, TMPDIR=str(work))
    env = dict(product, **scratch_xdg(work / "operator-cache", work / "operator"))
    wake_log = work / "wake-phases.log" if wake_phases or cold_repeat else None
    if wake_log is not None:
        product["HIRSEL_WAKE_PHASES"] = str(wake_log)
    recipe = subprocess.check_output(args, text=True, cwd=work, env=product).strip()
    assert re.fullmatch("[0-9a-f]{64}", recipe), recipe
    state = work / "host"
    state.mkdir(mode=0o700)
    pin = work / "context.hcfg"
    addr = address()
    launcher = [hirsel, "dev", "launcher", "--control", state / "launcher.sock", "--state", state, "--operator-listen", state / "operator.sock", "--set", "host.max_places=4"]
    if wake_log is not None:
        launcher.append("--hirsel-wake-phases")
    if cold_repeat:
        # Follow only the launcher and its children. The tracee stays our direct
        # child, so fixture teardown still signals the launcher rather than strace.
        launcher = ["strace", "-D", "-ff", "-s", "512", "-e", "trace=openat,openat2",
                    "-o", work / "opens", *launcher]
        idle_ms = 300_000
    if idle_ms is not None:
        launcher.extend(["--set", f"host.idle_ms={idle_ms}"])
    with process(launcher, product, state / "operator.sock") as host:
        pin_host(state, pin)
        if cold_repeat:
            summary = packed_deploy_cold_repeat_phase_budget(
                hirsel, recipe, code, pin, state, host, work, env, wake_log,
            )
            print("packed_deploy_cold_repeat_phase_budget " + json.dumps(summary), flush=True)
            if json_out is not None:
                json_out.write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")
            return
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
    parser.add_argument("bundle", nargs="?", type=Path, default=os.environ.get("HIRSEL_TOOLCHAIN_BUNDLE"),
                        help="directory of a release hirsel-toolchain build")
    parser.add_argument("--idle-ms", type=int, help="override the launcher's default idle interval")
    parser.add_argument("--wake-phases", action="store_true",
                        help="enable --hirsel-wake-phases and print monotonic phase timeline")
    parser.add_argument("--json-out", type=Path,
                        help="write --wake-phases timeline and store-open counters as JSON")
    parser.add_argument("--cold-repeat", action="store_true", help="measure two fresh same-root Packed starts")
    args = parser.parse_args()
    if args.bundle is None:
        parser.error("supply a bundle or set HIRSEL_TOOLCHAIN_BUNDLE")
    hirsel = (args.bundle / "hirsel").resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="cold-wake-", dir=os.environ.get("HIRSEL_OPERATOR_TEST_ROOT")) as directory:
        measure(hirsel, args.idle_ms, Path(directory),
                wake_phases=args.wake_phases, json_out=args.json_out, cold_repeat=args.cold_repeat)


if __name__ == "__main__":
    main()
