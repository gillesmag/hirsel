#!/usr/bin/env python3
"""Measure and render manually selected comparisons."""
import argparse
from contextlib import contextmanager
from datetime import datetime, time as time_of_day
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import socket
import subprocess
import sys
import time

import arena
import awfy_measure
from bench_cpus import add_cpu_sets, sibling_cpus, smt_activity, validate_cpu_sets
import board_size
import build
from checkbox_gate import CHECKBOX_CLIENTS, process_rss_bytes, session_rss_sample
from checkbox_server import private_server
import comparison
import comparison_units
from comparison import SPECTRALNORM, SPECTRALNORM_CHECKSUM, spectralnorm_marker
from perf_compile import (accepted, cargo, cargo_scope, compile_commands, compile_profile,
                          edit_arena_hirsel, edit_arena_rust, edit_checksum, fetch, load, prepare_hirsel_compile,
                          prime_cargo, publish_std, release_flags, run, stage_arena_cargo, verify_output)
from perf_language import PINS, git, source_check
import receipt
from receipt import write as write_json
from timing_shield import BOARD as LOCK, REGIMES, hold, measurement_affinity

ROOT = build.ROOT
CAP = ROOT / "tools/capped"
CHECKBOX_METRICS = {"memory-subscribed": "server_rss_bytes", "memory-unsubscribed": "server_rss_bytes"}


class ComparisonSamples:
    def __init__(self, out, commit):
        self.out = out
        self.commit = commit
        self.rows = []

    def row(self, goal, label, samples, _metrics):
        self.rows.append({"goal": goal, "row": label, "samples": samples, "commit": self.commit})


def sample_runtime(row, commands, directory, samples_dir, env, siblings, index, label):
    samples = {}
    order = ("rust", "hirsel", "goose") if index % 2 == 0 else ("goose", "hirsel", "rust")
    for side in order:
        require_comparison_window()
        command, marker = commands[side]
        target = samples_dir.with_name(f"{samples_dir.name}-{side}")
        if side == "hirsel":
            sample = receipt.observe(row, target, env, siblings, label=f"{label}/{side}")
            output = row["stdout"].encode().splitlines(keepends=True)
        else:
            with smt_activity(siblings, f"{label}/{side}") as busy:
                sample = awfy_measure.core_measure.sample(command, target, env=env, cwd=directory, pmu_times=True)
            sample["smt_busy_percent"] = busy
            output = (target / "stdout").read_bytes().splitlines(keepends=True)
            sample["verified"] = sample["status"] in ("ok", "missing-counter") and any(
                re.fullmatch(marker, line) for line in output)
            if sample["status"] == "ok" and not sample["verified"]:
                sample["status"] = "wrong-result"
        if row["suite"] == "arena" and not sample["verified"]:
            name = row["argv"][-1].encode()
            if any(line.startswith(name + b": ERR[") or
                   (line.startswith(name + b" checksum=") and line.endswith(b" status=ERR\n"))
                   for line in output):
                sample["status"] = "wrong-checksum"
        samples[side] = sample
    return samples

def runtime_rows(samples, suite, directory, upstream, tools, *, config=None):
    goal = awfy_measure.SUITES[suite]
    rows = list(awfy_measure.arena_rows(directory, config) if config is not None
                else awfy_measure.runtime_cases(suite, directory, upstream))
    if sorted(name for name, _ in rows) != sorted(awfy_measure.EXPECTED[goal]):
        raise ValueError(f"{goal}: required distinct workloads")
    fixture = receipt.runtime_fixture(suite, directory, upstream, config=config)
    samples_dir = samples.out / "runtime" / goal
    samples_dir.mkdir(parents=True)
    siblings = sibling_cpus(os.sched_getaffinity(0))
    env = build.capped_env(samples.out)
    verified = []
    for index, (name, commands) in enumerate(rows):
        row = receipt.runtime_case(suite, name, directory, *commands["hirsel"], fixture, tools)
        target = samples_dir / name.replace("::", "-")
        arms = sample_runtime(row, commands, directory, target, env, siblings, index, f"{goal}/{name}")
        if all(sample["verified"] for sample in arms.values()):
            verified.append(name)
        samples.row(goal, name, arms, ("instructions",))
    return verified


