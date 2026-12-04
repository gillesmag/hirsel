"""Run with python3 core/tools/test_vopr_failure_groups.py."""
from contextlib import redirect_stderr
import gzip
import importlib.machinery
import importlib.util
import io
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
import tempfile
import unittest

import sim_campaign as prepare
import scratch_owner
from vopr_failure_groups import group, publish


SIM_CAMPAIGN_PATH = Path(__file__).resolve().parents[2] / "tools" / "sim-campaign"
loader = importlib.machinery.SourceFileLoader("sim_campaign_tool", str(SIM_CAMPAIGN_PATH))
spec = importlib.util.spec_from_loader(loader.name, loader)
sim_campaign = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sim_campaign)


def red(stderr, law="store@1/store/law", status=101):
    return {"law": law, "seed": 7, "status": status, "stdout": "", "stderr": stderr}


class ScratchOwner(unittest.TestCase):
    def test_dead_owner_is_removed_and_live_owner_is_kept(self):
        child = subprocess.Popen([sys.executable, '-c', 'pass'])
        child.wait()
        dead_pid = child.pid
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            dead = root / f'hirsel-vopr-test-{dead_pid}-orphan'
            live = root / f'hirsel-vopr-test-{os.getpid()}-live'
            unparsed = root / 'hirsel-vopr-test-not-a-pid-live'
            for path in (dead, live, unparsed):
                path.mkdir()
                (path / 'kept-by-live-owners-only').write_text('x')
            scratch_owner.sweep_orphaned('hirsel-vopr-test-', root)
            self.assertFalse(dead.exists())
            self.assertTrue(live.is_dir())
            self.assertTrue(unparsed.is_dir())


class PreparationReport(unittest.TestCase):
    def test_exact_preparation_accepts_only_passing_extra_refusal_checks(self):
        law = 'runner@1/runner/law_trigger_model'
        body = {'definition': law, 'source': 'executed', 'passed': True}
        refusal = {'definition': 'refusals/ctx-escape.hirsel', 'source': 'checked',
                   'refusal': True, 'passed': True}
        with tempfile.TemporaryDirectory() as directory:
            scratch = Path(directory)
            report = scratch / 'prepare.json'

            def read(rows):
                command = [sys.executable, '-c', f'print({json.dumps(json.dumps({"tests": rows}))})']
                return prepare.run_preparation(command, scratch, report, {law}, scratch / 'out')

            self.assertEqual(read([body, refusal]), ({law: body}, set()))
            for extra in (dict(refusal, passed=False), dict(refusal, source='executed'),
                          dict(refusal, refusal=False), dict(body)):
                with self.subTest(extra=extra), self.assertRaisesRegex(ValueError, 'invalid preparation report'):
                    read([body, extra])


