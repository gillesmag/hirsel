#!/usr/bin/env python3
"""Prepare and run a language perf suite against a shared toolchain."""
import argparse
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import sys

import arena
import awfy_measure
import board_host
from bench_cpus import sibling_cpus
import build
from perf_compile import catalog as compile_catalog, compile_suite, prepare_fixture, cargo, cargo_scope, run
from perf_dev import catalog as dev_catalog, dev_suite
from perf_frames import frame_rows, frame_suite
from perf_language import (
    PINS, catalog as language_catalog, evidence, arena_startup_fixture,
    record_runtime_suite, runtime_suite, size_suite, startup_suite, structures, structures_suite,
)
from perf_producer import Producer, digest, utc
from perf_registry import registry_suite
from perf_sdk import catalog as sdk_catalog, sdk_suite, stage as stage_sdk
import receipt

ROOT = build.ROOT
PEERS = {"awfy": ("awfy", "resid", "goose"), "langarena": ("langarena", "goose"),
         "structures": (), "compile": ("langarena",), "frames": ()}


def catalog():
    from perf_canary_feed import catalog as canary_catalog, specs

    return language_catalog() | {"compile": compile_catalog() | dev_catalog() | sdk_catalog(),
                                 "canary": canary_catalog(specs()), "frames": frame_rows()}


COMPILE_SHARDS = {"main": 1, "registry": 4}


def compile_width(shard):
    if shard not in COMPILE_SHARDS:
        raise ValueError(f"unknown Compile shard: {shard}")
    return COMPILE_SHARDS[shard]


def shard_rows(suite, shard):
    rows = catalog()[suite]
    if suite != "compile":
        return rows
    compile_width(shard)
    return {name: spec for name, spec in rows.items()
            if name.startswith("compile/registry/") == (shard == "registry")}


def registration(hosts, assignments):
    suites = {}
    for suite, config in assignments.items():
        suites[suite] = {"owner": config["owner"],
                         "shards": {shard: {"kind": "perf", "hosts": classes, "rows": shard_rows(suite, shard)}
                                    for shard, classes in config["shards"].items()}}
    return {"hosts": hosts, "suites": suites}


def stage_compile_assets(args, kit, track):
    if args.probe_bundle is None or args.sdk_node_dist is None or args.sdk_tarballs is None:
        raise ValueError("Compile main needs the shared dev/Clang inputs and the pinned SDK Node distribution and archives")
    sdk = stage_sdk(kit, args.sdk_node_dist, args.sdk_tarballs)
    for name in ("clang", "dev-tools", "native-tools", "wait-rss.so"):
        source = build.llvm_path() if name == "clang" else args.probe_bundle / name
        destination = kit / "probes" / name
        if source.is_dir():
            shutil.copytree(source, destination)
        else:
            destination.parent.mkdir(exist_ok=True)
            shutil.copy2(source, destination)
    for name in ("pinned-compiler", "pinned-runtime.a", "packages"):
        path = kit / "compile" / name
        if path.is_symlink():
            source = path.resolve(strict=True)
            path.unlink()
            if source.is_dir():
                shutil.copytree(source, path)
            else:
                shutil.copy2(source, path)
    engine = kit / "compile/lib"
    shutil.copytree(build.llvm_path() / "engine", engine)
    rust = kit / "rust-toolchain"
    shutil.copytree(args.rust_toolchain, rust)
    shutil.copy2(args.cargo, rust / "bin/cargo")
    peer_tools = kit / "peer-tools"
    shutil.copytree(args.peer_tools, peer_tools, symlinks=True)
    for root in (sdk, kit / "probes", kit / "compile/packages", engine, rust, peer_tools):
        track.update({str(path.relative_to(kit)): build.sha256(path) for path in root.rglob("*") if path.is_file()})
    for name in ("pinned-compiler", "pinned-runtime.a"):
        path = kit / "compile" / name
        track[str(path.relative_to(kit))] = build.sha256(path)