def arena_editors(out, rust, goose_source):
    goose_checksum = goose_source.with_name("spectralnorm.goose")
    return {
        "hirsel": lambda: edit_arena_hirsel(out / "clbg.hirsel"),
        "rust": lambda: edit_arena_rust(rust),
        "goose": lambda: edit_checksum(goose_checksum, "return checksum_f64(result_value);",
                                       "return checksum_f64(result_value) + 1;"),
    }

def prepare_comparison_compile(out, recipe, args, artifacts, goose, packages, env):
    out.mkdir()
    check = recipe == "arena-check"
    release = recipe.endswith("-release")
    target = out / "target"
    commands, images = {}, {}
    package = "benchmarks"
    if recipe == "awfy-release":
        rust = out / "rust"
        rust.mkdir()
        build.stage_awfy_rust(args.resid / "bench/v2/t1-awfy/rust", rust / "src")
        package = "awfy-board"
        (rust / "Cargo.toml").write_text('[package]\nname = "awfy-board"\nversion = "0.0.0"\nedition = "2021"\n')
        run(cargo("generate-lockfile", "--offline"), cwd=rust, env=cargo_scope(env))
        shutil.copytree(build.HERE / "hirsel", out / "hirsel-src")
        shutil.copytree(build.HERE / "goose", out / "goose-src")
        manifest = out / "inputs.json"
        write_json(manifest, build.awfy_manifest((out / "hirsel-src").glob("*.hirsel")))
        goose_source = out / "goose-src/harness.goose"
        images["hirsel"] = out / "hirsel-harness"
        commands["hirsel"] = build.awfy_hirsel_command(artifacts, out, "harness", manifest, images["hirsel"])
        # Add the same published std/core dependency state as the other release arm.
        commands["hirsel"] += ["--core-product", packages]
        edit = {
            "hirsel": lambda: edit_checksum(out / "hirsel-src/harness.hirsel",
                                            r'"verified\n"', r'"verified board-edit\n"'),
            "rust": lambda: edit_checksum(rust / "src/main.rs", 'runtime: {}us", name, us',
                                          'runtime: {}us board-edit", name, us'),
            "goose": lambda: edit_checksum(goose_source, r'"verified\n"', r'"verified board-edit\n"'),
        }
    else:
        rust = stage_arena_cargo(out)
        prepare_hirsel_compile(out, artifacts, env, packages=packages)
        shutil.copytree(args.goose / "bench/kostya/goose/src", out / "goose-src")
        goose_source = out / "goose-src/main.goose"
        _, _, command, _, image, _ = compile_commands(out)
        if check:
            command = ["./pinned-compiler", "check", "--inputs", "inputs.json", "--core-product", "packages",
                       "--store", "store", "--entry", "langarena@1/suite/main", "--json"]
        elif not release:
            command[command.index("llvm")] = "cranelift"
            command.remove("--release")
        commands["hirsel"] = command
        images["hirsel"] = None if check else image
        edit = arena_editors(out, rust, goose_source)

    profile = compile_profile(target) if release else [
        "--offline", "--locked", "--target-dir", target, "--config", "profile.dev.incremental=true"]
    operation = "check" if check else "build"
    if package == "benchmarks":
        prime_cargo(operation, profile, rust, target, package, env, release=release, jobs=4)
    else:
        # AWFY has no dependencies to prime.
        if target.exists():
            raise ValueError("AWFY Cargo target must be empty before the cold build")
    commands["rust"] = cargo(operation, "-j1", "--message-format=json", *profile)
    images["rust"] = None if check else target / ("release" if release else "debug") / package
    images["goose"] = None if check else out / ("goose-harness" if package == "awfy-board" else "goose")
    goose_env = env | {"GOOSE_HOME": str(out / "goose-home")}
    if check:
        commands["goose"] = [goose, "check", "--stats", goose_source]
    elif release:
        cflags = build.AWFY_GOOSE_CFLAGS if package == "awfy-board" else ()
        stages = build.goose_release_commands(goose, goose_source, images["goose"], cflags)
        commands["goose"] = ["sh", "-ec", " && ".join(shlex.join(map(str, command)) for command in stages)]
    else:
        commands["goose"] = [goose, "build", "-O0", "--debug", "--standalone",
                             "--cc", build.llvm_path() / "bin/clang", "-o", images["goose"], goose_source]
    plan = {
        side: (commands[side], rust if side == "rust" else out, images[side],
               cargo_scope(env) if side == "rust" else goose_env if side == "goose" else env, edit[side])
        for side in awfy_measure.SIDES
    }
    return plan, package

