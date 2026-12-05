"""Refusal cases of the nightly i9 pair path (SPEC 5360 section 6.2). Run with python3 tools/tests/perf_nightly.py.

Every receipt, plan, kit and ledger is built by hand here. Expected outcomes follow from the rules, never from
a run of the code under test."""
from datetime import datetime, timedelta, timezone
from hashlib import sha256
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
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
    identity = {"mode": "release",
                "place": {"image_sha256": digest_file(images[0]), "grants": ["Clock", "Stdin", "Stdout"],
                          "flags": ["--release", "--dir", "."]},
                "client": {"image_sha256": digest_file(images[1]), "rustc_sha256": "4" * 64,
                           "flags": ["--edition=2024"]}}
    lock(kit, "frames", {}, {"frames": identity}, RELEASE, images)


KITS = {"awfy": awfy_kit, "langarena": langarena_kit, "frames": frames_kit}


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


RATIO = {"wall": 1.0, "cycles": 1000, "peak_rss": 4096}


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
        start = datetime(2026, 12, 8, 20, tzinfo=timezone.utc) + timedelta(minutes=10 * index)
        stamp = lambda moment: moment.isoformat().replace("+00:00", "Z")  # noqa: E731
        receipt = {"schema": nightly.PAIR_SCHEMA, "lease": str(uuid4()), "base": BASE, "head": HEAD, "mode": "ab",
                   "host": HOST, "boot": BOOT, "environment": environment, "started_at": stamp(start),
                   "restored_at": stamp(start + timedelta(minutes=4)),
                   "order": ["base", "head"] if index % 2 == 0 else ["head", "base"], "released": True,
                   "arms": {"base": {"kit_sha256": "7" * 64, "release_platform": PLATFORM, "samples": base_samples},
                            "head": {"kit_sha256": "8" * 64, "release_platform": PLATFORM, "samples": head_samples}}}
        path = self.state / f"pair-{index}.json"
        path.write_text(json.dumps(receipt))
        self.files.append(path)

    def record(self, outcome="complete"):
        return nightly.summarize(self.state, NIGHT, BASE, HEAD, outcome, self.files)

    def admitted(self):
        return json.loads((self.root / "admission.json").read_text())


ROW, OTHER, COUNTED = "awfy/Richards", "awfy/Towers", "frames/240hz/over_budget"
C1, C2 = "c1" * 32, "c2" * 32


class LedgerRulesTest(unittest.TestCase):
    def test_r4_a_new_environment_makes_every_row_stale_without_a_strike(self):
        # Bug: a kernel or microcode update strikes every row and evicts the roster after three nights.
        night = Night(self, {ROW: (C1, E1, {"wall": 0.01, "cycles": 0.01, "peak_rss": 0.01}, 0.03),
                             OTHER: (C1, E1, {"wall": 0.01, "cycles": 0.01, "peak_rss": 0.01}, 0.03)})
        for index in range(5):
            samples = {ROW: sample(C1, RATIO), OTHER: sample(C1, RATIO)}
            night.window(index, samples, samples, environment=E2)
        record = night.record()
        self.assertEqual((sorted(record["stale"]), record["failures"], record["evicted"], record["readings"]),
                         (sorted([ROW, OTHER]), {}, [], {}))

    def test_r5_a_changed_contract_makes_one_row_stale_and_the_rest_measured(self):
        # Bug: a workload change (for example SECONDS) is booked as three failures and an eviction.
        night = Night(self, {ROW: (C1, E1, {"wall": 0.01, "cycles": 0.01, "peak_rss": 0.01}, 0.03),
                             OTHER: (C1, E1, {"wall": 0.01, "cycles": 0.01, "peak_rss": 0.01}, 0.03)})
        for index in range(5):
            samples = {ROW: sample(C2, RATIO), OTHER: sample(C1, RATIO)}
            night.window(index, samples, samples)
        record = night.record()
        self.assertEqual((record["stale"], record["failures"], list(record["readings"])), ([ROW], {}, [OTHER]))
        self.assertEqual(record["readings"][OTHER], {"wall": 0.0, "cycles": 0.0, "peak_rss": 0.0})

    def test_r8_count_rows_read_differences_and_need_five_of_five_to_be_suspect(self):
        # Bug: log(0) or a division by zero turns every healthy Frames night into infrastructure; or one
        # noisy window raises a suspect.
        for heads, reading, suspect in (([0] * 5, 0, False), ([2] * 5, 2, True), ([2, 2, 0, 2, 2], 2, False)):
            with self.subTest(heads=heads):
                night = Night(self, {COUNTED: (C1, E1, {"over": 0}, 0)})
                for index, over in enumerate(heads):
                    night.window(index, {COUNTED: sample(C1, {"over": 0})}, {COUNTED: sample(C1, {"over": over})})
                record = night.record()
                self.assertEqual(record["readings"], {COUNTED: {"over": reading}})
                self.assertEqual(record["suspects"], {f"{COUNTED}/over": reading} if suspect else {})
                self.assertEqual(record["frames_over"], {"base": 0, "head": sum(heads)})

    def test_r11_a_row_absent_from_every_receipt_is_retired_without_a_strike(self):
        # Bug: a removed workload sits in admitted forever and the status line never reads N/N again.
        night = Night(self, {ROW: (C1, E1, {"wall": 0.01, "cycles": 0.01, "peak_rss": 0.01}, 0.03),
                             OTHER: (C1, E1, {"wall": 0.01, "cycles": 0.01, "peak_rss": 0.01}, 0.03)})
        for index in range(5):
            samples = {OTHER: sample(C1, RATIO)}
            night.window(index, samples, samples)
        record = night.record()
        self.assertEqual((record["retired"], record["failures"], record["admitted"], record["measured"]),
                         ([ROW], {}, 1, 1))
        self.assertEqual(list(night.admitted()), [OTHER])


if __name__ == "__main__":
    unittest.main()
