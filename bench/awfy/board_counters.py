"""Unshielded, Hirsel-only rows for the nightly board."""
import csv
from decimal import Decimal
import io
import json
from pathlib import Path
import shlex
import shutil
import sqlite3
import subprocess
import sys
import tempfile

import board_host
import build
import receipt
from measure import sample
from omap_bench import hardware_counts
import store_bench
import store_disk_bench

ROOT = build.ROOT
sys.path.insert(0, str(ROOT))
from bench.multicore import build as multicore_build, run as multicore
from bench.srtp import cost as srtp
from bench.turn import cost as turn

CAP = ROOT / "tools/capped"
BOAT = ROOT / "tools/boat-dispatch"
# A store VM lives for every tmpfs phase invocation at its deadline, the disk fsync row, upload and fetch.
STORE_VM_TTL = 900 + int(store_disk_bench.FSYNC_DEADLINE_S) + len(store_disk_bench.PROFILES) * int(sum(
    store_disk_bench.DEADLINES_S[phase] * len(store_disk_bench.phase_indexes(phase))
    for phase in store_disk_bench.PHASES))
# Wall-clock budgets in seconds. The store VM tier adds the two profiles' preparation build to the
# VM's lifetime. The whole counter tier is bounded below the sum of its stages: about an hour for the
# others on top of a store VM tier that runs to its budget.
STORE_VM_BUDGET = STORE_VM_TTL + 3600
BUDGET = STORE_VM_BUDGET + 7200
JOBS = 4
REGISTRY = "core/programs/registry"
# The writer's JSON responses, which the shipping writer entry reaches.
REGISTRY_EDIT = ("main.hirsel", 'cache_control: "no-store"', 'cache_control: "no-cache"')
# The default allocator arenas hit the 2 GiB admission limit at four jobs.
LOW_MEMORY_ALLOCATOR = {"MIMALLOC_DISALLOW_ARENA_ALLOC": "1", "MIMALLOC_PURGE_DELAY": "0", "MALLOC_ARENA_MAX": "2"}
ALLOCATIONS = "allocations_per_packet"
INSTRUCTIONS = "instructions_per_packet"
CHURN = "Place churn"
CHURN_ROW = "1,000 wake/refuse cycles"
# The Store phase fixtures run on tmpfs. The fsync row runs one phase in a directory on the VM's disk.
TMPFS_STORE = "Store phases (tmpfs)"
FSYNC_STORE = "Store fsync (disk)"
RESOURCES = tuple(f"{process}_{metric}" for process in ("launcher", "platform")
                  for metric in ("fds", "threads"))
EXPECTED = {
    "RTP": ("parse/rewrite",),
    "SRTP": tuple(f"{profile}/{operation}" for profile in srtp.PROFILES
                  for operation in (srtp.ALL_OPERATIONS if profile == "gcm128" else srtp.OPERATIONS)),
    "TURN": tuple(f"{op}/{live} live" for op in turn.OPERATIONS for live in (1, turn.ALLOCATIONS_WIDE)),
    "Memory Store": tuple(f"{profile}/{phase}" for profile in store_bench.PROFILES for phase in store_bench.EXPECTED),
    TMPFS_STORE: tuple(f"{profile}/{phase}/i{index}" for profile in store_disk_bench.PROFILES
                       for phase in store_disk_bench.PHASES for index in store_disk_bench.phase_indexes(phase)),
    FSYNC_STORE: (f"{store_disk_bench.FSYNC_PROFILE}/{store_disk_bench.FSYNC_PHASE}/i0",),
    "Multicore S0": tuple(multicore.S0_SIZES),
    "Registry release": ("cold", "edit"),
    "Registry dev": ("cold",),
    CHURN: (CHURN_ROW,),
}
# R5 commits for a fixed time, so its instructions are gated per commit (DONE reports the commit count).
PER_COMMIT = "instructions_per_commit"
# Absolute ceilings hold for every row, with or without a reference: 10 minutes of wall time for a Multicore
# or Registry build row, 1,000,000 instructions per packet, and the 2 GiB admission limit for Registry build peak RSS.
CEILINGS = {"seconds": 600, INSTRUCTIONS: 1_000_000, "peak_rss_kib": 2 * 1024 * 1024}
RELATIVE = (INSTRUCTIONS, "instructions", PER_COMMIT, "peak_rss_kib")
# Reported and trended by the history detector, never gated here.
TRENDED = ("wall_seconds", "kernel_instructions")
NOTE = ("The unshielded tier gates instructions (per commit for R5) at +2% and Registry build peak RSS at +5% over the "
        "promoted baseline, or over the newest history value when no baseline has the row, packet allocations at "
        "zero, launcher and platform FDs and threads at their starting counts, and every row under its absolute "
        "ceiling (600 s wall time, 1,000,000 instructions per packet, 2 GiB Registry build peak RSS). Store phases run on "
        "tmpfs and also count cycles, cache misses and dTLB load misses as trends. The disk fsync row's wall time "
        "and kernel instructions and Registry build work are trends.")


