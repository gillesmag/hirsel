import gzip
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest

from sim_campaign import CANARY

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from perf_board.store import Store
from perf_board.vopr_status import ingest
from vopr_nightly_shards import history, join, pack, shard_laws, verdict


def revisions(revision):
    return {"normal": revision, "recording": revision}


def revision_executable(root, revision, kind=4):
    note = struct.pack("<III", 7, len(revision), kind) + b"Hirsel\0\0" + revision
    assembly = ('.pushsection .note.hirsel.revision,"",@note\n.balign 4\n.byte '
                + ",".join(map(str, note)) + "\n.popsection\n")
    source = root / "revision.c"
    source.write_text(f"__asm__({json.dumps(assembly)});\nint main(void) {{ return 0; }}\n")
    binary = root / "law"
    subprocess.run(["cc", "-s", "-o", binary, source], check=True)
    return binary


class NightlyReceipt(unittest.TestCase):
    def test_release_revision_note_checks_its_type_and_size(self):
        from sim_campaign import code_revision

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            revision = bytes(range(32))
            self.assertEqual(code_revision(revision_executable(root, revision)), revision.hex())
            for payload, kind in ((revision, 3), (revision[:28], 4)):
                with self.subTest(length=len(payload), kind=kind), self.assertRaises(ValueError):
                    code_revision(revision_executable(root, payload, kind))

    def test_only_a_completed_full_seeded_receipt_refreshes_the_sweep(self):
        previous = {"night": "2026-11-28T011500Z-abcdef", "scope": "full", "phase": "finished",
                    "status": 3, "commit": "a" * 40, "finished_utc": "2026-11-28T06:00:00Z",
                    "seeds_executed": 2048, "full_sweep": True,
                    "first_seed_red": {"law": "store@1/store/sweep", "seed": 874}}
        with tempfile.TemporaryDirectory() as directory:
            store = Store(directory)
            prefix = "evidence/vopr"
            ingest(store, [previous], prefix)
            completed, = store.check_status(job="vopr")
            self.assertEqual((completed["checked"], completed["first_error"], completed["last_completed_at"]),
                             (2048, "store@1/store/sweep seed 874", "2026-11-28T06:00:00.000000Z"))
            for day, scope, phase, expected, seeds in (
                ("2026-11-29", "full", "sweep-not-run", "zero-seeds", 0),
                ("2026-12-01", "focused", "finished", "zero-seeds", 17),
                ("2026-12-02", "full", "prepare", "startup-failed", 0),
            ):
                night = f"{day}T011500Z-abcdef"
                date = night.split("T", 1)[0]
                later = previous | {"night": night, "scope": scope, "phase": phase, "status": 75,
                                    "seeds_executed": seeds, "finished_utc": f"{date}T06:00:00Z"}
                ingest(store, [later, previous, later], prefix)
                current, = store.check_status(job="vopr")
                self.assertEqual((current["outcome"], current["checked"]), (expected, 0))
                self.assertEqual(current["last_completed_at"], completed["last_completed_at"])

    def test_negative_controls_reject_survival_and_infrastructure_errors(self):
        from vopr_nightly_negative import run_controls

        def outcome(status, stderr=""):
            return subprocess.CompletedProcess([], status, "", stderr)

        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "negative.jsonl"
            checks = {
                "expected": lambda: (outcome(33, "store phase read: status 33\n"), True),
                "survived": lambda: (outcome(0), False),
                "wrong red": lambda: (outcome(120, "cut not reached\n"), False),
                "unstarted": lambda: (_ for _ in ()).throw(FileNotFoundError("missing executable")),
            }
            self.assertEqual(run_controls(log, checks), 1)
            rows = [json.loads(line) for line in log.read_text().splitlines()]
            self.assertEqual([(row["oracle"], row["rejected"]) for row in rows],
                             [("expected", True), ("survived", False), ("wrong red", False),
                              ("unstarted", False)])
            self.assertIsNone(rows[-1]["exit_status"])

    def test_frequency_gate_includes_a_never_visited_rare_probe(self):
        from sim_campaign import selected_laws
        from vopr_nightly_receipt import frequency_missed, summarize

        declared = {}
        selected_laws(probes=declared)
        law = "store@1/store/test_l69_random_arm"
        self.assertTrue(declared[law]["crash before the rename"])
        self.assertFalse(declared[law]["fork"])
        self.assertTrue(frequency_missed(1, 20_000))
        self.assertFalse(frequency_missed(2, 20_000))
        self.assertFalse(frequency_missed(1, 19_999))
        with tempfile.TemporaryDirectory() as directory:
            run = Path(directory)
            manifest = run / "manifest.json"
            manifest.write_text(json.dumps([{"build": "commit", "law": law}]))
            (run / "probe-declarations.json").write_text(json.dumps({
                law: {"crash before the rename": True, "fork": False},
            }))
            for batch, calls in enumerate((0, 10), 1):
                with gzip.open(run / f"{batch}.jsonl.gz", "wt") as stream:
                    print(json.dumps({"build": "commit", "law": law, "seed": batch,
                                      "status": 0, "witnesses": {"fork": calls}}), file=stream)
            summary = summarize(run, manifest, "commit")
            self.assertEqual(summary["probes_missed"], [(law, "crash before the rename")])
            rare, common = summary["probes"]
            self.assertEqual((rare["runs"], rare["hits"], rare["severity"]), (2, 0, 30))
            self.assertEqual((common["runs"], common["hits"], common["severity"]), (2, 1, None))

    def test_reach_requires_seed_results_somewhere_in_the_night(self):
        from vopr_nightly_receipt import summarize

        law = "store@1/store/test_model"
        for rows, missed in (
            ([], []),
            ([{"build": "commit", "law": CANARY, "seed": 1, "status": 1,
               "stdout": "", "stderr": "error: ()\n"}], [(law, "64 or more commands")]),
        ):
            with self.subTest(rows=rows), tempfile.TemporaryDirectory() as directory:
                run = Path(directory)
                manifest = run / "manifest.json"
                manifest.write_text(json.dumps([{"build": "commit", "law": name}
                                                for name in (law, CANARY)]))
                (run / "probe-declarations.json").write_text(json.dumps({law: {"64 or more commands": False}}))
                with gzip.open(run / "night-001.jsonl.gz", "wt") as stream:
                    for row in [{"build": "commit", "law": law, "seed": 0, "status": 0}, *rows]:
                        print(json.dumps(row), file=stream)
                summary = summarize(run, manifest, "commit")
                self.assertEqual(summary["probes_missed"], missed)
                self.assertFalse([error for error in summary["evidence_errors"] if "unexpected" in error])

    def test_a_night_that_swept_no_seeds_says_so_instead_of_canary_missing_or_reach_red(self):
        tool = Path(__file__).with_name("vopr_nightly_receipt.py")
        law = "store@1/store/test_model"
        deterministic = {"build": "commit", "law": law, "seed": 0, "status": 101,
                         "stdout": "", "stderr": "deterministic failure", "kind": "deterministic_red"}
        for phase, batch, status, groups in (
            ("sweep-not-run", None, 2, [["sweep", "sweep_not_run", None]]),
            ("sweep-failed", [deterministic], 2,
             [[law, "deterministic_red", "exit 101 deterministic failure"], ["sweep", "batch_no_seed_results", None]]),
        ):
            with self.subTest(phase=phase), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                run = root / "night"
                run.mkdir()
                (run / "inventory").write_text(f"{law}\n{CANARY}\n")
                manifest = root / "manifest.json"
                manifest.write_text(json.dumps([
                    {"build": "commit", "law": name, "code_revision": revisions("01" + "00" * 31)}
                    for name in (law, CANARY)
                ]))
                (run / "probe-declarations.json").write_text(json.dumps({law: {"64 or more commands": False}}))
                if batch is not None:
                    with gzip.open(run / "night-001.jsonl.gz", "wt") as stream:
                        for row in batch:
                            print(json.dumps(row), file=stream)
                ran = subprocess.run([sys.executable, tool, run, manifest, "commit", phase, str(status)])
                self.assertEqual(ran.returncode, status)
                written = [json.loads(line)["group"] for line in (run / "failure-groups.jsonl").read_text().splitlines()]
                self.assertEqual(written, groups)
                self.assertFalse((run / "complete").exists())
                receipt = json.loads((root / "receipts.ndjson").read_text())
                self.assertEqual((receipt["phase"], receipt["status"], receipt["probes_missed"]), (phase, status, []))

    def test_sometimes_counts_hits_per_seed_across_batches(self):
        from vopr_nightly_receipt import summarize

        with tempfile.TemporaryDirectory() as directory:
            run = Path(directory)
            manifest = run / "manifest.json"
            manifest.write_text(json.dumps([
                {"build": "commit", "law": "a", "required_witnesses": ["never", "rare", "repeat"]}
            ]))
            for batch, rows in enumerate((
                [{"repeat": 10, "rare": 0}, None],
                [{"repeat": 2, "extra": 4}, {"rare": 1}],
            )):
                with gzip.open(run / f"{batch}.jsonl.gz", "wt") as stream:
                    for i, witnesses in enumerate(rows):
                        print(json.dumps({"build": "commit", "law": "a", "seed": 2 * batch + i + 1,
                                          "status": 0, "witnesses": witnesses}), file=stream)
            probes = summarize(run, manifest, "commit")["probes"]
            self.assertEqual([(probe["label"], probe["hits"], probe["true_calls"]) for probe in probes],
                             [("extra", 1, 4), ("never", 0, 0), ("rare", 1, 1), ("repeat", 2, 12)])
            self.assertTrue(all(probe["runs"] == 4 and probe["observed_runs"] == 3 for probe in probes))

    def test_case_coverage_is_site_evidence_even_when_the_campaign_passes(self):
        from unittest.mock import patch

        from vopr_nightly_receipt import finish

        law = "store@1/store/test_model"
        label = "64 or more commands"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            run = root / "night"
            run.mkdir()
            (run / "focused").touch()
            manifest = run / "manifest.json"
            manifest.write_text(json.dumps([
                {"build": "commit", "law": name, "code_revision": revisions("01" + "00" * 31)}
                for name in (law, CANARY)
            ]))
            sites = [("burst", 1, 100), ("spread", 100, 100), ("edges", 0, 0), ("unclear", 4, 10)]
            sample = [{"site": site, "label": label, "hits": hits, "cases": cases}
                      for site, hits, cases in sites]
            replay = [{"site": "burst", "label": label, "hits": 99, "cases": 99}]
            with gzip.open(run / "night-001.jsonl.gz", "wt") as stream:
                for row in [
                    {"law": law, "seed": 0, "status": 0, "case_coverage": replay},
                    {"law": law, "seed": 3, "status": 0, "case_coverage": sample,
                     "tape_replay": {"case_coverage": replay}, "witnesses": {label: 200}},
                    {"law": CANARY, "seed": 1, "status": 1, "stderr": "error: ()\n", "tape_replay": {"status": 0}},
                    {"law": CANARY, "seed": 2, "status": 0, "tape_replay": {"status": 0}},
                ]:
                    print(json.dumps({"build": "commit", "stdout": "", "stderr": "", **row}), file=stream)
            summary = root / "summary.md"
            with patch.dict("os.environ", {"GITHUB_STEP_SUMMARY": str(summary)}):
                self.assertEqual(finish(run, manifest, "commit", "finished", 0), 0)
            receipt = json.loads((root / "receipts.ndjson").read_text())
            self.assertEqual([(r["site"], r["hits"], r["cases"], r["decision"])
                              for r in receipt["case_coverage"]], [
                ("burst", 1, 100, "insufficient"), ("edges", 0, 0, "insufficient-evidence"),
                ("spread", 100, 100, "met"), ("unclear", 4, 10, "insufficient-evidence"),
            ])
            probe, = receipt["probes"]
            self.assertEqual((probe["hits"], probe["true_calls"], probe["runs"]), (1, 200, 1))
            self.assertIn("| Property | Evidence (R28) |", summary.read_text())
            self.assertIn("1/100 passing random cases, insufficient at 40%", summary.read_text())

    def test_receipt_preserves_red_nights_and_executable_revisions(self):
        tool = Path(__file__).with_name("vopr_nightly_receipt.py")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            log = root / "receipts.ndjson"
            run = root / "night"
            run.mkdir()
            (run / "inventory").write_text(f"a\nb\n{CANARY}\n")
            revision = "010203" + "00" * 29
            manifest = root / "manifest.json"
            manifest.write_text(json.dumps([
                {"build": "commit", "law": law, "code_revision": revisions(revision)}
                for law in ("a", CANARY)
            ]))
            (run / "prepare.jsonl").write_text(json.dumps({
                "build": "commit", "law": "b", "kind": "prepare_red", "reason": "refused"
            }) + "\n")
            with gzip.open(run / "batch.jsonl.gz", "wt") as stream:
                for law, seed, status in (("a", 1, 1), (CANARY, 2, 0), (CANARY, 3, 1)):
                    row = {"build": "commit", "law": law, "seed": seed, "status": status,
                           "stdout": "", "stderr": "error: ()\n" if status else "",
                           "tape_replay": {"status": 0}}
                    if law == "a":
                        row.update(tape_divergence="Outcome", witnesses={"fault:lost-write": 1})
                    print(json.dumps(row), file=stream)
            command = [sys.executable, tool, run, manifest, "commit", "sweep", "0"]
            self.assertEqual(subprocess.run(command).returncode, 1)
            self.assertEqual(subprocess.run(command).returncode, 1)
            early = root / "build-failed"
            early.mkdir()
            (early / "inventory").write_text("a\n")
            self.assertEqual(subprocess.run([
                sys.executable, tool, early, early / "absent", "parent", "build", "2"
            ]).returncode, 2)
            receipt, failure = map(json.loads, log.read_text().splitlines())
            self.assertEqual(receipt["code_revision"]["a"], revisions(revision))
            self.assertEqual(receipt["laws_unprepared"], {"b": "refused"})
            self.assertEqual(receipt["seeds_executed"], 3)
            self.assertEqual(receipt["seeds_failed"], 1)
            self.assertEqual(receipt["first_seed_red"], {"law": "a", "seed": 1})
            self.assertEqual(receipt["replays_diverged"], 1)
            self.assertEqual(receipt["fault_classes_sampled"], ["lost-write"])
            self.assertTrue(receipt["canary_red"])
            self.assertTrue(receipt["not_covered"])
            self.assertEqual((failure["commit"], failure["phase"], failure["status"]),
                             ("parent", "build", 2))
            self.assertEqual(failure["laws_unprepared"], {"a": "no prepared executable"})
            self.assertEqual(failure["code_revision"], {})
            self.assertIsNone(failure["canary_red"])

    def test_runner_events_witness_replays_both_tapes_and_catches_damaged_repeat(self):
        witness_tool = Path(__file__).with_name("vopr_second_witness.py")
        law_source = Path(__file__).resolve().parents[2] / "core/programs/runner/runner-event-publication-law.hirsel"
        original = law_source.read_text()
        hook_write = "stdout.write_bytes(out, encoded_u64(int.widen(timed_row)))"
        hook_line = original[:original.index(hook_write)].count("\n") + 1
        fake_compiler_body = f'''#!{sys.executable}
import json, os, sys
from pathlib import Path

args = sys.argv[1:]
mode = args[0]
if mode == "run":
    tape = Path(args[args.index("--record") + 1])
    damage = os.environ.get("FAKE_DAMAGE_TAPE")
    tape.write_bytes(b"damaged" if tape.name == damage else b"clean")
    sys.stdout.buffer.write((651).to_bytes(8, "little") + b"runner-transcript")
    sys.stderr.write('runner event witness: committed event: batch\\n')
    sys.stderr.write('data: {{"version":"5"}}\\n')
    sys.stderr.write('runner event witness: timed-out disconnect session=3 row=651\\n')
    sys.exit(0)
if mode == "tape" and args[1] == "replay":
    assert "--backend" in args and args[args.index("--backend") + 1] == "llvm"
    tape = Path(args[args.index("--tape") + 1])
    inputs = json.loads(Path(args[args.index("--inputs") + 1]).read_text())
    candidate = next(
        Path(entry["file"])
        for pkg in inputs["packages"]
        for entry in pkg["sources"]
        if Path(entry["file"]).name == "runner-event-publication-law.hirsel"
    )
    if "--diagnose" in args:
        text = candidate.read_text()
        sys.stderr.write("replay: revision differs\\n")
        if "WITNESS_PAYLOAD: u8 = 66u8" in text:
            op = os.environ.get("FAKE_PAYLOAD_OP", "165")
            sys.stderr.write("replay: Diverged(Arg) at 17 in root [event 18: frame OP; "
                             f"expected task=6 op={{op}} object=7 args=redacted; "
                             f"observed task=6 op={{op}} object=7 args=redacted]\\n")
            sys.exit(1)
        if "WITNESS_TIMEOUT: CloseCause = PeerLost" in text:
            sys.stderr.write("replay: Diverged(Arg) at runner-event-publication-law.hirsel:{hook_line}:1\\n")
            sys.exit(1)
        sys.exit(0)
    if tape.read_bytes() != b"clean":
        sys.stderr.write("replay: Diverged(Outcome) at runner-event-publication-law.hirsel:{hook_line}:1\\n")
        sys.exit(1)
    sys.exit(0)
sys.exit(2)
'''
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            compiler = root / "fake-hirsel"
            compiler.write_text(fake_compiler_body)
            compiler.chmod(0o755)
            runtime = root / "libfake.a"
            runtime.write_bytes(b"")

            clean_receipt = root / "clean.jsonl"
            clean_run = subprocess.run([
                sys.executable, witness_tool, compiler, runtime, root / "work-clean",
                clean_receipt, "--runner-events",
            ], capture_output=True, text=True)
            self.assertEqual(clean_run.returncode, 0, clean_run.stderr)
            clean_row = json.loads(clean_receipt.read_text())
            self.assertEqual(clean_row["status"], "clean")
            self.assertEqual(clean_row["sequence"], [
                "runner event witness: committed event: batch",
                'data: {"version":"5"}',
                "runner event witness: timed-out disconnect session=3 row=651",
            ])
            self.assertEqual(
                {name: row["status"] for name, row in clean_row["replays"].items()},
                {"events.tape": "clean", "repeat.tape": "clean"},
            )
            self.assertEqual(clean_row["payload"]["status"], "different")
            self.assertEqual(clean_row["close_reason"]["status"], "different")

            damaged_receipt = root / "damaged.jsonl"
            damaged_run = subprocess.run([
                sys.executable, witness_tool, compiler, runtime, root / "work-damaged",
                damaged_receipt, "--runner-events",
            ], capture_output=True, text=True, env={**subprocess.os.environ, "FAKE_DAMAGE_TAPE": "repeat.tape"})
            self.assertEqual(damaged_run.returncode, 1)
            damaged_row = json.loads(damaged_receipt.read_text())
            self.assertEqual(damaged_row["status"], "failed")
            self.assertEqual(damaged_row["replays"]["events.tape"]["status"], "clean")
            self.assertEqual(damaged_row["replays"]["repeat.tape"]["status"], "different")

            wrong_site_receipt = root / "wrong-site.jsonl"
            wrong_site_run = subprocess.run([
                sys.executable, witness_tool, compiler, runtime, root / "work-wrong-site",
                wrong_site_receipt, "--runner-events",
            ], capture_output=True, text=True, env={**subprocess.os.environ, "FAKE_PAYLOAD_OP": "12"})
            self.assertEqual(wrong_site_run.returncode, 1, wrong_site_run.stderr)
            wrong_site_row = json.loads(wrong_site_receipt.read_text())
            self.assertEqual(wrong_site_row["status"], "failed")
            self.assertEqual(wrong_site_row["payload"]["status"], "different")

    def test_nightly_receipt_ingests_runner_events_witness_and_gates_full_runs(self):
        from vopr_nightly_negative import CONTROL_NAMES
        from vopr_nightly_receipt import finish

        def prepare_night(root, name, *, focused=False, second=None, runner_events=None):
            run = root / name
            run.mkdir()
            if focused:
                (run / "focused").touch()
            (run / "inventory").write_text(f"{CANARY}\n")
            manifest = run / "manifest.json"
            manifest.write_text(json.dumps([
                {"build": "commit", "law": CANARY, "code_revision": revisions("07" + "00" * 31)}
            ]))
            with gzip.open(run / "batch.jsonl.gz", "wt") as stream:
                for seed, status in ((2, 0), (3, 1)):
                    print(json.dumps({
                        "build": "commit", "law": CANARY, "seed": seed, "status": status,
                        "stdout": "", "stderr": "error: ()\n" if status else "",
                        "tape_replay": {"status": 0},
                    }), file=stream)
            if not focused:
                (run / "negative.jsonl").write_text("".join(
                    json.dumps({"oracle": oracle, "rejected": True, "exit_status": 1}) + "\n"
                    for oracle in CONTROL_NAMES
                ))
            if second is not None:
                (run / "second-witness.jsonl").write_text(json.dumps(second) + "\n")
            if runner_events is not None:
                (run / "runner-events-witness.jsonl").write_text(json.dumps(runner_events) + "\n")
            return run, manifest

        clean_runner_events = {
            "status": "clean",
            "replays": {
                "events.tape": {"status": "clean", "exit": 0, "verdicts": []},
                "repeat.tape": {"status": "clean", "exit": 0, "verdicts": []},
            },
        }
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)

            run, manifest = prepare_night(root, "full-clean", second={"status": "clean"},
                                          runner_events=clean_runner_events)
            self.assertEqual(finish(run, manifest, "commit", "finished", 0), 0)

            run, manifest = prepare_night(root, "full-inconclusive", second={"status": "inconclusive"},
                                          runner_events=clean_runner_events)
            self.assertEqual(finish(run, manifest, "commit", "finished", 0), 0)

            bad_runner_events = {
                "status": "failed",
                "replays": {
                    "events.tape": {"status": "clean", "exit": 0, "verdicts": []},
                    "repeat.tape": {"status": "different", "exit": 1, "verdicts": []},
                },
            }
            run, manifest = prepare_night(root, "full-bad-runner-events", second={"status": "clean"},
                                          runner_events=bad_runner_events)
            self.assertEqual(finish(run, manifest, "commit", "finished", 0), 1)

            run, manifest = prepare_night(root, "full-missing-runner-events", second={"status": "clean"},
                                          runner_events=None)
            self.assertEqual(finish(run, manifest, "commit", "finished", 0), 1)

            run, manifest = prepare_night(root, "full-bad-second", second={"status": "failed"},
                                          runner_events=clean_runner_events)
            self.assertEqual(finish(run, manifest, "commit", "finished", 0), 1)

            run, manifest = prepare_night(root, "focused-omitted", focused=True)
            self.assertEqual(finish(run, manifest, "commit", "finished", 0), 0)

            receipts = {
                row["night"]: row
                for row in map(json.loads, (root / "receipts.ndjson").read_text().splitlines())
            }
            self.assertEqual(receipts["full-clean"]["runner_events_witness"]["status"], "clean")
            self.assertEqual(receipts["full-bad-runner-events"]["status"], 1)
            self.assertEqual(receipts["full-bad-runner-events"]["runner_events_witness"]["replays"]["repeat.tape"]["status"], "different")
            self.assertEqual(receipts["full-missing-runner-events"]["status"], 1)
            self.assertIsNone(receipts["full-missing-runner-events"]["runner_events_witness"])
            self.assertEqual(receipts["full-bad-second"]["status"], 1)
            self.assertEqual(receipts["focused-omitted"]["second_witness"], {"status": "omitted", "reason": "focused"})
            self.assertEqual(receipts["focused-omitted"]["runner_events_witness"], {"status": "omitted", "reason": "focused"})
            self.assertEqual(receipts["focused-omitted"]["status"], 0)

    def test_nightly_retains_build_failures(self):
        tool = Path(__file__).with_name("vopr_nightly_receipt.py")
        script = Path(__file__).resolve().parents[2] / "tools/nightly-vopr.sh"
        syntax = subprocess.run(["bash", "-n", str(script)], capture_output=True, text=True)
        self.assertEqual(syntax.returncode, 0, syntax.stderr)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            run = root / "night-build-red"
            run.mkdir()
            (run / "build.log").write_text(
                "Preparing Buck2...\nerror[E0004]: non-exhaustive patterns\nBUILD FAILED\n"
            )
            ran = subprocess.run([sys.executable, tool, run, run / "no-manifest", "a" * 40, "build", "3"])
            self.assertEqual(ran.returncode, 3)
            receipt = json.loads((root / "receipts.ndjson").read_text())
            self.assertEqual(receipt["phase"], "build")
            self.assertEqual(receipt["status"], 3)
            self.assertEqual(receipt["build_log"], "build.log")
            self.assertIn("error[E0004]: non-exhaustive patterns", receipt["stderr_tail"])
            self.assertIn("BUILD FAILED", receipt["stderr_tail"])

            log = root / "build.log"
            log.write_text("error: could not compile `hirsel-core-driver`\n")
            self.assertEqual(verdict(root / "night-hosted-build-red", [], 8, "a" * 40, log, False), 2)
            receipt = json.loads((root / "receipts.ndjson").read_text().splitlines()[-1])
            self.assertEqual((receipt["phase"], receipt["status"], receipt["build_log"]), ("build", 2, "build.log"))
            self.assertIn("could not compile", receipt["stderr_tail"])