class FailureGroups(unittest.TestCase):
    def test_nightly_requires_two_canary_results_in_every_batch(self):
        with tempfile.TemporaryDirectory() as directory:
            run = Path(directory)
            batch = run / "nightly-001.jsonl.gz"
            even = {**red("", prepare.CANARY, 0), "seed": 8, "tape_replay": {"status": 0}}
            odd = {**red("error: ()\n", prepare.CANARY, 1), "tape_replay": {"status": 0}}
            with gzip.open(batch, "wt") as stream:
                for row in (even, odd):
                    print(json.dumps(row), file=stream)
            self.assertEqual(publish(run, require_canary=True), 0)
            self.assertEqual((run / "failure-groups.jsonl").read_text(), "")
            with gzip.open(run / "nightly-002.jsonl.gz", "wt") as stream:
                print(json.dumps(odd), file=stream)
            self.assertEqual(publish(run, require_canary=True), 2)
            self.assertIn("canary_missing", (run / "failure-groups.jsonl").read_text())

    def test_boat_dispatch_reports_the_batch_when_no_seed_result_arrives(self):
        python = sys.executable
        for dispatched, sweep, night, groups in (
            (75, 75, 75, [["boat-dispatch", "batch_deferred", None]]),
            (2, 2, 2, [["boat-dispatch", "batch_no_seed_results", None]]),
        ):
            with self.subTest(dispatched=dispatched), tempfile.TemporaryDirectory() as held:
                root = Path(held)
                law = root / "law-bin"
                law.write_text(f"#!{python}\n")
                law.chmod(0o755)
                dispatcher = root / "dispatcher"
                dispatcher.write_text(f"#!{python}\nimport sys\nsys.exit({dispatched})\n")
                dispatcher.chmod(0o755)
                (root / "manifest.json").write_text(json.dumps([
                    {"law": prepare.CANARY, "executable": "law-bin", "seeds": 2},
                ]))
                results = root / "night-001.jsonl"
                ran = subprocess.run([str(SIM_CAMPAIGN_PATH), "batch", "night-001", str(root / "manifest.json"),
                                      "--ledger", str(root / "seeds.sqlite"), "--results", str(results),
                                      "--dispatcher", str(dispatcher)],
                                     cwd=root, capture_output=True, text=True)
                self.assertEqual(ran.returncode, sweep, ran.stderr)
                run = root / "run"
                run.mkdir()
                with results.open() as src, gzip.open(run / "night-001.jsonl.gz", "wt") as dst:
                    dst.write(src.read())
                self.assertEqual(publish(run, require_canary=True), night)
                written = [json.loads(line) for line in (run / "failure-groups.jsonl").read_text().splitlines()]
                self.assertEqual([row["group"] for row in written], groups)

    def test_partition(self):
        # Each case: rows that must share one group, or rows that must split.
        same = [
            # One Fail site whose message embeds a seed and an offset, plus a
            # quoted value and " at " inside the message.
            [red('Fail("seed 41 offset 3 key \\"a1\\" at x.hirsel:1:1") at store/journal.hirsel:88:9\n'),
             red('Fail("seed 977 offset 12 key \\"b22\\" at x.hirsel:1:1") at store/journal.hirsel:88:9\n')],
            # A non-cause diagnostic whose numbers vary.
            [red("bounded drain: 12 frames left after 300 ticks\n", status=1),
             red("bounded drain: 4 frames left after 1000 ticks\n", status=1)],
        ]
        split = [
            # Bare causes carry no message: the line is the only thing telling them apart.
            [red("Bounds at std@1/object.hirsel:2283:22\n"), red("Bounds at std@1/object.hirsel:2309:22\n")],
            # Two Fail sites in one file that share their text.
            [red('Fail("short read") at store/journal.hirsel:88:9\n'),
             red('Fail("short read") at store/journal.hirsel:140:9\n')],
            # Same site, different kind or law.
            [red("Overflow at a.hirsel:3:4\n"), red("Bounds at a.hirsel:3:4\n")],
            [red("Unwrap at a.hirsel:3:4\n", law="x"), red("Unwrap at a.hirsel:3:4\n", law="y")],
        ]
        for rows in same:
            self.assertEqual(len({group(row) for row in rows}), 1, rows)
        for rows in split:
            self.assertEqual(len({group(row) for row in rows}), len(rows), rows)

    def test_each_history_anomaly_is_new_on_its_first_night(self):
        # These are the anomaly names emitted by std.sim.history.check.
        anomalies = ("freshness", "output-gate", "non-monotone", "read-your-writes",
                     "stale-follower", "retry-duplicate", "retry-lost", "retry-result",
                     "model-mismatch")
        with tempfile.TemporaryDirectory() as directory:
            for night, classes in enumerate((("freshness",), anomalies)):
                run = Path(directory) / str(night)
                run.mkdir()
                with gzip.open(run / "batch.jsonl.gz", "wt") as stream:
                    for seed, anomaly in enumerate(classes, start=night + 1):
                        row = red(f'Fail("sim.history violation seed={seed} class={anomaly} '
                                  'expected=7 observed=5") at std@1/sim/history.hirsel:153:5\n')
                        row["seed"] = seed
                        row["failure_class"] = sim_campaign.failure_class(row)
                        print(json.dumps(row), file=stream)
                self.assertEqual(publish(run), 0)
                findings = [json.loads(line) for line in (run / "failure-groups.jsonl").read_text().splitlines()]
                self.assertEqual({row["group"][2]: row["new"] for row in findings},
                                 {f"history:{name}": night == 0 or name != "freshness" for name in classes})

    def test_a_replay_past_the_bound_is_a_timeout_and_the_night_moves_on(self):
        with tempfile.TemporaryDirectory() as held:
            root = Path(held)
            prepared = root / "prepared"
            prepared.mkdir()
            slow = prepared / "slow-law"
            fast = prepared / "fast-law"
            slow.write_text("#!/bin/sh\nexec sleep 5\n")
            fast.write_text("#!/bin/sh\nexit 0\n")
            slow.chmod(0o755)
            fast.chmod(0o755)
            (prepared / "manifest.json").write_text(json.dumps([
                {"law": "sim/slow", "executable": "slow-law", "seeds": 1},
                {"law": "sim/fast", "executable": "fast-law", "seeds": 1},
            ]))
            prior = root / "nights" / "2026-11-24T000000Z-prior"
            run = root / "nights" / "2026-11-25T000000Z-now"
            prior.mkdir(parents=True)
            run.mkdir()
            (prior / "failure-groups.jsonl").write_text(
                json.dumps({"group": ["sim/slow", "seed_red", "exit 1"], "seed": 7}) + "\n"
                + json.dumps({"group": ["sim/fast", "seed_red", "exit 1"], "seed": 8}) + "\n")

            # Returning at all is what lets the night go on to its fresh seeds.
            still_red = sim_campaign.reds_first(prepared / "manifest.json", run, False, seed_timeout=0.2)

            self.assertEqual(still_red, 1)

            rows = [json.loads(line) for line in (run / "reds-first.jsonl").read_text().splitlines()]
            self.assertEqual([row["seed"] for row in rows], [7, 8])
            self.assertEqual(rows[0]["status"], 124)
            self.assertEqual(rows[0]["timed_out"], True)
            self.assertEqual(rows[0]["failure_class"], "timeout")
            self.assertEqual(rows[1]["status"], 0)