def compile_verification(out, recipe, side, image, mode, args, env):
    if recipe == "awfy-release":
        return {name: verify_output([image, *commands[side][0][1:]], out, env)
                for name, commands in awfy_measure.runtime_cases("awfy", out, args.awfy)}
    checksum = SPECTRALNORM_CHECKSUM + (mode == "edit")
    config = out / f"fixture-{mode}.json"
    if not config.exists():
        task, = [row for row in receipt.read(args.langarena / "run.js") if row["name"] == SPECTRALNORM]
        write_json(config, [dict(task, iterations=1, warmup_iterations=0, checksum=checksum)])
    result = verify_output([image, config.name, SPECTRALNORM], out, env)
    return {SPECTRALNORM: result | {"expected_checksum": checksum}}

def measure_comparison_compile(evidence, out, recipe, prepared, args, modes):
    plan, package = prepared
    check = recipe == "arena-check"
    siblings = sibling_cpus(os.sched_getaffinity(0))
    manifest = receipt.read(out / "inputs.json")
    cold, check_root = {}, None
    for mode in modes:
        mode_id = f"{recipe}/{mode}"
        samples = evidence["samples"][mode_id] = {}
        order = awfy_measure.SIDES if mode == "cold" else awfy_measure.SIDES[::-1]
        for side in order:
            require_comparison_window()
            command, cwd, image, env, edit = plan[side]
            env = env | {"HIRSEL_MEMORY_LIMIT": "2G", "HIRSEL_JOBS": "1"}
            cache = "empty application state" if mode == "cold" else "reuse successful cold application state"
            if side == "goose":
                cache = "full recheck" if check else "full rebuild"
            elif side == "rust":
                cache += (", dependencies primed" if package == "benchmarks" else ", no dependencies")
            elif recipe == "arena-dev":
                cache += ", installed product; Cranelift library and app work included together"
            meta = {"commit": evidence["commit"], "mode": mode_id, "cache": cache,
                    "command": list(map(str, command)), "command_line": shlex.join(map(str, command)),
                    "affinity": sorted(os.sched_getaffinity(0)), "cwd": str(cwd)}
            if mode == "edit" and not cold.get(side):
                samples[side] = meta | {"status": "no qualified cold build"}
                continue
            try:
                if mode == "edit":
                    edit()
                if image is not None:
                    image.unlink(missing_ok=True)
                    if side == "goose":
                        image.with_suffix(".c").unlink(missing_ok=True)
                target = out / f"{mode}-{side}"
                dev_hirsel = side == "hirsel" and recipe == "arena-dev"
                before = build.native_objects(out / "packages") if dev_hirsel else set()
                with smt_activity(siblings, f"{mode_id}/{side}") as busy:
                    sample = awfy_measure.core_measure.sample(command, target, env=env, cycles=True,
                                                              cwd=cwd, pmu_times=True)
                sample.update(meta, smt_busy_percent=busy)
                if dev_hirsel:
                    sample["cranelift_library_objects_written"] = len(build.native_objects(out / "packages") - before)
                samples[side] = sample
                if sample["status"] not in ("ok", "missing-counter"):
                    continue
                if side == "hirsel":
                    sample.update(build.hirsel_build_evidence(target / "stdout", check, manifest, image, cwd))
                    if recipe.endswith("-release") and mode == "edit" and sample["release_std_lowered"] != 0:
                        sample["status"] = "release std was lowered again"
                    if check:
                        if mode == "cold":
                            check_root = sample["check_root"]
                        elif sample["check_root"] == check_root:
                            sample["status"] = "check root did not change after the edit"
                elif side == "rust":
                    sample.update(build.cargo_build_evidence(target / "stdout", package, check, image))
                    if sample["dependency_work"]:
                        sample["status"] = "Cargo dependencies were not fully primed"
                else:
                    sample.update(build.goose_build_evidence(target, check, image))
                if not check and sample["rebuilt"]:
                    sample["verification"] = compile_verification(out, recipe, side, image, mode, args, env)
                if mode == "cold":
                    cold[side] = (sample["status"] in ("ok", "missing-counter")
                                  and comparison.compile_oracle(sample, side, recipe, mode))
            except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError) as error:
                samples[side] = samples.get(side, meta) | {"status": str(error)}

