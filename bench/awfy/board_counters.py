"""Network, multicore and churn counter workloads."""
import csv
import io
import json
import subprocess
import sys

import build
import receipt

ROOT = build.ROOT
sys.path.insert(0, str(ROOT))
from bench.multicore import build as multicore_build, run as multicore
from bench.srtp import cost as srtp
from bench.turn import cost as turn

CAP = ROOT / "tools/capped"
JOBS = 4
ALLOCATIONS = "allocations_per_packet"
INSTRUCTIONS = "instructions_per_packet"
CHURN = "Place churn"
CHURN_ROW = "1,000 wake/refuse cycles"
RESOURCES = tuple(f"{process}_{metric}" for process in ("launcher", "platform")
                  for metric in ("fds", "threads"))
EXPECTED = {
    "RTP": ("parse/rewrite",),
    "SRTP": tuple(f"{profile}/{operation}" for profile in srtp.PROFILES
                  for operation in (srtp.ALL_OPERATIONS if profile == "gcm128" else srtp.OPERATIONS)),
    "TURN": tuple(f"{op}/{live} live" for op in turn.OPERATIONS for live in (1, turn.ALLOCATIONS_WIDE)),
    "Multicore S0": tuple(multicore.S0_SIZES),
    CHURN: (CHURN_ROW,),
}
CEILINGS = {"seconds": 600, INSTRUCTIONS: 1_000_000}
RELATIVE = (INSTRUCTIONS, "instructions")
LOW_MEMORY_ALLOCATOR = {"MIMALLOC_DISALLOW_ARENA_ALLOC": "1", "MIMALLOC_PURGE_DELAY": "0", "MALLOC_ARENA_MAX": "2"}


def fields_for(goal, row, values):
    if goal == "RTP" or (goal == "SRTP" and row.split("/")[1] in srtp.OPERATIONS) or (
            goal == "TURN" and row.endswith("/1 live")):
        return (ALLOCATIONS, INSTRUCTIONS)
    if goal in ("SRTP", "TURN"):
        return (INSTRUCTIONS,)
    if goal == "Multicore S0":
        return ("instructions", "seconds")
    return RESOURCES

def metric_valid(name, value):
    return (type(value) in (float, int) and 0 <= value < float("inf")
            and (value > 0 or name == ALLOCATIONS or name.startswith("work/")))


def add(board, goal, row, values):
    fields = fields_for(goal, row, values)
    board.row(goal, row, {"hirsel": {"status": "ok", **values}}, fields)

def limit_for(metric, sample):
    if metric == ALLOCATIONS:
        return 0
    if metric in RESOURCES:
        return sample["starting"][metric]
    return CEILINGS.get(metric)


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
