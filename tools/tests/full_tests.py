#!/usr/bin/env python3
"""Exercise deterministic sharding and verdict reporting in tools/toolchain-dist/full-tests."""

from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
from textwrap import dedent
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "tools/toolchain-dist/full-tests"
EVENT_LOGS = ROOT / "tools/buck2/event_logs.py"
QUALIFICATION = ROOT / "tools/buck2/test_qualification.py"
SUPERVISOR = ROOT / "tools/buck2/test_supervisor.py"
SHA = "a" * 40
CONFIG = "root//tools/buck2:checked#1234"

loader = SourceFileLoader("full_tests", str(SCRIPT))
entry = module_from_spec(spec_from_loader(loader.name, loader))
loader.exec_module(entry)


class ShardSelectionTest(unittest.TestCase):
    def test_parse_shard_validates_bounds_and_syntax(self):
        self.assertEqual(entry.parse_shard("1/1"), (1, 1))
        self.assertEqual(entry.parse_shard("1/8"), (1, 8))
        self.assertEqual(entry.parse_shard("8/8"), (8, 8))
        self.assertEqual(entry.parse_shard("3/12"), (3, 12))
        for bad in ("", "0/8", "9/8", "1/0", "0/0", "-1/8", "1/-8", "01/8", "1/08",
                    "1", "1/2/3", "a/b", " 1/8", "1/8 ", "1.0/8"):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                entry.parse_shard(bad)

    def test_shards_are_deterministic_disjoint_and_exhaustive(self):
        # Unsorted with realistic non-multiple count (435 targets across 8 shards).
        targets = [f"root//:target-{i:03d}" for i in range(435)]
        shuffled = list(reversed(targets))
        expected = sorted(targets)
        self.assertEqual(entry.select_shard(shuffled, None), expected)

        for total in (1, 3, 8, 16):
            shards = [entry.select_shard(shuffled, (index, total)) for index in range(1, total + 1)]
            # Identical regardless of uquery output ordering.
            self.assertEqual(shards, [entry.select_shard(targets, (index, total)) for index in range(1, total + 1)])
            flattened = [item for shard in shards for item in shard]
            self.assertEqual(len(flattened), len(set(flattened)), f"duplicate target across {total} shards")
            self.assertEqual(sorted(flattened), expected, f"union mismatch across {total} shards")
            lengths = [len(shard) for shard in shards]
            self.assertLessEqual(max(lengths) - min(lengths), 1)

    def test_shards_exceeding_target_count_partition_cleanly(self):
        targets = ["root//:b", "root//:a", "root//:c"]
        shards = [entry.select_shard(targets, (index, 8)) for index in range(1, 9)]
        self.assertEqual(shards[:3], [["root//:a"], ["root//:b"], ["root//:c"]])
        self.assertEqual(shards[3:], [[], [], [], [], []])
        self.assertEqual(sorted(item for shard in shards for item in shard), sorted(targets))


