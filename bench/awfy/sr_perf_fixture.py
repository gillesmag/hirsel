"""One acceptance matrix shared by the measurement and receiver laws."""

from copy import deepcopy
from pathlib import Path
import sys
from uuid import UUID, uuid5

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from perf_sr import sample_event

START = "2026-11-30T01:00:00Z"
END = "2026-11-30T01:00:15Z"
REVISION = "1" * 40
DIGEST = "2" * 64
PINS = {"engine": REVISION, "image": DIGEST}
R1 = "store/r1/dev"
R1_RELEASE = "store/r1/release"
R5 = "store/r5/dev/i0"
DISK = "store/r4/release/fsync"
CONVERGENCE = "checkbox/converge/c64"
RSS = "checkbox/memory-subscribed/c64"
S4 = "keynote2/a0-off-c32"
S4_P40 = "keynote2/a0-40-c32"
METAL_CPU = "metal/a0-off-c32/place-cpu"
METAL_TPS = "metal/a0-off-c32/tps"
R1_HOST = "kiln-i9-fixture"
TOTALS = {"count": 100_000, "sum": 100_000_000_000_000, "min": 1, "changed": 128}


def input_row(row, engine, host, raw):
    times = {"started_at": START, "measured_at": END, "finished_at": "2026-11-30T08:02:00Z"}
    return (row, engine), deepcopy(dict(host=host, raw=times | raw))


def records():
    pcore = dict(class_="i9-13900-p-core-memory", id=R1_HOST, cpu_model="Intel i9-13900",
                 core_kind="p-core", cpus={"store": [2]}, kernel="7.0.0",
                 environment=DIGEST, storage="memory")
    pcore["class"] = pcore.pop("class_")
    boat = pcore | {"class": "boat-epyc-disk", "id": "boat-fixture", "core_kind": "zen",
                    "cpu_model": "EPYC", "storage": "disk", "filesystem": "ext4", "sync": "fsync"}
    epyc = boat | {"class": "epyc", "id": "kiln-epyc-fixture", "cpus": {"server": [2], "client": [4]}}
    r1 = dict(profile="dev", backend="cranelift", workload="R1", oracle_ok=True, done_result=5_000_750_000,
              runtime_profile="shipping-release-fat-lto", storage="memory",
              counts={"instructions:u": 1000, "cycles:u": 500}, active={"instructions:u": 100, "cycles:u": 100})
    commit = r1 | dict(workload="R5", storage="tmpfs", indexes=0, completed_operations=128, done_result=128)
    disk = r1 | dict(profile="release", backend="llvm", workload="R4", storage="disk", wall_ns=500_000_000,
                     counts={"instructions:k": 300}, active={"instructions:k": 100}, done_result=50_635_000)
    converge = dict(oracle_ok=True, returned=12_800, seconds=2)
    rss = dict(oracle_ok=True, connections=64, idle_rss_bytes=4096, live_rss_bytes=8192, subscribed=True)
    metal = dict(cell="a0-off-c32", warmup=5, seconds=15, durability="durable-before-client-ack",
                 failures=0, interference="PASS", totals=TOTALS, reopened_totals=TOTALS.copy())
    data = dict([
        input_row(R1, "hirsel", pcore, r1),
        input_row(R1_RELEASE, "hirsel", pcore, r1 | {"profile": "release", "backend": "llvm"}),
        input_row(R5, "hirsel", boat | {"class": "boat-epyc-tmpfs", "storage": "tmpfs",
                                      "filesystem": "tmpfs", "sync": "journal"}, commit),
        input_row(DISK, "hirsel", boat, disk),
        input_row(METAL_CPU, "hirsel", epyc, metal | dict(window="place-cpu", place_cpu_us=600, acks_through_drain=300)),
        input_row(METAL_TPS, "hirsel", epyc, metal | dict(window="tps", acks_in_window=150)),
    ])
    for engine in ("hirsel", "rust"):
        data.update([input_row(CONVERGENCE, engine, epyc, converge), input_row(RSS, engine, epyc, rss)])
    lineup = ["hirsel", "rust", "spacetimedb"]
    for row in (S4, S4_P40):
        for index, engine in enumerate(lineup):
            rounds = [
                dict(round=r, position=(index - r) % 3, cell=row.split("/")[1], engine=engine,
                     clients=32, warmup=30, seconds=300, durability="durable-before-client-ack",
                     durable_readback=True, confirmed_reads=True, verify_ok=True, interference="PASS",
                     totals=TOTALS.copy(), pre_reopen_totals=TOTALS.copy(), reopened_totals=TOTALS.copy(),
                     failures=0, tps=(90, 120, 150)[r] * (index + 1),
                     p50_ms=(3, 1, 2)[r], p99_ms=(4, 5, 9)[r])
                for r in range(3)
            ]
            data.update([input_row(row, engine, epyc, {"rounds": rounds, "lineup": lineup,
                                                     "measured_at": "2026-11-30T01:17:00Z"})])
    return data


