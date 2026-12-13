"""Refusal cases of the nightly i9 pair path. Run with python3 tools/tests/perf_nightly.py.

Every receipt, plan, kit and ledger is built by hand here. Expected outcomes follow from the rules, never from
a run of the code under test."""
from contextlib import redirect_stdout
from datetime import datetime, timedelta, timezone
from hashlib import sha256
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import io
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[2]
for directory in ("tools", "core/tools", "bench/awfy"):
    sys.path.insert(0, str(ROOT / directory))
HOST = "i9-box"
os.environ["HIRSEL_I9_HOST"] = HOST

from arena import group, root_mib  # noqa: E402
import awfy_measure  # noqa: E402
from perf_board import nightly  # noqa: E402
from perf_language import PINS, cases_for  # noqa: E402
import perf_pair  # noqa: E402
from perf_pair import core_std_bench, cross_place_bench  # noqa: E402
from perf_board import controller, planner, render, wire  # noqa: E402

loader = SourceFileLoader("perf_i9_lease", str(ROOT / "tools/perf-i9-lease"))
lease_tool = module_from_spec(spec_from_loader(loader.name, loader))
loader.exec_module(lease_tool)

BASE, HEAD = "b" * 40, "c" * 40
NIGHT = "2026-12-08"
BOOT = str(uuid4())
E1, E2 = "e1" * 32, "e2" * 32
RELEASE = {"compiler_sha256": "1" * 64, "runtime_archive_sha256": "2" * 64}
PLATFORM = "//tools/buck2:release"


def digest_file(path):
    return sha256(path.read_bytes()).hexdigest()


def executable(path, commit):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"#!/bin/sh\n# built at {commit}\n")
    path.chmod(0o755)


def lock(kit, suite, peers, identities, release, listed):
    files = {path.relative_to(kit).as_posix(): digest_file(path) for path in listed}
    (kit / "kit.json").write_text(json.dumps({"suite": suite, "peers": peers, "release": release, "files": files,
                                              "identities": identities}, sort_keys=True))


def suite_identities(suite, directory, upstream, config):
    identities = {}
    for case, commands in cases_for(suite, directory, upstream, config):
        command, marker = commands["hirsel"]
        identities[case] = {"argv": [f"./{command[0].name}", *map(str, command[1:])], "marker": marker.decode(),
                            "image_sha256": digest_file(command[0]), "mode": "release", "flags": ["--release"],
                            "build_record": {"flags": ["--release"], "accepted": True, "linked": True},
                            "fixture_sha256": "3" * 64, **RELEASE}
    return identities


def awfy_kit(kit, commit):
    upstream = kit / "upstream"
    (upstream / "benchmarks/JavaScript").mkdir(parents=True)
    (upstream / "rebench.conf").write_text("".join(
        f"            - {name}:\n                extra_args: {index + 1}\n"
        for index, name in enumerate(awfy_measure.EXPECTED["AWFY original"])) + "# VMs have a name\n")
    (upstream / "benchmarks/JavaScript/json.js").write_text('const RAP_BENCHMARK_MINIFIED = "{}";\n')
    images = [kit / "awfy" / name for name in ("hirsel-harness", "hirsel-pools", "hirsel-pool_index")]
    for image in images:
        executable(image, commit)
    identities = {suite: suite_identities(suite, kit / "awfy", upstream, None) for suite in ("awfy", "pool")}
    lock(kit, "awfy", {"awfy": PINS["awfy"]}, identities, RELEASE, images)


def langarena_kit(kit, commit):
    names = awfy_measure.EXPECTED["LangArena"]
    config = kit / "arena/run.js"
    config.parent.mkdir(parents=True)
    config.write_text(json.dumps([{"name": name, "checksum": 7} for name in names]))
    images = sorted({kit / "arena" / f"{group(name)}-{root_mib(name)}" for name in names})
    for image in images:
        executable(image, commit)
    identities = {"arena": suite_identities("arena", kit / "arena", None, config)}
    lock(kit, "langarena", {"langarena": PINS["langarena"]}, identities, RELEASE, images)


def frames_kit(kit, commit):
    images = [kit / "frames/place", kit / "frames/corpus"]
    for image in images:
        executable(image, commit)
    # One file kit.json does not name, so a removed unlisted file is a case of its own.
    (kit / "frames/notes").write_text("unlisted\n")
    identity = {"mode": "release", "timing": "hirsel.frame-timing/2",
                "place": {"image_sha256": digest_file(images[0]), "grants": ["Clock", "Stdin", "Stdout"],
                          "flags": ["--release", "--dir", "."]},
                "client": {"image_sha256": digest_file(images[1]), "rustc_sha256": "4" * 64,
                           "flags": ["--edition=2024"]}}
    lock(kit, "frames", {}, {"frames": identity}, RELEASE, images)


def cross_place_kit(kit, commit):
    images = [kit / "toolchain/hirsel", kit / "probe"]
    for image in images:
        executable(image, commit)
    recipes = kit / "recipes.json"
    recipes.write_text(json.dumps({"caller": "4" * 64, "callee": "5" * 64}))
    manifest = {"suite": "cross-place", "peers": {}, "identities": cross_place_bench.METHOD,
                "files": {p.relative_to(kit).as_posix(): digest_file(p) for p in [*images, recipes]}}
    (kit / "kit.json").write_text(json.dumps(manifest))


def core_std_kit(kit, commit):
    images = [kit / image for image in core_std_bench.ARMS.values()]
    for image in images:
        executable(image, commit)
    manifest = {"suite": "core-std", "peers": {}, "identities": core_std_bench.METHOD,
                "files": {p.relative_to(kit).as_posix(): digest_file(p) for p in images}}
    (kit / "kit.json").write_text(json.dumps(manifest))


KITS = {"awfy": awfy_kit, "langarena": langarena_kit, "frames": frames_kit, "cross-place": cross_place_kit,
        "core-std": core_std_kit}


