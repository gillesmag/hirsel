"""AWFY, LangArena and Structures acquisition for the common perf feed."""
from datetime import datetime, timezone
import importlib.util
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import sys

import arena
import awfy_measure
from bench_cpus import sibling_cpus, smt_activity
import build
import receipt

sys.path.insert(0, str(build.ROOT / "tools"))
from perf_producer import metric, row, utc

STRUCTURES_PATH = build.ROOT / "bench/structures/structures_bench.py"
spec = importlib.util.spec_from_file_location("perf_structures", STRUCTURES_PATH)
structures = importlib.util.module_from_spec(spec)
spec.loader.exec_module(structures)

SIDES = awfy_measure.SIDES
STARTUP = {"awfy": "Bounce", "pool": "List", "arena": "CLBG::Nbody"}
COUNTERS = {"instructions": metric("instructions:u", integer=True, gate={"percent": 2}),
            "cycles": metric("cycles:u", integer=True)}
RUNTIME = COUNTERS | {"wall": metric("s"), "peak_rss": metric("B", integer=True, gate={"percent": 5})}
PINS = {
    "awfy": "f35aed0a61171594804a44efe9d75f1f35360700",
    "resid": "0ab89f373829776d3ea285bfb25f3f1505d7be35",
    "goose": "d5ae5bbda990923fa4129f969c7f853c20d4d1e6",
    "langarena": "3c9f84ddaeec834c0631747cb789e8cfd602f993",
}
STRUCTURE_REPEATS = 5


def git(root, *argv):
    return subprocess.check_output(["git", "-C", root, *argv], text=True).strip()


def source_check(root, pin):
    if git(root, "rev-parse", "HEAD") != pin or git(root, "status", "--porcelain", "--untracked-files=no"):
        raise ValueError(f"{root}: expected clean tracked sources at {pin}")


def runtime_id(suite, name, *, startup=False):
    return f"{suite}/" + ("startup/" if startup else "") + name.replace("::", "/")


def catalog():
    awfy, langarena = {}, {}
    for suite in ("awfy", "pool", "arena"):
        pins = {"rust": PINS["langarena" if suite == "arena" else "resid"], "goose": PINS["goose"]}
        rows = langarena if suite == "arena" else awfy
        for name in awfy_measure.EXPECTED[awfy_measure.SUITES[suite]]:
            rows[runtime_id(suite, name)] = row(SIDES, RUNTIME, [
                suite, name, "pinned configuration", "one whole process", "reference result",
                awfy_measure.MATMUL_WORKERS.get(name)], pins=pins, receipt_identity=True)
        name = STARTUP[suite]
        rows[runtime_id(suite, name, startup=True)] = row(
            SIDES, {"startup": metric("ns", integer=True)},
            [suite, name, "spawn through first verified line and successful exit", "one iteration", "no warmup"], pins=pins)
    awfy["awfy/size/original-14"] = row(
        SIDES, {"stripped_bytes": metric("B", integer=True, gate={"increase": 2048, "maximum": 514_720})},
        ["GNU strip 2.46", awfy_measure.STRIP_FLAGS, awfy_measure.EXPECTED["AWFY original"], "all original checks on arm"],
        pins={"rust": PINS["resid"], "goose": PINS["goose"]})
    structure_rows = {}
    for structure, (cases, full) in structures.STRUCTURES.items():
        for case in cases:
            regions = structures.regions(structure, case)
            work = [structure, case, "equal independently computed RESULT",
                    "one READY/DONE region" if regions == 1 else f"{regions} READY/DONE regions"]
            structure_rows[f"structures/{structure}/{case}/100k"] = row(
                structures.ARMS, {"instructions": COUNTERS["instructions"]},
                work + [structures.GATED_N, "op loop user PMU"])
            structure_rows[f"structures/{structure}/{case}/full"] = row(
                structures.ARMS, {"wall": metric("ns", aggregation="median")},
                work + [full, "interleaved op loop wall"], rounds=STRUCTURE_REPEATS)
        structure_rows[f"structures/{structure}/layout"] = row(
            structures.ARMS, {"layout": metric("B/entry", gate={"percent": 0})},
            [structure, full, "held bytes per live entry", "three decimal places"])
    return {"awfy": awfy, "langarena": langarena, "structures": structure_rows}


def runtime_metrics(sample):
    if sample["status"] in ("missing-counter", "inactive-counter"):
        raise ValueError("inactive or missing PMU")
    if sample.get("verified") is not True:
        raise ValueError(f"work oracle failed ({sample['status']})")
    if sample["status"] != "ok":
        raise ValueError(sample["status"])
    if not all(receipt.counter_ready(sample, key + ":u") for key in COUNTERS):
        raise ValueError("inactive PMU")
    seconds = float(sample["seconds"] or 0)
    if seconds <= 0:
        raise ValueError("missing duration")
    return {key: sample[key] for key in COUNTERS} | {
        "wall": seconds, "peak_rss": int(sample["max_rss_kib"]) * 1024}