class SignedQualificationTest(unittest.TestCase):
    def setUp(self):
        import sentinel_depot
        self.signed = sentinel_depot
        self.label = "//:hirsel-zstd-unittest"
        self.claim = dict(domain=sentinel_depot.DOMAIN, key="1" * 64, config="2" * 64, outcome="Passed")
        self.claim.update(label=self.label, platform=CONFIG, rotation=entry.qualification.rot_day(
            self.label, entry.qualification.utc_day()))
        self.producer = dict(sha=SHA, day=entry.qualification.utc_day(), epoch=4, claim=self.claim,
                             result=dict(revision=SHA, status=entry.event_logs.PASS, provenance=dict(
            suite=self.label[3:], configuration=dict(full_name=CONFIG), execution="fresh",
            command_kind="RemoteCommand", start_time=[int(time.time()), 0], event_timestamp=[int(time.time()), 0],
            command_succeeded=True, signed_exit_code=0, digest="7" * 64 + ":123")))
        self.row = dict(hit=True, key=self.claim["key"], domain=self.claim["domain"], config=self.claim["config"],
                        outcome="Passed", tier="sentinel", epoch=4, basis=dict(builders=[], checkers=[], testers=["T2"]),
                        origin="3" * 64, evidence=dict.fromkeys(("stdout", "stderr", "laws", "coverage"), "blob"),
                        producer=self.producer)
        self.depot = sentinel_depot.Depot()
        self.address = tuple(self.claim[k] for k in ("domain", "key", "config"))
        self.records = {self.address: self.row}
        self.depot.binary = "hirsel"
        self.enterContext(patch.object(self.depot, "_get", side_effect=lambda claim: self.records.get(
            tuple(claim[k] for k in ("domain", "key", "config")))))

    def test_exact_signed_positive_claim_and_no_self_attestation(self):
        count = entry.qualification.may_count
        for gate in ("sentinel", "release"):
            self.assertTrue(count(self.row, gate, self.claim, self.depot))
        self.assertFalse(count(dict(self.row, validated=True), "release", self.claim, self.depot))
        for field, value in (("domain", "host:other"), ("key", "other"), ("config", "another-backend"),
                             ("epoch", 5), ("basis", {"testers": ["another"]}), ("origin", "forged"),
                             ("tier", "release"), ("producer", dict(self.producer, day=42)), ("evidence", {})):
            with self.subTest(field=field):
                self.assertFalse(count(dict(self.row, **{field: value}), "release", self.claim, self.depot))
        no_producer = self.signed.Depot()
        no_producer.binary = None
        self.assertFalse(count(self.row, "release", self.claim, no_producer))
        for different in ({"epoch": 5}, {"basis": {"testers": ["another"]}}):
            self.assertFalse(count(self.row, "release", dict(self.claim, **different), self.depot))
        for platform in ("different-architecture", "another-release-profile"):
            self.assertFalse(count(self.row, "release", dict(self.claim, platform=platform), self.depot))

    def test_even_authentic_records_need_the_required_tier_and_exact_outcome(self):
        for tier in ("ephemeral", "local", "unknown", "release"):
            row = dict(self.row, tier=tier)
            self.records[self.address] = row
            self.assertEqual(entry.qualification.may_count(row, "sentinel", self.claim, self.depot), tier == "release")
        self.claim = dict(self.claim, domain="tool:tlc-v1")
        self.row = dict(self.row, domain=self.claim["domain"])
        self.address = tuple(self.claim[k] for k in ("domain", "key", "config"))
        for outcome in ("Fail", "Infra", "Timeout", "Flaky", "ToDepth", {"Sampled": {"seeds_lo": 0, "seeds_hi": 1}}):
            row = dict(self.row, outcome=outcome)
            self.records[self.address] = row
            for required in ("Passed", "Proved", "Closed", "Exhaustive"):
                self.assertFalse(entry.qualification.may_count(row, "release", dict(self.claim, outcome=required),
                                                              self.depot))
        for tag, parameters in (("Proved", {"axioms": []}), ("Exhaustive", {"states": 3}),
                                ("RefutedExpected", {"label": "invariant"})):
            row = dict(self.row, outcome={tag: parameters})
            self.records[self.address] = row
            self.assertTrue(entry.qualification.may_count(row, "release", dict(self.claim, outcome=tag,
                                                                              parameters=parameters), self.depot))
        params = dict(seeds_lo=0, seeds_hi=1)
        row = dict(self.row, outcome={"Sampled": params})
        self.records[self.address] = row
        for expected, allowed in ((params, True), (dict(params, seeds_hi=2), False), (dict(params, seeds_hi=True), False)):
            self.assertEqual(entry.qualification.may_count(row, "release", dict(self.claim, outcome="Sampled",
                                                                                parameters=expected), self.depot), allowed)

    def test_warm_chunk_runs_only_misses_and_retains_the_original_witness(self):
        other = "//:live"
        targets = ["root" + label for label in (self.label, other)]
        live = dict(buck_exit_code=0, local_changes=False, executions={other: "fresh"}, verdicts={other: "pass"},
                    errors=[], fresh_runs={other: dict(self.producer["result"], provenance=dict(
                        self.producer["result"]["provenance"], suite="live"))}, wall_time={other: 2})
        self.depot.binary = "hirsel"
        with patch.object(self.signed, "Depot", return_value=self.depot), \
             patch.object(self.signed, "requirements", return_value={self.label: self.claim}), \
             patch.object(self.signed, "clean", return_value=True), \
             patch.object(entry.qualification, "configured_targets", return_value={self.label: CONFIG, other: CONFIG}), \
             patch.object(entry, "run_chunk", return_value=live) as invoke:
            report = entry.gate_chunk(["buck2", "test"], SHA, targets, "sentinel", "2")
        self.assertEqual(invoke.call_args.args[2], ["root" + other])
        self.assertEqual(report["executions"], {other: "fresh", self.label: "depot"})
        report["sha"] = SHA
        self.signed.confirmed(report, "release", self.depot, {self.label: self.claim})
        for missing in ("reused", "claims"):
            evidence = dict(report["leaf_evidence"], **{missing: {}})
            with self.assertRaises(ValueError):
                self.signed.confirmed(dict(report, leaf_evidence=evidence), "release", self.depot, {self.label: self.claim})
        self.records.clear()
        with patch.object(self.depot, "_get", return_value=None), self.assertRaisesRegex(ValueError, "signed producer"):
            self.signed.confirmed(report, "release", self.depot, {self.label: self.claim})

    def test_uncached_rot_and_original_execution_are_required(self):
        for changed in (dict(day=entry.qualification.utc_day() - 8), dict(epoch=3),
                        dict(result=dict(self.producer["result"], provenance=dict(
                            self.producer["result"]["provenance"], execution="cached")))):
            row = dict(self.row, producer=dict(self.producer, **changed))
            self.records[self.address] = row
            self.assertFalse(entry.qualification.may_count(row, "sentinel", self.claim, self.depot))

    def test_same_label_cannot_replay_a_signed_hit_after_input_bytes_change(self):
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            buck = root / ".buck2/bin/buck2"
            buck.parent.mkdir(parents=True)
            buck.write_text(f"""#!/usr/bin/env python3
import json, sys
label, platform = {"root" + self.label!r}, {CONFIG!r}
tool = "root//:harness"
if sys.argv[1] == "audit":
    print(json.dumps({{"hirsel.remote_properties": "kiln_executor_runtime=kiln-runtime-sha256-" + "0"*64}}))
elif sys.argv[1] == "targets":
    print(label, "1"*32)
elif sys.argv[1] == "build":
    print(json.dumps({{tool: "harness"}}))
elif "--json" in sys.argv:
    print(json.dumps({{f"{{label}} ({{platform}})": dict(pool=True, harness=f"{{tool}} ({{platform}})",
                    bin_exes={{}}, files_env={{}}, release_bin_exes={{}}, front_observer_bin_exes={{}})}}))
else:
    print(f"{{label}} ({{platform}})")
""")
            buck.chmod(0o755)
            subprocess.run(["git", "init", "-q", root], check=True)
            (root / ".gitignore").write_text(".buck2/\n")
            def candidate(contents):
                (root / "harness").write_bytes(contents)
                subprocess.run(["git", "add", "."], cwd=root, check=True)
                subprocess.run(["git", "commit", "-qm", "candidate"], cwd=root, check=True,
                               env=dict(os.environ, GIT_AUTHOR_NAME="Fixture", GIT_COMMITTER_NAME="Fixture",
                                        GIT_AUTHOR_EMAIL="fixture@example.invalid", GIT_COMMITTER_EMAIL="fixture@example.invalid"))
                sha = entry.qualification.checkout_sha(root)
                return sha, self.signed.candidate_claims(root, [self.label], 2, sha)[self.label]
            old_sha, old = candidate(b"older leaf binary")
            sha, required = candidate(b"new leaf binary")
            self.assertNotEqual(required["key"], old["key"])
            producer = dict(self.producer, sha=old_sha, claim=old, result=dict(self.producer["result"], revision=old_sha))
            row = dict(self.row, producer=producer, key=old["key"], config=old["config"])
            self.records[old["domain"], old["key"], old["config"]] = row
            self.assertTrue(entry.qualification.may_count(row, "release", old, self.depot))
            report = dict(sha=sha, configured={self.label: CONFIG}, verdicts={self.label: "pass"},
                          executions={self.label: "depot"}, leaf_evidence=dict(claims={self.label: old},
                          fresh={}, reused={self.label: row}))
            for gate in ("sentinel", "release"):
                with self.assertRaisesRegex(ValueError, "signed producer"):
                    self.signed.confirmed(report, gate, self.depot, {self.label: required})
            report.update(executions={self.label: "fresh"}, leaf_evidence=dict(claims={self.label: old},
                          fresh={self.label: producer["result"]}, reused={}, producers={self.label: producer}))
            with patch.object(self.depot, "publish") as put:
                self.signed.publish_passes(report, sha, self.depot, {self.label: required})
                put.assert_not_called()

    def test_execution_timestamps_bound_the_signed_rotation(self):
        for field in ("start_time", "event_timestamp"):
            for stamp in (None, [int(time.time()) - 8 * 86400, 0], [int(time.time()) + 3600, 0], [0, -1]):
                with self.subTest(field=field, stamp=stamp):
                    run = dict(self.producer["result"]["provenance"])
                    if stamp is None:
                        del run[field]
                    else:
                        run[field] = stamp
                    row = dict(self.row, producer=dict(self.producer, result=dict(status=1, revision=SHA, provenance=run)))
                    self.records[self.address] = row
                    self.assertFalse(entry.qualification.may_count(row, "release", self.claim, self.depot))


class FullTestsCliTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(dir="/tmp")
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name) / "repo"
        self.root.mkdir()
        (self.root / ".git/refs").mkdir(parents=True)
        (self.root / ".git/objects").mkdir()
        (self.root / ".git/HEAD").write_text(SHA + "\n")
        (self.root / "buck-out").mkdir()
        (self.root / "tools/toolchain-dist").mkdir(parents=True)
        (self.root / "tools/buck2").mkdir(parents=True)
        shutil.copyfile(SCRIPT, self.root / "tools/toolchain-dist/full-tests")
        (self.root / "tools/toolchain-dist/full-tests").chmod(0o755)
        shutil.copyfile(EVENT_LOGS, self.root / "tools/buck2/event_logs.py")
        shutil.copyfile(ROOT / 'tools/buck2/sentinel_depot.py', self.root / 'tools/buck2/sentinel_depot.py')
        shutil.copyfile(QUALIFICATION, self.root / "tools/buck2/test_qualification.py")
        shutil.copyfile(SUPERVISOR, self.root / "tools/buck2/test_supervisor.py")
        self.calls = Path(scratch.name) / "calls.jsonl"
        self.targets = [f"root//:suite-{i:02d}" for i in range(19)]
        self.write_fake_buck()

    def write_fake_buck(self, statuses=None, build_failures=None, infra_targets=None, cached=(),
                        *, observed_sha=SHA, observed_config=CONFIG, duplicate=False, command_exit=0):
        statuses = statuses or {}
        build_failures = set(build_failures or ())
        infra_targets = set(infra_targets or ())
        buck = self.root / ".buck2/bin/buck2"
        buck.parent.mkdir(parents=True, exist_ok=True)
        buck.write_text(f"#!{sys.executable}\n" + dedent(f"""\
            import json
            from pathlib import Path
            import sys

            calls = Path({str(self.calls)!r})
            argv = sys.argv[1:]
            if argv[0] == "uquery":
                # Emit reverse order to prove full-tests sorts deterministically.
                for target in reversed({self.targets!r}):
                    print(target)
                sys.exit(0)
            if argv[0] == "cquery":
                for target in argv[-1].removeprefix("set(").removesuffix(")").split():
                    print(target + " (" + {CONFIG!r} + ")")
                sys.exit(0)
            if argv[0] == "log" and argv[1] == "show":
                sys.stdout.write(Path(argv[2]).read_text())
                sys.exit(0)
            if argv[0] == "build":
                with calls.open("a") as out:
                    out.write(json.dumps({{"tool": "buck", "argv": argv}}) + "\\n")
                print(json.dumps({{"root//:hirsel-toolchain": str(Path.cwd() / "buck-out/toolchain")}}))
                sys.exit(0)
            assert argv[0] == "test", argv
            with calls.open("a") as out:
                out.write(json.dumps({{"tool": "buck", "argv": argv}}) + "\\n")
            targets = [item for item in argv[1:] if item.startswith(("root//", "//"))]
            report_path = Path(argv[argv.index("--build-report") + 1]) if "--build-report" in argv else None
            event_path = Path(argv[argv.index("--event-log") + 1]) if "--event-log" in argv else None
            statuses = {statuses!r}
            build_failures = {sorted(build_failures)!r}
            infra_targets = {sorted(infra_targets)!r}

            results = {{}}
            def event(kind, **row):
                return dict(Event=dict(timestamp=[1796247514, 0], data={{kind: dict(data=row)}}))

            events = [
                event("SpanStart", Command={{}}),
                event("Instant", VersionControlRevision=dict(git_revision={observed_sha!r}, has_local_changes=False),
                      TargetPatterns=dict(target_patterns=[dict(value=target) for target in targets]),
                      BuildPhaseEnd=dict(status=1)),
            ]
            exit_code = 0
            any_build_fail = False
            any_infra = False
            for target in targets:
                if target in build_failures:
                    results[target] = {{"success": "FAIL"}}
                    any_build_fail = True
                    exit_code = 3
                    print(f"Action failed: {{target}}")
                    continue
                if target in infra_targets:
                    results[target] = {{"success": "FAIL"}}
                    any_infra = True
                    exit_code = 3
                    print("Remote Execution Error")
                    continue
                results[target] = dict(success="SUCCESS", configured={{{CONFIG!r}: dict(success="SUCCESS")}})
                status = statuses.get(target, 1)
                if status in (2, 5, 6):
                    exit_code = exit_code or 32
                elif status == 11:
                    exit_code = exit_code or 32
                remote = dict(RemoteCommand=dict(cache_hit=target in {cached!r}))
                report = dict(status=dict(Success={{}}), details=dict(command_kind=dict(command=remote),
                                                                    signed_exit_code={command_exit!r}))
                label = dict(name=target.split(":")[1])
                execution = dict(suite=dict(suite_name=label["name"],
                                 target_label=dict(label=label, configuration=dict(full_name={observed_config!r}))),
                                 command_report=report)
                events.append(event("SpanEnd", TestRun=execution))
                result = event("Instant", TestResult=dict(name=target, status=status, duration_us=1000 * (1 + int(target[-2:])), details=""))
                events.extend([result] * (2 if {duplicate!r} else 1))
            events.append(event("SpanEnd", Command={{}}))
            if report_path is not None:
                report_path.write_text(json.dumps({{
                    "success": not (any_build_fail or any_infra),
                    "error_category": "INFRA" if (any_infra and not any_build_fail) else ("USER" if any_build_fail else None),
                    "results": results,
                }}))
            if event_path is not None:
                event_path.write_text("".join(json.dumps(ev) + "\\n" for ev in events))
            sys.exit(exit_code)
            """))
        buck.chmod(0o755)

    def run_cli(self, *args):
        return subprocess.run(
            [sys.executable, "-B", str(self.root / "tools/toolchain-dist/full-tests"), *args],
            cwd=self.root, capture_output=True, text=True,
        )

    def read_calls(self):
        if not self.calls.exists():
            return []
        return [json.loads(line) for line in self.calls.read_text().splitlines()]

    def test_cli_refuses_invalid_shard_arguments(self):
        for bad in ("0/8", "9/8", "1/0", "-1/8", "bogus", "01/8"):
            with self.subTest(bad=bad):
                done = self.run_cli(f"--shard={bad}")
                self.assertNotEqual(done.returncode, 0)
                self.assertIn("invalid shard", done.stderr)

    def test_list_shards_cover_exact_unsharded_set(self):
        full = self.run_cli("--list")
        self.assertEqual(full.returncode, 0, full.stderr)
        full_targets = full.stdout.splitlines()
        self.assertEqual(full_targets, sorted(self.targets))

        combined = []
        for index in range(1, 9):
            part = self.run_cli("--shard", f"{index}/8", "--list")
            self.assertEqual(part.returncode, 0, part.stderr)
            combined.extend(part.stdout.splitlines())
        self.assertEqual(len(combined), len(set(combined)))
        self.assertEqual(sorted(combined), full_targets)

    def test_sharded_run_with_verdict_report_classifies_outcomes(self):
        shard1 = entry.select_shard(self.targets, (1, 8))
        # shard1 has 3 targets: suite-00, suite-08, suite-16
        self.assertEqual(shard1, ["root//:suite-00", "root//:suite-08", "root//:suite-16"])
        self.write_fake_buck(
            statuses={"root//:suite-00": 1, "root//:suite-08": 2},
            build_failures={"root//:suite-16"},
        )
        verdict_file = self.root / "verdicts.json"
        done = self.run_cli("--shard", "1/8", "--jobs", "2", "--keep-going",
                            "--verdict-report", str(verdict_file))
        self.assertNotEqual(done.returncode, 0)
        calls = self.read_calls()
        self.assertEqual([call["tool"] for call in calls], ["buck"])
        test_argv = calls[0]["argv"]
        self.assertEqual(test_argv[test_argv.index("-j") + 1], "2")
        self.assertIn("--keep-going", test_argv)
        self.assertIn("--ignore-tests-attribute", test_argv)
        report = json.loads(verdict_file.read_text())
        self.assertEqual(report["shard"], "1/8")
        self.assertEqual(report["total_targets"], len(self.targets))
        self.assertEqual(report["selected_targets"], 3)
        self.assertEqual(report["wall_time"], {"//:suite-00": 0.001, "//:suite-08": 0.009, "//:suite-16": None})
        self.assertEqual(report["verdicts"], {
            "//:suite-00": "pass",
            "//:suite-08": "fail",
            "//:suite-16": "fail",
        })

    def test_a_run_refuses_an_omitted_leaf_even_on_buck_success(self):
        self.write_fake_buck(statuses={"root//:suite-03": entry.event_logs.OMITTED})
        done = self.run_cli("--target", "//:suite-03")
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("no passing execution for //:suite-03", done.stderr)

    def test_untrusted_cache_hit_stays_incomplete_with_or_without_receipt(self):
        self.write_fake_buck(cached=("root//:suite-04",))
        receipt = self.root / "selected-tests.json"
        for options in ([], ["--verdict-report", str(receipt)]):
            with self.subTest(options=options):
                done = self.run_cli("--shard", "5/19", *options)
                self.assertNotEqual(done.returncode, 0)
                self.assertIn("//:suite-04: cached verdict has no validated original producer", done.stderr)
        report = json.loads(receipt.read_text())
        self.assertEqual(report["verdicts"], {"//:suite-04": "unknown"})
        self.assertEqual(report["executions"], {"//:suite-04": "cached"})
        self.assertEqual(report["wall_time"], {"//:suite-04": None})

    def test_partial_selection_rejects_mismatched_execution_evidence(self):
        for defect in (dict(observed_sha="b" * 40), dict(observed_config="wrong"),
                       dict(duplicate=True), dict(command_exit=9)):
            with self.subTest(defect=defect):
                self.write_fake_buck(**defect)
                done = self.run_cli("--target", "//:suite-04")
                self.assertNotEqual(done.returncode, 0)
                self.assertIn("no passing execution for //:suite-04", done.stderr)
        self.write_fake_buck()
        done = self.run_cli("--target", "//:suite-04")
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)

    def test_infra_and_timeout_statuses_classify_distinctly(self):
        shard2 = entry.select_shard(self.targets, (2, 8))
        # shard2 has 3 targets: suite-01, suite-09, suite-17
        self.write_fake_buck(
            statuses={"root//:suite-01": 6, "root//:suite-09": 11},
            infra_targets={"root//:suite-17"},
        )
        verdict_file = self.root / "verdicts-2.json"
        done = self.run_cli("--shard", "2/8", "--keep-going", "--verdict-report", str(verdict_file))
        self.assertNotEqual(done.returncode, 0)
        report = json.loads(verdict_file.read_text())
        self.assertEqual(report["verdicts"], {
            "//:suite-01": "timeout",
            "//:suite-09": "unknown",
            "//:suite-17": "unknown",
        })


if __name__ == "__main__":
    unittest.main()
