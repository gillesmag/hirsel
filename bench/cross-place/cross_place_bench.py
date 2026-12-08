"""Measure serial calls between two packed Places through ordinary Wire."""

import argparse
from contextlib import ExitStack, nullcontext
from hashlib import file_digest
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

HERE = Path(__file__).absolute().parent
ROOT = HERE.parents[1]
sys.path[:0] = [str(ROOT / path) for path in ("tools", "core/tools", "tools/tests", ".")]

from perf_board import nightly, wire
from perf_producer import digest
from scratch_xdg import scratch_xdg

ROWS = nightly.CROSS_PLACE_ROWS
BACKINGS = nightly.CROSS_PLACE_BACKINGS
WARMUP = 16
SAMPLES = 128
N_PLACE = 1048576
BUILD_LIMIT = 2147483648
NETWORK = "Net=Listen 127.0.0.0/8 0-65535;Connect 127.0.0.0/8 1024-65535"
JOURNAL = ('store.StreamPlan(sid: HostStreamId(hi: 5443, lo: 1), prefix: "journals", '
           'batching: Batching(max_wait_ms: Some(0), max_batch_bytes: Some(16781392)), '
           'stream: StreamSettings(max_slots: Some(4), max_pins: Some(4), hold_ms: Some(20000), '
           'idle_poll_ms: Some(250), index_every: Some(10000), pin_ttl_s: Some(0), '
           'slot_bytes: Some(131072), max_parked: Some(64)), '
           'pool: StreamPool(lanes: Some(2), reserve: Some(1)))')
METHOD = {
    "version": 1, "warmup": WARMUP, "samples": SAMPLES, "placement": "two Places in one PackHost",
    "transport": "serial warm Wire over loopback TCP", "bucket": "stream journal over loopback S3 fixture",
    "bucket_plan": JOURNAL, "disk": "Directory", "place_backend": "cranelift",
    "value": "seeded u64 cell", "probe_poll_ms": 10,
    "durability": "durable caller step, recovered callee write, durable caller fold",
}


def hash_file(path):
    with path.open("rb") as source:
        return file_digest(source, "sha256").hexdigest()


def write_json(path, value):
    path.write_bytes(wire.canonical(value) + b"\n")


def prepare(toolchain, kit):
    """Build the release probe and both recipes with the staged release toolchain."""
    kit.mkdir()
    prefix = kit / "toolchain"
    shutil.copytree(toolchain, prefix, symlinks=True)
    hirsel = prefix / "hirsel"
    meta = kit / "recipes.json"
    code = kit / "code"
    with tempfile.TemporaryDirectory(prefix="cross-place-build-") as scratch:
        work = Path(scratch)
        source = work / "source"
        source.mkdir()
        for name in ("hirsel.hcfg", "place.hirsel", "probe.hirsel", "workload.hirsel"):
            shutil.copyfile(HERE / name, source / name)
        env = os.environ | {"HIRSEL_JOBS": "2", "HIRSEL_MEMORY_LIMIT": "2G", "HIRSEL_NO_RESIDENT": "1",
                            "XDG_CONFIG_HOME": str(work / "config")}
        if "HIRSEL_CACHE_DIR" not in env:
            env |= scratch_xdg(work / "cache", work / "state")
        common = [hirsel, "build", source, "--release",
                  "--set", f"build.root_limit={BUILD_LIMIT}", "--grant", NETWORK,
                  "--grant", "Clock", "--grant", "Random", "--grant", "Tasks"]
        recipes = {}
        for backend in BACKINGS:
            extra = ["--dir", "live"] if backend == "disk" else []
            command = [*common, "--backend", METHOD["place_backend"], "--entry", f"local/cross_place@1/place/{backend}",
                       "--emit", "recipe", "--code-store", code, "--set", f"place.n_place={N_PLACE}",
                       "--grant", "Telemetry", "--grant", "Process", "--grant", "Stderr", *extra]
            recipes[backend] = subprocess.check_output(command, cwd=work, env=env, text=True).strip()
            wire.digest(recipes[backend], f"{backend} recipe")
        subprocess.run([*common, "--backend", "llvm", "--entry", "local/cross_place@1/probe/main", "--grant", "Stdout",
                        "-o", kit / "probe"], cwd=work, env=env, check=True)
    write_json(meta, recipes)
    files = {path.relative_to(kit).as_posix(): hash_file(path)
             for path in (hirsel, kit / "probe", meta)}
    write_json(kit / "kit.json", {"suite": "cross-place", "peers": {}, "files": files,
                                 "identities": METHOD})


