"""Nightly receipts retain both campaign evidence and failures before dispatch."""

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
        from vopr_nightly_receipt import code_revision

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
                ("2026-11-30", "full", "sweep-deferred", "deferred", 0),
                ("2026-12-01", "focused", "finished", "deferred", 17),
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
        for rows, deferred, missed in (
            ([{"kind": "batch_deferred", "campaign": "night-001"}], 1, []),
            ([], 0, []),
            ([{"build": "commit", "law": CANARY, "seed": 1, "status": 1,
               "stdout": "", "stderr": "error: ()\n"}], 0, [(law, "64 or more commands")]),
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
                self.assertEqual(summary["batches_deferred"], deferred)
                self.assertFalse([error for error in summary["evidence_errors"] if "unexpected" in error])

    def test_a_night_that_swept_no_seeds_says_so_instead_of_canary_missing_or_reach_red(self):
        # 2026-11-28: Boat deferred the only batch, and the night read as canary_missing plus
        # 27 runs-0 reach reds. A sweep that never dispatched a batch must read the same way.
        tool = Path(__file__).with_name("vopr_nightly_receipt.py")
        law = "store@1/store/test_model"
        deferral = {"kind": "batch_deferred", "campaign": "night-001"}
        deterministic = {"build": "commit", "law": law, "seed": 0, "status": 101,
                         "stdout": "", "stderr": "deterministic failure", "kind": "deterministic_red"}
        for phase, batch, status, groups in (
            ("sweep-not-run", None, 75, [["boat-dispatch", "sweep_not_run", None]]),
            ("sweep-deferred", [deterministic, deferral], 75,
             [[law, "deterministic_red", "exit 101 deterministic failure"], ["boat-dispatch", "batch_deferred", None]]),
            ("sweep-failed", [deterministic], 2,
             [[law, "deterministic_red", "exit 101 deterministic failure"], ["boat-dispatch", "batch_no_seed_results", None]]),
        ):
            with self.subTest(phase=phase), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                run = root / "night"
                run.mkdir()
                (run / "inventory").write_text(f"{law}\n{CANARY}\n")
                binary = revision_executable(root, b"\x01" + bytes(31))
                manifest = root / "manifest.json"
                manifest.write_text(json.dumps([
                    {"build": "commit", "law": name, "executable": str(binary), "recording": str(binary)}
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

    def test_receipt_preserves_red_nights_and_executable_revisions(self):
        tool = Path(__file__).with_name("vopr_nightly_receipt.py")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            log = root / "receipts.ndjson"
            run = root / "night"
            run.mkdir()
            (run / "inventory").write_text(f"a\nb\n{CANARY}\n")
            revision = b"\x01\x02\x03" + bytes(29)
            binary = revision_executable(root, revision)
            manifest = root / "manifest.json"
            manifest.write_text(json.dumps([
                {"build": "commit", "law": law, "executable": str(binary), "recording": str(binary)}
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
            self.assertEqual(receipt["code_revision"]["a"], {"normal": revision.hex(), "recording": revision.hex()})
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

            # Negative control: stdout matches and events.tape replays cleanly,
            # while only repeat.tape is damaged after recording.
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
                {"build": "commit", "law": CANARY, "executable": str(binary), "recording": str(binary)}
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
            binary = revision_executable(root, b"\x07" + bytes(31))

            # Full run with both clean witnesses passes.
            run, manifest = prepare_night(root, "full-clean", second={"status": "clean"},
                                          runner_events=clean_runner_events)
            self.assertEqual(finish(run, manifest, "commit", "finished", 0), 0)

            # Full run with inconclusive second_witness and clean runner_events_witness passes.
            run, manifest = prepare_night(root, "full-inconclusive", second={"status": "inconclusive"},
                                          runner_events=clean_runner_events)
            self.assertEqual(finish(run, manifest, "commit", "finished", 0), 0)

            # Full run with damaged repeat.tape in runner_events_witness fails even if shell status is 0.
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

            # Full run missing runner-events-witness.jsonl at finished phase fails even if shell status is 0.
            run, manifest = prepare_night(root, "full-missing-runner-events", second={"status": "clean"},
                                          runner_events=None)
            self.assertEqual(finish(run, manifest, "commit", "finished", 0), 1)

            # Full run with failed second_witness fails even if shell status is 0.
            run, manifest = prepare_night(root, "full-bad-second", second={"status": "failed"},
                                          runner_events=clean_runner_events)
            self.assertEqual(finish(run, manifest, "commit", "finished", 0), 1)

            # Focused run explicitly represents omitted witnesses and passes.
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

    def test_nightly_retains_build_and_prepare_failures(self):
        tool = Path(__file__).with_name("vopr_nightly_receipt.py")
        script = Path(__file__).resolve().parents[2] / "tools/nightly-vopr.sh"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            # 1. Receipt records build_log and stderr_tail when build.log exists.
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

            # 2. Shell script syntax check and end-to-end build-failure capture with stubbed buck2.
            syntax = subprocess.run(["bash", "-n", str(script)], capture_output=True, text=True)
            self.assertEqual(syntax.returncode, 0, syntax.stderr)
            fake_repo = root / "repo"
            (fake_repo / "tools/buck2").mkdir(parents=True)
            (fake_repo / ".buck2/bin").mkdir(parents=True)
            (fake_repo / "core/tools").mkdir(parents=True)
            subprocess.run(["git", "init", "-q", str(fake_repo)], check=True)
            subprocess.run(["git", "-C", str(fake_repo), "config", "user.email", "test@example.com"], check=True)
            subprocess.run(["git", "-C", str(fake_repo), "config", "user.name", "test"], check=True)
            (fake_repo / "tools/nightly-vopr.sh").write_text(script.read_text())
            (fake_repo / "tools/nightly-vopr.sh").chmod(0o755)
            (fake_repo / "tools/buck2/prepare.py").write_text("print('prepare ok')\n")
            (fake_repo / ".buck2/bin/buck2").write_text(
                "#!/bin/sh\necho 'simulated buck2 build failure on stderr' >&2\nexit 3\n"
            )
            (fake_repo / ".buck2/bin/buck2").chmod(0o755)
            (fake_repo / "core/tools/vopr_nightly_receipt.py").write_text(
                "import json, pathlib, sys\n"
                "run, _m, commit, phase, status = sys.argv[1:6]\n"
                "p = pathlib.Path(run)\n"
                "log = (p / 'build.log').read_text() if (p / 'build.log').is_file() else ''\n"
                "(p.parent / 'receipts.ndjson').write_text(json.dumps({'phase': phase, 'status': int(status), 'log': log}) + '\\n')\n"
                "sys.exit(int(status))\n"
            )
            subprocess.run(["git", "-C", str(fake_repo), "add", "."], check=True)
            subprocess.run(["git", "-C", str(fake_repo), "commit", "-q", "-m", "stub"], check=True)
            briefs = root / "briefs"
            env = {**subprocess.os.environ, "HIRSEL_BRIEFS": str(briefs)}
            failed = subprocess.run([str(fake_repo / "tools/nightly-vopr.sh")], env=env, capture_output=True, text=True)
            self.assertEqual(failed.returncode, 3)
            run_dirs = [p for p in (briefs / "vopr/nightly").iterdir() if p.is_dir()]
            self.assertEqual(len(run_dirs), 1)
            captured = (run_dirs[0] / "build.log").read_text()
            self.assertIn("prepare ok", captured)
            self.assertIn("simulated buck2 build failure on stderr", captured)
            stub_receipt = json.loads((briefs / "vopr/nightly/receipts.ndjson").read_text())
            self.assertEqual((stub_receipt["phase"], stub_receipt["status"]), ("build", 3))
            self.assertIn("simulated buck2 build failure on stderr", stub_receipt["log"])

            toolchain = fake_repo / "toolchain"
            toolchain.mkdir()
            compiler = toolchain / "hirsel"
            compiler.touch()
            artifacts = {
                "root//:hirsel-toolchain": str(toolchain),
                "root//:core-driver-runtime-pic": "tools/nightly-vopr.sh",
                "root//:core-driver-record-runtime-pic": "tools/nightly-vopr.sh",
            }
            (fake_repo / ".buck2/bin/buck2").write_text(f"#!/bin/sh\ncat <<'EOF'\n{json.dumps(artifacts)}\nEOF\n")
            for contents, status, expected in (("[]", 17, 17), (None, 0, 2), ("", 0, 2)):
                with self.subTest(contents=contents, status=status):
                    (fake_repo / "core/tools/sim_campaign.py").write_text(
                        "from pathlib import Path\n"
                        "import sys\n"
                        # The night reads a staged copy of the toolchain, never buck-out,
                        # whose stale sweep can delete it during a long preparation.
                        "compiler = Path(sys.argv[sys.argv.index('--compiler') + 1])\n"
                        "assert compiler.is_file(), compiler\n"
                        f"assert compiler.parts[-3:] == ('hirsel-toolchain', {toolchain.name!r}, 'hirsel'), compiler\n"
                        f"assert Path({str(toolchain)!r}) not in compiler.parents, compiler\n"
                        "if '--list' not in sys.argv:\n"
                        "    work = Path(sys.argv[sys.argv.index('--work') + 1])\n"
                        "    work.mkdir()\n"
                        f"    contents = {contents!r}\n"
                        "    if contents is not None:\n"
                        "        (work / 'manifest.json').write_text(contents)\n"
                        f"    sys.exit({status})\n"
                    )
                    failed = subprocess.run([str(fake_repo / "tools/nightly-vopr.sh")],
                                            env=env, capture_output=True, text=True)
                    self.assertEqual(failed.returncode, expected, failed.stderr)
                    receipt = json.loads((briefs / "vopr/nightly/receipts.ndjson").read_text())
                    self.assertEqual((receipt["phase"], receipt["status"]), ("prepare", expected))


if __name__ == "__main__":
    unittest.main()