def prepare(args):
    registry = args.suite == "compile" and args.shard == "registry"
    build_peers = () if registry else PEERS[args.suite]
    artifacts = receipt.read(args.artifacts)
    shipping = receipt.release_tools(artifacts)
    kit = args.kit
    kit.mkdir()
    env = build.capped_env(args.work, "2G", str(args.jobs))
    checkout = args.sources
    goose = args.goose
    track, identities = {}, {}
    if args.suite == "awfy":
        out = kit / "awfy"
        out.mkdir()
        upstream = checkout["awfy"]
        entries = ("harness", "pools", "pool_index")
        inputs = argparse.Namespace(out=out, artifacts=args.artifacts, upstream=upstream, goose=goose,
            clang=args.peer_tools / "bin/cc", rust=checkout["resid"] / "bench/v2/t1-awfy/rust", env=env, hello=False,
            hirsel_entries=entries, goose_entries=entries)
        build.rust(inputs, matched=True)
        build.goose(inputs, matched=True)
        build.hirsel(inputs, matched=True, clang=build.llvm_path() / "bin/clang", launcher=())
        for name in ("rebench.conf", "benchmarks/JavaScript/json.js"):
            path = kit / "upstream" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(upstream / name, path)
            track[str(path.relative_to(kit))] = build.sha256(path)
        identities = {name: record_runtime_suite(name, out, kit / "upstream", shipping) for name in ("awfy", "pool")}
        track["awfy/rap.json"] = build.sha256(out / "rap.json")
        for directory in ("store", "goose-src", "rust-src", "rust-pool-src"):
            if (out / directory).is_dir():
                shutil.rmtree(out / directory)
        track.update({str(path.relative_to(kit)): build.sha256(path) for path in out.iterdir()
                      if path.is_file() and os.access(path, os.X_OK)})
    elif args.suite == "langarena":
        out = kit / "arena"
        out.mkdir()
        rust = args.work / "arena-rust"
        shutil.copytree(checkout["langarena"] / "rust", rust)
        target = args.work / "rust-target"
        args.vendor(rust)
        run(cargo("build", "--release", "--locked", "--offline", f"-j{args.jobs}", "--target-dir", target, executable=args.cargo),
            cwd=rust, env=cargo_scope(env))
        shutil.copy2(target / "release/benchmarks", out / "rust")
        build.goose_executable(goose, checkout["goose-source"] / "bench/kostya/goose/src/main.goose", out / "goose", env, clang=args.peer_tools / "bin/cc")
        shutil.copyfile(checkout["langarena"] / "run.js", out / "run.js")
        tasks = receipt.read(out / "run.js")
        arena.build_hirsel(out, artifacts, tasks, env, directory_grant=".",
                           clang=build.llvm_path() / "bin/clang", launcher=())
        identities["arena"] = record_runtime_suite("arena", out, None, shipping, config=out / "run.js")
        track.update({str(path.relative_to(kit)): build.sha256(path) for path in out.iterdir()
                      if path.is_file() and (path.name == "run.js" or os.access(path, os.X_OK))})
        shutil.rmtree(out / "store")
        track["arena/Cargo.lock"] = build.sha256(rust / "Cargo.lock")
        shutil.copyfile(rust / "Cargo.lock", out / "Cargo.lock")
    elif args.suite == "structures":
        structures.prepare(kit / "structures", args.artifacts)
        track.update({f"structures/{name}": build.sha256(kit / "structures" / name)
                      for name in structures.ARMS.values()})
    elif args.suite == "frames":
        for name, source in (("toolchain", args.toolchain), ("rust-toolchain", args.rust_toolchain),
                             ("peer-tools", args.peer_tools)):
            destination = kit / name
            shutil.copytree(source, destination)
            track.update({str(path.relative_to(kit)): build.sha256(path)
                          for path in destination.rglob("*") if path.is_file()})
    elif registry:
        if args.toolchain is None:
            raise ValueError("Compile registry needs the shared shipping toolchain")
        toolchain = kit / "toolchain"
        shutil.copytree(args.toolchain, toolchain)
        track.update({str(path.relative_to(kit)): build.sha256(path) for path in toolchain.rglob("*") if path.is_file()})
    else:
        path = kit / "run.js"
        shutil.copyfile(checkout["langarena"] / "run.js", path)
        prepare_fixture(kit / "compile", artifacts, path, args.packages, env, args.vendor)
        track.update({name: build.sha256(kit / name) for name in (
            "run.js", "compile/fixture.json", "compile/inputs.json", "compile/rust/Cargo.lock",
            "compile/clbg.hirsel", "compile/helper.hirsel", "compile/suite.hirsel", "compile/rust/.cargo/config.toml",
        )})
        stage_compile_assets(args, kit, track)
    if args.suite == "awfy":
        shutil.copy2(args.strip, kit / "strip")
        track["strip"] = build.sha256(kit / "strip")
    clang_hash = None if registry else build.sha256(build.llvm_path() / "bin/clang")
    evidence(kit / "kit.json", dict(suite=args.suite, shard=args.shard, files=track,
        peers={name: PINS[name] for name in build_peers}, release=shipping, tools=args.tools,
        identities=identities, source_root=str(ROOT), kit_root=str(kit), clang=clang_hash))