LAW = """#!{python}
import os, sys
seed = int(os.environ["HIRSEL_TEST_SIM_SEED"])
raw = os.environ.get("HIRSEL_COVERAGE")
if raw:
    # The runtime opens the raw file create_new, and a second open fails the run.
    with open(raw, "xb") as out:
        end = b"" if seed == {unfinished} else (0x45444F4E).to_bytes(4, "little")
        out.write(b"HIRSELCV" + bytes(40) + end + b"{law}" + b"\\0" + str(seed).encode())
sys.exit(seed == {red})
"""

# Pairs each raw file with the one map whose stem begins its name, as
# `hirsel coverage merge` does, and refuses a raw file with no end mark.
TOOL = """#!{python}
import json, sys
args = sys.argv[3:]
listing = [line for line in open(args[0][1:]).read().splitlines()]
maps = [args[i + 1] for i, arg in enumerate(args) if arg == "--map"]
runs = []
for raw in listing:
    name = raw.rsplit("/", 1)[1]
    paired = [m for m in maps if name.startswith(m.rsplit("/", 1)[1].removesuffix(".covmap"))]
    data = open(raw, "rb").read()
    if len(paired) != 1 or data[48:52] != (0x45444F4E).to_bytes(4, "little"):
        sys.exit(f"{{raw}}: unpaired or unfinished")
    law, seed = data[52:].split(b"\\0")
    runs.append([open(paired[0]).read(), law.decode(), int(seed)])
open(args[args.index("-o") + 1], "w").write(json.dumps(sorted(runs)))
"""

DISPATCHER = """#!{python}
import json, shutil, subprocess, sys
from pathlib import Path
manifest = Path(sys.argv[-1])
job, = json.loads(manifest.read_text())
bundle = manifest.parent / job["bundle"]
status = subprocess.call(job["command"], shell=True, cwd=bundle)
for spec in job.get("fetch", []):
    remote, local = spec.split(":")
    shutil.copytree(bundle / remote, manifest.parent / local / Path(remote).name)
sys.exit(status)
"""


