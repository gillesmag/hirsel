#!/usr/bin/env python3
"""Prepare and run an unwired language perf suite against a shared toolchain."""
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
from perf_compile import catalog as compile_catalog, compile_suite, fetch, prepare_fixture, cargo, cargo_scope, run
from perf_dev import catalog as dev_catalog, dev_suite
from perf_language import (
    PINS, catalog as language_catalog, evidence, arena_startup_fixture,
    record_runtime_suite, runtime_suite, size_suite, startup_suite, structures, structures_suite,
)
from perf_producer import Producer, digest, utc
from perf_registry import registry_closure, registry_suite
from perf_sdk import catalog as sdk_catalog, sdk_suite, stage as stage_sdk
import receipt

ROOT = build.ROOT
PEERS = {"awfy": ("awfy", "resid", "goose"), "langarena": ("langarena", "goose"),
         "structures": (), "compile": ("langarena",)}
TOOLS = {"awfy": ("cmake", "clang", "clang++", "ld", "rustc", "strip"),
         "langarena": ("cmake", "clang", "clang++", "ld", "rustc", "cargo"),
         "structures": ("rustc", "ld"), "compile": ("rustc", "cargo", "ld")}


def catalog():
    from perf_canary_feed import catalog as canary_catalog, specs

    return language_catalog() | {"compile": compile_catalog() | dev_catalog() | sdk_catalog(),
                                 "canary": canary_catalog(specs())}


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


def git(root, *argv):
    return subprocess.check_output(["git", "-C", root, *argv], text=True).strip()


def source_check(root, pin):
    if git(root, "rev-parse", "HEAD") != pin or git(root, "status", "--porcelain", "--untracked-files=no"):
        raise ValueError(f"{root}: expected clean source at {pin}")


def resolve_tool(name):
    if name in ("rustc", "cargo"):
        return Path(subprocess.check_output(["rustup", "which", "--toolchain", "1.99.0", name], text=True).strip())
    path = shutil.which(name)
    if path is None:
        raise ValueError(f"missing tool {name}")
    return Path(path)


def tool_hashes(required, lock):
    selected = {}
    for name in required:
        path = resolve_tool(name)
        digest = build.sha256(path)
        if digest != lock[name]:
            raise ValueError(f"{name}: tool binary differs from approved lock")
        selected[name] = digest
        if name in ("cargo", "rustc"):
            version = subprocess.check_output([name, "--version"], text=True).split()
            if version[1] != "1.99.0":
                raise ValueError(f"{name}: effective toolchain must be 1.99.0")
    return selected


def compile_sources(shard):
    if shard == "registry":
        roots = ["core/programs/hirsel.hcfg", *(f"core/programs/{name}" for name in registry_closure(ROOT))]
    else:
        roots = ["core/langarena"]
    names = git(ROOT, "ls-files", "--", *roots).splitlines()
    return {name: build.sha256(ROOT / name) for name in names}


def stage_compile_assets(args, kit, track):
    if args.probe_bundle is None or args.sdk_node_dist is None or args.sdk_tarballs is None:
        raise ValueError("Compile main needs the shared dev/Clang inputs and the pinned SDK Node distribution and archives")
    sdk = stage_sdk(kit, args.sdk_node_dist, args.sdk_tarballs, args.tool_lock)
    for name in ("clang", "dev-tools", "native-tools", "wait-rss.so"):
        source, destination = args.probe_bundle / name, kit / "probes" / name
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
    engine = build.llvm_path() / "engine"
    shutil.copytree(engine, kit / "engine")
    for root in (sdk, kit / "probes", kit / "compile/packages", kit / "engine"):
        track.update({str(path.relative_to(kit)): build.sha256(path) for path in root.rglob("*") if path.is_file()})
    for name in ("pinned-compiler", "pinned-runtime.a"):
        path = kit / "compile" / name
        track[str(path.relative_to(kit))] = build.sha256(path)