def locked_kit(kit, ticket):
    locked = receipt.read(kit / "kit.json")
    suite = ticket["suite"]
    if locked["suite"] != suite:
        raise ValueError("prepared kit does not match the attempt")
    compile_shard = ticket["shard"] if suite == "compile" else None
    if compile_shard is not None and locked.get("shard") != compile_shard:
        raise ValueError("prepared kit does not match the Compile shard")
    peers = () if compile_shard == "registry" else PEERS[suite]
    if locked["peers"] != {name: PINS[name] for name in peers}:
        raise ValueError("prepared kit has wrong peer pins")
    for name, expected in locked["files"].items():
        if build.sha256(kit / name) != expected:
            raise ValueError(f"prepared {name} differs from its locked input")
    return locked


def hirsel_linker(locked):
    linker = locked.get("clang")
    if linker is None and locked["suite"] == "compile" and locked.get("shard") == "registry":
        linker = locked["files"].get("toolchain/bin/ld.lld") or locked["tools"].get("ld")
    if not linker:
        raise ValueError("prepared kit lacks a Hirsel linker digest")
    return linker


def arm_provenance(kit, locked):
    suite = locked["suite"]
    image_files = locked["files"]
    source = locked["peers"]
    receipts = {"hirsel": locked["commit"], "rust": source.get("resid", source.get("langarena", locked["commit"])),
                "goose": source.get("goose")}

    def identify(arm, image=None):
        pins = {"engine": receipts[arm], "harness": locked["commit"]}
        for fixture in ("awfy", "langarena"):
            if fixture in source:
                pins[fixture] = source[fixture]
        relevant_tools = {"hirsel": ("ld",), "rust": ("ld", "rustc", "cargo"), "goose": ("cmake", "clang", "clang++", "ld")}
        pins |= {"tool_recipe": digest({name: locked["tools"][name]
                                        for name in relevant_tools[arm] if name in locked["tools"]})}
        if arm == "hirsel":
            pins |= {"toolchain": locked["release"]["compiler_sha256"],
                     "runtime": locked["release"]["runtime_archive_sha256"], "linker": hirsel_linker(locked)}
        if arm == "rust":
            lockfile = {"langarena": "arena/Cargo.lock", "compile": "compile/rust/Cargo.lock"}.get(suite)
            if lockfile:
                pins["crate_graph"] = image_files[lockfile]
        if image is not None:
            name = str(image.relative_to(kit))
            pins["image"] = image_files[name]
        return pins

    return identify


