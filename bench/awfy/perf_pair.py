"""Measure one AB/BA or A/A window from locked release kits on the i9."""

import argparse
from hashlib import sha256
import os
from pathlib import Path
import shutil
import socket
import sys
from types import SimpleNamespace

import arena
import awfy_measure
import build
from bench_cpus import sibling_cpus
from perf_language import (PINS, cases_for, evidence, record_runtime_suite, runtime_id, runtime_metrics,
                           source_check)
import receipt

sys.path.insert(0, str(build.ROOT / "tools"))
from perf_board import wire
from perf_board.nightly import METRICS, PAIR_SCHEMA, i9_host
from perf_board_guest import calibrate
from perf_producer import digest


def prepare(suite, artifacts, fixture, clang, kit):
    """Prepare only the Hirsel arm with already staged release build inputs."""
    source_check(fixture, PINS[suite])
    release = receipt.read(artifacts)
    tools = receipt.release_tools(release)
    kit.mkdir()
    env = build.capped_env(kit)
    if suite == "awfy":
        out = kit / "awfy"
        out.mkdir()
        upstream = kit / "upstream"
        for name in ("rebench.conf", "benchmarks/JavaScript/json.js"):
            target = upstream / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(fixture / name, target)
        args = SimpleNamespace(artifacts=artifacts, out=out, upstream=upstream, env=env,
                               hirsel_entries=("harness", "pools", "pool_index"))
        build.hirsel(args, matched=True, clang=clang)
        identities = {name: record_runtime_suite(name, out, upstream, tools) for name in ("awfy", "pool")}
    else:
        out = kit / "arena"
        out.mkdir()
        config = out / "run.js"
        shutil.copyfile(fixture / "run.js", config)
        arena.build_hirsel(out, release, receipt.read(config), env, directory_grant=".", clang=clang)
        identities = {"arena": record_runtime_suite("arena", out, None, tools, config=config)}
    shutil.rmtree(out / "store")
    files = {path.relative_to(kit).as_posix(): build.sha256(path) for path in kit.rglob("*") if path.is_file()}
    evidence(kit / "kit.json", {"suite": suite, "peers": {suite: PINS[suite]}, "release": tools,
                               "files": files, "identities": identities})


def inputs(root, arm):
    wire.object_fields(arm, {"commit", "kits"})
    wire.digest(arm["commit"], "kit source", (40,))
    wire.object_fields(arm["kits"], {"awfy", "langarena"})
    plans, manifests = {}, {}
    for name in ("awfy", "langarena"):
        asset = arm["kits"][name]
        wire.object_fields(asset, {"path", "tree", "manifest", "action", "producer", "source_commit"})
        wire.require(asset["source_commit"] == arm["commit"], "kit was produced for a different source commit")
        wire.digest(asset["action"], "kit action")
        wire.text(asset["producer"], "original kit execution")
        wire.digest(asset["tree"], "original action tree")
        relative = Path(asset["path"])
        kit = (root / relative).resolve()
        wire.require(not relative.is_absolute() and kit.is_relative_to(root), "kit escaped staged inputs")
        wire.require(build.sha256(kit / "kit.json") == wire.digest(asset["manifest"], "kit manifest"),
                     "kit manifest differs from dispatched action output")
        locked = receipt.read(kit / "kit.json")
        wire.require(locked["suite"] == name and locked["peers"][name] == PINS[name], "foreign workload fixture")
        for path, digest_value in locked["files"].items():
            file = (kit / path).resolve()
            wire.require(file.is_relative_to(kit) and build.sha256(file) == digest_value,
                         f"prepared {path} differs from its locked input")
        release = locked["release"]
        manifests[name] = {key: asset[key] for key in ("tree", "manifest", "action", "producer", "source_commit")}
        for suite, identities in locked["identities"].items():
            directory = kit / ("arena" if suite == "arena" else "awfy")
            config = directory / "run.js" if suite == "arena" else None
            upstream = kit / "upstream" if suite != "arena" else None
            workloads = cases_for(suite, directory, upstream, config)
            expected = awfy_measure.EXPECTED[awfy_measure.SUITES[suite]]
            wire.require(len(workloads) == len(identities) and set(identities) == {case for case, _ in workloads}
                         == set(expected),
                         f"{suite}: staged workload inventory differs from the oracle")
            for case, commands in workloads:
                command, marker = commands["hirsel"]
                identity = identities[case]
                record = identity["build_record"]
                wire.require(identity["mode"] == "release" and "--release" in record["flags"]
                             and record["accepted"] is True and record["linked"] is True
                             and all(identity[key] == release[key] for key in ("compiler_sha256", "runtime_archive_sha256")),
                             f"{suite}/{case}: missing matching release build")
                wire.require((identity["argv"], identity["marker"], identity["image_sha256"]) ==
                             ([f"./{command[0].name}", *map(str, command[1:])], marker.decode(),
                              build.sha256(command[0])) and os.access(command[0], os.X_OK),
                             f"{suite}/{case}: executable or oracle differs from the release kit")
                method = tuple(identity[key] for key in ("argv", "marker", "fixture_sha256", "mode", "flags"))
                plans[runtime_id(suite, case)] = (digest((1, method)), identity | {
                    "cwd": str(directory), "line_marker": True})
    inventory = ("awfy/", "pool/", "arena/")
    wire.require(all(any(name.startswith(prefix) for name in plans) for prefix in inventory),
                 "nightly kit omitted an expected workload family")
    return digest(manifests), plans