def fields_for(goal, row, values):
    if goal == "RTP" or (goal == "SRTP" and row.split("/")[1] in srtp.OPERATIONS) or (
            goal == "TURN" and row.endswith("/1 live")):
        return (ALLOCATIONS, INSTRUCTIONS)
    if goal in ("SRTP", "TURN"):
        return (INSTRUCTIONS,)
    if goal in ("Memory Store", TMPFS_STORE):
        return (PER_COMMIT,) if row.split("/")[1] == "R5" else ("instructions",)
    if goal == FSYNC_STORE:
        return TRENDED
    if goal == "Multicore S0":
        return ("instructions", "seconds")
    if goal in ("Registry dev", "Registry release"):
        return ("instructions", "peak_rss_kib", "seconds",
                *sorted(name for name in values if name.startswith("work/")))
    return RESOURCES


def metric_valid(name, value):
    return (type(value) in (float, int) and 0 <= value < float("inf")
            and (value > 0 or name == ALLOCATIONS or name.startswith("work/")))


def add(board, goal, row, values):
    fields = fields_for(goal, row, values)
    board.row(goal, row, {"hirsel": {"status": "ok", **values}}, fields)


def limit_for(metric, sample, previous):
    if metric == ALLOCATIONS:
        return 0
    if metric in RESOURCES:
        return sample["starting"][metric]
    ceiling = CEILINGS.get(metric)
    if metric in RELATIVE and previous is not None and metric in previous:
        percent = receipt.RSS_LIMIT if metric == "peak_rss_kib" else receipt.INSTRUCTION_LIMIT
        relative = Decimal(str(previous[metric])) * (1 + Decimal(percent) / 100)
        return relative if ceiling is None else min(relative, Decimal(ceiling))
    return None if ceiling is None else Decimal(ceiling)


def recent_values(path, commit):
    """Newest history.sqlite value of each counter row measured at another commit, complete board or not."""
    if path is None or not path.exists():
        return {}
    try:
        db = sqlite3.connect(f"{path.resolve().as_uri()}?mode=ro", uri=True)
        try:
            found = db.execute("SELECT samples.goal, samples.row, samples.metric, samples.value FROM samples "
                               "JOIN runs ON runs.name = samples.run WHERE samples.side = 'hirsel' "
                               "AND runs.commit_sha IS NOT ? ORDER BY runs.started", (commit,)).fetchall()
        finally:
            db.close()
    except sqlite3.Error as error:
        raise ValueError(f"{path}: {error}") from error
    values = {}
    for goal, row, metric, value in found:
        if goal in EXPECTED and metric in RELATIVE and metric_valid(metric, value):
            values.setdefault((goal, row), {})[metric] = value
    return values