def check_affinity(request, raw):
    cpu = request["measurement_cpu"]
    assigned, reserved = set(request["affinity"]), set(request["reserved_cpus"])
    if cpu not in assigned or os.sched_getaffinity(0) != assigned:
        raise ValueError("worker affinity differs from its measurement lease")
    ticket = request["ticket"]
    width = compile_width(ticket["shard"]) if ticket["suite"] == "compile" else 1
    if len(assigned) != width:
        raise ValueError(f"{ticket['suite']}/{ticket['shard']} requires {width} measurement CPUs")
    if ticket["suite"] == "compile" and ticket["shard"] == "registry":
        host_id = ticket.get("host_id")
        reservation = request["reservation"]
        if (not host_id or request["host"]["id"] != host_id or reservation.get("hostname") != host_id
                or reservation.get("slice") != "hirsel_perf.slice" or reservation.get("physical") is not True):
            raise ValueError("Compile registry requires the four-core Kiln reservation")
    siblings = sibling_cpus(assigned)
    if not assigned | set(siblings) <= reserved:
        raise ValueError("worker measures a CPU or SMT sibling outside its reservation")
    facts = board_host.facts(assigned)
    facts["calibration"] = request["calibration"]
    facts["reserved_cpus"] = sorted(reserved)
    evidence(raw / "host.json", facts)
    return cpu


def acquire(args, producer, cpu, locked, dispatched):
    suite = producer.ticket["suite"]
    kit = args.kit
    raw = args.out / "raw"
    provenance = arm_provenance(kit, locked)
    if suite == "awfy":
        try:
            require_dispatched_size(kit, dispatched, locked)
            size_suite(producer, kit / "awfy", kit / "upstream", provenance, raw, kit / "strip")
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            producer.failed.append(f"awfy/size/original-14: {error}")
        for key in ("awfy", "pool"):
            runtime_suite(producer, key, kit / "awfy", kit / "upstream", locked["identities"][key], provenance, raw)
            startup_suite(producer, key, kit / "awfy", kit / "upstream", provenance, raw)
    elif suite == "langarena":
        out = kit / "arena"
        config = out / "run.js"
        runtime_suite(producer, "arena", out, None, locked["identities"]["arena"], provenance, raw, config=config)
        try:
            startup_suite(producer, "arena", out, None, provenance, raw, config=arena_startup_fixture(out, config))
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            producer.failed.append(f"LangArena startup: {error}")
    elif suite == "structures":
        structures_suite(producer, kit / "structures", raw, provenance, cpu, args.perf)
    elif suite == "frames":
        return frame_suite(producer, raw, kit, locked, ROOT)
    else:
        shard = producer.ticket["shard"]
        if len(os.sched_getaffinity(0)) != compile_width(shard):
            raise ValueError(f"wrong measurement CPU count for Compile shard {shard}")
        if shard == "registry":
            registry_suite(producer, raw, provenance, kit / "toolchain")
            return
        clang = kit / "probes/clang/bin/clang"
        if build.sha256(clang) != locked["clang"]:
            raise ValueError("release Clang differs from the build lock")
        actions = (
            ("langarena", lambda: measure_compile(producer, kit, raw, provenance, locked, clang)),
            ("sdk", lambda: sdk_suite(producer, kit, raw, provenance, clang)),
            ("dev", lambda: dev_suite(producer, raw, provenance, kit / "probes", cpu, args.pmu)),
        )
        for name, action in actions:
            try:
                action()
            except (OSError, RuntimeError, ValueError, KeyError, subprocess.SubprocessError) as error:
                (raw / f"{name}-refusal.txt").write_text(str(error) + "\n")
                producer.failed.append(f"{name}: {error}")


def measure_compile(producer, kit, raw, provenance, locked, clang):
    work = kit / "compile"
    # Cargo's deps-built target and Hirsel's cold application store belong to
    # one acquisition. A new attempt primes its own application directory.
    with (work / ".measured").open("x") as marker:
        marker.write(producer.ticket["attempt_id"] + "\n")
    manifest = work / "inputs.json"
    inputs = receipt.read(manifest)
    mappings = ((Path(locked["kit_root"]), kit), (Path(locked["source_root"]), ROOT))
    for package in inputs["packages"]:
        for source in package["sources"]:
            original = Path(source["file"])
            for old, new in mappings:
                if original.is_relative_to(old):
                    source["file"] = str(new / original.relative_to(old))
                    break
    receipt.write(manifest, inputs)
    rust_bin = kit / "rust-toolchain/bin"
    tool_env = {"RUSTC": str(rust_bin / "rustc"),
                "RUSTFLAGS": "-C linker=cc",
                "PATH": f"{kit / 'peer-tools/bin'}:{os.environ['PATH']}"}
    compile_suite(producer, work, work / "fixture.json", raw, provenance, clang=clang,
                  libraries=work / "lib", cargo_bin=rust_bin / "cargo", tool_env=tool_env)


