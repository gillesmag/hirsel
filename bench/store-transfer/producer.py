#!/usr/bin/env python3
"""Build and run the fixed transfer cohort, then print S4/transfer/body evidence."""

import argparse
from contextlib import contextmanager
import csv
import hashlib
import json
import os
from pathlib import Path
import re
import select
import shutil
import signal
import socket
import subprocess
import sys
import tarfile
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "core/tools"))
from store_tests import inputs as runner_inputs, place_fixture

from symbols import write_symbols

CALLS = 4096
INITIAL = 1_000_000_000
WORKLOAD = "keynote2-distinct-account-pairs-v1"
BALANCES = hashlib.sha256(
    "".join(f"{i}={INITIAL + (1 if i % 2 else -1)}\n" for i in range(2 * CALLS)).encode()
).hexdigest()
EXPECTED = {"fetches": 8192, "puts": 8192, "admissions": 4096}
OBSERVATION_KEYS = ("instructions_per_transfer", "steps", "copy_bytes", "backing_allocations")


def checked(command, cwd=ROOT, stdout=None, env=None):
    process_env = os.environ | {"HIRSEL_MEMORY_LIMIT": "2G", **(env or {})}
    result = subprocess.run([str(part) for part in command], cwd=cwd, env=process_env,
                            stdout=stdout, stderr=subprocess.PIPE, text=True)
    if result.returncode:
        raise RuntimeError(f"{Path(str(command[0])).name} exited {result.returncode}: {result.stderr[-2000:]}")
    return result


def manifest(out):
    document = runner_inputs(ROOT, tests=False, package="runner")
    document["packages"].append({
        "package": {"name": "local/store_transfer", "version": "1"},
        "dependencies": [{"name": "core", "version": "1"}, {"name": "std", "version": "1"},
                         {"name": "store", "version": "1"}, {"name": "runner", "version": "1"}],
        "sources": [{"file": str(ROOT / "bench/store-transfer/main.hirsel"),
                     "modules": ["main"], "signatures": False}],
        "toolchain": False,
    })
    workspace = out / "workspace"
    return place_fixture(workspace, document, "local/store_transfer@1/main/main", exports=[])


def build_place(args, out):
    store = out / "store"
    compile_store = args.compile_store or out / "compile-store"
    store.mkdir()
    compile_store.mkdir(parents=True, exist_ok=True)
    place = out / "store-transfer-place"
    checked([
        args.compiler, "build", *manifest(out), "--release", "--backend", "llvm",
        "--runtime", args.runtime, "--cc", ROOT / "tools/buck2/toolchains/llvm-files/bin/hirsel-clang",
        "--store", compile_store, "--dir", store, "--set", f"build.root_limit={8 << 30}",
        "--set", "place.n_place=1048576",
        "--grant", "Clock", "--grant", "Random", "--grant", "Tasks", "--grant", "Process",
        "--grant", "Stderr", "--grant", "Net=Listen 127.0.0.1/32 0-65535",
        "-o", place,
    ], stdout=(out / "place-build.log").open("w"))
    return place


def unpack_typescript(archive, out):
    target = out / "typescript"
    with tarfile.open(archive) as packed:
        packed.extractall(target, filter="data")
    return target / "package/bin/tsc"


def unpack_types(archive, source, name):
    target = source / "node_modules/@types" / name
    target.mkdir(parents=True)
    with tarfile.open(archive) as packed:
        packed.extractall(source / "node-types-tmp", filter="data")
    [package] = [path for path in (source / "node-types-tmp").iterdir() if path.is_dir()]
    shutil.copytree(package, target, dirs_exist_ok=True)
    shutil.rmtree(source / "node-types-tmp")