def prepare_checkbox(out, artifacts, env, *, wire_tools=None, jobs=2):
    checkbox = load("checkbox_qualify", ROOT / "core/programs/checkbox/qualify.py")
    out.mkdir()
    with socket.socket() as spare:
        spare.bind(("127.0.0.1", 0))
        port = spare.getsockname()[1]
    if port == 7700:
        raise ValueError("refusing the public checkbox port")
    address = f"127.0.0.1:{port}"
    executable = board_size.build_checkbox(checkbox, artifacts["compiler"], out, prefix=(CAP,),
                                           flags=release_flags(artifacts), env=env)
    sdk = checkbox.generate(artifacts["compiler"], executable, out, env=env)
    wants = out / "wants.bin"
    checkbox.write_wants(sdk, wants, prefix=(CAP,), env=env)
    if wire_tools is None:
        target = out / "wire-target"
        run(cargo("build", "--release", "--locked", f"-j{jobs}", "--target-dir", target),
            cwd=ROOT / "bench/wire", env=cargo_scope(env))
        wire_tools = target / "release"
    return checkbox, executable, address, wants, wire_tools

def checkbox_rows(board, out, prepared, server_cpu, loader_cpu):
    checkbox, executable, address, wants, tools = prepared
    env = build.capped_env(out)
    overrides = ["--per-ip-sessions", "20000", "--principal-rate", "1000000000"]
    siblings = sibling_cpus((server_cpu, loader_cpu))
    clients, toggles = CHECKBOX_CLIENTS, 200
    modes = CHECKBOX_METRICS.items()
    for index, (mode, metric) in enumerate(modes):
        samples = {}
        for side in (("hirsel", "rust") if index % 2 == 0 else ("rust", "hirsel")):
            require_comparison_window()
            directory = out / f"{mode}-{side}"
            directory.mkdir()
            if side == "hirsel":
                command = checkbox.command(executable, address, [])
            else:
                command = [tools / "wire-reference", "--listen", address, "--wal", directory / "wire.wal",
                           "--n-place", checkbox.N_PLACE, "--wants", wants, *overrides]
            busy = {}
            try:
                with smt_activity(siblings, f"{mode}/{side}") as busy, private_server(
                    command, address, directory, env, server_cpu,
                    executable.parent if side == "hirsel" else ROOT,
                ) as pid:
                    idle_rss = process_rss_bytes(pid) if metric == "server_rss_bytes" else None
                    load_command = [tools / "wire-load", mode, "--url", f"ws://{address}/hirsel",
                                    "--wants", wants, "--clients", str(clients)]
                    load_command += ["--toggles", str(toggles), "--pace", "1000"] if mode == "converge" else ["--server-pid", str(pid)]
                    started = time.monotonic()
                    result = subprocess.run(["taskset", "-c", str(loader_cpu), CAP, *load_command], env=env,
                                            capture_output=True, text=True)
                    (directory / "client.log").write_text(result.stdout + result.stderr)
                    seconds = time.monotonic() - started
                if mode == "converge":
                    valid = result.returncode == 0 and re.search(
                        rf"^Rust converge smoke PASS clients={clients} Returned={clients * toggles} ",
                        result.stdout, re.M)
                    samples[side] = {"status": "ok" if valid else "incomplete-convergence",
                                     "seconds": seconds, metric: clients * toggles / seconds if valid else None}
                else:
                    sample = session_rss_sample(json.loads(result.stdout), idle_rss)
                    valid = result.returncode == 0 and sample["complete"] and sample["connections"] == clients
                    samples[side] = sample | {"status": "ok" if valid else "incomplete-memory"}
                    samples[side]["returncode"] = result.returncode
            except (OSError, ValueError, RuntimeError) as error:
                samples[side] = {"status": str(error)}
            finally:
                samples[side]["smt_busy_percent"] = busy
                if side == "hirsel":
                    (out / "data").rename(directory / "data")
                    (out / "data").mkdir()
        accepted(out / "build.json")
        board.row("Checkbox", f"{mode}, {clients} clients", samples, (metric,))

