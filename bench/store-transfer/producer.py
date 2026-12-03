#!/usr/bin/env python3
"""Build and run the fixed transfer cohort, then print S4/transfer/body evidence."""

import argparse
from contextlib import contextmanager, nullcontext
import csv
import hashlib
import json
import os
from pathlib import Path
import re
import select
import shlex
import shutil
import signal
import socket
import struct
import subprocess
import sys
import time
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "core/tools"))
from store_tests import inputs as runner_inputs, place_fixture
from omap_bench import OutputReader, PhaseTimeout, counter_command, remaining, wait_process
from sdk_package import install_client

from symbols import stack_switch_symbols, write_symbols

CALLS = 4096
INITIAL = 1_000_000_000
WORKLOAD = "keynote2-distinct-account-pairs-v1"
EXPECTED = {"fetches": 8192, "puts": 8192, "admissions": 4096}
TRACE_OBSERVATIONS = ("copy_bytes", "backing_allocations")
COSTS_LAYOUT = struct.Struct("=QQQ")
LINK_WRAPPERS = ("memcpy", "memmove", "malloc", "calloc", "realloc", "aligned_alloc", "posix_memalign")
OBSERVATION_KEYS = ("instructions_per_transfer", "steps", *TRACE_OBSERVATIONS)


def balances(calls):
    return hashlib.sha256(
        "".join(f"{i}={INITIAL + (1 if i % 2 else -1)}\n" for i in range(2 * calls)).encode()
    ).hexdigest()


BALANCES = balances(CALLS)


def checked(command, cwd=ROOT, stdout=None, env=None):
    process_env = os.environ | {"HIRSEL_MEMORY_LIMIT": "2G", **(env or {})}
    result = subprocess.run([str(part) for part in command], cwd=cwd, env=process_env,
                            stdout=stdout, stderr=subprocess.PIPE, text=True)
    if result.returncode:
        raise RuntimeError(f"{Path(str(command[0])).name} exited {result.returncode}: {result.stderr[-2000:]}")
    return result


def manifest(out, compiler=None):
    document = runner_inputs(ROOT, tests=False, package="runner", compiler=compiler)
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


def place_linker(args):
    return getattr(args, "cc", None) or ROOT / "tools/buck2/toolchains/llvm-files/bin/hirsel-clang"


def cost_linker(args, out):
    compiler = place_linker(args)
    source = ROOT / "bench/store-transfer/costs.c"
    obj = out / "costs.o"
    checked([compiler, "-O2", "-fno-builtin", "-c", source, "-o", obj])
    flags = [str(obj), *(f"-Wl,--wrap={name}" for name in LINK_WRAPPERS)]
    wrapper = out / "link-with-costs"
    wrapper.write_text(f'#!/bin/sh\nexec {shlex.quote(str(compiler))} "$@" {shlex.join(flags)}\n')
    wrapper.chmod(0o700)
    return wrapper


def build_place(args, out, *, directory_grant=None, linker=None, listen_ports="0-65535"):
    store = out / "store"
    compile_store = args.compile_store or out / "compile-store"
    store.mkdir()
    compile_store.mkdir(parents=True, exist_ok=True)
    place = out / "store-transfer-place"
    checked([
        args.compiler, "build", *manifest(out, args.compiler), "--release", "--backend", "llvm",
        "--runtime", args.runtime, "--cc",
        linker or place_linker(args),
        "--store", compile_store, "--dir", directory_grant or store, "--set", f"build.root_limit={8 << 30}",
        "--set", "place.n_place=1048576",
        "--grant", "Clock", "--grant", "Random", "--grant", "Telemetry", "--grant", "Tasks", "--grant", "Process",
        "--grant", "Stderr", "--grant", f"Net=Listen 127.0.0.1/32 {listen_ports}",
        "-o", place,
    ], stdout=(out / "place-build.log").open("w"))
    return place