def build_client(args, place, out):
    generated = out / "generated"
    checked([args.compiler, "sdk", "ts", place, "--output", generated],
            stdout=(out / "sdk-build.log").open("w"))
    source = out / "client-source"
    shutil.copytree(generated, source)
    shutil.copyfile(ROOT / "bench/store-transfer/transfer-client.ts", source / "transfer-client.ts")
    unpack_types(args.node_types, source, "node")
    unpack_types(args.undici_types, source, "undici-types")
    compiled = out / "client-compiled"
    tsc = unpack_typescript(args.typescript, out)
    node = Path(args.node).resolve()
    checked([node, tsc, "--strict", "--module", "NodeNext", "--moduleResolution", "NodeNext",
             "--target", "ES2022", "--lib", "ES2022,DOM", "--skipLibCheck",
             "--types", "node", "--typeRoots", source / "node_modules/@types",
             "--rootDir", source, "--outDir", compiled, source / "transfer-client.ts"],
            cwd=out, stdout=(out / "client-build.log").open("w"))
    for name in ("codec.js", "entries.js", "frame.js", "package.json"):
        shutil.copyfile(source / name, compiled / name)
    return compiled / "transfer-client.js"


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def signal_child(child):
    if child.poll() is not None:
        return
    try:
        name = Path(f"/proc/{child.pid}/comm").read_text().strip()
    except FileNotFoundError:
        return
    if name not in {"sudo", "perf", "bpftrace", "node", "MainThread", "store-transfer-", "hirsel-keynote2"}:
        raise RuntimeError(f"unexpected process {name} for {child.pid}")
    child.send_signal(signal.SIGTERM)


@contextmanager
def running(command, **io):
    with subprocess.Popen([str(part) for part in command], text=True, **io) as child:
        try:
            yield child
        finally:
            if child.poll() is None:
                signal_child(child)
                child.wait(timeout=20)


def line(stream, expected=None):
    if not select.select([stream], [], [], 120)[0]:
        raise ValueError(f"timed out waiting for {expected or 'client output'}")
    value = stream.readline().strip("\x00 \r\n")
    if not value or (expected and value != expected):
        raise ValueError(f"expected {expected or 'client output'}, received {value!r}")
    return value


def send(stream, value):
    stream.write(value + "\n")
    stream.flush()


def wait_tcp(child, address, log):
    deadline = time.monotonic() + 30
    while child.poll() is None and time.monotonic() < deadline:
        try:
            with socket.create_connection(address, timeout=0.1):
                return
        except OSError:
            time.sleep(0.03)
    raise ValueError(f"Place did not listen (exit {child.poll()}): {log.read_text()[-2000:].strip()}")


def trace_counts(place_path, place_pid, client, symbols, out):
    probes = ['BEGIN { printf("ready\\n"); }']
    for metric, names in symbols.items():
        for name in names:
            probes.append(f'uprobe:{place_path}:"{name}" /pid == {place_pid}/ {{ @{metric} = count(); }}')
    script = out / "counts.bt"
    script.write_text("\n".join(probes) + "\n")
    with (out / "bpftrace.log").open("w") as log, running(
        ["sudo", "-n", "bpftrace", "-q", "-B", "none", script], stdout=subprocess.PIPE, stderr=log
    ) as tracer:
        line(tracer.stdout, "ready")
        send(client.stdin, "start")
        line(client.stdout, "settled")
        tracer.send_signal(signal.SIGINT)
        output, _ = tracer.communicate(timeout=30)
        if tracer.returncode not in (0, -signal.SIGINT, 128 + signal.SIGINT):
            raise ValueError(f"bpftrace exited {tracer.returncode}")
    counts = dict(re.findall(r"^@(\w+): (\d+)$", output, flags=re.MULTILINE))
    return {metric: int(value) for metric, value in counts.items()}


def perf_instructions(place_pid, client, out):
    counts = out / "perf.csv"
    control, ack = out / "perf-control", out / "perf-ack"
    os.mkfifo(control)
    os.mkfifo(ack)
    try:
        with (out / "perf.log").open("w") as log, os.fdopen(os.open(control, os.O_RDWR), "w", buffering=1) as commands, \
             os.fdopen(os.open(ack, os.O_RDWR), "r") as replies, running(
            ["perf", "stat", "--no-big-num", "--no-inherit", "-x,", "-t", str(place_pid),
             "-e", "instructions:u", "-D", "-1", f"--control=fifo:{control},{ack}", "-o", counts],
            stdout=log, stderr=log) as counter:
            send(commands, "enable")
            line(replies, "ack")
            send(client.stdin, "start")
            line(client.stdout, "settled")
            send(commands, "disable")
            line(replies, "ack")
            counter.send_signal(signal.SIGINT)
            if counter.wait(timeout=30) not in (0, -signal.SIGINT, 128 + signal.SIGINT):
                raise ValueError("perf failed to stop")
    finally:
        control.unlink(missing_ok=True)
        ack.unlink(missing_ok=True)
    with counts.open(newline="") as source:
        rows = list(csv.reader(row for row in source if row.strip() and not row.startswith("#")))
    if len(rows) != 1:
        raise ValueError("perf reported no single instruction counter")
    value, _, event, _, active, *_ = rows[0]
    if event != "instructions:u" or not value.isdecimal() or int(value) <= 0 or float(active) != 100:
        raise ValueError("inactive leader user-instruction counter")
    return int(value)