def shard_night(root, shard, laws, first_seed, **state):
    run = root / f"vopr-shard-{shard}"
    run.mkdir()
    (run / "inventory").write_text("".join(f"{law}\n" for law in [*laws, CANARY]))
    (run / "probe-declarations.json").write_text(json.dumps({law: {} for law in ("a", "b", "c")}))
    (run / "manifest.json").write_text(json.dumps([
        {"build": "commit", "law": law, "code_revision": revisions("0" * 64)} for law in [*laws, CANARY]
    ]))
    (run / "prepare.jsonl").write_text("")
    with gzip.open(run / f"nightly-s{shard}-001.jsonl.gz", "wt") as stream:
        rows = [(law, first_seed + index, 0) for index, law in enumerate(laws)]
        rows += [(CANARY, first_seed + 10, 0), (CANARY, first_seed + 11, 1)]
        for law, seed, status in rows:
            print(json.dumps({"build": "commit", "law": law, "seed": seed, "status": status, "stdout": "",
                              "stderr": "error: ()\n" if status else "", "tape_replay": {"status": 0}}),
                  file=stream)
    (run / "shard.json").write_text(json.dumps({"shard": shard, "phase": "finished", "status": 0} | state))
    return run


class HostedShards(unittest.TestCase):
    def test_slices_cover_the_inventory_once_and_rotate_by_day(self):
        listed = ["a", "b", "c", CANARY, "d", "e"]
        for day in (1, 2):
            slices = [shard_laws(listed, shard, 3, day) for shard in range(3)]
            self.assertEqual(sorted(law for laws in slices for law in laws), ["a", "b", "c", "d", "e"])
        self.assertNotEqual(shard_laws(listed, 0, 3, 1), shard_laws(listed, 0, 3, 2))

    def test_the_verdict_joins_every_shard_and_names_the_earliest_failing_phase(self):
        for lost, phase, status, seeds in ((None, "finished", 0, 7), (1, "shard-lost", 2, 4),
                                           ("prepare", "prepare", 2, 7)):
            with self.subTest(lost=lost), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                shards = [shard_night(root, 0, ["a", "b"], 1 << 32), shard_night(root, 1, ["c"], 2 << 32)]
                (shards[0] / "focused").touch()
                if lost == 1:
                    (shards[1] / "shard.json").unlink()
                elif lost == "prepare":
                    (shards[1] / "shard.json").write_text(json.dumps({"shard": 1, "phase": "prepare", "status": 2}))
                night = root / "nights" / "2026-12-07T011500Z-abcdef"
                night.parent.mkdir()
                self.assertEqual(verdict(night, shards, 2, "commit", None, True), status)
                receipt = json.loads((night.parent / "receipts.ndjson").read_text())
                self.assertEqual((receipt["phase"], receipt["status"]), (phase, status))
                self.assertEqual(receipt["evidence_errors"], [])
                self.assertIs(receipt["canary_red"], True)
                self.assertEqual(receipt["seeds_executed"], seeds)
                joined = [entry["law"] for entry in json.loads((night / "manifest.json").read_text())]
                self.assertEqual(sorted(joined), sorted(["a", "b", CANARY] + ([] if lost == 1 else ["c"])))

    def test_a_packed_shard_keeps_only_the_recordings_its_tapes_replay_on(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            run = shard_night(root, 0, ["a", "b"], 1 << 32)
            with gzip.open(run / "nightly-s0-002.jsonl.gz", "wt") as stream:
                print(json.dumps({"build": "commit", "law": "b", "seed": 9, "status": 1, "stdout": "",
                                  "stderr": "", "sem8_tape": "b-9.tape"}), file=stream)
            prepared = root / "prepared"
            (prepared / "recording").mkdir(parents=True)
            for law in ("a", "b"):
                (prepared / "recording" / law).write_text(f"recording of {law}\n")
            entries = json.loads((run / "manifest.json").read_text())
            for entry in entries:
                entry |= {"executable": str(prepared / entry["law"]), "recording": f"recording/{entry['law']}",
                          "coverage": "x"}
            (prepared / "manifest.json").write_text(json.dumps(entries))
            pack(run, prepared / "manifest.json")
            packed = json.loads((run / "manifest.json").read_text())
            self.assertEqual([sorted(entry) for entry in packed],
                             [["build", "code_revision", "law"], ["build", "code_revision", "law", "recording"],
                              ["build", "code_revision", "law"]])
            night = root / "nights" / "night"
            night.mkdir(parents=True)
            join(night, [run], 1)
            recording, = (entry["recording"] for entry in json.loads((night / "manifest.json").read_text())
                          if "recording" in entry)
            self.assertEqual((night / recording).read_text(), "recording of b\n")

    def test_two_shards_with_one_law_are_an_error(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            shards = [shard_night(root, 0, ["a"], 1 << 32), shard_night(root, 1, ["a"], 2 << 32)]
            night = root / "nights" / "2026-12-07T011500Z-abcdef"
            night.parent.mkdir()
            self.assertEqual(verdict(night, shards, 2, "commit", None, True), 2)
            receipt = json.loads((night.parent / "receipts.ndjson").read_text())
            self.assertEqual(receipt["phase"], "shard-lost")

    def test_history_keeps_every_group_newest_last_with_its_night(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            previous = root / "previous.jsonl"
            previous.write_text(json.dumps({"group": ["a", "red"], "seed": 1, "night": "n1"}) + "\n"
                                + json.dumps({"group": ["b", "red"], "seed": 2, "night": "n1"}) + "\n")
            tonight = root / "tonight.jsonl"
            tonight.write_text(json.dumps({"group": ["a", "red"], "seed": 1}) + "\n")
            rows = [json.loads(line) for line in history(previous, tonight, "n2").splitlines()]
            self.assertEqual([(row["group"][0], row["night"]) for row in rows], [("b", "n1"), ("a", "n2")])
            self.assertEqual(history(root / "absent", tonight, "n1").count("\n"), 1)


if __name__ == "__main__":
    unittest.main()