def prepare(args):
    registry = args.suite == "compile" and args.shard == "registry"
    build_peers = () if registry else PEERS[args.suite]
    commit = git(ROOT, "rev-parse", "HEAD")
    source_check(ROOT, commit)
    for name in build_peers:
        source_check(Path(args.sources[name]), PINS[name])
    tools = {} if registry else tool_hashes(TOOLS[args.suite], args.tool_lock)
    artifacts = receipt.read(args.artifacts)
    shipping = receipt.release_tools(artifacts)
    env = build.capped_env(args.kit, "2G", str(args.jobs))
    kit = args.kit
    kit.mkdir()
    checkout = {name: Path(args.sources[name]) for name in build_peers}
    if args.suite in ("awfy", "langarena"):
        goose_build = kit / "goose-build"
        run(["cmake", "-S", checkout["goose"], "-B", goose_build, "-DCMAKE_BUILD_TYPE=Release",
             f"-DCMAKE_C_COMPILER={resolve_tool('clang')}", f"-DCMAKE_CXX_COMPILER={resolve_tool('clang++')}",
             f"-DCMAKE_LINKER={resolve_tool('ld')}"], env=env)
        run(["cmake", "--build", goose_build, "--parallel", str(args.jobs), "--target", "goose"], env=env)
        goose = goose_build / "goose"
    track, identities, sources = {}, {}, {}
    if args.suite == "awfy":
        out = kit / "awfy"
        out.mkdir()
        upstream = checkout["awfy"]
        entries = ("harness", "pools", "pool_index")
        inputs = argparse.Namespace(out=out, artifacts=args.artifacts, upstream=upstream, goose=goose,
            rust=checkout["resid"] / "bench/v2/t1-awfy/rust", env=env, hello=False,
            hirsel_entries=entries, goose_entries=entries)
        for builder in (build.rust, build.goose, build.hirsel):
            builder(inputs, matched=True)
        for name in ("rebench.conf", "benchmarks/JavaScript/json.js"):
            path = kit / "upstream" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(upstream / name, path)
            track[str(path.relative_to(kit))] = build.sha256(path)
        identities = {name: record_runtime_suite(name, out, kit / "upstream", shipping) for name in ("awfy", "pool")}
        track["awfy/rap.json"] = build.sha256(out / "rap.json")
        track.update({str(path.relative_to(kit)): build.sha256(path) for path in out.iterdir()
                      if path.is_file() and os.access(path, os.X_OK)})
    elif args.suite == "langarena":
        out = kit / "arena"
        out.mkdir()
        rust = checkout["langarena"] / "rust"
        target = kit / "rust-target"
        fetch(rust, env)
        run(cargo("build", "--release", "--locked", "--offline", f"-j{args.jobs}", "--target-dir", target),
            cwd=rust, env=cargo_scope(env))
        shutil.copy2(target / "release/benchmarks", out / "rust")
        build.goose_executable(goose, checkout["goose"] / "bench/kostya/goose/src/main.goose", out / "goose", env)
        shutil.copyfile(checkout["langarena"] / "run.js", out / "run.js")
        tasks = receipt.read(out / "run.js")
        arena.build_hirsel(out, artifacts, tasks, env)
        identities["arena"] = record_runtime_suite("arena", out, None, shipping, config=out / "run.js")
        track.update({str(path.relative_to(kit)): build.sha256(path) for path in out.iterdir()
                      if path.is_file() and (path.name == "run.js" or os.access(path, os.X_OK))})
        track["arena/Cargo.lock"] = build.sha256(rust / "Cargo.lock")
        shutil.copyfile(rust / "Cargo.lock", out / "Cargo.lock")
    elif args.suite == "structures":
        structures.prepare(kit / "structures", args.artifacts)
        track.update({f"structures/{name}": build.sha256(kit / "structures" / name)
                      for name in structures.ARMS.values()})
    elif registry:
        if args.toolchain is None:
            raise ValueError("Compile registry needs the shared shipping toolchain")
        toolchain = kit / "toolchain"
        shutil.copytree(args.toolchain, toolchain)
        track.update({str(path.relative_to(kit)): build.sha256(path) for path in toolchain.rglob("*") if path.is_file()})
        sources = compile_sources(args.shard)
    else:
        sources = compile_sources(args.shard)
        path = kit / "run.js"
        shutil.copyfile(checkout["langarena"] / "run.js", path)
        prepare_fixture(kit / "compile", artifacts, path, args.packages)
        track.update({name: build.sha256(kit / name) for name in (
            "run.js", "compile/fixture.json", "compile/inputs.json", "compile/rust/Cargo.lock",
            "compile/clbg.hirsel", "compile/helper.hirsel", "compile/suite.hirsel", "compile/rust/.cargo/config.toml",
        )})
        stage_compile_assets(args, kit, track)
    clang_hash = None if registry else build.sha256(build.llvm_path() / "bin/clang")
    if not registry and clang_hash != args.tool_lock["hirsel_clang"]:
        raise ValueError("release Clang differs from the approved tools lock")
    evidence(kit / "kit.json", dict(suite=args.suite, shard=args.shard, commit=commit, checkout=str(ROOT), files=track,
        peers={name: PINS[name] for name in build_peers}, release=shipping, tools=tools, identities=identities,
        sources=sources, kit_root=str(kit), clang=clang_hash))