def prepare_arena(out, args, compiler, artifacts, env, *, jobs=2):
    out.mkdir()
    rust = args.langarena / "rust"
    target = out / "rust-target"
    fetch(rust, env)
    run(cargo("build", "--release", "--locked", "--offline", f"-j{jobs}", "--target-dir", target),
        cwd=rust, env=cargo_scope(env))
    shutil.copy2(target / "release/benchmarks", out / "rust")
    build.goose_executable(compiler, args.goose / "bench/kostya/goose/src/main.goose", out / "goose", env)
    config = out / "run.js"
    shutil.copyfile(args.langarena / config.name, config)
    rows = json.loads(config.read_text())
    if sorted(row["name"] for row in rows) != sorted(awfy_measure.EXPECTED["LangArena"]):
        raise ValueError("LangArena requires 50 distinct workloads")
    arena.build_hirsel(out, artifacts, rows, env)
    return rows

def required_peers(selected):
    peers = set()
    if selected & {"runtime-memory", "compile", "image-size"}:
        peers.update(("awfy", "resid", "goose"))
    if selected & {"runtime-memory", "compile", "check"}:
        peers.update(("langarena", "goose"))
    return peers

def validate_sources(args, selected):
    status = subprocess.check_output(["git", "-C", ROOT, "status", "--porcelain"], text=True)
    if status:
        print(status, file=sys.stderr, end="")
        raise ValueError("run the board from a clean Hirsel checkout")
    peers = required_peers(selected)
    for name, commit in PINS.items():
        if name not in peers:
            continue
        checkout = getattr(args, name)
        if git(checkout, "rev-parse", "HEAD") != commit or git(checkout, "status", "--porcelain", "--untracked-files=no"):
            raise ValueError(f"{checkout} must have unmodified tracked sources at {commit}")

def prepare_toolchain(artifact_file, env, *, jobs):
    run([sys.executable, ROOT / "tools/buck2/prepare.py"], env=env)
    with artifact_file.open("wb") as stdout:
        run([sys.executable, ROOT / "core/tools/measurement_artifacts.py", "--threads", str(jobs)],
            env=env, stdout=stdout)
    artifacts = json.loads(artifact_file.read_text())
    return artifacts, receipt.release_tools(artifacts)

def compiler_versions():
    versions = {"awfy_rustc": ["rustc"], "cargo_rustc": ["rustc", "+1.99.0"],
                "cargo": cargo(), "hirsel_clang": [build.llvm_path() / "bin/clang"],
                "goose_clang": ["clang"], "perf": ["perf"]}
    return {
        tool: subprocess.check_output([*command, "--version"], text=True).splitlines()[0]
        for tool, command in versions.items()
    }

def prepare_goose(out, args, env, *, jobs):
    goose_dir = out / "goose-build"
    run(["cmake", "-S", args.goose, "-B", goose_dir, "-DCMAKE_BUILD_TYPE=Release"], env=env)
    run(["cmake", "--build", goose_dir, "--parallel", str(jobs), "--target", "goose"], env=env)
    return goose_dir / "goose"

def prepare_awfy(out, args, goose, artifact_file, env, *, matched):
    out.mkdir()
    entries = ("harness", "pools", "pool_index") if matched else ("harness",)
    settings = argparse.Namespace(out=out, artifacts=artifact_file, upstream=args.awfy, goose=goose,
                                  rust=args.resid / "bench/v2/t1-awfy/rust", env=env, hello=False,
                                  hirsel_entries=entries, goose_entries=entries)
    for builder in (build.rust, build.goose, build.hirsel):
        builder(settings, matched=matched)
    return out