class Coverage(unittest.TestCase):
    def test_every_seed_writes_its_own_raw_file_merged_against_its_own_map_by_group(self):
        # Three laws in two groups, two seeds each: the second seed of each law
        # fails (and is diagnosed by a rerun), and law c's first seed never
        # finishes its raw file. Each profile must hold exactly its group's
        # finished runs, each read against the map of the law that ran it.
        python = sys.executable
        with tempfile.TemporaryDirectory() as held:
            root = Path(held)
            entries = []
            for index, (law, group) in enumerate((("a", "one"), ("b", "one"), ("c", "two"))):
                stem = f"{index}" * 64
                executable = root / stem
                executable.write_text(LAW.format(python=python, law=law, red=2 + 2 * index,
                                                 unfinished=5 if law == "c" else -1))
                executable.chmod(0o755)
                (root / f"{stem}.covmap").write_text(law)
                entries.append({"law": law, "executable": stem, "seeds": 2,
                                "coverage": {"group": group, "map": f"{stem}.covmap", "tool": "hirsel"}})
            for name, body in (("hirsel", TOOL), ("dispatcher", DISPATCHER)):
                (root / name).write_text(body.format(python=python))
                (root / name).chmod(0o755)
            (root / "manifest.json").write_text(json.dumps(entries))
            ran = subprocess.run([str(SIM_CAMPAIGN_PATH), "batch", "night", str(root / "manifest.json"),
                                  "--ledger", str(root / "seeds.sqlite"), "--results", str(root / "night.jsonl"),
                                  "--dispatcher", str(root / "dispatcher")],
                                 cwd=root, capture_output=True, text=True)
            self.assertEqual(ran.returncode, 1, ran.stderr)
            rows = [json.loads(line) for line in (root / "night.jsonl").read_text().splitlines()]
            self.assertEqual([(row["law"], row["seed"], row["status"]) for row in rows],
                             [("a", 1, 0), ("a", 2, 1), ("b", 3, 0), ("b", 4, 1), ("c", 5, 0), ("c", 6, 1)])
            self.assertEqual([row["seed"] for row in rows if row.get("same_build_nondeterminism")], [])
            profiles = root / "night.coverage"
            self.assertEqual(json.loads((profiles / "one.json").read_text()),
                             [["a", "a", 1], ["a", "a", 2], ["b", "b", 3], ["b", "b", 4]])
            self.assertEqual(json.loads((profiles / "two.json").read_text()), [["c", "c", 6]])
            self.assertIn("coverage two: 1 unobserved runs: c seed 5", ran.stderr)

    def test_history_violation_retains_sem8_tape(self):
        python = sys.executable
        law_script = f"""#!{python}
import os, sys
if len(sys.argv) >= 4 and sys.argv[1] == "--hirsel-replay-recording":
    if not {{recording}}:
        sys.exit("the normal build cannot replay")
    if "HIRSEL_RECORD" in os.environ or sys.stdin.read():
        sys.exit("replay inherited live inputs")
    data = open(sys.argv[3], "rb").read()
    if sys.argv[2] != "same" or data not in (b"TAPE:1", b"TAPE:2", b"TAPE:3"):
        sys.exit("wrong tape or replay mode")
    print("sealed " + data.decode())
    sys.exit(0)
seed = int(os.environ["HIRSEL_TEST_SIM_SEED"])
record = os.environ.get("HIRSEL_RECORD")
if record:
    with open(record, "wb") as out:
        out.write(f"TAPE:{{seed}}".encode())
if seed == 3 or (seed == 2 and not record):
    sys.stderr.write(f'Fail("sim.history violation seed={{seed}} class=output-gate expected=7 observed=5") at std@1/sim/history.hirsel:153:5\\n')
    sys.exit(101)
"""
        with tempfile.TemporaryDirectory() as held:
            root = Path(held) / "scratch"
            root.mkdir()
            run = Path(held) / "night's results"
            run.mkdir()
            law = "runner@1/runner/test_sim_release_uses_strongest"
            for name, recording in (("law-bin", False), ("law-rec", True)):
                script = root / name
                script.write_text(law_script.replace("{recording}", repr(recording)))
                script.chmod(0o755)
            dispatcher = root / "dispatcher"
            dispatcher.write_text(DISPATCHER.format(python=python))
            dispatcher.chmod(0o755)
            manifest = root / "manifest.json"
            manifest.write_text(json.dumps([
                {"law": law, "build": "test-revision", "executable": "law-bin",
                 "recording": "law-rec", "seeds": 3},
            ]))
            ran = subprocess.run([str(SIM_CAMPAIGN_PATH), "batch", "night", str(manifest),
                                  "--ledger", str(root / "seeds.sqlite"), "--results", str(root / "night.jsonl"),
                                  "--dispatcher", str(dispatcher)],
                                 cwd=root, capture_output=True, text=True)
            self.assertEqual(ran.returncode, 1, ran.stderr)
            rows = [json.loads(line) for line in (root / "night.jsonl").read_text().splitlines()]
            self.assertEqual([(row["seed"], row["status"], row["failure_class"]) for row in rows],
                             [(1, 0, None), (2, 101, "history:output-gate"), (3, 101, "history:output-gate")])
            self.assertEqual(rows[0]["tape_replay"]["stdout"], "sealed TAPE:1\n")
            self.assertIn("sem8_tape_error", rows[1])
            tape_name = rows[2]["sem8_tape"]
            tapes = root / "night.tapes"
            self.assertEqual(sorted(p.name for p in tapes.iterdir()), [tape_name])
            self.assertEqual((tapes / tape_name).read_bytes(), b"TAPE:3")
            batch = run / "night.jsonl.gz"
            with gzip.open(batch, "wt") as stream:
                print(json.dumps(rows[0]), file=stream)
            healthy = io.StringIO()
            with redirect_stderr(healthy):
                self.assertEqual(publish(run, scratch=root, manifest=manifest), 0)
            self.assertEqual(healthy.getvalue(), "")
            self.assertFalse((run / "tapes").exists())

            with gzip.open(batch, "wt") as stream:
                for row in rows:
                    print(json.dumps(row), file=stream)
            failures = io.StringIO()
            with redirect_stderr(failures):
                self.assertEqual(publish(run, scratch=root, manifest=manifest), 0)
            shutil.rmtree(root)
            incident = json.loads((run / "failure-groups.jsonl").read_text())
            self.assertEqual(incident["group"], [law, "seed_red", "history:output-gate"])
            self.assertEqual((incident["build"], incident["seed"], incident["count"]), ("test-revision", 3, 2))
            self.assertNotIn("sem8_tape_error", incident)
            self.assertEqual((run / incident["sem8_tape"]).read_bytes(), b"TAPE:3")
            command = incident["tape_replay_hint"]
            self.assertIn(f"{law} seed 3: replay with {command}", failures.getvalue().splitlines())
            replayed = subprocess.run(command, shell=True, cwd=held, input="live input",
                                      env={**os.environ, "HIRSEL_RECORD": "unexpected.tape"},
                                      capture_output=True, text=True)
            self.assertEqual(replayed.returncode, 0, replayed.stderr)
            self.assertEqual(replayed.stdout, "sealed TAPE:3\n")