def kit_path(value):
    path = PurePosixPath(value)
    if path.is_absolute() or not path.parts or ".." in path.parts or path.as_posix() != value:
        raise ValueError(f"invalid staged path {value!r}")
    return Path(path)


def prepared_kit(request):
    # The claim carries the selected SHA and the dispatch snapshot carries each
    # file identity. A same-name file supplied outside that snapshot is foreign.
    manifests, files = set(), {}
    for target in request["artifacts"].values():
        paths = [kit_path(name) for name in target["paths"]]
        for name, digest in target["files"].items():
            path = kit_path(name)
            identity = (digest, target["checkout"])
            if files.setdefault(path, identity) != identity:
                raise ValueError(f"conflicting dispatch identities for {path}")
            if path.name == "kit.json" and any(path.is_relative_to(root) for root in paths):
                manifests.add(path)
    if len(manifests) != 1:
        raise ValueError("request must identify one prepared language kit")
    manifest = manifests.pop()
    digest, checkout = files[manifest]
    if build.sha256(manifest) != digest:
        raise ValueError("language kit manifest differs from the scheduler snapshot")
    kit = manifest.parent
    return kit.resolve(), {str(path.relative_to(kit)): item for path, item in files.items()
                           if path.is_relative_to(kit)}, checkout


def require_dispatched_size(kit, dispatched, locked):
    for side in awfy_measure.SIDES:
        name = f"awfy/{side}-harness"
        identity = (build.sha256(kit / name), locked["checkout"])
        if dispatched.get(name) != identity or locked["files"][name] != identity[0]:
            raise ValueError(f"{side} Size image must come from the selected scheduler build")


def measure(request):
    ticket = request["ticket"]
    host = request["host"]
    suite = ticket["suite"]
    out = Path(request["evidence_output"]).resolve()
    raw = out / "raw"
    raw.mkdir(parents=True, exist_ok=True)
    # Receiver evidence paths are relative to the controller artifact root.
    evidence_ref = kit_path(request["evidence_dir"]).as_posix()
    producer = Producer(ticket, {}, out / "events", host, evidence_ref, emit=os.environ["HIRSEL_PERF_EMIT"])
    reason = regression = None
    try:
        producer.catalog = shard_rows(suite, ticket["shard"])
        if request["sha"] != ticket["commit"]:
            raise ValueError("scheduler selection differs from the claim")
        kit, dispatched, checkout = prepared_kit(request)
        locked = locked_kit(kit, ticket) | {"commit": ticket["commit"], "checkout": checkout}
        evidence(raw / "kit.json", locked)
        cpu = check_affinity(request, raw)
        os.environ.update(HIRSEL_MEMORY_LIMIT="2G", HIRSEL_JOBS="1", LC_ALL="C")
        regression = acquire(argparse.Namespace(kit=kit, out=out, perf="perf", pmu="instructions:u"),
                             producer, cpu, locked, dispatched)
    except (OSError, RuntimeError, ValueError, KeyError, subprocess.SubprocessError) as error:
        reason = str(error)
        (raw / "failure.txt").write_text(reason + "\n")
    producer.finish(utc(), reason=reason or regression)
    if regression:
        return 66
    return int(bool(reason or producer.failed))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    catalog_command = commands.add_parser("catalog")
    catalog_command.add_argument("--hosts", type=lambda path: receipt.read(Path(path)))
    catalog_command.add_argument("--assignments", type=lambda path: receipt.read(Path(path)))
    job = commands.add_parser("measure")
    job.add_argument("request", type=lambda path: receipt.read(Path(path)))
    args = parser.parse_args()
    if args.command == "catalog":
        if bool(args.hosts) != bool(args.assignments):
            parser.error("catalog registration requires both hosts and assignments")
        document = registration(args.hosts, args.assignments) if args.hosts else catalog()
        print(json.dumps(document, sort_keys=True))
    else:
        return measure(args.request)


if __name__ == "__main__":
    sys.exit(main())