def require_comparison_window():
    local = datetime.now().time()
    if time_of_day(2, 45) <= local < time_of_day(4):
        raise ValueError("measurement embargo 02:45–04:00 local time")

def attempt_comparison(evidence, label, operation, *args, **kwargs):
    try:
        return operation(*args, **kwargs)
    except (OSError, ValueError, RuntimeError, KeyError, TypeError, subprocess.SubprocessError) as error:
        print(f"{label}: {error}", file=sys.stderr, flush=True)
        evidence["failures"][label] = str(error)

def anchor_present(commit, anchor):
    return subprocess.run(["git", "merge-base", "--is-ancestor", anchor, commit], cwd=ROOT,
                          check=False).returncode == 0

def tag_samples(samples, commit, mode):
    return {side: sample | {"commit": commit, "mode": mode} for side, sample in samples.items()}

def record_comparison_runtime(evidence, rows):
    for row in rows:
        if row["goal"] in comparison.RUNTIME_SUITES:
            evidence["runtime"][f"{row['goal']}/{row['row']}"] = tag_samples(
                row["samples"], row["commit"], "runtime")

def record_comparison_size(evidence, awfy, upstream, verified):
    result = (awfy_measure.size_board(awfy, upstream) if verified is None
              else awfy_measure.verified_sizes(awfy, sorted(verified)))
    evidence["size"] = {key: result[key] for key in ("strip_version", "strip_flags", "verified_workloads")}
    evidence["size"]["verified_workloads"].sort()
    evidence["size"]["anchor_present"] = anchor_present(evidence["commit"], "97ad0db8")
    evidence["samples"]["size"] = tag_samples(
        {side: {"status": "ok", **image} for side, image in result["images"].items()},
        evidence["commit"], "stripped")

def collect_units(evidence, out, args):
    if "units" not in evidence["families"]:
        return
    producer = ROOT / "bench/units/fair.py"
    if args.units_receipt:
        evidence["units"] = {"path": str(args.units_receipt), "source": "imported"}
    elif not producer.is_file():
        evidence["units"] = {"reason": "bench/units/fair.py is absent at this revision"}
        return
    elif os.environ.get("HIRSEL_BOARD_UNITS_AUTHORIZED") != "1":
        evidence["units"] = {"reason": "owner-qualified CPU allocation and 2 GiB scopes were not authorized"}
        return
    else:
        require_comparison_window()
        destination = out / "units"
        command = ["taskset", "-c", "26-27", sys.executable, producer, "--full", "--cells", "a1,regimes",
                   "--out", destination, "--deadline-seconds", str(args.units_deadline_seconds)]
        with (out / "units.log").open("wb") as log:
            result = subprocess.run(command, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT)
        evidence["units"] = {
            "path": str(destination / "fair.json"), "source": "invoked", "exit_status": result.returncode,
            "command": list(map(str, command)), "log": str(out / "units.log"),
        }
    path = Path(evidence["units"]["path"])
    if path.is_file():
        evidence["units"]["sha256"] = build.sha256(path)

def save_comparison(out, evidence):
    report = comparison_units.report(evidence)
    write_json(out / "comparison.json", report)
    (out / "comparison.md").write_text(comparison.markdown(report))
    return report