def inputs(kit, locked):
    """Validate the locked images and method before the nightly lease starts."""
    wire.object_fields(locked, {"suite", "peers", "files", "identities"})
    wire.require(locked["suite"] == "cross-place" and locked["peers"] == {}
                 and locked["identities"] == METHOD, "foreign cross-Place method")
    for image in ("toolchain/hirsel", "probe"):
        wire.require(os.access(kit / image, os.X_OK) and image in locked["files"], f"missing {image}")
    recipes = wire.decode((kit / "recipes.json").read_bytes())
    wire.object_fields(recipes, set(BACKINGS))
    wire.require("recipes.json" in locked["files"], "recipes are not locked")
    for backing, recipe in recipes.items():
        wire.digest(recipe, f"{backing} recipe")
    return {row: (digest((row, METHOD)), None) for row in ROWS}


def publish_places(hirsel, state, work, env, recipe, code, fleet):
    from operator_fixture import deploy_fixture, pin_host, submit_fixture
    from tools.tests.fleet_deploy_delivery import address, place_host, register_catalog_group, until

    pin = work / "context.hcfg"
    pin_host(state, pin)
    ports = {}
    for number, name in enumerate(("caller", "callee"), 1):
        addr = address()
        ports[name] = int(addr.rsplit(":", 1)[1])
        bindings = deploy_fixture(work / name, name, addr)
        submit_fixture([str(hirsel), "deploy", "--recipe", recipe, "--code-store", str(code),
                        "--context", str(pin), *bindings, "--wait", "--json"], env=env, placed=fleet is None,
                       timeout=300)
        if fleet is not None:
            register_catalog_group(hirsel, fleet[0], work / f"catalog-{name}", name, recipe, code, env)
            place_host(*fleet, name, number)

    def serving(name):
        got = subprocess.check_output([hirsel, "status", "--group", name, "--context", pin, "--json"],
                                      env=env, timeout=15)
        status = json.loads(got)["result"]
        return status["store_id"] if status["health"] == "Serving" else None

    stores = {name: until(f"{name} did not reach Serving", lambda: serving(name)) for name in ports}
    wire.require(stores["caller"] != stores["callee"], "the caller and callee share a Store")
    return ports, stores


def start_fleet(stack, hirsel, work, state, env, settings):
    from tools.tests.fleet_deploy_delivery import (
        SeatHandler, address, assignment_key, controlling_host, enroll_host, link_identity, process,
        redeem_host, seal_writer,
    )
    from store_object_server import ObjectServer

    fixture = work / "objects.json"
    fixture.write_text("{}")
    control = work / "controlling"
    control.mkdir(mode=0o700)
    identity = control / "identity"
    link_identity(identity, "controller")
    assignment_key(identity)
    link_identity(state / "fleet", "host")
    seal_writer(hirsel, control, env)

    bucket = stack.enter_context(ObjectServer(fixture))
    class LoopbackSeat(SeatHandler):
        disable_nagle_algorithm = True

    bucket.RequestHandlerClass = LoopbackSeat
    bucket.uploads = {}
    bucket.conditions, bucket.controller_reads, bucket.writer_responses = [], [], []
    control_env = env | {
        "HIRSEL_FLEET_BUCKET_ENDPOINT": f"http://127.0.0.1:{bucket.server_port}",
        "HIRSEL_FLEET_BUCKET_REGION": "us-east-1",
        "HIRSEL_FLEET_BUCKET_NAME": "drill",
        "HIRSEL_FLEET_BUCKET_PREFIX": "fleet/",
    }
    catalog = stack.enter_context(controlling_host(hirsel, control, env))
    stack.enter_context(process([hirsel, "fleet", "control", "--state", control,
                                 "--listen", address(), "--founder"], control_env, control / "fleet.sock"))
    host_addr = address()
    receipt = redeem_host(hirsel, state, control, host_addr, env, settings=tuple(settings))
    settings.extend((
        "--set", f"host.fleet.listen={host_addr}", "--set", f"host.journal={JOURNAL}",
        "--set", "host.journal.op_ms=5000", "--set", "host.journal.lanes=1,1048576",
        "--set", "host.journal.janitor_share=2147483648", "--set", "host.bucket.cred=sealed:fleet_bucket",
    ))
    return bucket, (control, catalog), lambda: enroll_host(state, receipt)