def expected_values():
    values = {(R1, "hirsel"): {"instructions": 1000, "cycles": 500},
              (R1_RELEASE, "hirsel"): {"instructions": 1000, "cycles": 500},
              (R5, "hirsel"): {"instructions_per_commit": 7.8125, "cycles": 500},
              (DISK, "hirsel"): {"kernel_instructions": 300, "wall_seconds": 0.5},
              (METAL_CPU, "hirsel"): {"place_cpu_per_ack": 2},
              (METAL_TPS, "hirsel"): {"tps": 10}}
    for engine in ("hirsel", "rust"):
        values[CONVERGENCE, engine] = {"toggles_per_second": 6400}
        values[RSS, engine] = {"rss_per_session": 64}
    for row in (S4, S4_P40):
        for engine, tps in (("hirsel", 120), ("rust", 240), ("spacetimedb", 360)):
            values[row, engine] = {"tps": tps, "p50": 2, "p99": 5}
    return values


CASES = (
    ("reference", None, (), None, ()),
    ("profile", (R1, "hirsel"), ("raw", "profile"), "release", ("instructions", "cycles")),
    ("disk class", (DISK, "hirsel"), ("raw", "storage"), "tmpfs", ("kernel_instructions", "wall_seconds")),
    ("round count", (S4, "rust"), ("raw", "rounds"), None, ("tps", "p50", "p99")),
    ("peer durability", (S4, "spacetimedb"), ("raw", "rounds", 1, "confirmed_reads"), False, ("tps", "p50", "p99")),
    ("host booking", (R1, "hirsel"), ("host", "id"), "other-kiln-host", ("instructions", "cycles")),
    ("CPU class", (R1_RELEASE, "hirsel"), ("host", "core_kind"), "e-core", ("instructions", "cycles")),
    ("RSS denominator", (RSS, "rust"), ("raw", "connections"), 63, ("rss_per_session",)),
    ("oracle", (METAL_TPS, "hirsel"), ("raw", "reopened_totals", "sum"), 0, ("tps",)),
    ("reopen", (S4_P40, "hirsel"), ("raw", "rounds", 0, "reopened_totals"), None, ("tps", "p50", "p99")),
    ("duplicate round", (S4_P40, "rust"), ("raw", "rounds", 2, "round"), 1, ("tps", "p50", "p99")),
    ("rotation", (S4_P40, "rust"), ("raw", "rounds", 0, "position"), 2, ("tps", "p50", "p99")),
    ("counter window", (R1, "hirsel"), ("raw", "active", "cycles:u"), 99, ("cycles",)),
    ("R5 denominator", (R5, "hirsel"), ("raw", "completed_operations"), 64, ("instructions_per_commit",)),
    ("not-run", (METAL_CPU, "hirsel"), ("raw", "measured_at"), None, ("place_cpu_per_ack",)),
)


def scenario(key, path, value, removed):
    rows, expected = records(), expected_values()
    if key is not None:
        target = rows[key]
        for part in path[:-1]:
            target = target[part]
        if path == ("raw", "rounds"):
            target["rounds"].pop()
        else:
            target[path[-1]] = value
        for name in removed:
            del expected[key][name]
    return rows, expected


SHARDS = {
    R1: "r1", R1_RELEASE: "r1", DISK: "disk", R5: "journal",
}


def slot(row):
    suite = row.split("/")[0]
    return suite, SHARDS.get(row, "fixture")


def documents(rows, tickets=None):
    result = {}
    for (row, engine), data in rows.items():
        suite, shard = slot(row)
        ticket = (tickets[suite, shard] if tickets is not None else
                  dict(attempt_id=str(uuid5(UUID(int=0), f"{suite}/{shard}")), suite=suite, shard=shard,
                       commit=REVISION, catalog_revision=DIGEST, cohort="matched",
                       host_id=R1_HOST if shard == "r1" else None))
        result[row, engine] = sample_event(ticket | {"contracts": {row: DIGEST}}, row, engine,
                                           pins=PINS, evidence="fixture/evidence.json", **data)
    return result


def contract_matrix(test, collect=None):
    for change, key, path, value, removed in CASES:
        with test.subTest(change=change):
            rows, expected = scenario(key, path, value, removed)
            if collect is None:
                events = documents(rows)
                actual = {key: {name: metric["value"] for name, metric in event["metrics"].items()}
                          for key, event in events.items()}
            else:
                actual = collect(change, rows, expected)
            test.assertEqual(actual, expected)