def run_comparison(out, args):
    families = args.comparison_family or comparison.FAMILIES
    commit = git(ROOT, "rev-parse", "HEAD")
    evidence = {
        "version": comparison.VERSION, "commit": commit, "families": families, "pins": PINS,
        "build_cpus": sorted(args.build_cpus), "measure_cpus": args.measure_cpus,
        "build_jobs": 4, "build_memory_limit_bytes": 8 << 30, "measurement_memory_limit_bytes": 2 << 30,
        "runtime": {}, "samples": {}, "failures": {}, "command": list(sys.argv),
        "started": datetime.now().astimezone().isoformat(),
    }
    selected = set(families)
    if args.weekly_units:
        evidence["weekly_units"] = True
    try:
        validate_sources(args, selected)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        evidence["failures"]["Input verification"] = str(error)
    else:
        if selected - {"units"}:
            attempt_comparison(evidence, "Board measurement", measure_comparison_board, evidence, out, args, selected)
        # The owner has separate CPU admission and takes both locks itself.
        attempt_comparison(evidence, "Units collection", collect_units, evidence, out, args)
    evidence["finished"] = datetime.now().astimezone().isoformat()
    report = save_comparison(out, evidence)
    print(out / "comparison.md", flush=True)
    return 0 if report["selection_complete"] else 1

def measure_comparison_board(evidence, out, args, selected):
    require_comparison_window()
    # Keep the Cargo shim in the board's process-tree scope.
    env = build.capped_env(out, "8G", "4") | {"KILN_CARGO_SCOPE": "hirsel-comparison"}
    artifact_file = out / "toolchain.json"
    artifacts, tools = prepare_toolchain(artifact_file, env, jobs=4)
    evidence["toolchain"] = artifacts
    needs_peers = bool(selected - {"units", "checkbox"})
    goose = prepare_goose(out, args, env, jobs=4) if needs_peers else None
    if needs_peers:
        evidence["compiler_versions"] = compiler_versions()
    runtime = "runtime-memory" in selected
    size = "image-size" in selected
    awfy_dir, arena_dir, checkbox_dir = (out / name for name in ("awfy", "arena", "checkbox"))
    board = ComparisonSamples(out, evidence["commit"])
    awfy = attempt_comparison(evidence, "AWFY build", prepare_awfy, awfy_dir, args, goose,
                              artifact_file, env, matched=runtime) if runtime or size else None
    arena_ready = attempt_comparison(evidence, "LangArena build", prepare_arena,
                                     arena_dir, args, goose, artifacts, env, jobs=4) if runtime else None
    checkbox = attempt_comparison(evidence, "Checkbox build", prepare_checkbox,
                                  checkbox_dir, artifacts, env, jobs=4) if "checkbox" in selected else None
    if "checkbox" in selected:
        evidence["checkbox_anchor_present"] = anchor_present(evidence["commit"], "83faae1e")
    recipes = {}
    for family in comparison.BUILD_ROWS:
        if family in selected:
            for _, _, recipe, mode in comparison.BUILD_ROWS[family]:
                recipes.setdefault(recipe, []).append(mode)
    compiled = {}
    if recipes:
        deps = out / "compile-dependencies"
        deps.mkdir()
        attempt_comparison(evidence, "Publish compile products", publish_std, deps, artifacts, env)
        if "Publish compile products" not in evidence["failures"]:
            for recipe in recipes:
                compiled[recipe] = attempt_comparison(
                    evidence, f"{recipe} preparation", prepare_comparison_compile,
                    out / recipe, recipe, args, artifacts, goose, deps / "packages", env)
    with comparison_measurement_hold(args, evidence):
        verified = None
        if awfy and runtime:
            verified = attempt_comparison(evidence, "AWFY original", runtime_rows, board, "awfy", awfy_dir,
                                          args.awfy, tools)
            attempt_comparison(evidence, "AWFY pool/index", runtime_rows, board, "pool", awfy_dir,
                               args.awfy, tools)
        if arena_ready:
            attempt_comparison(evidence, "LangArena runtime", runtime_rows, board, "arena", arena_dir,
                               None, tools, config=arena_dir / "run.js")
        record_comparison_runtime(evidence, board.rows)
        if awfy and size and (not runtime or sorted(verified or []) == sorted(awfy_measure.EXPECTED["AWFY original"])):
            attempt_comparison(evidence, "Image size", record_comparison_size,
                               evidence, awfy_dir, args.awfy, verified)
        for recipe, prepared in compiled.items():
            if prepared:
                attempt_comparison(evidence, f"{recipe} measurement", measure_comparison_compile,
                                   evidence, out / recipe, recipe, prepared, args, recipes[recipe])
        if checkbox:
            os.sched_setaffinity(0, args.measure_cpus[:2])
            attempt_comparison(evidence, "Checkbox memory", checkbox_rows, board, checkbox_dir, checkbox,
                               *args.measure_cpus[:2])
            for row in board.rows:
                if row["goal"] == "Checkbox":
                    mode = row["row"].split(",")[0]
                    evidence["samples"][mode] = tag_samples(row["samples"], row["commit"], mode)