def pack_pid(host):
    from tools.tests.fleet_deploy_delivery import descendants, serving

    packs = [pid for pid, argv in descendants(host.pid) if Path(argv[0]).name == "pack_host"]
    wire.require(len(packs) == 1 and not serving(host), "expected both Places in one packed executor")
    return packs[0]


def session(kit, output, backing, warmup, samples, env, disk_root, place_cpu, activity):
    from tools.tests.fleet_deploy_delivery import process

    if backing == "disk":
        filesystem = subprocess.check_output(["stat", "-f", "-c", "%T", disk_root], text=True).strip()
        wire.require(filesystem not in ("tmpfs", "ramfs"), "Disk requires a disk-backed scratch directory")
    output.mkdir()
    with tempfile.TemporaryDirectory(prefix="hirsel-xp-", dir=disk_root) as scratch, ExitStack() as stack:
        work = Path(scratch)
        state = work / "host"
        state.mkdir(mode=0o700)
        env = env | {"XDG_CONFIG_HOME": str(work / "config"), "HIRSEL_NO_RESIDENT": "1"}
        hirsel = kit / "toolchain/hirsel"
        code = kit / "code"
        recipes = wire.decode((kit / "recipes.json").read_bytes())
        settings = ["--set", "host.max_places=4", "--set", "host.idle_ms=120000"]
        if backing == "bucket":
            bucket, fleet, enroll = start_fleet(stack, hirsel, work, state, env, settings)
        else:
            bucket, fleet = None, None
        command = [hirsel, "dev", "launcher", "--control", state / "launcher.sock", "--state", state,
                   "--operator-listen", state / "operator.sock", *settings]
        log = stack.enter_context((output / "launcher.log").open("wb"))
        if place_cpu is not None:
            command = ["taskset", "-c", str(place_cpu), *command]
        host = stack.enter_context(process(command, env, state / "operator.sock", stderr=log))
        if fleet is not None:
            enroll()
        ports, stores = publish_places(hirsel, state, work, env, recipes[backing], code, fleet)
        packed = pack_pid(host)
        prior_batches = set() if bucket is None else set(bucket.objects.copy())
        with (output / "stdout").open("wb") as out, (output / "stderr").open("wb") as err:
            with activity(backing) if activity else nullcontext():
                subprocess.run([kit / "probe", str(ports["caller"]), str(ports["callee"]),
                                str(warmup), str(samples)], cwd=work, env=env,
                               stdout=out, stderr=err, timeout=90, check=True)
        wire.require(pack_pid(host) == packed, "the packed executor restarted during measurement")
        batches = set() if bucket is None else {key for key in bucket.objects.copy() if "/b-" in key} - prior_batches
        wire.require(bucket is None or len(batches) >= 3 * (1 + warmup + samples),
                     "the Bucket run lacks a streamed journal batch for each serial durability fence")
        metrics = parse((output / "stdout").read_text(), samples, warmup)
        write_json(output / "receipt.json", {"backing": backing, "stores": stores, "pack_pid": packed,
                                            "place_cpu": place_cpu, "warmup": warmup, "samples": samples,
                                            "journal_batches": len(batches), "metrics": metrics})
        return metrics


def percentiles(values):
    ordered = sorted(values)
    return {f"p{p}_ns": ordered[math.ceil(len(ordered) * p / 100) - 1] for p in (50, 99)}