def compare(report, baseline=None, history=None):
    prior = {}
    current = [row for row in report["rows"] if row["goal"] in EXPECTED]
    if baseline is not None:
        prior = {(row["goal"], row["row"]): row for row in baseline["rows"] if row["goal"] in EXPECTED}
        # Compare every counter the promoted run was required to collect. A new row
        # starts with its absolute ceiling and any available history.
        current_keys = {(goal, name) for goal, names in EXPECTED.items() for name in names}
        required = {(row["goal"], row["row"]) for row in baseline["expected_rows"] if row["goal"] in EXPECTED}
        previous_keys = current_keys - {("Registry dev", "cold")}
        if (prior.keys() != required
                or (prior and (required not in (previous_keys, current_keys)
                               or baseline["counter_identity"] != report["counter_identity"]))):
            raise ValueError("nightly counter baseline has a different workload or host identity")
    gates = []
    for row in current:
        if row["status"] != "ok":
            continue
        goal, name = row["goal"], row["row"]
        sample = row["samples"]["hirsel"]
        previous = prior.get((goal, name))
        if previous:
            if previous["status"] != "ok":
                raise ValueError(f"{goal}/{name}: incomplete nightly counter baseline")
            previous = previous["samples"]["hirsel"]
        else:
            previous = (history or {}).get((goal, name))
        for metric in row["metrics"]:
            if metric.startswith("work/") or metric in TRENDED:
                continue
            if metric in RELATIVE and metric in (previous or {}) and not metric_valid(metric, previous[metric]):
                raise ValueError(f"{goal}/{name}/{metric}: invalid nightly counter baseline")
            limit = limit_for(metric, sample, previous)
            value = sample[metric]
            if limit is None:
                status = "baseline-needed"
            else:
                status = "fail" if Decimal(str(value)) > limit else "pass"
            gates.append(dict(goal=goal, row=name, metric=metric, value=value,
                              limit=float(limit) if limit is not None else None, status=status))
    return gates


def identity():
    return {"cpu_model": board_host.facts(())["cpu_model"], "jobs": JOBS,
            "registry_allocator": LOW_MEMORY_ALLOCATOR, "registry_edit": list(REGISTRY_EDIT), "version": 3}


def run_script(path, out, env, *args, allow_gate_fail=False):
    out.parent.mkdir(parents=True, exist_ok=True)
    with out.with_suffix(".log").open("w") as log:
        result = subprocess.run([sys.executable, ROOT / path, *args], cwd=ROOT, env=env,
                                stdout=subprocess.PIPE, stderr=log, text=True)
    out.with_suffix(".stdout").write_text(result.stdout)
    if result.returncode not in ((0, 1) if allow_gate_fail else (0,)):
        raise RuntimeError(f"{path}: exit {result.returncode}. See {out.with_suffix('.log')}")
    return result.stdout


def rtp_row(board, out, env):
    script = "bench/rtp/cost.py"
    run_script(script, out, env, out, "--build-only")
    values = {}
    for mode, metric in (("allocations", ALLOCATIONS), ("instructions", INSTRUCTIONS)):
        output = run_script(script, out.with_name(f"rtp-{mode}"), env,
                            out, "--skip-build", "--mode", mode, allow_gate_fail=mode == "allocations")
        key, value = output.strip().split()
        if key != metric:
            raise ValueError(f"RTP/{mode}: missing {metric}")
        values[key] = float(value)
    add(board, "RTP", EXPECTED["RTP"][0], values)


def media_rows(board, out, env, goal, *options):
    name = goal.lower()
    script = f"bench/{name}/cost.py"
    run_script(script, out.with_name(f"{name}-build"), env, out, *options, "--build-only")
    output = run_script(script, out, env, out, *options, "--skip-build", allow_gate_fail=True)
    for row in csv.DictReader(io.StringIO(output)):
        label = (f"{row['profile']}/{row['operation']}" if goal == "SRTP"
                 else f"{row['operation']}/{row['allocations_live']} live")
        add(board, goal, label, {key: float(row[key]) for key in (ALLOCATIONS, INSTRUCTIONS) if row[key]})


def store_rows(board, out, env, artifacts, goal, name, *options):
    # The stores are phase fixtures on tmpfs; the fsync row is the one real-disk measurement.
    with tempfile.TemporaryDirectory(prefix="hirsel-board-store-", dir="/dev/shm") as scratch:
        work = Path(scratch)
        script = f"core/tools/{name}.py"
        flags = ("--out", work, "--artifacts", artifacts, "--unshielded", *options)
        run_script(script, out.with_name(f"{out.name}-build"), env, *flags, "--prepare")
        run_script(script, out, env, *flags, "--measure", allow_gate_fail=True)
        samples = receipt.read(work / "samples.json")
    store_samples(board, out, goal, samples)