def run_cohort(args, out, place, store, client_js, symbols, measure_instructions=False):
    out.mkdir(parents=True, exist_ok=True)
    port = free_port()
    address = ("127.0.0.1", port)
    accounts = args.calls * 2
    place_log_path = out / "place.log"
    with place_log_path.open("w") as place_log, running(
        [place, "--listen", f"127.0.0.1:{port}"],
        stdout=place_log, stderr=place_log) as server:
        wait_tcp(server, address, place_log_path)
        with (out / "client.log").open("w") as client_log, running(
            [args.node, client_js, str(port), str(accounts), str(args.inflight)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=client_log) as client:
            line(client.stdout, "ready")
            if measure_instructions:
                leader_instructions = perf_instructions(server.pid, client, out)
                counts = None
            else:
                counts = trace_counts(place, server.pid, client, symbols, out)
                leader_instructions = None
            send(client.stdin, "verify")
            oracle = json.loads(line(client.stdout))
            client.stdin.close()
            if client.wait(timeout=30):
                raise ValueError("fixed transfer client failed")
    if oracle["acks"] != args.calls:
        raise ValueError(f"transfer ack count {oracle['acks']} != {args.calls}")
    if args.calls == CALLS and oracle != {"acks": CALLS, "balances_sha256": BALANCES}:
        raise ValueError("fixed transfer balance oracle failed")
    return counts, leader_instructions, oracle


def evidence(args, counts, instructions, resolved):
    row = {"status": "ok", "workload": WORKLOAD, "counts": counts,
           "observations": dict.fromkeys(OBSERVATION_KEYS)}
    if instructions is not None:
        row["observations"]["instructions_per_transfer"] = round(instructions / args.calls, 3)
    failures = [f"{metric}={counts.get(metric)}, expected {target}"
                for metric, target in EXPECTED.items() if counts.get(metric) != target]
    if args.calls != CALLS:
        expected = {"fetches": 2 * args.calls, "puts": 2 * args.calls, "admissions": args.calls}
        failures = [f"{metric}={counts.get(metric)}, expected {target}"
                    for metric, target in expected.items() if counts.get(metric) != target]
    if failures:
        row["status"] = "failed"
        row["reason"] = ", ".join(failures)
    row["producer"] = {"symbols": resolved["counts"], "debug_sha256": resolved["debug_sha256"]}
    return row


def produce(args):
    out = args.out.resolve()
    if out.exists() and any(out.iterdir()):
        raise ValueError(f"{out}: output directory must be empty")
    out.mkdir(parents=True, exist_ok=True)
    place = build_place(args, out)
    client_js = build_client(args, place, out)
    resolved = write_symbols(place, out / "symbols.json")
    counts, _unused, oracle = run_cohort(args, out / "counts", place, out / "store", client_js, resolved["counts"])
    instructions = None
    try:
        _counts, instructions, oracle = run_cohort(args, out / "measure", place, out / "store", client_js,
                                                   resolved["counts"], measure_instructions=True)
    except (OSError, RuntimeError, ValueError) as problem:
        (out / "perf-error.log").write_text(str(problem) + "\n")
    result = evidence(args, counts, instructions, resolved)
    result["producer"].update(acks=oracle["acks"], balances_sha256=oracle["balances_sha256"])
    text = json.dumps(result, indent=2) + "\n"
    (out / "transfer-body.json").write_text(text)
    print(text, end="")
    return 0 if result["status"] == "ok" else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, required=True)
    parser.add_argument("--node", type=Path, required=True)
    parser.add_argument("--typescript", type=Path, required=True)
    parser.add_argument("--node-types", type=Path, required=True)
    parser.add_argument("--undici-types", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--compile-store", type=Path,
                        help="optional persistent compiler cache reused across small and fixed runs")
    parser.add_argument("--calls", type=int, default=CALLS)
    parser.add_argument("--inflight", type=int, default=1)
    args = parser.parse_args()
    if args.calls < 1 or args.inflight < 1:
        parser.error("--calls and --inflight must be positive")
    return produce(args)


if __name__ == "__main__":
    raise SystemExit(main())