def parse(stdout, samples, warmup):
    """Refuse a partial, misordered, retried or non-durable turn trace."""
    wire.require(type(samples) is int and samples > 0 and type(warmup) is int and warmup > 0,
                 "warmup and sample counts must be positive")
    lines = [line.split() for line in stdout.splitlines()]
    wire.require(len(lines) == 2 * samples + 1 and lines[-1] == ["done", str(samples + warmup)],
                 "missing completion or wrong sample count")
    reads, writes = [], []
    for expected, line in zip(["read"] * samples + ["write"] * samples, lines[:-1]):
        width = 4 if expected == "read" else 9
        wire.require(len(line) == width and line[0] == expected, f"invalid {expected} sample")
        wire.require(all(field.isascii() and field.isdecimal() for field in line[1:]), "invalid probe counter")
        (reads if expected == "read" else writes).append(tuple(map(int, line[1:])))
    wire.require(len({version for _, _, version in reads}) == 1
                 and all(0 < start < end for start, end, _ in reads), "read committed or has invalid clocks")

    previous = None
    for index, (start, sent, returned, end, before, folded, callee, value) in enumerate(writes, warmup + 2):
        wire.require(0 < start < sent < returned < end, "write boundaries are out of order")
        wire.require(folded == before + 2 and value == index, "missing caller start, fold or callee write")
        wire.require(previous is None or callee == previous + 1, "callee write did not advance one version")
        previous = callee

    read = percentiles(end - start for start, end, _ in reads)
    write = percentiles(end - start for start, _, _, end, *_ in writes)
    for name, durations in (
        ("caller_started", [sent - start for start, sent, *_ in writes]),
        ("callee_wire", [returned - sent for _, sent, returned, *_ in writes]),
        ("caller_fold", [end - returned for _, _, returned, end, *_ in writes]),
    ):
        write[f"{name}_p50_ns"] = percentiles(durations)["p50_ns"]
    # Reuse the measured warm read as the transport control for the same payload.
    # The residual includes callee mutation work, so it estimates the durable path.
    write["transport_p50_ns"] = read["p50_ns"]
    write["durable_path_p50_ns"] = write["p50_ns"] - read["p50_ns"]
    wire.require(write["durable_path_p50_ns"] > 0, "write and transport control could not be separated")
    return dict(zip(ROWS, (read, write)))


def observe(kit, output, env, *, disk_root=Path("/var/tmp"), warmup=WARMUP, samples=SAMPLES,
            place_cpu=None, activity=None):
    output.mkdir(parents=True)
    rows = {row: {"outcome": "ok", "metrics": {}} for row in ROWS}
    try:
        for backing in BACKINGS:
            results = session(kit, output / backing, backing, warmup, samples, env, disk_root, place_cpu, activity)
            for row, metrics in results.items():
                rows[row]["metrics"].update({f"{backing}_{name}": val for name, val in metrics.items()})
    except (AssertionError, OSError, ValueError, subprocess.SubprocessError) as error:
        outcome = "timeout" if isinstance(error, subprocess.TimeoutExpired) else "invalid-oracle"
        reason = " ".join(str(error).split()) or type(error).__name__
        return {row: {"outcome": outcome, "reason": f"{backing} run failed. {reason}"} for row in ROWS}
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    build = sub.add_parser("prepare")
    build.add_argument("toolchain", type=Path)
    build.add_argument("kit", type=Path)
    smoke = sub.add_parser("smoke")
    smoke.add_argument("kit", type=Path)
    smoke.add_argument("output", type=Path)
    smoke.add_argument("--disk-root", type=Path, default=Path("/var/tmp"))
    args = parser.parse_args()
    if args.action == "prepare":
        prepare(args.toolchain.resolve(), args.kit.resolve())
        return 0
    results = observe(args.kit.resolve(), args.output.resolve(), os.environ.copy(),
                      disk_root=args.disk_root, warmup=2, samples=3)
    print(json.dumps(results, indent=2))
    return 0 if all(row["outcome"] == "ok" for row in results.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