def evidence(path, data):
    path.write_text(json.dumps(data, sort_keys=True, default=str, allow_nan=False) + "\n")


def ordered_arms(index, arms=SIDES):
    order = tuple(side for side in ("rust", "hirsel", "goose") if side in arms)
    return order if index % 2 == 0 else order[::-1]


def cases_for(suite, directory, upstream, config):
    return list(awfy_measure.arena_rows(directory, config) if config is not None
                else awfy_measure.runtime_cases(suite, directory, upstream))


def record_runtime_suite(suite, directory, upstream, tools, *, config=None):
    fixture = receipt.runtime_fixture(suite, directory, upstream, config=config)
    return {name: receipt.runtime_case(suite, name, directory, *commands["hirsel"], fixture, tools)
            for name, commands in cases_for(suite, directory, upstream, config)}


def runtime_suite(producer, suite, directory, upstream, identities, provenance, raw, *, config=None):
    cases = cases_for(suite, directory, upstream, config)
    expected = {key for key in producer.catalog if key.startswith(suite + "/")
                and not key.startswith((suite + "/startup/", suite + "/size/"))}
    if (len(cases) != len(expected) or {runtime_id(suite, name) for name, _ in cases} != expected
            or {runtime_id(suite, name) for name in identities} != expected):
        raise ValueError(f"{suite}: fixture workloads differ from catalog")
    env = build.capped_env(raw)
    siblings = sibling_cpus(os.sched_getaffinity(0))
    for index, (name, commands) in enumerate(cases):
        for side in ordered_arms(index):
            target = raw / f"{suite}-{index}-{side}"
            command, marker = commands[side]
            identity = None
            issue, values, start = None, None, None
            try:
                pins = provenance(side, command[0])
                if side == "hirsel":
                    identity = identities[name] | {"cwd": str(directory), "line_marker": True}
                    actual = [f"./{command[0].name}", *map(str, command[1:])]
                    if (identity["argv"], identity["marker"], identity["image_sha256"]) != (
                            actual, marker.decode(), pins["image"]):
                        raise ValueError("staged execution differs from the verified build receipt")
                    start = utc()
                    sample = receipt.observe(identity, target, env, siblings, cycles=True, label=f"{suite}/{name}/{side}")
                else:
                    start = utc()
                    with smt_activity(siblings, f"{suite}/{name}/{side}") as busy:
                        sample = awfy_measure.core_measure.sample(
                            command, target, env=env, cwd=directory, cycles=True, pmu_times=True)
                    sample["smt_busy_percent"] = busy
                    sample["verified"] = awfy_measure.matches_runtime_marker((target / "stdout").read_bytes(), marker)
                end = utc()
                evidence(target / "qualification.json", dict(
                    argv=command, marker=marker.decode(), sample=sample, identity=identities[name],
                    workers=awfy_measure.MATMUL_WORKERS.get(name), affinity=sorted(os.sched_getaffinity(0))))
                values = runtime_metrics(sample)
            except (OSError, ValueError, RuntimeError, KeyError, subprocess.SubprocessError) as error:
                end, issue = utc() if start is not None else None, str(error)
                target.mkdir(exist_ok=True)
                (target / "refusal.txt").write_text(issue + "\n")
            producer.sample(runtime_id(suite, name), side, provenance(side) if issue else pins, start, end,
                            f"raw/{target.name}/" + ("refusal.txt" if issue else "qualification.json"),
                            values, reason=issue, identity=identity)


def startup_suite(producer, suite, directory, upstream, provenance, raw, *, config=None):
    name = STARTUP[suite]
    cases = (awfy_measure.arena_rows(directory, config) if config is not None
             else awfy_measure.runtime_cases(suite, directory, upstream))
    commands, = [commands for workload, commands in cases if workload == name]
    for side in ordered_arms(tuple(STARTUP).index(suite)):
        command, marker = commands[side]
        target = raw / f"{suite}-startup-{side}"
        target.mkdir()
        start = utc()
        issue, values = None, None
        try:
            pins = provenance(side, command[0])
            # posix_spawn uses cwd, and the Hirsel LangArena command takes the local fixture name.
            before = Path.cwd()
            try:
                os.chdir(directory)
                with smt_activity(sibling_cpus(os.sched_getaffinity(0)), f"{suite}/startup/{side}") as busy:
                    ns = awfy_measure.startup(list(map(str, command)), marker, target / "stdout")
            finally:
                os.chdir(before)
            end = utc()
            if ns is None or ns <= 0:
                raise ValueError("startup did not reach the verified result tag")
            values = {"startup": ns}
            evidence(target / "qualification.json", dict(argv=command, marker=marker.decode(), ns=ns,
                                                        smt_busy_percent=busy))
        except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
            end, issue = utc(), str(error)
            (target / "refusal.txt").write_text(issue + "\n")
        producer.sample(runtime_id(suite, name, startup=True), side, provenance(side) if issue else pins, start, end,
                        f"raw/{target.name}/" + ("refusal.txt" if issue else "qualification.json"), values, reason=issue)