def store_vm_rows(board, out, env, artifacts):
    """Compile here and measure on a Boat VM: store benches never run on the shared build host.

    The binaries bake their host directory, so the guest copies the prepared work directory to
    the same absolute path, on its own tmpfs like the local fixtures the phase deadlines assume.
    The fsync row then points that host directory at Boat's disk-backed job scratch and
    runs release R4 (10,000 durable commits) pinned to the VM's last core, counting kernel
    instructions beside wall time. It runs after the tmpfs phases so their exit status stands.
    """
    with tempfile.TemporaryDirectory(prefix="hirsel-board-store-disk-", dir="/dev/shm") as scratch:
        scratch = Path(scratch)
        work = scratch / "work"
        script = "core/tools/store_disk_bench.py"
        run_script(script, out.with_name(f"{out.name}-build"), env, "--out", work, "--artifacts", artifacts,
                   "--unshielded", "--prepare")
        bundle = scratch / "bundle"
        tracked = subprocess.check_output(["git", "ls-files", "-z", "--", "core/tools/*.py", "tools/*.py", "tools/capped"],
                                          cwd=ROOT, text=True)
        for name in [*filter(None, tracked.split("\0")), *(f"work/{name}" for name in
                                                            ("dev", "release", "environment.json"))]:
            (bundle / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(scratch / name if name.startswith("work/") else ROOT / name, bundle / name)
        shutil.copy2(artifacts, bundle / "artifacts.json")
        guest = shlex.quote(str(work))
        bench = (f"env HIRSEL_MEMORY_LIMIT=2G HIRSEL_JOBS={JOBS} LC_ALL=C python3 {script} --out {guest} "
                 f"--artifacts artifacts.json --unshielded --measure")
        command = (f"sudo -n sysctl -q kernel.perf_event_paranoid=1 && mkdir -p {guest} && cp -a work/. {guest}/ && "
                   f"{{ {bench}; status=$?; cp {guest}/samples.json work/ || exit; "
                   # The job directory is the VM's disk-backed scratch; refuse to call tmpfs a disk.
                   f"disk=\"$HIRSEL_BOAT_DISK_TMPDIR/disk-host\" && mkdir \"$disk\" && "
                   f"[ \"$(stat -f -c %T \"$disk\")\" != tmpfs ] && rm -rf {guest}/host && ln -s \"$disk\" {guest}/host && "
                   f"taskset -c \"$(($(nproc) - 1))\" {bench} --fsync; cp {guest}/samples-fsync.json work/; "
                   f"exit $status; }}")
        failure = None
        try:
            run_script(BOAT, out, env, "--ttl", str(STORE_VM_TTL), "--log-dir", out.with_name(f"{out.name}-boat-logs"),
                       "--bundle-cache", scratch / "cache", "--fetch", f"work/samples.json:{out}",
                       "--fetch", f"work/samples-fsync.json:{out}", "board-store-disk", bundle, command,
                       allow_gate_fail=True)
        except RuntimeError as error:
            failure = error
    # The guest rewrites its samples after every rung: a failed tier still reports the rungs it finished.
    if failure is None or (out / "samples.json").exists():
        fsync = receipt.read(out / "samples-fsync.json") if (out / "samples-fsync.json").exists() else []
        store_samples(board, out, TMPFS_STORE, receipt.read(out / "samples.json"))
        store_samples(board, out.with_name(f"{out.name}-fsync"), FSYNC_STORE, fsync)
    if failure is not None:
        raise failure


def store_values(goal, row):
    if goal == FSYNC_STORE:
        return {"wall_seconds": row["wall_ns"] / 1e9, "kernel_instructions": row["kernel_instructions"]}
    # Cycles and cache and dTLB misses ride beside the gated instructions as history trends.
    if row["workload"] == "R5":
        return {PER_COMMIT: row["instructions"] / row["done_result"], **hardware_counts(row)}
    return {"instructions": row["instructions"], **hardware_counts(row)}


def store_samples(board, out, goal, samples):
    receipt.write(out.with_suffix(".json"), samples)
    for row in samples:
        label = f"{row['profile']}/{row['workload']}"
        if goal != "Memory Store":
            label += f"/i{row['indexes']}"
        if not row["complete"] or row["instruction_active_percent"] != 100:
            board.row(goal, label, {"hirsel": {"status": row["censored"] or "inactive-counter"}},
                      fields_for(goal, label, {}))
        else:
            add(board, goal, label, store_values(goal, row))


def multicore_rows(board, out, env, artifacts):
    bins = out / "bins"
    bins.mkdir(parents=True)
    if not multicore_build.build_hirsel(bins, artifacts["compiler"], artifacts["runtime"],
                                       "llvm", s0=True, jobs=JOBS):
        raise RuntimeError(f"Multicore S0 build failed. See {bins}")
    run_script("bench/multicore/run.py", out, env, "--bins", bins, "--out", out / "samples",
               "--s0", "--languages", "Hirsel", "--unshielded", allow_gate_fail=True)
    for row in receipt.read(out / "samples/samples.json"):
        if row["status"] == "ok" and row["instruction_active_percent"] == 100:
            add(board, "Multicore S0", row["case"], {"instructions": row["instructions"], "seconds": row["seconds"]})
        else:
            status = "inactive-counter" if row["status"] == "ok" else row["status"]
            board.row("Multicore S0", row["case"], {"hirsel": {"status": status}}, ("instructions", "seconds"))


def registry_closure(source):
    """The registry package and the sibling path packages it depends on."""
    names, pending = set(), [source / REGISTRY]
    while pending:
        package = pending.pop().resolve()
        if package.name in names:
            continue
        names.add(package.name)
        manifest = (package / "hirsel.hcfg").read_text()
        pending += [package / part.split('"')[0] for part in manifest.split('path: "')[1:]]
    return sorted(names)


def registry_phase(board, out, env, toolchain, goal, phase, source, cold_parts=None):
    registry_env = env | LOW_MEMORY_ALLOCATOR | {"XDG_CACHE_HOME": str(out / "cache"),
                                                 "XDG_DATA_HOME": str(out / "xdg"), "HIRSEL_DAEMON": "off"}
    image = out / "registry"
    metrics = out / f"{phase}-metrics.json"
    target = out / phase
    keys = out / "keys"
    # The shipping writer entry and grants (deploy/pkg/build.sh), with local key paths.
    command = [toolchain / "hirsel", "build", source / REGISTRY,
               *(["--release"] if goal == "Registry release" else []), "--json",
               "--entry", "hirsel.ai/registry@1/main/static_main", "--set", "build.root_limit=4294967296",
               "--dir", out / "config", "--grant", "Compiler", "--grant", "Clock", "--grant", "Random",
               "--grant", "Tasks", "--grant", "Net=Listen 127.0.0.1/32 8111-8111;Connect 0.0.0.0/0 1-65535 public;"
               "Connect ::/0 1-65535 public;Resolve *;Tls * 1-65535 System",
               "--grant", "Env=AWS_ACCESS_KEY_ID", "--grant", "Secret:bucket_secret=env:AWS_SECRET_ACCESS_KEY kdf",
               "--grant", f"Secret:release_signer=file:{keys}/log sign(ed25519)",
               "--grant", f"Secret:status_signer=file:{keys}/status sign(ed25519)",
               "--metrics", metrics, "--store", out / "work", "-o", image]
    result = sample(command, target, compiler_only=True, env=registry_env, cwd=out,
                    pmu_times=True, unshielded=True)
    if result["status"] != "ok":
        raise ValueError(f"Registry {phase}: {result['status']}. See {target}")
    if not receipt.counter_ready(result, "instructions:u"):
        raise ValueError(f"Registry {phase}: inactive instruction counter. See {target}")
    build_result = build.hirsel_build_evidence(target / "stdout", False, None, image, out)
    if not build_result["rebuilt"] or build_result["release_std_lowered"] != 0:
        raise ValueError(f"Registry {phase}: expected a fresh link, compiled parts and shipped std. See {target}")
    counts = receipt.read(metrics)["counters"]
    if not counts or any(type(value) is not int or value < 0 for value in counts.values()):
        raise ValueError(f"Registry {phase}: invalid work counters")
    parts = build_result["compiled_parts"]
    values = {"instructions": result["instructions"], "peak_rss_kib": result["max_rss_kib"],
              "seconds": float(result["seconds"]), "work/compiled_parts": parts,
              **{f"work/{key}": value for key, value in counts.items()}}
    if cold_parts is not None:
        values["work/edit_parts_pct_of_cold"] = 100 * parts / cold_parts
    add(board, goal, phase, values)
    return parts


def registry_rows(board, out, env, toolchain, goal):
    for directory in ("config", "keys"):
        (out / directory).mkdir(parents=True)
    cold_parts = registry_phase(board, out, env, toolchain, goal, "cold", ROOT)
    if goal == "Registry dev":
        return
    # The edit lands in a scratch copy of the package closure, never in the repository tree.
    scratch = out / "edit-source"
    closure = registry_closure(ROOT)
    for name in closure:
        shutil.copytree(ROOT / "core/programs" / name, scratch / "core/programs" / name)
    # Path dependencies resolve only between members of one workspace.
    members = "".join(f'        "{name}",\n' for name in closure)
    (scratch / "core/programs/hirsel.hcfg").write_text(f"pkg_v1.Workspace(\n    members: [\n{members}    ],\n)\n")
    name, old, new = REGISTRY_EDIT
    edited = scratch / REGISTRY / name
    before = edited.read_text()
    if before.count(old) != 1:
        raise ValueError(f"Registry edit no longer matches: {old}")
    edited.write_text(before.replace(old, new))
    (out / "registry").unlink()
    registry_phase(board, out, env, toolchain, goal, "edit", scratch, cold_parts)


def churn_row(board, out, env, toolchain):
    result = out.with_suffix(".json")
    scope = out.with_suffix(".scope.json")
    # Genesis assembles the place inside this same 2 GiB scope.
    env = env | LOW_MEMORY_ALLOCATOR
    with out.with_suffix(".log").open("w") as log:
        subprocess.run([CAP, "--stats", scope, sys.executable, ROOT / "bench/place-density/run.py",
                        "--hirsel", toolchain / "hirsel", "--churn", result], cwd=ROOT,
                       env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    raw = receipt.read(result)
    memory_events = receipt.read(scope)["memory_events"]
    receipt.write(result, raw | {"memory_events": memory_events})
    if raw["cycles"] != 1000:
        raise ValueError("Place churn did not complete 1,000 cycles")
    start, end = ({f"{process}_{metric}": value
                   for process, counts in zip(("launcher", "platform"), raw[tag], strict=True)
                   for metric, value in counts.items()} for tag in ("before", "after"))
    if start.keys() != set(RESOURCES) or not all(type(value) is int and value > 0 for value in start.values()):
        raise ValueError("Place churn missing valid resource starting counts")
    add(board, CHURN, CHURN_ROW, end | {"starting": start, "cycles": raw["cycles"],
                                       "memory_events": memory_events})


def collect(board, artifact_file, artifacts, toolchain):
    """The unshielded counter rows. `toolchain` is the //:hirsel-toolchain bundle the nightly wrapper
    built, or None when that build failed: the rows that do not need it still run, and it is never rebuilt."""
    out = board.out / "counters"
    out.mkdir()
    env = build.capped_env(out, "2G", str(JOBS)) | {"LC_ALL": "C"}
    board.report["counter_identity"] = identity()
    board.attempt("RTP counters", rtp_row, board, out / "rtp", env, budget=900, goals=("RTP",))
    board.attempt("SRTP counters", media_rows, board, out / "srtp", env, "SRTP", "--mode", "both",
                  budget=900, goals=("SRTP",))
    board.attempt("TURN counters", media_rows, board, out / "turn", env, "TURN", "--counters-only",
                  budget=900, goals=("TURN",))
    board.attempt("Memory Store counters", store_rows, board, out / "store", env,
                  artifact_file, "Memory Store", "store_bench", "--only-language", "hirsel",
                  budget=7200, goals=("Memory Store",))
    board.attempt("Store VM counters", store_vm_rows, board, out / "store-disk", env, artifact_file,
                  budget=STORE_VM_BUDGET, goals=(TMPFS_STORE, FSYNC_STORE))
    board.attempt("Multicore S0 counters", multicore_rows, board, out / "s0", env, artifacts,
                  budget=3600, goals=("Multicore S0",))
    if toolchain is None:
        board.fail("Counter toolchain", "no //:hirsel-toolchain bundle: its build failed", ("Registry release", "Registry dev", CHURN))
    else:
        for goal, directory in (("Registry release", "registry"), ("Registry dev", "registry-dev")):
            board.attempt(f"{goal} counters", registry_rows, board, out / directory, env, toolchain, goal,
                          budget=3600, goals=(goal,))
        board.attempt("Place churn counters", churn_row, board, out / "place-churn", env, toolchain,
                      budget=1800, goals=(CHURN,))