def build_client(args, place, out):
    source = out / "client-source"
    checked([args.compiler, "sdk", "ts", place, "--output", source, "--package", "store-transfer-client"],
            stdout=(out / "sdk-build.log").open("w"))
    shutil.copyfile(ROOT / "bench/store-transfer/transfer-client.ts", source / "transfer-client.ts")
    node = args.node.resolve()
    tarballs = [archive.resolve() for archive in (args.typescript, args.node_types, args.undici_types)]
    with tempfile.TemporaryDirectory(prefix="client-package-", dir=out) as directory:
        env, *_ = install_client(ROOT, node, tarballs, Path(directory), source, stdout=sys.stderr)
    compiled = out / "client-compiled"
    tsc = source / "node_modules/typescript/bin/tsc"
    checked([node, tsc, "--strict", "--module", "NodeNext", "--moduleResolution", "NodeNext",
             "--target", "ES2022", "--lib", "ES2022,DOM", "--skipLibCheck",
             "--types", "node", "--typeRoots", source / "node_modules/@types",
             "--rootDir", source, "--outDir", compiled, source / "transfer-client.ts"],
            cwd=out, stdout=(out / "client-build.log").open("w"), env=env)
    for name in ("codec.js", "entries.js", "package.json"):
        shutil.copyfile(source / name, compiled / name)
    client = Path("node_modules/@hirsel/client")
    (compiled / client.parent).mkdir(parents=True)
    (source / client).rename(compiled / client)
    return compiled / "transfer-client.js"


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def signal_child(child, sig=signal.SIGTERM):
    if child.poll() is not None:
        return
    try:
        name = Path(f"/proc/{child.pid}/comm").read_text().strip()
    except FileNotFoundError:
        return
    if name not in {"sudo", "perf", "bpftrace", "node", "MainThread", "store-transfer-", "hirsel-keynote2"}:
        raise RuntimeError(f"unexpected process {name} for {child.pid}")
    child.send_signal(sig)


@contextmanager
def running(command, **io):
    with subprocess.Popen([str(part) for part in command], text=True, **io) as child:
        try:
            yield child
        finally:
            if child.poll() is None:
                signal_child(child)
                child.wait(timeout=20)


def line(stream, expected=None, *, deadline_at=None, expired=None):
    if isinstance(stream, OutputReader):
        value = stream.readline(deadline_at, expired)
    else:
        if not select.select([stream], [], [], 120)[0]:
            raise ValueError(f"timed out waiting for {expected or 'client output'}")
        value = stream.readline()
    value = value.strip("\x00 \r\n")
    if not value or (expected and value != expected):
        raise ValueError(f"expected {expected or 'client output'}, received {value!r}")
    return value


def send(stream, value):
    stream.write(value + "\n")
    stream.flush()


def wait_tcp(child, address, log, deadline_at=None, expired=None):
    deadline = time.monotonic() + 30 if deadline_at is None else deadline_at
    while child.poll() is None and time.monotonic() < deadline:
        try:
            with socket.create_connection(address, timeout=min(0.1, remaining(deadline, expired) if expired else 0.1)):
                return
        except OSError:
            time.sleep(0.03)
    if expired and child.poll() is None:
        raise expired()
    raise ValueError(f"Place did not listen (exit {child.poll()}): {log.read_text()[-2000:].strip()}")


def place_load_base(path, pid):
    identity = path.stat()
    for mapping in Path(f"/proc/{pid}/maps").read_text().splitlines():
        addresses, _, offset, device, inode, *_ = mapping.split(maxsplit=5)
        major, minor = (int(part, 16) for part in device.split(":"))
        if int(offset, 16) == 0 and (os.makedev(major, minor), int(inode)) == (identity.st_dev, identity.st_ino):
            return int(addresses.partition("-")[0], 16)
    raise ValueError("serving PIE has no offset-zero mapping")


def read_costs(path):
    ready, copy_bytes, allocations = COSTS_LAYOUT.unpack(path.read_bytes())
    if ready != 1:
        raise ValueError("serving cost counters did not initialize")
    return copy_bytes, allocations