@contextmanager
def comparison_measurement_hold(args, evidence):
    with hold(REGIMES, args.lock):
        require_comparison_window()
        evidence["hold"] = {"started": datetime.now().astimezone().isoformat(),
                            "locks": [str(REGIMES), str(args.lock)]}
        os.sched_setaffinity(0, {args.measure_cpus[0]})
        try:
            yield
        finally:
            os.sched_setaffinity(0, args.build_cpus)
            evidence["hold"]["finished"] = datetime.now().astimezone().isoformat()

def main():
    if sys.argv[1:2] == ["render-comparison"]:
        parser = argparse.ArgumentParser(prog=f"{sys.argv[0]} render-comparison",
                                         description="Validate and render a comparison evidence directory")
        parser.add_argument("run", type=Path)
        parser.add_argument("--revision", help="require this exact candidate commit")
        args = parser.parse_args(sys.argv[2:])
        try:
            evidence = receipt.read(args.run / "comparison.json")
            if not re.fullmatch(r"[0-9a-f]{40}", evidence["commit"]) or (
                    args.revision and evidence["commit"] != args.revision):
                raise ValueError("comparison revision mismatch")
            if evidence["pins"] != PINS:
                raise ValueError("comparison peer pins mismatch")
            report = comparison_units.report(evidence)
            print(comparison.markdown(report), end="")
            return 0 if report["selection_complete"] else 1
        except (*receipt.INVALID_RECEIPT, ArithmeticError) as error:
            print(f"comparison refused: {error}", file=sys.stderr)
            return receipt.REFUSED

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    for name, pin in PINS.items():
        parser.add_argument(f"--{name}", type=lambda path: Path(path).resolve(), help=f"clean checkout at {pin}")
    parser.add_argument("--family", dest="comparison_family", action="append", choices=comparison.FAMILIES)
    parser.add_argument("--units-receipt", type=lambda path: Path(path).resolve())
    parser.add_argument("--weekly-units", action="store_true")
    parser.add_argument("--units-deadline-seconds", type=int)
    add_cpu_sets(parser, required=False)
    parser.add_argument("--lock", type=Path, default=LOCK)
    args = parser.parse_args()
    validate_cpu_sets(parser, args, width=2, measure_affinity=measurement_affinity(REGIMES, args.lock))
    families = args.comparison_family or comparison.FAMILIES
    for peer in required_peers(set(families)):
        if getattr(args, peer) is None:
            parser.error(f"--{peer} is required for these rows")
    if len(set(families)) != len(families):
        parser.error("select each family once")
    if (args.units_receipt or args.units_deadline_seconds is not None) and "units" not in families:
        parser.error("units options require the units family")
    if args.weekly_units and (not args.units_receipt or families != ["units"]):
        parser.error("--weekly-units requires --family units and --units-receipt")
    if args.units_deadline_seconds is not None and args.units_deadline_seconds < 1:
        parser.error("--units-deadline-seconds must be positive")
    if set(args.build_cpus) != set(range(8, 12)) or set(args.measure_cpus) != set(range(16, 20)):
        parser.error("comparison uses build CPUs 8-11 and measurement CPUs 16-19")
    if args.lock.resolve() != LOCK.resolve():
        parser.error(f"comparison requires the shared lock {LOCK}")
    if args.units_deadline_seconds is None:
        args.units_deadline_seconds = 14400
    os.sched_setaffinity(0, args.build_cpus)
    out = args.out.resolve()
    if out.is_relative_to(ROOT):
        parser.error("use a new evidence directory outside the checkout")
    out.mkdir(parents=True)
    return run_comparison(out, args)


if __name__ == "__main__":
    raise SystemExit(main())