def produce(plans, commit):
    """Kits for `commit` under `plans/<commit>/`, as the planner pins them: {name: plan asset}."""
    assets = {}
    for name, make in KITS.items():
        relative = Path(commit[:8], name, "kit")
        kit = plans / relative
        kit.mkdir(parents=True)
        make(kit, commit)
        assets[name] = {"path": relative.as_posix(), "tree": perf_pair.tree_digest(kit),
                        "manifest": digest_file(kit / "kit.json"), "action": "5" * 64,
                        "producer": str(uuid4()), "source_commit": commit}
    return assets


def write_plan(plans, base_assets, head_assets, base=BASE, head=HEAD):
    plan = plans / f"plan-{uuid4()}.json"
    plan.write_text(json.dumps({
        "lease": str(uuid4()), "order": ["base", "head"],
        "reservation": {"cpus": {"measure": [4]}, "hostname": HOST, "slice": "hirsel_perf.slice", "physical": True},
        "arms": {"base": {"commit": base, "kits": base_assets}, "head": {"commit": head, "kits": head_assets}}}))
    return plan


class PairInputsTest(unittest.TestCase):
    """R1 to R3: preflight of a BASE/HEAD plan that differs from an accepted plan only by the defect."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.plans = Path(temporary.name)
        self.base = produce(self.plans, BASE)
        self.head = produce(self.plans, HEAD)
        accepted = perf_pair.acquire(write_plan(self.plans, self.base, self.head), None, preflight=True)
        self.assertEqual((accepted["base"], accepted["head"]), (BASE, HEAD))

    def refused(self, head, pattern):
        plan = write_plan(self.plans, self.base, head)
        with self.assertRaisesRegex(ValueError, pattern):
            perf_pair.acquire(plan, None, preflight=True)

    def test_cross_place_kit_includes_both_paired_rows(self):
        _, cases = perf_pair.inputs(self.plans, {"commit": HEAD, "kits": self.head})
        self.assertEqual([row for row in cases if row.startswith("cross-place/")],
                         ["cross-place/read-only", "cross-place/recovered-write"])
        self.assertIn("frames/240hz/over_budget", cases)
        self.assertIn("awfy/Richards", cases)
        kit = self.plans / self.head["cross-place"]["path"]
        (kit / "probe").write_text("different image")
        self.refused(self.head, "tree")

    def test_r1_head_arm_pointing_at_the_base_frames_kit_is_refused(self):
        # Bug: the planner cross-wires kit directories and the night reports base against base as no regression.
        self.refused(self.head | {"frames": self.head["frames"] | {"path": self.base["frames"]["path"]}},
                     "manifest|tree")

    def test_r2_frames_kit_built_for_another_commit_is_refused(self):
        # Bug: the Frames kit is added outside the per-kit pin loop and escapes the source check.
        self.refused(self.head | {"frames": self.head["frames"] | {"source_commit": BASE}}, "source commit")

    def test_r3_kit_tree_changed_after_production_is_refused(self):
        # Bug: staging over a leftover directory, or a row writing into its cwd, leaves the box measuring a tree
        # Kiln did not build; the per-file check reads only the files kit.json names.
        kit = self.plans / self.head["frames"]["path"]
        (kit / "frames/leftover").write_text("staged over an old directory\n")
        self.refused(self.head, "tree")
        (kit / "frames/leftover").unlink()
        (kit / "frames/notes").unlink()
        self.refused(self.head, "tree")


def sample(contract, metrics=None, outcome="ok"):
    if outcome != "ok":
        return {"contract": contract, "outcome": outcome, "reason": "the workload failed"}
    return {"contract": contract, "outcome": "ok", "metrics": metrics}


RATIO = {"wall": 1.0, "cycles": 1000, "peak_rss": 4096, "instructions": 1000}


def receipt(index, base_samples, head_samples, environment=E1, boot=BOOT):
    """A sealed A/B receipt of window `index` of NIGHT, 10 minutes after the previous window."""
    start = datetime(2026, 12, 8, 20, tzinfo=timezone.utc) + timedelta(minutes=10 * index)
    stamp = lambda moment: moment.isoformat().replace("+00:00", "Z")  # noqa: E731
    return {"schema": nightly.PAIR_SCHEMA, "lease": str(uuid4()), "base": BASE, "head": HEAD, "mode": "ab",
            "host": HOST, "boot": boot, "environment": environment, "started_at": stamp(start),
            "restored_at": stamp(start + timedelta(minutes=4)),
            "order": ["base", "head"] if index % 2 == 0 else ["head", "base"], "released": True,
            "arms": {"base": {"kit_sha256": "7" * 64, "release_platform": PLATFORM, "samples": base_samples},
                     "head": {"kit_sha256": "8" * 64, "release_platform": PLATFORM, "samples": head_samples}}}


class Night:
    """A nightly STATE with an anchor at BASE and an admission ledger."""

    def __init__(self, test, admission):
        temporary = tempfile.TemporaryDirectory()
        test.addCleanup(temporary.cleanup)
        self.state = Path(temporary.name)
        self.root = self.state / "nightly"
        (self.root / "nights").mkdir(parents=True)
        (self.root / "nights/2026-12-07.json").write_text(json.dumps(
            {"night": "2026-12-07", "base": "a" * 40, "head": BASE, "outcome": "complete", "failures": {}}))
        (self.root / "admission.json").write_text(json.dumps({
            row: {"contract": contract, "environment": environment, "spreads": spreads, "bound": bound,
                  "controls": ["6" * 64] * 3, "generation": "2026-12-01T20:00:00Z"}
            for row, (contract, environment, spreads, bound) in admission.items()}))
        self.files = []

    def window(self, index, base_samples, head_samples, environment=E1):
        path = self.state / f"pair-{index}.json"
        path.write_text(json.dumps(receipt(index, base_samples, head_samples, environment)))
        self.files.append(path)

    def record(self, outcome="complete"):
        return nightly.summarize(self.state, NIGHT, BASE, HEAD, outcome, self.files)

    def admitted(self):
        return json.loads((self.root / "admission.json").read_text())


ROW, OTHER, COUNTED = "awfy/Richards", "awfy/Towers", "frames/240hz/over_budget"
C1, C2 = "c1" * 32, "c2" * 32


class CrossPlaceTest(unittest.TestCase):
    @staticmethod
    def trace():
        return ("read 1000 3000 7\nread 4000 7000 7\n"
                "write 10000 12000 15000 18000 19 21 9 3\n"
                "write 20000 23000 28000 31000 24 26 10 4\ndone 3\n")

    def test_probe_parser_refuses_partial_or_invalid_commit_and_time_sequences(self):
        trace = self.trace()
        for bad in (trace.removesuffix("done 3\n"), trace.replace("7000 7", "7000 8"),
                    trace.replace("19 21", "19 20"), trace.replace("26 10", "26 12"),
                    trace.replace("23000 28000", "28000 23000")):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                cross_place_bench.parse(bad, 2, 1)

    def test_cross_place_receipts_render_every_carrier_beside_existing_rows(self):
        read, write = "cross-place/read-only", "cross-place/recovered-write"
        lines = cross_place_bench.parse(self.trace(), 2, 1)
        self.assertEqual(lines[read], {"p50_ns": 2000, "p99_ns": 3000})
        self.assertEqual(lines[write], {
            "p50_ns": 8000, "p99_ns": 11000, "caller_started_p50_ns": 2000,
            "callee_wire_p50_ns": 3000, "caller_fold_p50_ns": 3000,
            "transport_p50_ns": 2000, "durable_path_p50_ns": 6000,
        })
        scaled = [{row: {name: val * k for name, val in parts.items()} for row, parts in lines.items()} for k in (2, 3)]
        with (tempfile.TemporaryDirectory() as output,
              mock.patch.object(cross_place_bench, "session", side_effect=[lines, *scaled])):
            observed = cross_place_bench.observe(None, Path(output) / "raw", {})
        metrics = {row: value["metrics"] for row, value in observed.items()}
        metrics.update({ROW: RATIO, COUNTED: {"over": 0, "missed_arrivals": 0}})
        night = Night(self, {row: (C1, E1, dict.fromkeys(fields, 0), 0.03)
                             for row, fields in metrics.items()})
        samples = {row: sample(C1, fields) for row, fields in metrics.items()}
        for index in range(nightly.PAIR_COUNT):
            night.window(index, samples, samples)
        record = night.record()
        self.assertEqual((record["admitted"], record["measured"]), (4, 4))
        self.assertEqual(record["families"]["cross-place"], {"rows": 2, "paired": 2})
        self.assertEqual(record["cross_place"], {read: metrics[read], write: metrics[write]})
        page = render.nightly(night.state)
        self.assertIn("Frames 1/1 paired, 0 over budget", page)
        self.assertIn("| Cross-Place read-only call | 2.0 / 3.0 µs | 4.0 / 6.0 µs | 6.0 / 9.0 µs |", page)
        self.assertIn("| Cross-Place recovered write | 8.0 / 11.0 µs | 16.0 / 22.0 µs | 24.0 / 33.0 µs |", page)

    def test_cross_place_admission_requires_valid_windows_for_every_carrier(self):
        night = Night(self, {})
        row = "cross-place/read-only"
        reading = {"tier0_p50_ns": 2000, "tier0_p99_ns": 3000, "tier1_p50_ns": 3000, "tier1_p99_ns": 4000,
                   "public_p50_ns": 4000, "public_p99_ns": 6000}
        samples = {row: sample(C1, reading)}
        for index in range(nightly.QUALIFY_COUNT):
            control = receipt(index, samples, samples)
            control.update(head=BASE, mode="aa")
            control["arms"]["head"]["kit_sha256"] = control["arms"]["base"]["kit_sha256"]
            path = night.state / f"control-{index}.json"
            path.write_bytes(wire.canonical(control))
            night.files.append(path)
        reading["public_p99_ns"] = 3999
        path.write_bytes(wire.canonical(control))
        with self.assertRaisesRegex(ValueError, "p99 is below p50"):
            nightly.admit(night.state, row, planner.bounds(row), night.files)
        self.assertEqual(night.admitted(), {})
        reading["public_p99_ns"] = 6000
        path.write_bytes(wire.canonical(control))
        admission = nightly.admit(night.state, row, planner.bounds(row), night.files)
        self.assertEqual(admission["spreads"], dict.fromkeys(reading, 0.0))


class CoreStdTest(unittest.TestCase):
    def test_core_std_head_ratios_render_beside_awaiting_cases(self):
        # Bug: the night drops core-std readings, or PERF.md shows base walls or a ratio the wrong way up.
        measured, waiting = "core-std/zstd-decode", "core-std/crc32"
        base = {"wall": 1.0, "hirsel_ns": 2_000_000, "sota_ns": 2_000_000}
        head = {"wall": 1.5, "hirsel_ns": 3_000_000, "sota_ns": 2_000_000}
        night = Night(self, {measured: (C1, E1, dict.fromkeys(head, 0), 0.03)})
        for index in range(nightly.PAIR_COUNT):
            night.window(index, {measured: sample(C1, base)}, {measured: sample(C1, head)})
        record = night.record()
        self.assertEqual(record["core_std"], {measured: head})
        page = render.nightly(night.state)
        self.assertIn("## Core & Stdlib vs SOTA Baselines", page)
        row = next(line for line in page.splitlines() if line.startswith("| `zstd-decode` |"))
        self.assertIn("| 1.50x | 3.00 ms | 2.00 ms |", row)
        self.assertIn("| `crc32` | crc32fast 1.5.2 (PCLMULQDQ) | Awaiting qualified measurement |", page)
        self.assertNotIn(waiting, record["core_std"])


class LedgerRulesTest(unittest.TestCase):
    def test_instructions_use_a_strict_signed_two_percent_bound(self):
        for instructions in (970, 1020, 1021):
            with self.subTest(instructions=instructions):
                night = Night(self, {ROW: (C1, E1, dict.fromkeys(RATIO, 0), 0.05)})
                for index in range(nightly.PAIR_COUNT):
                    night.window(index, {ROW: sample(C1, RATIO)},
                                 {ROW: sample(C1, RATIO | {"instructions": instructions})})
                record = night.record()
                reading = record["readings"][ROW]["instructions"]
                self.assertEqual(reading > 0, instructions > RATIO["instructions"])
                self.assertEqual(record["suspects"], {f"{ROW}/instructions": reading} if instructions == 1021 else {})

    def test_r4_a_new_environment_makes_every_row_stale_without_a_strike(self):
        # Bug: a kernel or microcode update strikes every row and evicts the roster after three nights.
        night = Night(self, {ROW: (C1, E1, dict.fromkeys(RATIO, 0.01), 0.03),
                             OTHER: (C1, E1, dict.fromkeys(RATIO, 0.01), 0.03)})
        for index in range(5):
            samples = {ROW: sample(C1, RATIO), OTHER: sample(C1, RATIO)}
            night.window(index, samples, samples, environment=E2)
        record = night.record()
        self.assertEqual((sorted(record["stale"]), record["failures"], record["evicted"], record["readings"]),
                         (sorted([ROW, OTHER]), {}, [], {}))

    def test_r5_a_changed_contract_makes_one_row_stale_and_the_rest_measured(self):
        # Bug: a workload change (for example SECONDS) is booked as three failures and an eviction.
        night = Night(self, {ROW: (C1, E1, dict.fromkeys(RATIO, 0.01), 0.03),
                             OTHER: (C1, E1, dict.fromkeys(RATIO, 0.01), 0.03)})
        for index in range(5):
            samples = {ROW: sample(C2, RATIO), OTHER: sample(C1, RATIO)}
            night.window(index, samples, samples)
        record = night.record()
        self.assertEqual((record["stale"], record["failures"], list(record["readings"])), ([ROW], {}, [OTHER]))
        self.assertEqual(record["readings"][OTHER], dict.fromkeys(RATIO, 0.0))

    def test_r8_count_rows_read_differences_and_need_five_of_five_to_be_suspect(self):
        # Bug: log(0) or a division by zero turns every healthy Frames night into infrastructure; or one
        # noisy window raises a suspect.
        for heads, reading, suspect in (([0] * 5, 0, False), ([2] * 5, 2, True), ([2, 2, 0, 2, 2], 2, False)):
            with self.subTest(heads=heads):
                night = Night(self, {COUNTED: (C1, E1, {"over": 0, "missed_arrivals": 0}, 0)})
                for index, over in enumerate(heads):
                    night.window(index, {COUNTED: sample(C1, {"over": 0, "missed_arrivals": 0})}, {COUNTED: sample(C1, {"over": over, "missed_arrivals": 0})})
                record = night.record()
                self.assertEqual(record["readings"], {COUNTED: {"over": reading, "missed_arrivals": 0}})
                self.assertEqual(record["suspects"], {f"{COUNTED}/over": reading} if suspect else {})
                self.assertEqual(record["frames_over"], {"base": 0, "head": sum(heads)})

    def test_r11_a_row_absent_from_every_receipt_is_retired_without_a_strike(self):
        # Bug: a removed workload sits in admitted forever and the status line never reads N/N again.
        night = Night(self, {ROW: (C1, E1, dict.fromkeys(RATIO, 0.01), 0.03),
                             OTHER: (C1, E1, dict.fromkeys(RATIO, 0.01), 0.03)})
        for index in range(5):
            samples = {OTHER: sample(C1, RATIO)}
            night.window(index, samples, samples)
        record = night.record()
        self.assertEqual((record["retired"], record["failures"], record["admitted"], record["measured"]),
                         ([ROW], {}, 1, 1))
        self.assertEqual(list(night.admitted()), [OTHER])


IDLE = {"worker_id": "kiln-i9-box-x", "pid": 7, "draining": False, "running_actions": 0, "load1": 0.2}


class Box:
    """The windows loop with an injected probe, lease and status line, and a clock that moves only on sleep."""

    def __init__(self, test, plans=nightly.PAIR_COUNT, environment=E1):
        temporary = tempfile.TemporaryDirectory()
        test.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.evidence = self.root / "evidence"
        self.plans = []
        for index in range(1, plans + 1):
            plan = self.root / f"plan-{index}.json"
            plan.write_bytes(wire.canonical({"lease": str(uuid4())}))
            self.plans.append(plan)
        self.environment = environment
        self.leased = []
        self.lines = []
        self.clock = 0.0
    def sealing_lease(self, plan, destination, plan_hash, **options):
        """A lease that measures and restores: the acquisition and restoration receipts of one window."""
        self.leased.append(plan)
        destination.mkdir()
        sealed = receipt(len(self.leased), {ROW: sample(C1, RATIO)}, {ROW: sample(C1, RATIO)}, self.environment)
        (destination / "acquisition").mkdir()
        (destination / "acquisition/acquisition.json").write_bytes(wire.canonical(
            {key: value for key, value in sealed.items() if key not in ("restored_at", "released")}))
        (destination / "restoration.json").write_bytes(wire.canonical(
            {"lease": sealed["lease"], "host": HOST, "restored_at": sealed["restored_at"], "released": True,
             "worker_id": IDLE["worker_id"]}))
        return IDLE | {"ready_at": self.clock}

    def say(self, line):
        self.lines.append(line)

    def sleep(self, seconds):
        self.clock += seconds

    def run(self, lease=None, last_start=10_000.0, environments=frozenset({E1})):
        result = lease_tool.windows(self.evidence, self.plans, last_start, environments,
                                    lease=lease or self.sealing_lease, say=self.say,
                                    now=lambda: self.clock, sleep=self.sleep)
        written = json.loads((self.evidence / "acquired.json").read_text())
        return result, written


class BoxLoopTest(unittest.TestCase):
    def test_r4_a_new_environment_stops_the_night_after_one_lease(self):
        # Bug: a kernel or microcode update drains the executor for five windows nobody can compare.
        box = Box(self, environment=E2)
        result, written = box.run()
        self.assertEqual((result["outcome"], result["sealed"], len(box.leased)), ("stale-admission", [1], 1))
        self.assertEqual(written, result)

    def test_r7_a_box_lock_held_by_another_run_is_retried_with_the_same_plan(self):
        box = Box(self)
        attempts = []

        def lease(plan, destination, plan_hash, **options):
            attempts.append(plan)
            if len(attempts) == 1:
                raise lease_tool.LeaseBusy("another run holds the lock")
            return box.sealing_lease(plan, destination, plan_hash, **options)

        result, written = box.run(lease=lease)
        self.assertEqual((written["outcome"], written["sealed"]), ("complete", [1, 2, 3, 4, 5]))
        self.assertEqual(attempts[:2], [box.plans[0], box.plans[0]])
        self.assertEqual(written["waits"][0]["attempts"], 2)

    def test_r12_a_lost_controller_session_starts_no_further_lease(self):
        # Bug: after the controller or the network drops, the box keeps draining the executor for windows nobody
        # will record.
        box = Box(self)

        def say(line):
            if line.startswith("window 2"):
                raise BrokenPipeError("controller pipe closed")
            box.lines.append(line)

        box.say = say
        result, written = box.run()
        self.assertEqual((written["outcome"], written["reason"], written["sealed"], len(box.leased)),
                         ("infrastructure", "controller session lost", [1], 1))


class WorkerDrainTest(unittest.TestCase):
    def setUp(self):
        self.box = Box(self, plans=1)
        self.destination = self.box.root / "pair"
        self.marker = self.destination / "lease-owned.json"
        lock = self.box.root / "box.lock"
        lock.touch()
        self.owner = {"id": IDLE["worker_id"], "pid": IDLE["pid"]}
        self.drained = False
        self.armed = False
        self.actions = 2
        self.load = 2
        self.events = []
        self.measurement_error = None
        self.enterContext(mock.patch.dict(os.environ, {
            "HIRSEL_I9_LOCK": str(lock), "HIRSEL_I9_SCHEDULER_ADDRESS": "192.0.2.9"}))
        self.enterContext(mock.patch.multiple(
            lease_tool, mainpid=lambda: (self.owner["pid"], self.owner["id"]),
            find_worker=self.worker, call=self.call, set_drain=self.set_drain, load1=lambda: self.load))
        self.enterContext(mock.patch.object(lease_tool.subprocess, "run", self.run_command))
        self.enterContext(mock.patch.object(lease_tool.time, "monotonic", lambda: self.box.clock))
        self.enterContext(redirect_stdout(io.StringIO()))
        for sig in (signal.SIGHUP, signal.SIGTERM, signal.SIGINT):
            self.addCleanup(signal.signal, sig, signal.getsignal(sig))

    def worker(self):
        return {"id": self.owner["id"], "is_paused": False, "is_draining": self.drained,
                "running_actions": self.actions}

    def call(self, *args, **options):
        if args[:3] == ("sudo", "-n", "systemd-run"):
            self.assertIn("--property=Restart=on-failure", args)
            self.armed = True
        elif args[:4] == ("sudo", "-n", "systemctl", "stop"):
            if not args[4].endswith(".timer"):
                self.events.append("stop measurement")
        else:
            self.assertIn("--preflight", args)
            self.events.append("preflight")
        return ""

    def set_drain(self, worker, *, drained):
        self.assertEqual(worker, self.owner["id"])
        self.assertTrue(self.armed and self.marker.exists())
        self.drained = drained
        self.events.append("drain" if drained else "resume")

    def run_command(self, command, **options):
        if command[:2] == ["systemctl", "is-active"]:
            return subprocess.CompletedProcess(command, 3, stdout="inactive\n")
        self.assertTrue(self.drained)
        self.assertEqual(self.actions, 0)
        self.assertLess(self.load, 1)
        self.events.append("measure")
        if self.measurement_error is not None:
            raise self.measurement_error

    def pair(self, *, last_start=900, sleep=None):
        return lease_tool.lease_pair(self.box.plans[0], self.destination, last_start=last_start,
                                     say=self.box.say, now=lambda: self.box.clock, sleep=sleep or self.box.sleep)

    def settle(self, seconds):
        self.box.sleep(seconds)
        self.actions = 0
        if self.box.clock >= 2 * lease_tool.POLL_SECONDS:
            self.load = 0.8

    def test_busy_worker_drains_before_measuring_and_resumes_afterward(self):
        state = self.pair(sleep=self.settle)
        self.assertEqual((state["running_actions"], state["load1"]), (0, 0.8))
        self.assertEqual(self.box.clock, 2 * lease_tool.POLL_SECONDS)
        self.assertEqual(self.events, ["preflight", "drain", "measure", "resume"])
        self.assertFalse(self.marker.exists())
        self.assertTrue((self.destination / "restoration.json").exists())

    def test_r6_drain_timeout_resumes_worker_without_measuring(self):
        with self.assertRaises(lease_tool.CapacityDeferred):
            self.pair()
        self.assertEqual(self.box.clock, lease_tool.DRAIN_SECONDS)
        self.assertEqual(self.events, ["preflight", "drain", "resume"])
        self.assertFalse(self.destination.exists())

    def test_last_start_during_drain_resumes_worker_without_measuring(self):
        with self.assertRaises(lease_tool.CapacityDeferred):
            self.pair(last_start=45, sleep=self.settle)
        self.assertEqual(self.box.clock, 45)
        self.assertEqual(self.events, ["preflight", "drain", "resume"])

    def test_measurement_error_resumes_worker(self):
        self.measurement_error = subprocess.CalledProcessError(1, ["systemd-run"])
        with self.assertRaises(subprocess.CalledProcessError):
            self.pair(sleep=self.settle)
        self.assertEqual(self.events[-2:], ["measure", "resume"])
        self.assertFalse(self.marker.exists())

    def test_ambiguous_drain_response_resumes_worker_without_measuring(self):
        def drain(worker, *, drained):
            self.set_drain(worker, drained=drained)
            if drained:
                raise subprocess.TimeoutExpired(["curl"], 7)

        with mock.patch.object(lease_tool, "set_drain", drain):
            with self.assertRaises(subprocess.TimeoutExpired):
                self.pair()
        self.assertEqual(self.events, ["preflight", "drain", "resume"])
        self.assertFalse(self.marker.exists())

    def test_measurement_timeout_resumes_worker(self):
        self.measurement_error = subprocess.TimeoutExpired(["systemd-run"], 970)
        with self.assertRaises(subprocess.TimeoutExpired):
            self.pair(sleep=self.settle)
        self.assertEqual(self.events[-2:], ["measure", "resume"])
        self.assertFalse(self.marker.exists())

    def test_watchdog_stops_measurement_before_resuming_after_a_crash(self):
        self.destination.mkdir()
        self.marker.write_bytes(wire.canonical({"id": str(uuid4()), "owner": self.owner, "deadline": 1200}))
        self.armed = self.drained = True
        with mock.patch.object(lease_tool.subprocess, "run",
                               return_value=subprocess.CompletedProcess([], 0, stdout="active\n")):
            lease_tool.restore(self.marker)
        self.assertEqual(self.events, ["stop measurement", "resume"])
        self.assertFalse(self.marker.exists())


class Executor:
    """kiln-executor as the probe sees it: systemctl, ss and a journal of (pid, message) entries."""

    # Measured on the box at load1 17: one process's 2,469,240 entries scanned in 8.86 s.
    SECONDS_PER_ENTRY = 8.86 / 2_469_240

    def __init__(self, pid, started):
        self.pid, self.started = pid, started
        self.entries = []
        self.scans = []
        # Uneventful entries of the current process before its first registration, counted but not kept.
        self.backlog = 0

    def register(self, worker_id):
        self.entries.append((self.pid, f"Worker registered with scheduler, worker_id: \"{worker_id}\""))
        self.entries.append((self.pid, "heartbeat"))

    def call(self, *args, timeout=7, **_):
        if args[:2] == ("systemctl", "is-active"):
            return "active\n"
        if args[:2] == ("systemctl", "show"):
            if "--value" in args:
                return f"{self.pid}\n"
            return f"MainPID={self.pid}\nExecMainStartTimestamp=@{self.started}\n"
        if "ss" in args:
            return f"ESTAB 0 0 10.0.0.1:50000 10.0.0.9:8444 users:((\"nativelink\",pid={self.pid},fd=9))\n"
        assert "journalctl" in args, args
        pid = int(next(arg for arg in args if arg.startswith("_PID="))[5:])
        after = int(args[args.index("--after-cursor") + 1]) if "--after-cursor" in args else -1
        self.scans.append((pid, args[args.index("--since") + 1] if "--since" in args else None, after))
        scanned = [(index, message) for index, (owner, message) in enumerate(self.entries)
                   if owner == pid and index > after]
        if (len(scanned) + (self.backlog if after < 0 else 0)) * self.SECONDS_PER_ENTRY > timeout:
            raise subprocess.TimeoutExpired(args, timeout)
        lines = [message for _, message in scanned if "Worker registered with scheduler" in message]
        if "-n" in args:
            lines = lines[-1:]
        # As on systemd 259: with nothing new after --after-cursor, the given cursor is shown again.
        if "--show-cursor" in args and (scanned or after >= 0):
            lines.append(f"-- cursor: {scanned[-1][0] if scanned else after}")
        return "".join(line + "\n" for line in lines)


class ProbeJournalTest(unittest.TestCase):
    def test_r14_a_process_registration_is_scanned_from_its_start_once_and_follows_a_new_registration(self):
        # Bug: every probe scanned the executor's whole journal and timed out after 7 s on a
        # 3.9 GB journal, 10 in a row, 0/41 measured. The fix must not pin the first ID either: the box's journal
        # shows one process registering again under a new ID after it lost the scheduler.
        first, second, third = (f"kiln-{HOST}-{uuid4()}" for _ in range(3))
        box = Executor(pid=914_001, started=1_796_385_388)
        box.register(first)
        ids = []
        with mock.patch.object(lease_tool, "call", box.call), \
                mock.patch.dict(os.environ, {"HIRSEL_I9_SCHEDULER_ADDRESS": "10.0.0.9"}):
            for _ in range(3):
                ids.append(lease_tool.mainpid())
            box.register(second)
            ids.append(lease_tool.mainpid())
            box.pid, box.started = 914_002, 1_796_400_000
            box.register(third)
            ids.append(lease_tool.mainpid())
        old, new = 914_001, 914_002
        self.assertEqual(ids, [(old, first)] * 3 + [(old, second), (new, third)])
        whole = [(pid, since) for pid, since, after in box.scans if after < 0]
        self.assertEqual(whole, [(old, "@1796385388"), (new, "@1796400000")])

    def test_r15_a_days_old_executor_is_identified_on_a_loaded_box_and_later_probes_scan_only_new_entries(self):
        # Bug: a days-old executor's lifetime scan took 8.9 s at load1 17, over the
        # 7 s every call had, so no probe ever cached a cursor and ten in a row ended the night infrastructure.
        worker = f"kiln-{HOST}-{uuid4()}"
        box = Executor(pid=1_926_629, started=1_796_384_194)
        box.register(worker)
        box.backlog = 2_469_240 * 6  # 18 days of uptime at the measured rate
        with mock.patch.object(lease_tool, "call", box.call), \
                mock.patch.dict(os.environ, {"HIRSEL_I9_SCHEDULER_ADDRESS": "10.0.0.9"}):
            ids = [lease_tool.mainpid() for _ in range(10)]
            box.backlog *= 2  # five weeks: an explicit refusal, never a silent pass
            box.pid += 1
            with self.assertRaises(subprocess.TimeoutExpired):
                lease_tool.mainpid()
        self.assertEqual(ids, [(1_926_629, worker)] * 10)
        self.assertEqual([after < 0 for _, _, after in box.scans], [True] + [False] * 9 + [True])
        # The watchdog restores from a fresh process, so its own lifetime scan must fit its unit.
        self.assertLess(lease_tool.LIFETIME_SCAN_SECONDS + 22, lease_tool.RESTORE_SECONDS)


C3, D4, E5 = "c3" * 20, "d4" * 20, "e5" * 20
RESERVATION = {"cpus": {"measure": [4]}, "hostname": HOST, "slice": "hirsel_perf.slice", "physical": True}


class Clock:
    def __init__(self, now):
        self.moment = now

    def now(self):
        return self.moment

    def sleep(self, seconds):
        self.moment += timedelta(seconds=seconds)


class Kiln:
    """Kiln for one HEAD: `build` makes the fixture kits for a commit, or ends the night as Kiln would."""

    def __init__(self, test, head, alter=None, failure=None):
        temporary = tempfile.TemporaryDirectory()
        test.addCleanup(temporary.cleanup)
        self.outputs = Path(temporary.name)
        self.commit, self.alter, self.failure = head, alter, failure

    def head(self):
        return self.commit

    def build(self, commit, run):
        if self.failure:
            raise planner.Ended("producer-failed", self.failure)
        built = {}
        for name, make in KITS.items():
            kit = self.outputs / commit / name / "kit"
            kit.mkdir(parents=True)
            make(kit, commit)
            if self.alter:
                self.alter(name, kit)
            built[name] = (kit, str(uuid4()), "5" * 64)
        return built

    def kill(self):
        pass


class ShutBox:
    """A box the night must not reach past its leftover check."""

    def leftover(self):
        return None

    def clean(self, name=None):
        pass

    def __getattr__(self, name):
        raise AssertionError(f"the night reached the box: {name}")


def planned(night, head, **kiln):
    (night.state / "deployment.json").write_text(json.dumps({"placements": {"kiln-language": {
        "reservation": RESERVATION}}}))
    return planner.Planner(night.state, kiln=Kiln(night.test, head, **kiln), box=ShutBox(),
                           clock=Clock(datetime(2026, 12, 8, 18, 30, tzinfo=timezone.utc)),
                           closure=lambda kit, scratch: None)


def without_release(name, kit):
    """A HEAD whose Frames Place was built without --release."""
    if name == "frames":
        locked = json.loads((kit / "kit.json").read_text())
        locked["identities"]["frames"]["place"]["flags"].remove("--release")
        (kit / "kit.json").write_text(json.dumps(locked, sort_keys=True))


class PlannerTest(unittest.TestCase):
    def night(self):
        night = Night(self, {ROW: (C1, E1, dict.fromkeys(RATIO, 0.01), 0.03)})
        night.test = self
        return night

    def test_r9_only_a_complete_or_rebased_night_moves_base(self):
        # Bug: a deferred or failed night advances BASE and a regression interval is never measured.
        night = self.night()
        for day, head, outcome in ((3, C1[:40], "complete"), (4, C2[:40], "deferred-capacity"),
                                   (5, C3, "rebased"), (6, D4, "producer-failed")):
            (night.root / f"nights/2026-12-0{day}.json").write_text(json.dumps(
                {"night": f"2026-12-0{day}", "base": None, "head": head, "outcome": outcome, "failures": {}}))
        (night.root / "nights/2026-12-07.json").unlink()
        record = planned(night, E5, failure="build 1: root//bench/perf-canary:board-frames").run()
        self.assertEqual((record["outcome"], record["base"], record["head"]), ("producer-failed", C3, E5))

    def test_base_without_cross_place_kit_rebases_without_retiring_existing_rows(self):
        night = self.night()
        plan = planned(night, BASE)
        pins = plan.produce(BASE, night.root / "evidence/base-build")
        del pins["cross-place"]
        (plan.store / BASE / "pins.json").write_bytes(wire.canonical(pins))
        record = planned(night, HEAD).run()
        self.assertEqual((record["outcome"], record["retired"], record["admitted"]), ("rebased", [], 1))
        self.assertEqual(list(night.admitted()), [ROW])

    def test_r10_an_incomparable_base_rebases_and_a_broken_head_does_not(self):
        # Bug: the nightly stalls forever on one incomparable commit; or a broken HEAD kit silently skips an
        # interval.
        night = self.night()
        planned(night, BASE).produce(BASE, night.root / "evidence/base-build")
        stored = night.root / f"kits/{BASE}/frames/kit/frames"
        stored.chmod(0o755)
        (stored / "leftover").write_text("staged over a leftover directory\n")
        record = planned(night, HEAD).run()
        self.assertEqual((record["outcome"], nightly.anchor(night.root)["head"]), ("rebased", HEAD))

        night = self.night()
        planned(night, BASE).produce(BASE, night.root / "evidence/base-build")
        record = planned(night, HEAD, alter=without_release).run()
        self.assertEqual((record["outcome"], nightly.anchor(night.root)["head"]), ("invalid-input", BASE))

    def test_r13_a_refused_night_is_still_recorded_as_infrastructure(self):
        # Bug: a reboot mid-night makes summarize raise and the night vanishes with no record and no alert.
        night = self.night()
        fetched = night.state / "box"
        expected = []
        for index in range(1, 6):
            sealed = receipt(index, {ROW: sample(C1, RATIO)}, {ROW: sample(C1, RATIO)},
                             boot=str(uuid4()) if index == 4 else BOOT)
            (fetched / str(index)).mkdir(parents=True)
            raw = wire.canonical(sealed)
            (fetched / str(index) / "pair.json").write_bytes(raw)
            expected.append(sha256(raw).hexdigest())
        (fetched / "acquired.json").write_text(json.dumps(
            {"outcome": "complete", "reason": None, "sealed": [1, 2, 3, 4, 5], "waits": []}))
        record = planner.record_night(night.state, NIGHT, BASE, HEAD, fetched)
        self.assertEqual((record["outcome"], record["pairs"]), ("infrastructure", expected))
        self.assertIn("host epochs", record["reason"])


class ControllerDispatchTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        if git := os.environ.get("HIRSEL_PERF_TEST_GIT"):
            tree = Path(git).resolve()
            path = os.pathsep.join((str(tree / "bin"), os.environ.get("PATH", os.defpath)))
            self.enterContext(mock.patch.dict(os.environ, {"PATH": path, "GIT_EXEC_PATH": str(tree / "libexec/git-core")}))
        self.remote, self.checkout = self.root / "upstream", self.root / "controller"
        self.git(self.root, "init", "-q", "--template=", "-b", "main", self.remote)
        for path in ("bench/fixture", "core/tools/fixture", "tools/perf-i9-lease"):
            target = self.remote / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text("stale\n")
        for path in ("perf_board/controller.py", "perf_board/planner.py", "perf_board/nightly.py", "perf_board/output.py",
                     "perf_board/wire.py", "lib/__init__.py", "lib/atomic.py"):
            target = self.remote / "tools" / path
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / "tools" / path, target)
        self.staged = self.commit(self.remote)
        self.git(self.root, "clone", "-q", "--template=", self.remote, self.checkout)
        self.enterContext(mock.patch.object(controller, "ROOT", self.checkout))
        self.enterContext(mock.patch.dict(os.environ, {"NIGHTLY_FIXTURE": str(self.root),
                                                       "HIRSEL_I9_SCHEDULER_ADDRESS": "192.0.2.9",
                                                       "HIRSEL_I9_LOCK": str(self.root / "unused-box.lock")}))
        self.plans = [self.root / f"plan-{index}.json" for index in range(1, nightly.PAIR_COUNT + 1)]
        for plan in self.plans:
            plan.write_text("{}\n")
        self.log = self.root / "session.log"

    def git(self, root, *args, **kwargs):
        result = subprocess.run(["git", "-C", root, *args], capture_output=True, text=True, **kwargs)
        self.assertEqual(result.returncode, 0, f"git {args[0]}: {result.stderr}")
        return result.stdout.strip()

    def commit(self, root):
        self.git(root, "add", ".")
        tree = self.git(root, "write-tree")
        prior = subprocess.run(["git", "-C", root, "rev-parse", "--verify", "HEAD"],
                               capture_output=True, text=True)
        parent = f"parent {prior.stdout.strip()}\n" if prior.returncode == 0 else ""
        # These are disposable Git objects for the local remote, with no user config or hooks.
        actor = "Fixture <fixture@example.invalid> 1700000000 +0000"
        commit = self.git(root, "hash-object", "-t", "commit", "-w", "--stdin",
                          input=f"tree {tree}\n{parent}author {actor}\ncommitter {actor}\n\nNightly fixture\n")
        self.git(root, "update-ref", "HEAD", commit)
        return commit

    def dispatch(self):
        with planner.runner_lock(self.root) as lock:
            self.assertIsNotNone(lock)
            controller.dispatch(lock, name=NIGHT, plans=self.plans, expected=[{}] * len(self.plans),
                                staged=self.staged, last_start=f"{NIGHT}T23:35:00Z", environments={E1},
                                log=self.log)

    def test_idle_controller_fast_forwards_and_loads_new_dispatch_before_leasing(self):
        shutil.copy2(ROOT / "tools/perf-i9-lease", self.remote / "tools/perf-i9-lease")
        # The refreshed process imports this box transport. No ssh or box lock exists in the fixture.
        with (self.remote / "tools/perf_board/planner.py").open("a") as source:
            source.write("""