def size_suite(producer, directory, upstream, provenance, raw, strip):
    path = raw / "awfy-size.json"
    try:
        strip_hash = build.sha256(strip)
        pins = {side: provenance(side, directory / f"{side}-harness") | {"strip": strip_hash} for side in SIDES}
        start = utc()
        with smt_activity(sibling_cpus(os.sched_getaffinity(0)), "AWFY original size checks") as busy:
            result = awfy_measure.size_board(directory, upstream, strip=strip)
        end = utc()
        # The canonical command uses the same size_board operation. Its receipt
        # identity, including the full pin IDs, travels with the evidence.
        if not re.fullmatch(r"GNU strip .*\b2\.46(?:\.0)?", result["strip_version"]):
            raise ValueError(f"canonical GNU strip 2.46 required, got {result['strip_version']!r}")
        if (tuple(result["strip_flags"]) != awfy_measure.STRIP_FLAGS
                or sorted(result["verified_workloads"]) != sorted(awfy_measure.EXPECTED["AWFY original"])):
            raise ValueError("canonical strip flags and verified original-14 workload set required")
        result["pins"] = {key: PINS[key] for key in ("awfy", "resid", "goose")}
        result["smt_busy_percent"] = busy
        evidence(path, result)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        evidence(path, {"reason": str(error)})
        producer.failed.append(f"awfy/size/original-14: {error}")
        return
    for side in SIDES:
        producer.sample("awfy/size/original-14", side, pins[side], start, end, f"raw/{path.name}",
                        {"stripped_bytes": result["images"][side]["bytes"]})


def arena_startup_fixture(directory, original):
    tasks = [dict(task, iterations=1, warmup_iterations=0, checksum=0)
             for task in receipt.read(original) if task["name"] == STARTUP["arena"]]
    if len(tasks) != 1:
        raise ValueError("missing unique LangArena startup workload")
    arena.oracle(directory, directory / "rust", tasks)
    return directory / "one-iteration.json"


def structures_metrics(observed, arm):
    _, structure, *case, kind = observed["row"].split("/")
    _, full = structures.STRUCTURES[structure]
    expected_n = structures.GATED_N if kind == "100k" else full
    if observed["n"] != expected_n:
        raise ValueError("Structures size differs from the contract")
    if kind == "layout":
        if observed["metric"] != "bytes_per_entry":
            raise ValueError("wrong Structures layout boundary")
        detail = observed["detail"][arm]
        if detail["entries"] != full or detail["bytes"] <= 0:
            raise ValueError("Structures layout oracle did not report the expected live entries")
        return {"layout": round(detail["bytes"] / full, 3)}
    repeats = STRUCTURE_REPEATS if kind == "full" else 1
    results = observed["results"]
    reference = results["rust"][-1]
    if (len(reference) != 3 or reference[0] <= 0
            or any(len(values) != repeats or any(value != reference for value in values)
                   for values in results.values())):
        raise ValueError("Structures work/checksum oracle differed across arms or repeats")
    if any(len(regions) != repeats for regions in observed["regions"].values()):
        raise ValueError("Structures READY/DONE region counts differ from the repeats")
    for regions in observed["regions"].values():
        structures.require_regions(structure, case[0], regions)
    if kind == "100k":
        if observed["metric"] != "instructions:u":
            raise ValueError("wrong Structures counter boundary")
        counter = observed["counters"][arm]
        times = {"pmu_times_ns": {"instructions:u": observed["pmu_times_ns"][arm]}}
        if (counter["counter_runtime_ns"] <= 0 or counter["counter_active_percent"] != 100
                or not receipt.counter_ready(times, "instructions:u")):
            raise ValueError("inactive Structures PMU")
        return {"instructions": observed[arm]}
    if observed["metric"] != "op_wall_ns" or len(observed["samples"][arm]) != repeats:
        raise ValueError("wrong Structures wall boundary")
    return {"wall": statistics.median(observed["samples"][arm])}


def structures_suite(producer, directory, raw, provenance, cpu, perf):
    def completed(record, windows):
        path = raw / (record["row"].replace("/", "-") + ".json")
        evidence(path, record | {"windows": windows})
        for arm, filename in structures.ARMS.items():
            start, end = windows[arm]
            utc_at = lambda stamp: datetime.fromtimestamp(stamp, timezone.utc).isoformat().replace("+00:00", "Z")
            issue, values = None, None
            try:
                values = structures_metrics(record, arm)
            except ValueError as error:
                issue = str(error)
            producer.sample(record["row"], arm, provenance(arm, directory / filename), utc_at(start), utc_at(end),
                            f"raw/{path.name}", values, reason=issue)

    def acquire_arm(repeat):
        with smt_activity(sibling_cpus({cpu}), "Structures") as busy:
            result = repeat()
        return result, busy

    launcher = ("env", "HIRSEL_MEMORY_LIMIT=2G", "HIRSEL_JOBS=1", build.ROOT / "tools/capped")
    structures.measure(directory, perf, STRUCTURE_REPEATS, cpu, None, emit=completed,
                       acquire_arm=acquire_arm, launcher=launcher)