def acquire(plan, destination, *, preflight=False, started_at=None, expected_plan=None):
    raw_plan = plan.read_bytes()
    plan_hash = sha256(raw_plan).hexdigest()
    if expected_plan is not None:
        wire.require(plan_hash == expected_plan, "pair plan changed after preflight")
    request = wire.decode(raw_plan)
    wire.object_fields(request, {"lease", "order", "reservation", "arms"})
    wire.uuid(request["lease"], "pair lease")
    wire.require(request["order"] in (["base", "head"], ["head", "base"]), "unsupported arm order")
    host = i9_host()
    reservation = request["reservation"]
    wire.require(reservation.get("cpus") == {"measure": [4]} and reservation.get("hostname") == host
                 and reservation.get("slice") == "hirsel_perf.slice" and reservation.get("physical") is True,
                 "timed pair requires the configured i9 host's physical CPU 4 reservation")
    wire.object_fields(request["arms"], {"base", "head"})
    staged = {name: inputs(plan.resolve().parent, arm) for name, arm in request["arms"].items()}
    wire.require(staged["base"][1].keys() == staged["head"][1].keys(), "arms have different workload inventories")
    base, head = (request["arms"][name]["commit"] for name in ("base", "head"))
    if base == head:
        wire.require(staged["base"][0] == staged["head"][0], "A/A uses different release kit outputs")
    if preflight:
        return {"base": base, "head": head, "workloads": len(staged["base"][1]),
                "kits": {name: staged[name][0] for name in staged}, "reservation": digest(reservation)}
    wire.utc(started_at)
    wire.require(socket.gethostname() == host, "physical pairs require the configured i9 host")
    wire.require(float(Path("/proc/loadavg").read_text().split()[0]) < 1, "i9 load1 is at least 1")
    facts = calibrate(reservation)
    cpu = facts["cpus"]["measure"][0]
    os.sched_setaffinity(0, {cpu})
    siblings = sibling_cpus((cpu,))
    destination.mkdir()
    raw = destination / "raw"
    raw.mkdir()
    evidence(destination / "plan.json", request)
    env = build.capped_env(raw) | {"LC_ALL": "C"}
    boot = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
    method = {name: facts[name] for name in ("cpu", "kernel", "governors", "visible_smt_siblings", "reserved_cpus")}
    method["host"] = host
    method["microcode"] = Path(f"/sys/devices/system/cpu/cpu{cpu}/microcode/version").read_text().strip()
    evidence(destination / "host.json", facts | {"boot": boot, "method": method})
    arms = {}
    for name in request["order"]:
        kit_id, cases = staged[name]
        output = raw / name
        output.mkdir()
        samples = {}
        for index, (case, (contract, identity)) in enumerate(cases.items()):
            fields = {"contract": contract}
            location = output / f"{index:03d}"
            run = receipt.observe(identity, location, env, siblings, cycles=True, label=case)
            evidence(location / "qualification.json", {"row": case, "identity": identity, "sample": run})
            try:
                values = runtime_metrics(run)
                fields.update(outcome="ok", metrics={metric: values[metric] for metric in METRICS})
            except ValueError as error:
                outcome = ("counter-unavailable" if run["status"] in ("inactive-counter", "missing-counter")
                           else "timeout" if run["status"] == "timeout" else "invalid-oracle")
                fields.update(outcome=outcome, reason=" ".join(str(error).split()))
            samples[case] = fields
        arms[name] = {"kit_sha256": kit_id, "release_platform": "//tools/buck2:release", "samples": samples}
    result = {"schema": PAIR_SCHEMA, "lease": request["lease"], "base": base, "head": head,
              "mode": "aa" if base == head else "ab", "host": host, "boot": boot,
              "environment": digest(method), "started_at": started_at, "order": request["order"],
              "arms": arms}
    evidence(destination / "acquisition.json", result)
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    kit = commands.add_parser("prepare")
    kit.add_argument("suite", choices=("awfy", "langarena"))
    for name in ("artifacts", "fixture", "clang", "kit"):
        kit.add_argument(name, type=lambda value: Path(value).resolve())
    pair = commands.add_parser("pair")
    pair.add_argument("plan", type=Path)
    pair.add_argument("destination", type=Path)
    pair.add_argument("--preflight", action="store_true")
    pair.add_argument("--lease-start")
    pair.add_argument("--plan-sha256")
    args = parser.parse_args()
    if args.command == "prepare":
        prepare(args.suite, args.artifacts, args.fixture, args.clang, args.kit)
    else:
        result = acquire(args.plan, args.destination, preflight=args.preflight, started_at=args.lease_start,
                         expected_plan=args.plan_sha256)
        if args.preflight:
            print(wire.canonical(result).decode())