def fixture_ssh(box, command, **options):
    import tarfile
    root = Path(os.environ["NIGHTLY_FIXTURE"])
    commit = controller.revision()
    if "tar -x" in command:
        assert f"tools-{commit}" in command, command
        with tarfile.open(fileobj=options["stdin"], mode="r|") as archive:
            for entry in archive:
                if entry.name == "tools/perf-i9-lease":
                    assert entry.mode & 0o111
                    (root / "staged-lease").write_bytes(archive.extractfile(entry).read())
        options["stdin"].read()
        return subprocess.CompletedProcess(command, 0)
    if " --preflight " in command:
        assert f"tools-{commit}/bench/awfy/perf_pair.py" in command, command
        assert (root / "staged-lease").exists()
        with (root / "preflights").open("a") as preflights:
            preflights.write(command + "\\n")
        return subprocess.CompletedProcess(command, 0, stdout="{}")
    assert f"tools-{commit}/tools/perf-i9-lease windows " in command, command
    assert all(f"/plans/plan-{index}.json" in command for index in range(1, 6)), command
    assert len((root / "preflights").read_text().splitlines()) == 5
    with runner_lock(root) as lock:
        assert lock is None
    options["stdout"].write((command + "\\n").encode())
    return subprocess.CompletedProcess(command, 0)