class Preparation(unittest.TestCase):
    def test_board_stages_objects_on_disk_and_keeps_prepared_laws_after_refusals(self):
        names = ["std@1/tests/exec/run_until_escalates",
                 "std@1/tests/http_connection/http_request_scratch",
                 "std@1/tests/net/public_connect_preflight",
                 "runner@1/runner_calls/law_calls_session_mismatch"]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            compiler = root / "hirsel"
            compiler.write_text(f"#!{sys.executable}\n" + r'''
import hashlib, json, os, pathlib, sys
args = sys.argv
assert args[args.index("--test-timeout") + 1] == "300"
store = pathlib.Path(args[args.index("--store") + 1])
store.mkdir(exist_ok=True)
(store / "fixture.o").touch()
with pathlib.Path(__file__).with_name("stores.jsonl").open("a") as log:
    print(json.dumps([str(store), os.environ["TMPDIR"]]), file=log)
definitions = [args[i + 1] for i, arg in enumerate(args) if arg == "--exact"]
if any("/exec/" in name for name in definitions):
    print(json.dumps({"accepted": False, "diagnostics": [{"primary": {"module": "contract-0.hirsel"}}]}))
    sys.exit(1)
out = pathlib.Path(args[args.index("-o") + 1])
out.mkdir()
rows = []
for name in definitions:
    if "http_request_scratch" in name and "--laws" in args:
        rows.append({"definition": name, "source": "executed", "stopped": "link refused"})
        continue
    parts = (b"hirsel.text.v1", name.encode())
    stem = hashlib.sha256(b"".join(len(part).to_bytes(8, "little") + part for part in parts)).hexdigest()
    (out / stem).touch()
    if "--coverage" in args:
        (out / (stem + ".covmap")).touch()
    timed_out = "public_connect_preflight" in name and "--coverage" in args
    streams = pathlib.Path(args[args.index("--test-outputs") + 1]) / (name + ".0.stderr")
    streams.parent.mkdir(parents=True, exist_ok=True)
    streams.touch()
    rows.append({"definition": name, "source": "executed", "passed": not timed_out, "timed_out": timed_out})
print(json.dumps({"tests": rows}))
''')
            compiler.chmod(0o755)
            work = root / "prepared"
            command = [sys.executable, prepare.__file__, "--compiler", str(compiler),
                       "--work", str(work), "--prepare-results", str(root), "--seeds", "2"]
            for name in names:
                command.extend(("--law", name))
            prepared = subprocess.run(command, capture_output=True, text=True,
                                      env={**os.environ, "TMPDIR": str(root)})
            self.assertEqual(prepared.returncode, 1, prepared.stderr)
            calls = [json.loads(line) for line in (root / "stores.jsonl").read_text().splitlines()]
            stores = {Path(store).parent for store, _ in calls}
            self.assertEqual(len(stores), 3)  # Initial contracts, retry, and Runner adapters.
            self.assertEqual({tmp for _, tmp in calls}, {str(root)})
            for store in stores:
                self.assertEqual(store.parent, prepare.ROOT.parent)
                self.assertFalse(store.exists(), store)
            self.assertEqual(sum(store.name.startswith("hirsel-vopr-contracts-") for store in stores), 2)
            self.assertEqual(sum(store.name.startswith("hirsel-vopr-runner-adapters-") for store in stores), 1)
            laws = json.loads((work / "manifest.json").read_text())
            self.assertEqual([law["law"] for law in laws], names[2:])
            self.assertEqual([law["seeds"] for law in laws], [2, 2])
            self.assertFalse(laws[0]["defer_probe_gate"])
            self.assertEqual(laws[0]["seed_zero"], {"status": 124, "timed_out": True, "stdout": "", "stderr": ""})
            self.assertEqual(publish(root), 3)
            failures = [json.loads(line) for line in (root / "failure-groups.jsonl").read_text().splitlines()]
            self.assertEqual([row["group"][:2] for row in failures], [[name, "prepare_red"] for name in names[:2]])
            for row in failures:
                report = Path(row["reason"].rsplit("; see ", 1)[1])
                self.assertTrue(report.is_relative_to(root / "prepared/contracts"))
                self.assertTrue(report.is_file())
            self.assertIn("link refused", failures[1]["reason"])

    def test_every_selected_contract_law_builds_a_campaign_entry(self):
        # A law the inventory selects must never stop preparation as an
        # unsupported fixture (NET-18 public_connect_preflight carries only a
        # file-level test-env, which the seeded base run does not need).
        contracts = prepare.selected_laws()["contracts"]
        with tempfile.TemporaryDirectory() as held:
            _, entries = prepare.contract_inputs(contracts, Path(held))
        self.assertEqual(entries.keys(), contracts.keys())

    def test_runner_campaign_binds_the_selected_laws_grants(self):
        laws = prepare.selected_laws()["runner-adapters"]
        with tempfile.TemporaryDirectory() as held:
            work = Path(held)
            _, entries = prepare.runner_inputs(laws, work)
            source = (work / "runner_calls.hirsel").read_text()
        self.assertEqual(entries.keys(), laws.keys())
        self.assertIn("fn campaign_law_calls_session_mismatch(tasks: Tasks, seed_grant: Env, trace_sink: Telemetry)", source)
        self.assertIn("let verdict = law_calls_session_mismatch(time, provide.random(seed), tasks, "
                      "network, ProvidedSockets, trace_sink)", source)
        self.assertIn("let verdict = law_calls_two_streams(time, provide.random(seed), tasks, "
                      "network, ProvidedSockets, trace_sink)", source)

    def test_a_pinned_member_is_staged_at_its_pinned_commit(self):
        # The pinset binds the first commit; the branch tip renames the law, so
        # staging the tip shows here.
        with tempfile.TemporaryDirectory() as held:
            root = Path(held)
            repo, pinset = root / "realtime", root / "pins"
            (repo / "dtls").mkdir(parents=True)
            pinset.mkdir()
            git = ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t"]
            subprocess.run(git[:3] + ["init", "--quiet"], check=True)
            (repo / "hirsel.hcfg").write_text('pkg_v1.Workspace(members: ["dtls"])\n')
            (repo / "hirsel.lock").write_text("pkg_v1.Lock(packages: [])\n")
            (repo / "dtls/hirsel.hcfg").write_text("""pkg_v1.Package(
    name: "hirsel.ai/dtls",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [],
    dependencies: [],
    tests: Some(Tests(sources: [("vopr_laws.hirsel", "laws")], root_limit: None, grants: [], runs: [])),
)
""")
            commits = []
            for law in ("pinned_law", "tip_law"):
                (repo / "dtls/vopr_laws.hirsel").write_text(f"@test\nfn {law}(seed_grant: Env) -> Result[(), ()] {{ Ok(()) }}\n")
                subprocess.run(git + ["add", "."], check=True)
                subprocess.run(git + ["commit", "--quiet", "-m", law], check=True)
                commits.append(subprocess.check_output(git + ["rev-parse", "HEAD"], text=True).strip())
            (pinset / "hirsel.hcfg").write_text(f"""pkg_v1.Package(
    name: "hirsel.ai/fixture_cohort",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [],
    dependencies: [("dtls", Published(
        package: "hirsel.ai/dtls",
        major: 1,
        root: "sha256:{'0' * 64}",
        locator: Git(url: "file://{repo}", rev: "{commits[0]}", reference: None, dir: Some("dtls")),
        authority: [],
    ))],
)
""")
            external = prepare.external_workspace(pinset, root / "stage", None)
            laws = prepare.selected_laws(probes={}, external=external)
        self.assertEqual(laws["dtls"], {"hirsel.ai/dtls@1/laws/pinned_law": "hirsel.ai/dtls@1/laws/pinned_law"})
        self.assertEqual(external["dtls"]["revision"], f"git:file://{repo}#{commits[0]}/dtls")

    def test_the_store_crash_sim_requires_its_verified_outcome_witnesses(self):
        # Each label follows the check it names (store_crash_sim_laws.hirsel),
        # so a campaign that verifies none of one outcome is a reach red.
        probes = {}
        laws = prepare.seeded_package_laws(prepare.ROOT / "core/programs/store", probes)
        self.assertIn("store@1/store/claim_regenerated_admissions", laws)
        self.assertEqual(probes["store@1/store/test_store_crash_sim"], {
            "crash sim recovered from a power cut": False,
            "crash sim recovered past the durable floor": False,
            "crash sim repaired a damaged pack": False,
            "crash sim restored a backup leased on Tiered": True,
        })


if __name__ == "__main__":
    unittest.main()
