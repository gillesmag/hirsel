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
    def test_seed_reports_provider_prefixes_and_only_complete_causal_boundaries(self):
        samples = (" [cut=0 hits=0 completed=1/8 rejected=8]"
                   " [cut=3 hits=1 completed=1/8 rejected=8]"
                   " [cut=7 hits=8 completed=8/8 rejected=0]")
        report = ("prop-causality case=3 tape_len=7\n"
                  "empirical boundaries: last_zero=0 point_of_no_return={cut}\n"
                  "curve (draw_order):" + samples + "\nranked_draws:\ncausal_chain:\n"
                  "  draw=3 provider=0 site=20 slot=1 op=ack outcome=2/4\n"
                  "  draw=5 provider=1 site=10 slot=0 op=deliver outcome=3/4\n"
                  "  draw=2 provider=0 site=0 slot=0 op=tape.choice outcome=0/0\n"
                  "essential_draws=[3]\nminimal_replay=AQMHAQQBCAEMAA==")
        for cut, escaped, expected in ((3, True, None), (7, False, 7)):
            with self.subTest(cut=cut), tempfile.TemporaryDirectory() as scratch:
                root = Path(scratch)
                details = report.format(cut=cut)
                if escaped:
                    details = details.replace("\n", r"\n")
                binary = law(root, "red", """test "$HIRSEL_TEST_SIM_SEED" != 49 && exit 0
cat >&2 <<'END'
Fail("prop: falsified: sim seed 49; reproduce: prop.replay(cfg, \"AQMHAQQBCAEMAA==\"); after 4 cases, 2 shrinks: Script(1, [[4, 8], [12]]); law: observed failure")
""" + details + "\nEND\nexit 1")
                results = root / "batch.jsonl"
                ran = subprocess.run([SCRIPT, "batch", "one", manifest(root, ["red"], seeds=1),
                                      "--first-seed", "49", "--results", results, "--jobs", "1"],
                                     cwd=root, capture_output=True, text=True)
                self.assertEqual(ran.returncode, 1, ran.stderr)
                row = json.loads(results.read_text())
                self.assertEqual(row["script"]["provider_prefixes"], [[4, 8], [12]])
                self.assertEqual(row["script"]["draw_words"], 3)
                self.assertEqual(row["script"]["tail_seed"], 1)
                self.assertIn("LAW_SIM_REPLAY=AQMHAQQBCAEMAA==", row["replay"])
                self.assertIn("HIRSEL_TEST_SIM_SEED=49", row["replay"])
                causal = row["causality"]
                self.assertEqual((causal["case"], causal["tape_len"]), (3, 7))
                self.assertEqual(causal["empirical_boundaries"],
                                 {"last_zero": None, "point_of_no_return": expected})
                self.assertEqual(causal["curve"], [
                    {"cut": 0, "hits": 0, "completed": 1, "requested": 8, "rejected": 8},
                    {"cut": 3, "hits": 1, "completed": 1, "requested": 8, "rejected": 8},
                    {"cut": 7, "hits": 8, "completed": 8, "requested": 8, "rejected": 0},
                ])
                self.assertEqual(causal["draws"], [
                    {"draw_index": 3, "provider": 0, "site": 20, "slot": 1, "operation": "ack"},
                    {"draw_index": 5, "provider": 1, "site": 10, "slot": 0, "operation": "deliver"},
                ])
                direct = subprocess.check_output([SCRIPT, "run", binary, "49", "50"], text=True)
                self.assertEqual(json.loads(direct)["replay"], row["replay"])

    def test_seed_keeps_case_coverage_and_raw_witnesses(self):
        with tempfile.TemporaryDirectory() as scratch:
            binary = law(Path(scratch), "observed", r'''
printf 'hirsel-laws-observation 4\nwitness\t100\t6465707468\ncase-coverage\t1\t100\t73697465\t6465707468\nend\n' > "$HIRSEL_LAWS"
''')
            row = campaign["run_seed"](binary, 1, sample=True)
            self.assertTrue(row["_sample_complete"])
            self.assertEqual(row["witnesses"], {"depth": 100})
            self.assertEqual(row["case_coverage"], [{"site": "site", "label": "depth", "hits": 1, "cases": 100}])

    def test_ranges_are_contiguous_from_the_first_seed_and_split_without_overlap(self):
        ranges = campaign["contiguous"](5, [2, 3, 1])
        self.assertEqual(ranges, [(5, 7), (7, 10), (10, 11)])
        expected = [(index, seed) for index, (start, stop) in enumerate(ranges) for seed in range(start, stop)]
        for parts in (1, 2, 4, 9):
            with self.subTest(parts=parts):
                actual = []
                for pieces in campaign["split"](ranges, parts):
                    for index, start, stop in pieces:
                        self.assertIn(index, range(len(ranges)))
                        low, high = ranges[index]
                        self.assertTrue(low <= start < stop <= high, (index, start, stop))
                        actual.extend((index, seed) for seed in range(start, stop))
                self.assertCountEqual(actual, expected)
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

    def test_corpus_sweep_retains_witness_prefixes_sweeps_fault_points_and_classifies_fleet_reds(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            binary = law(root, "fleet_n3", r'''
mode="${LAW_SIM_MODE:-}"
point="${LAW_SIM_FAULT_POINT:-$((HIRSEL_TEST_SIM_SEED % 3))}"
# Only discovery emits a prefix. Replay must receive it, even at the same seed.
if [ -z "$mode" ]; then
    prefix="10,$((HIRSEL_TEST_SIM_SEED % 2)):$point"
else
    prefix="${LAW_SIM_PREFIX:?}"
    printf 'received %s %s %s %s\n' "$mode" "$prefix" "${LAW_SIM_TAIL_SEED:--}" "${LAW_SIM_FAULT_POINT:--}"
fi
if [ -n "${LAW_SIM_FLEET_N3_BUG:-}" ] && [ "$point" = "2" ]; then
    if [ "$LAW_SIM_FLEET_N3_BUG" = "forget_open_permit" ]; then
        echo 'Fail("fleet.restart violation seed=1 point=2 class=forgotten-open-permit") at fleet/move_restart_sweep_laws.hirsel:400:13' >&2
    else
        echo 'Fail("Fleet move trace rejected at step 5 (ExecCas(2)): action disabled") at fleet/move_network_trace.hirsel:220:13' >&2
    fi
    exit 101
fi
case "$point" in
    0) hex="7730" ;;
    1) hex="7731" ;;
    2) hex="7732" ;;
esac
printf 'hirsel-laws-observation 4\nwitness\t1\t%s\nend\n' "$hex" > "$HIRSEL_LAWS"
printf 'fault-points 3\ncorpus-prefix p%s %s\n' "$point" "$prefix"
''')
            pos = root / "pos.jsonl"
            ran = subprocess.run([
                SCRIPT, "corpus-sweep", binary, "--law", "hirsel.ai/fleet@1/laws/n3",
                "--first-seed", "1", "--base-seeds", "3", "--tail-seeds", "2",
                "--fault-points", "3", "--jobs", "2",
                "--required-witness", "w0", "--required-witness", "w1", "--required-witness", "w2",
                "--results", pos,
            ], cwd=root, capture_output=True, text=True)
            self.assertEqual(ran.returncode, 0, ran.stderr)
            rows = [json.loads(line) for line in pos.read_text().splitlines()]
            self.assertEqual(sum(r["phase"] == "base" for r in rows), 3)
            prefixes = {1: "10,1:1", 2: "10,0:2", 3: "10,1:0"}
            self.assertCountEqual(
                [(r["corpus_seed"], r["tail_seed"], r["stdout"].splitlines()[0])
                 for r in rows if r["phase"] == "prefix_replay"],
                [(seed, tail, f"received prefix-replay {prefix} {tail} -")
                 for seed, prefix in prefixes.items() for tail in (seed * 1009 + 1, seed * 1009 + 2)],
            )
            # Seeds 1 and 3 share a protocol prefix. Sweep the first representative of each.
            self.assertCountEqual(
                [(r["corpus_seed"], r["fault_point"], r["stdout"].splitlines()[0])
                 for r in rows if r["phase"] == "fault_sweep"],
                [(seed, point, f"received fault-sweep {prefixes[seed]} - {point}")
                 for seed in (1, 2) for point in range(3)],
            )
            self.assertIn("witnesses=3/3 failures=0", ran.stderr)

            for bug, expected_class in (
                ("forget_open_permit", "restart:forgotten-open-permit"),
                ("model_follow", "model_follow:action_disabled"),
            ):
                with self.subTest(bug=bug):
                    neg = root / f"neg-{bug}.jsonl"
                    bad = subprocess.run([
                        SCRIPT, "corpus-sweep", binary, "--law", "hirsel.ai/fleet@1/laws/n3",
                        "--first-seed", "1", "--base-seeds", "1", "--tail-seeds", "1",
                        "--fault-points", "3", "--jobs", "2",
                        "--extra-env", f"LAW_SIM_FLEET_N3_BUG={bug}",
                        "--results", neg,
                    ], cwd=root, capture_output=True, text=True)
                    self.assertEqual(bad.returncode, 1, bad.stderr)
                    reds = [json.loads(line) for line in neg.read_text().splitlines() if json.loads(line)["status"]]
                    self.assertEqual(len(reds), 1)
                    self.assertEqual(reds[0]["phase"], "fault_sweep")
                    self.assertEqual(reds[0]["fault_point"], 2)
                    self.assertEqual(reds[0]["failure_class"], expected_class)
                    self.assertIn("LAW_SIM_FAULT_POINT=2", reds[0]["replay"])


if __name__ == "__main__":
    unittest.main()