Box._ssh = fixture_ssh
""")
        target = self.commit(self.remote)
        self.assertEqual(controller.revision(), self.staged)
        self.dispatch()
        self.assertEqual(controller.revision(), target)
        self.assertIn(f"tools-{target}/tools/perf-i9-lease windows", self.log.read_text())
        self.assertEqual((self.root / "staged-lease").read_bytes(), (ROOT / "tools/perf-i9-lease").read_bytes())

    def test_dirty_controller_refuses_dispatch_and_keeps_edits(self):
        dirty = self.checkout / "bench/fixture"
        dirty.write_text("local edits\n")
        with self.assertRaisesRegex(ValueError, "controller checkout is dirty"):
            self.dispatch()
        self.assertEqual((controller.revision(), dirty.read_text()), (self.staged, "local edits\n"))
        self.assertFalse(self.log.exists())

    def test_diverged_controller_refuses_dispatch_and_keeps_local_commit(self):
        (self.checkout / "bench/fixture").write_text("local commit\n")
        local = self.commit(self.checkout)
        (self.remote / "bench/fixture").write_text("upstream commit\n")
        self.commit(self.remote)
        with self.assertRaisesRegex(ValueError, "cannot fast-forward to origin/main"):
            self.dispatch()
        self.assertEqual(controller.revision(), local)
        self.assertFalse(self.log.exists())

    def test_contending_nightly_does_not_refresh_or_restart_an_active_run(self):
        runner = planner.Planner(self.root, box=ShutBox(),
                                 clock=Clock(datetime(2026, 12, 8, 20, 1, tzinfo=timezone.utc)))
        with planner.runner_lock(runner.root) as active, mock.patch.object(controller, "git") as git:
            self.assertIsNotNone(active)
            self.assertIsNone(runner.run())
            git.assert_not_called()


if __name__ == "__main__":
    unittest.main()
