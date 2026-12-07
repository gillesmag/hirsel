"""Seed campaign and nightly sweep tests. Run with python3 tools/test_sim_campaign.py."""
import gzip
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().with_name("sim-campaign")
campaign = runpy.run_path(str(SCRIPT))


def law(root, name, body):
    executable = root / name
    executable.write_text(f"#!/bin/sh\n{body}\n")
    executable.chmod(0o700)
    return executable


def manifest(root, laws, seeds=2):
    path = root / "manifest.json"
    path.write_text(json.dumps([{"law": name, "executable": name, "seeds": seeds} for name in laws]))
    return path


def ledger(directory):
    return [json.loads(line) for batch in sorted(directory.glob("*.jsonl.gz"))
            for line in gzip.open(batch, "rt")]


class SimCampaignTest(unittest.TestCase):
    def test_ranges_are_contiguous_from_the_first_seed_and_split_without_overlap(self):
        ranges = campaign["contiguous"](5, [2, 3, 1])
        self.assertEqual(ranges, [(5, 7), (7, 10), (10, 11)])
        for parts in (1, 2, 4, 9):
            with self.subTest(parts=parts):
                seeds = [seed for pieces in campaign["split"](ranges, parts)
                         for index, start, stop in pieces for seed in range(start, stop)
                         if ranges[index][0] <= seed < ranges[index][1]]
                self.assertEqual(sorted(seeds), list(range(5, 11)))
        with self.assertRaisesRegex(ValueError, "past u64"):
            campaign["contiguous"](2**64, [1])

    def test_batch_reports_each_seed_on_both_executors(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            law(root, "startup", "exit 0")
            law(root, "socket", 'test "$HIRSEL_TEST_SIM_SEED" != 8')
            backend = root / "dispatcher"
            backend.write_text('''#!/usr/bin/env python3
import json, sys, subprocess
from pathlib import Path
manifest = Path(sys.argv[-1])
job, = json.loads(manifest.read_text())
raise SystemExit(subprocess.call(job["command"], shell=True, cwd=manifest.parent / job["bundle"]))
''')
            backend.chmod(0o700)
            laws = manifest(root, ("startup", "socket"))
            for name, first, executor, expected in (("green", 1, "local", 0), ("red", 5, "boat", 1)):
                with self.subTest(executor=executor):
                    results = root / f"{name}.jsonl"
                    ran = subprocess.run([SCRIPT, "batch", name, laws, "--results", results,
                                          "--first-seed", str(first), "--executor", executor, "--jobs", "3",
                                          "--dispatcher", backend], cwd=root, capture_output=True, text=True)
                    self.assertEqual(ran.returncode, expected, ran.stderr)
                    rows = sorted((json.loads(line) for line in results.read_text().splitlines()),
                                  key=lambda row: row["seed"])
                    self.assertEqual([(row["law"], row["seed"], row["status"]) for row in rows],
                                     [("startup", first, 0), ("startup", first + 1, 0),
                                      ("socket", first + 2, 0), ("socket", first + 3, expected)])
                    self.assertIn(str(root / "socket"), rows[-1]["replay"])

    def test_sweep_goes_red_on_a_seeded_fault_and_green_on_clean_laws(self):
        # The oracle under the hosted nightly: the same sweep over the same laws,
        # once clean and once with a fault seeded at one seed of one law.
        for fault, expected in ((None, 0), (17, 1)):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as scratch:
                root = Path(scratch)
                law(root, "clean", "exit 0")
                law(root, "faulty", "exit 0" if fault is None else f'test "$HIRSEL_TEST_SIM_SEED" != {fault}')
                night = root / "night"
                night.mkdir()
                ran = subprocess.run([SCRIPT, "sweep", manifest(root, ("clean", "faulty"), seeds=3),
                                      "--nightly", night, "--prefix", "nightly-test-s2", "--minutes", "30",
                                      "--first-seed", "7", "--stop-seed", "19", "--jobs", "2"],
                                     cwd=root, capture_output=True, text=True)
                self.assertEqual(ran.returncode, expected, ran.stdout + ran.stderr)
                self.assertIn("stop: batch 3 would pass seed 19", ran.stdout)
                self.assertEqual(sorted(path.name for path in night.glob("*.jsonl.gz")),
                                 ["nightly-test-s2-001.jsonl.gz", "nightly-test-s2-002.jsonl.gz"])
                rows = ledger(night)
                self.assertEqual(sorted(row["seed"] for row in rows), list(range(7, 19)))
                self.assertEqual([(row["law"], row["seed"]) for row in rows if row["status"]],
                                 [] if fault is None else [("faulty", fault)])

    def test_sweep_without_time_for_a_batch_still_runs_one_and_a_dead_law_stops_it(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            law(root, "deterministic", "exit 3")
            night = root / "night"
            night.mkdir()
            ran = subprocess.run([SCRIPT, "sweep", manifest(root, ("deterministic",)), "--nightly", night,
                                  "--prefix", "p", "--minutes", "1", "--first-seed", "1", "--stop-seed", "100"],
                                 cwd=root, capture_output=True, text=True)
            # Seed 0 fails, so the batch ran no fresh seed: an incomplete sweep, not a pass.
            self.assertEqual(ran.returncode, 2, ran.stdout + ran.stderr)
            row, = ledger(night)
            self.assertEqual((row["kind"], row["seed"], row["status"]), ("deterministic_red", 0, 3))

    def test_reds_first_replays_only_its_inventorys_reds(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            for name in ("mine", "theirs"):
                law(root, name, 'test "$HIRSEL_TEST_SIM_SEED" != 4')
            laws = manifest(root, ("mine", "theirs"))
            nights = root / "nights"
            (nights / "previous").mkdir(parents=True)
            run = nights / "tonight"
            run.mkdir()
            (nights / "previous/failure-groups.jsonl").write_text("".join(
                json.dumps({"group": [name, "seed_red", "exit 1"], "seed": 4}) + "\n" for name in ("mine", "theirs")))
            (run / "inventory").write_text("mine\n")
            ran = subprocess.run([SCRIPT, "reds-first", laws, run, "--inventory", run / "inventory"],
                                 cwd=root, capture_output=True, text=True)
            self.assertEqual(ran.returncode, 1, ran.stderr)
            row, = (json.loads(line) for line in (run / "reds-first.jsonl").read_text().splitlines())
            self.assertEqual((row["law"], row["seed"], row["still_red"]), ("mine", 4, True))


if __name__ == "__main__":
    unittest.main()