def trace_counts(place_path, place_pid, client, symbols, out, *, costs=None,
                 client_output=None, deadline_at=None, expired=None):
    probes = ['BEGIN { printf("ready\\n"); }']
    pie_base = place_load_base(place_path, place_pid) if any(
        "@" in site for sites in symbols.values() for site in sites
    ) else 0
    for metric, names in symbols.items():
        callers = {}
        for name in names:
            symbol, _, address = name.partition("@")
            callers.setdefault(symbol, []).append(address)
        for symbol, addresses in callers.items():
            condition = ""
            if addresses[0]:
                # At a callee's entry the x86-64 stack still holds the caller's return PC.
                returns = (pie_base + int(address, 16) for address in addresses)
                condition = " && (" + " || ".join(
                    f"*(uint64 *)uptr(reg(\"sp\")) == {address:#x}" for address in returns
                ) + ")"
            probes.append(f'uprobe:{place_path}:"{symbol}" /pid == {place_pid}{condition}/ '
                          f'{{ @{metric} = count(); }}')
    script = out / "counts.bt"
    script.write_text("\n".join(probes) + "\n")
    with (out / "bpftrace.log").open("w") as log, running(
        ["sudo", "-n", "bpftrace", "-q", "-B", "none", "-p", str(place_pid), script],
        stdout=subprocess.PIPE, stderr=log
    ) as tracer:
        tracer_output = OutputReader(tracer.stdout) if deadline_at else tracer.stdout
        line(tracer_output, "ready", deadline_at=deadline_at, expired=expired)
        before = read_costs(costs) if costs else None
        send(client.stdin, "start")
        line(client_output or client.stdout, "settled", deadline_at=deadline_at, expired=expired)
        after = read_costs(costs) if costs else None
        signal_child(tracer, signal.SIGINT)
        if deadline_at:
            output = tracer_output.read_rest(deadline_at, expired)
            wait_process(tracer, deadline_at, expired)
        else:
            output, _ = tracer.communicate(timeout=30)
        if tracer.returncode not in (0, -signal.SIGINT, 128 + signal.SIGINT):
            raise ValueError(f"bpftrace exited {tracer.returncode}")
    (out / "bpftrace.out").write_text(output)
    if re.search(r"lost|dropped|failed", (out / "bpftrace.log").read_text(), re.I):
        raise ValueError("serving ELF uprobe events were lost or refused")
    counts = {metric: int(value) for metric, value in
              re.findall(r"^@(\w+): (\d+)$", output, flags=re.MULTILINE)}
    if costs:
        for metric, start, end in zip(TRACE_OBSERVATIONS, before, after, strict=True):
            if end < start:
                raise ValueError(f"serving cost counter {metric} decreased")
            counts[metric] = end - start
    return counts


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
            signal_child(counter, signal.SIGINT)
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


@contextmanager
def serving_group(out):
    parent = next(line[4:] for line in Path("/proc/self/cgroup").read_text().splitlines()
                  if line.startswith("0::/"))
    path = Path("/sys/fs/cgroup") / parent / ("serve-" + out.name)
    path.mkdir()
    try:
        yield path
    finally:
        path.rmdir()


def cgroup_instructions(group, client, output, out, event, deadline_at, expired):
    cpu, = os.sched_getaffinity(0)
    name = str(group.relative_to("/sys/fs/cgroup"))
    controls = [out / "perf-control", out / "perf-ack"]
    for path in controls:
        os.mkfifo(path)
    counts = out / "perf.csv"
    fds = []
    try:
        for path in controls:
            fds.append(os.open(path, os.O_RDWR | os.O_NONBLOCK))
        with (out / "perf.log").open("w") as log, running(
            ["perf", "stat", "--no-big-num", "--no-scale", "-x,", "-a", "-C", str(cpu),
             "-e", event, "-G", name, "-D", "-1", "--control=fifo:" + ",".join(map(str, controls)),
             "-o", counts], stdout=log, stderr=log,
        ) as counter:
            counter_command(fds, "enable", deadline_at, expired)
            send(client.stdin, "start")
            line(output, "settled", deadline_at=deadline_at, expired=expired)
            counter_command(fds, "disable", deadline_at, expired)
            signal_child(counter, signal.SIGINT)
            if wait_process(counter, deadline_at, expired) not in (0, -signal.SIGINT, 128 + signal.SIGINT):
                raise ValueError("serving cgroup counter failed to stop")
    finally:
        for fd in fds:
            os.close(fd)
        for path in controls:
            path.unlink(missing_ok=True)
    rows = [row.split(",") for row in counts.read_text().splitlines() if row and not row.startswith("#")]
    if len(rows) != 1 or len(rows[0]) < 6:
        raise ValueError("expected one serving cgroup instruction counter")
    value, _, observed, label, running_ns, active, *_ = rows[0]
    if (observed != event or label != name or not value.isdecimal() or int(value) <= 0
            or not running_ns.isdecimal() or int(running_ns) <= 0 or float(active) != 100):
        raise ValueError(f"invalid serving instruction counter: {rows[0]}")
    return {"instructions": int(value), "counter_runtime_ns": int(running_ns),
            "counter_event": event, "counter_active_percent": float(active), "cgroup": name}


