#!/usr/bin/env python3
"""Exercise deterministic sharding and verdict reporting in tools/toolchain-dist/full-tests."""

from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from textwrap import dedent
import unittest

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
        (self.root / "core/tools").mkdir(parents=True)
        shutil.copyfile(SCRIPT, self.root / "tools/toolchain-dist/full-tests")
        (self.root / "tools/toolchain-dist/full-tests").chmod(0o755)
        shutil.copyfile(EVENT_LOGS, self.root / "tools/buck2/event_logs.py")
        shutil.copyfile(QUALIFICATION, self.root / "tools/buck2/test_qualification.py")
        shutil.copyfile(SUPERVISOR, self.root / "tools/buck2/test_supervisor.py")
        self.calls = Path(scratch.name) / "calls.jsonl"
        self.targets = [f"root//:suite-{i:02d}" for i in range(19)]
        self.write_fake_law_board()
        self.write_fake_buck()

    def write_fake_law_board(self):
        script = self.root / "core/tools/law_board.py"
        script.write_text(dedent(f"""\
            import json, pathlib, sys
            with pathlib.Path({str(self.calls)!r}).open("a") as out:
                out.write(json.dumps({{"tool": "law_board", "argv": sys.argv[1:]}}) + "\\n")
            """))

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

    def test_unsharded_run_partitions_the_universe_into_chunks_with_one_receipt(self):
        # One Buck command over the whole universe outlives the daemon's 3-hour idle timeout.
        chunks = entry.qualification.CHUNKS
        ordered = sorted(self.targets)
        receipt = self.root / "selected-tests.json"
        done = self.run_cli("--verdict-report", str(receipt))
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        calls = self.read_calls()
        self.assertEqual([call["tool"] for call in calls], ["buck"] * (chunks + 1) + ["law_board"])
        tests = [call["argv"] for call in calls[:chunks]]
        self.assertTrue(all(argv[0] == "test" and "--ignore-tests-attribute" in argv for argv in tests))
        self.assertEqual([[item for item in argv if item.startswith("root//:")] for argv in tests],
                         [ordered[index::chunks] for index in range(chunks)])
        self.assertEqual(calls[chunks]["argv"][0], "build")
        report = json.loads(receipt.read_text())
        universe = [target.removeprefix("root") for target in ordered]
        self.assertEqual((report["partial"], report["shard"], report["local_changes"]), (False, None, False))
        self.assertEqual((report["total_targets"], report["selected_targets"]), (19, 19))
        self.assertEqual((report["buck_exit_code"], report["errors"]), (0, []))
        self.assertEqual(report["configured"], dict.fromkeys(universe, CONFIG))
        self.assertEqual(report["verdicts"], dict.fromkeys(universe, "pass"))
        self.assertEqual(report["executions"], dict.fromkeys(universe, "fresh"))

    def test_a_failing_chunk_runs_the_rest_and_keeps_its_failure(self):
        chunks = entry.qualification.CHUNKS
        self.write_fake_buck(statuses={"root//:suite-00": 2})
        receipt = self.root / "selected-tests.json"
        done = self.run_cli("--verdict-report", str(receipt))
        self.assertNotEqual(done.returncode, 0)
        # The board still runs after a red leaf, after the toolchain build, so a prerelease judges every red.
        self.assertEqual([call["tool"] for call in self.read_calls()], ["buck"] * (chunks + 1) + ["law_board"])
        report = json.loads(receipt.read_text())
        self.assertEqual(report["buck_exit_code"], 32)
        self.assertEqual(report["verdicts"], {target.removeprefix("root"): "fail" if target == "root//:suite-00"
                                              else "pass" for target in self.targets})

    def test_sharded_run_with_verdict_report_skips_laws_and_classifies_outcomes(self):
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

    def test_unsharded_report_refuses_an_omitted_leaf_even_on_buck_success(self):
        self.write_fake_buck(statuses={"root//:suite-03": entry.event_logs.OMITTED},
                             cached=("root//:suite-04",))
        done = self.run_cli()
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("no passing execution for //:suite-03", done.stderr)
        self.assertEqual([call["tool"] for call in self.read_calls()],
                         ["buck"] * (entry.qualification.CHUNKS + 1) + ["law_board"])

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