def locked_kit(kit, ticket):
    locked = receipt.read(kit / "kit.json")
    suite = ticket["suite"]
    if locked["commit"] != ticket["commit"] or locked["suite"] != suite:
        raise ValueError("prepared kit does not match the attempt")
    compile_shard = ticket["shard"] if suite == "compile" else None
    if compile_shard is not None and locked.get("shard") != compile_shard:
        raise ValueError("prepared kit does not match the Compile shard")
    peers = () if compile_shard == "registry" else PEERS[suite]
    if locked["peers"] != {name: PINS[name] for name in peers}:
        raise ValueError("prepared kit has wrong peer pins")
    if compile_shard == "main":
        tool_hashes(TOOLS[suite], locked["tools"])
    for directory, files in ((kit, locked["files"]), (ROOT, locked["sources"])):
        for name, expected in files.items():
            if build.sha256(directory / name) != expected:
                raise ValueError(f"prepared {name} differs from its locked input")
    return locked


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
                     "runtime": locked["release"]["runtime_archive_sha256"], "linker": locked["clang"]}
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
        if request["host"]["id"] not in ("bazelbox-03", "bazelbox-04"):
            raise ValueError("Compile registry requires the four-core Kiln reservation")
    siblings = sibling_cpus(assigned)
    if assigned | set(siblings) != reserved:
        raise ValueError("worker reservation differs from guest-visible SMT topology")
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
            strip = tool_hashes(("strip",), locked["tools"])["strip"]
            size_suite(producer, kit / "awfy", kit / "upstream", provenance, raw, strip)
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
    mappings = ((Path(locked["kit_root"]), kit), (Path(locked["checkout"]), ROOT))
    for package in inputs["packages"]:
        for source in package["sources"]:
            original = Path(source["file"])
            for old, new in mappings:
                if original.is_relative_to(old):
                    source["file"] = str(new / original.relative_to(old))
                    break
    receipt.write(manifest, inputs)
    compile_suite(producer, work, work / "fixture.json", raw, provenance, clang=clang, libraries=kit / "engine")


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
    reason = None
    try:
        producer.catalog = shard_rows(suite, ticket["shard"])
        if request["sha"] != ticket["commit"]:
            raise ValueError("scheduler selection differs from the claim")
        kit, dispatched, checkout = prepared_kit(request)
        locked = locked_kit(kit, ticket)
        if locked["checkout"] != checkout:
            raise ValueError("language kit differs from the scheduler build checkout")
        evidence(raw / "kit.json", locked)
        cpu = check_affinity(request, raw)
        os.environ.update(HIRSEL_MEMORY_LIMIT="2G", HIRSEL_JOBS="1", LC_ALL="C")
        acquire(argparse.Namespace(kit=kit, out=out, perf="perf", pmu="instructions:u"), producer, cpu, locked, dispatched)
    except (OSError, RuntimeError, ValueError, KeyError, subprocess.SubprocessError) as error:
        reason = str(error)
        (raw / "failure.txt").write_text(reason + "\n")
    producer.finish(utc(), reason=reason)
    return int(bool(reason or producer.failed))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    catalog_command = commands.add_parser("catalog")
    catalog_command.add_argument("--hosts", type=receipt.read)
    catalog_command.add_argument("--assignments", type=receipt.read)
    prep = commands.add_parser("prepare")
    prep.add_argument("suite", choices=PEERS)
    prep.add_argument("--shard", choices=COMPILE_SHARDS)
    prep.add_argument("--artifacts", type=Path, required=True)
    prep.add_argument("--sources", type=receipt.read, required=True)
    prep.add_argument("--packages", type=Path)
    prep.add_argument("--toolchain", type=Path)
    prep.add_argument("--probe-bundle", type=Path)
    prep.add_argument("--sdk-node-dist", type=Path)
    prep.add_argument("--sdk-tarballs", type=Path, nargs=3)
    prep.add_argument("--jobs", type=int, default=2)
    prep.add_argument("--kit", type=lambda path: Path(path).resolve(), required=True)
    prep.add_argument("--tool-lock", type=lambda path: receipt.read(Path(path)), required=True)
    job = commands.add_parser("measure")
    job.add_argument("request", type=lambda path: receipt.read(Path(path)))
    args = parser.parse_args()
    if args.command == "catalog":
        if bool(args.hosts) != bool(args.assignments):
            parser.error("catalog registration requires both hosts and assignments")
        document = registration(args.hosts, args.assignments) if args.hosts else catalog()
        print(json.dumps(document, sort_keys=True))
    elif args.command == "prepare":
        if (args.suite == "compile") != (args.shard is not None):
            parser.error("prepare requires --shard only for Compile")
        prepare(args)
    else:
        return measure(args.request)


if __name__ == "__main__":
    sys.exit(main())