def run_cohort(args, out, place, store, client_js, symbols, measure_instructions=False, *,
               event=None, deadline_at=None, expired=None, costs=None):
    out.mkdir(parents=True, exist_ok=True)
    server_env = None
    if costs:
        costs.write_bytes(bytes(COSTS_LAYOUT.size))
        server_env = os.environ | {"HIRSEL_S4_COSTS": str(costs)}
    port = free_port()
    address = ("127.0.0.1", port)
    place_log_path = out / "place.log"
    with serving_group(out) if event else nullcontext() as group, place_log_path.open("w") as place_log:
        def join_group():
            (group / "cgroup.procs").write_text("0\n")

        with running([place, "--listen", f"127.0.0.1:{port}"],
                     cwd=store if event else None, preexec_fn=join_group if group else None,
                     env=server_env, stdout=place_log, stderr=place_log) as server:
            return measured_transfer(args, address, out, server, place, client_js, symbols,
                                     measure_instructions, place_log_path, group, event,
                                     deadline_at, expired, costs)


def measured_transfer(args, address, out, server, place, client_js, symbols,
                      measure_instructions, place_log_path, group, event, deadline_at, expired, costs):
    port = address[1]
    accounts = args.calls * 2
    counts = instructions = None
    try:
        wait_tcp(server, address, place_log_path, deadline_at, expired)
        with (out / "client.log").open("w") as client_log, running(
            [args.node, client_js, str(port), str(accounts), str(args.inflight)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=client_log) as client:
            output = OutputReader(client.stdout) if deadline_at else client.stdout
            line(output, "ready", deadline_at=deadline_at, expired=expired)
            if measure_instructions and group:
                instructions = cgroup_instructions(group, client, output, out, event, deadline_at, expired)
            elif measure_instructions:
                instructions = perf_instructions(server.pid, client, out)
            else:
                counts = trace_counts(place, server.pid, client, symbols, out, costs=costs, client_output=output,
                                      deadline_at=deadline_at, expired=expired)
            send(client.stdin, "verify")
            oracle = json.loads(line(output, deadline_at=deadline_at, expired=expired))
            client.stdin.close()
            if client.wait(timeout=30 if deadline_at is None else remaining(deadline_at, expired)):
                raise ValueError("fixed transfer client failed")
    finally:
        if server.poll() is not None:
            raise ValueError(f"serving cohort exited early: {server.returncode}")
    if oracle != {"acks": args.calls, "balances_sha256": balances(args.calls)}:
        raise ValueError("fixed transfer balance oracle failed")
    return counts, instructions, oracle


def evidence(args, trace, instructions, resolved):
    counts = {name: trace[name] for name in EXPECTED if name in trace}
    row = {"status": "ok", "workload": WORKLOAD, "counts": counts,
           "observations": dict.fromkeys(OBSERVATION_KEYS)}
    # These are totals for the same completed cohort as the operation counts.
    for name in TRACE_OBSERVATIONS:
        row["observations"][name] = trace.get(name)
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
    instrumented = out / "instrumented"
    instrumented.mkdir()
    place = build_place(args, instrumented, linker=cost_linker(args, instrumented))
    client_js = build_client(args, place, instrumented)
    resolved = write_symbols(place, out / "symbols.json")
    counts, _unused, counts_oracle = run_cohort(args, out / "counts", place, instrumented / "store",
                                                client_js, resolved["counts"], costs=instrumented / "costs.bin")
    place = build_place(args, out)
    client_js = build_client(args, place, out)
    instructions = None
    measure_oracle = None
    measure_error = None
    try:
        _counts, instructions, measure_oracle = run_cohort(args, out / "measure", place, out / "store",
                                                           client_js, None, measure_instructions=True)
    except (OSError, RuntimeError, ValueError) as problem:
        measure_error = str(problem)
        (out / "perf-error.log").write_text(measure_error + "\n")
    result = evidence(args, counts, instructions, resolved)
    if measure_error is not None:
        result["status"] = "failed"
        cause = f"measure cohort failed: {measure_error}"
        result["reason"] = f"{result['reason']}; {cause}" if result.get("reason") else cause
    if measure_oracle is not None:
        result["producer"].update(acks=measure_oracle["acks"], balances_sha256=measure_oracle["balances_sha256"])
    else:
        result["producer"]["counts_oracle"] = counts_oracle
    text = json.dumps(result, indent=2) + "\n"
    (out / "transfer-body.json").write_text(text)
    print(text, end="")
    return 0 if result["status"] == "ok" else 1


def prepare_canary(args):
    out = args.out.resolve()
    out.mkdir()
    with tempfile.TemporaryDirectory(prefix="runner-inputs-", dir=out.parent) as directory:
        work = Path(directory)
        place = build_place(args, work, directory_grant=".")
        client = build_client(args, place, work)
        place.rename(out / place.name)
        client.parent.rename(out / "client")


def measure_canary(args):
    started = time.monotonic()

    def expired():
        return PhaseTimeout(f"Runner {args.canary}", args.deadline_s, started)

    work = args.out.resolve()
    place = args.prepared.resolve() / "store-transfer-place"
    client = args.prepared.resolve() / "client/transfer-client.js"
    work.mkdir()
    with tempfile.TemporaryDirectory(prefix="hirsel-runner-store-", dir=work) as directory:
        trace = args.canary == "switches"
        symbols = stack_switch_symbols(place) if trace else None
        counts, instructions, oracle = run_cohort(
            args, work / args.canary, place, Path(directory), client, symbols,
            measure_instructions=not trace, event=args.event,
            deadline_at=started + args.deadline_s, expired=expired,
        )
    if trace:
        switches = counts.get("switches")
        if not switches:
            raise ValueError("the traced cohort recorded no Hirsel stack switches")
        result = {"switches": switches, "switches_per_call": switches / args.calls, "symbols": symbols}
    else:
        result = instructions
    print(json.dumps(result | {"completed_operations": args.calls, "observed_oracle": oracle}))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path)
    parser.add_argument("--runtime", type=Path)
    parser.add_argument("--cc", type=Path)
    parser.add_argument("--node", type=Path, required=True)
    parser.add_argument("--typescript", type=Path)
    parser.add_argument("--node-types", type=Path)
    parser.add_argument("--undici-types", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--compile-store", type=Path,
                        help="optional persistent compiler cache reused across small and fixed runs")
    parser.add_argument("--calls", type=int, default=CALLS)
    parser.add_argument("--inflight", type=int, default=1)
    parser.add_argument("--prepare-canary", action="store_true")
    parser.add_argument("--canary", choices=["instructions", "switches"])
    parser.add_argument("--prepared", type=Path)
    parser.add_argument("--deadline-s", type=float)
    parser.add_argument("--event", choices=["instructions:u", "cpu_core/instructions/u"])
    args = parser.parse_args()
    if args.calls < 1 or args.inflight < 1:
        parser.error("--calls and --inflight must be positive")
    if args.canary:
        if args.calls != 128 or args.inflight != 1 or not args.prepared or not args.event or not args.deadline_s:
            parser.error("--canary requires 128 calls, inflight=1, a prepared cohort, PMU event and deadline")
        return measure_canary(args)
    if not all((args.compiler, args.runtime, args.typescript, args.node_types, args.undici_types)):
        parser.error("building a cohort requires the compiler, runtime and pinned SDK tarballs")
    if args.prepare_canary:
        for field in ("compiler", "runtime", "cc", "node", "typescript", "node_types", "undici_types"):
            path = getattr(args, field)
            if path is not None:
                setattr(args, field, path.resolve())
        return prepare_canary(args)
    return produce(args)


if __name__ == "__main__":
    raise SystemExit(main())
