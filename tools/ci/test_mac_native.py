"""Drive the Mac unittest runner with libtest-shaped subprocess output."""

from contextlib import redirect_stdout
from io import StringIO
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import mac_native


HARNESS = """\
import os
import sys

args = sys.argv[1:]
if args == ["--list"] and os.getcwd().endswith("hirsel-check-tests"):
    print(f"{os.path.basename(sys.argv[0])}_case: test\\n\\n1 test, 0 benchmarks")
elif args == ["--list"] and os.path.basename(sys.argv[0]) == "native":
    print("native_case: test\\n\\n1 test, 0 benchmarks")
elif args == ["--list"] and os.path.basename(sys.argv[0]) == "record":
    print("record_case: test\\n\\n1 test, 0 benchmarks")
elif args == ["--list"] and os.getcwd().endswith("hirsel-driver-tests"):
    print("command_case: test\\n\\n1 test, 0 benchmarks")
elif args == ["--list"] and os.getcwd().endswith("hirsel-test-runner"):
    print("runner_case: test\\n\\n1 test, 0 benchmarks")
elif args == ["--list"] and os.getcwd().endswith("hirsel-cli-args"):
    print("grammar_case: test\\n\\n1 test, 0 benchmarks")
elif args == ["--list"] and os.getcwd().endswith("hirsel-cli"):
    print("cli_case: test\\n\\n1 test, 0 benchmarks")
elif args == ["--list"]:
    print("first: test\\nsecond: test\\nopt_in: test\\n\\n3 tests, 0 benchmarks")
elif args == ["--list", "--ignored"] and os.getcwd().endswith(("hirsel-driver-tests", "hirsel-cli", "hirsel-cli-args", "hirsel-check-tests", "hirsel-test-runner")):
    print("0 tests, 0 benchmarks")
elif args == ["--list", "--ignored"]:
    print("opt_in: test\\n\\n1 test, 0 benchmarks")
else:
    flag, case, threads = args
    assert flag == "--exact" and threads == "--test-threads=1"
    assert case in ("first", "second", "cli_case", "grammar_case", "runner_case", "command_case", "record_case", "native_case", "check_case", "link_case", "a_link_id_is_not_the_compiler")
    assert os.environ["HIRSEL_JOBS"] == "1"
    assert os.path.isfile(os.environ["HIRSEL_CORE_RT_SCRIPTED_ARCHIVE"])
    assert os.path.isfile(os.environ["HIRSEL_CORE_RT_SCRIPTED_RECORD_ARCHIVE"])
    if case == os.environ.get("CLI_SUMMARY_CASE"):
        print("test result: 1 passed, 0 failed, 0 timed out, 0 cached, 0 not run")
    passed = int(case != os.environ.get("SKIP_CASE"))
    print(f"test result: ok. {passed} passed; 0 failed; {1 - passed} ignored; "
          "0 measured; 2 filtered out; finished in 0.00s")
"""


class NativeDriverTest(unittest.TestCase):
    def setUp(self):
        work = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.harness = work / "libtest"
        self.harness.write_text(f"#!{sys.executable}\n{HARNESS}")
        self.harness.chmod(0o755)
        self.binaries = work / "binaries"
        self.binaries.mkdir()
        for name in ("harness", "cli", "grammar", "runner", "command", "record", "native", "check", "link", "compiler_identity"):
            (self.binaries / name).symlink_to(self.harness)
        for name in ("scripted_record", "store-retain"):
            (self.binaries / name).touch()
        for helper in ("platform-host", "supervisor"):
            (self.binaries / helper).mkdir()
        self.inputs = work / "inputs"
        self.inputs.mkdir()
        (self.inputs / "kit").mkdir()
        (self.inputs / "kit/manifest.json").touch()
        (self.inputs / "place-packages").mkdir()
        for archive in mac_native.DRIVER_RUNTIMES.values():
            (self.inputs / f"{archive}.a").touch()
        self.output = self.enterContext(redirect_stdout(StringIO()))
        self.enterContext(patch.object(mac_native, "seed_dev_cache"))
        self.enterContext(patch.object(mac_native.shutil, "which", return_value=sys.executable))

    def test_runs_all_default_cases_with_explicit_exclusions(self):
        self.assertFalse(mac_native.run_driver(self.binaries, self.inputs))
        summary = self.output.getvalue()
        self.assertIn("PASS first\n", summary)
        self.assertIn("PASS second\n", summary)
        self.assertIn("PASS a_link_id_is_not_the_compiler\n", summary)
        self.assertIn("10/10 default driver tests passed (shard 1/1, inventory 10).", summary)
        self.assertIn("1 explicitly ignored driver tests\nopt_in\n", summary)
        self.assertIn("launcher::laws::cgroup_lifecycle (Linux cgroups)", summary)

    def test_zero_passes_with_exit_zero_fails_the_job(self):
        with patch.dict(os.environ, SKIP_CASE="first"):
            self.assertTrue(mac_native.run_driver(self.binaries, self.inputs))
        self.assertIn("FAIL first (exit 0)", self.output.getvalue())
        self.assertIn("9/10 default driver tests passed (shard 1/1, inventory 10).", self.output.getvalue())

    def test_cli_summary_does_not_count_as_a_libtest_summary(self):
        with patch.dict(os.environ, CLI_SUMMARY_CASE="first"):
            self.assertFalse(mac_native.run_driver(self.binaries, self.inputs))
        self.assertIn("PASS first\n", self.output.getvalue())

    def test_case_timeout_stops_its_compiler_process_group(self):
        for case, timeout in (
            ("first", 300),
            ("native::tests::dev_laws::package_dev_s1_recovers_before_store_install", 720),
            ("native::tests::dev_laws::place_starter::generated_place_serves_authenticated_rows", 960),
            ("native::tests::dev_laws::place_starter::workspace_serves_edits_and_restarts", 360),
            ("native::tests::dev_laws::place_starter::nested_exec_dies_with_its_caller", 360),
        ):
            with (self.subTest(case=case),
                  patch.object(mac_native.subprocess, "Popen") as popen,
                  patch.object(mac_native.os, "killpg") as kill):
                process = popen.return_value.__enter__.return_value
                process.pid = 1234
                process.wait.side_effect = [subprocess.TimeoutExpired([], timeout), 0]
                failure = mac_native.run_driver_case(self.harness, {}, case)
                self.assertIn(f"{case} (exit timeout)", failure)
                self.assertTrue(popen.call_args.kwargs["start_new_session"])
                kill.assert_called_once_with(1234, signal.SIGKILL)
                self.assertEqual(process.wait.call_count, 2)
                self.assertEqual(process.wait.call_args_list[0].kwargs, {"timeout": timeout})

    def test_shards_run_each_selector_once(self):
        for shard in range(2):
            self.assertFalse(mac_native.run_driver(self.binaries, self.inputs, shard=shard, shards=2))
        summary = self.output.getvalue()
        for case in ("first", "second", "cli_case", "grammar_case", "runner_case", "command_case", "record_case", "native_case", "check_case", "link_case", "a_link_id_is_not_the_compiler"):
            self.assertEqual(summary.count(f"PASS {case}\n"), 1)

    def test_absent_scripted_record_runtime_fails_before_running_tests(self):
        (self.binaries / "scripted_record").unlink()
        with self.assertRaises(FileNotFoundError):
            mac_native.run_driver(self.binaries, self.inputs)
        self.assertEqual(self.output.getvalue(), "")

    def test_list_count_must_match_the_parsed_cases(self):
        with patch.object(mac_native.subprocess, "check_output",
                          return_value="first: test\n2 tests, 0 benchmarks\n"):
            with self.assertRaisesRegex(SystemExit, "Invalid hirsel-core-driver inventory"):
                mac_native.driver_cases(self.harness, {})

    def test_wrong_platform_and_empty_default_partition_are_rejected(self):
        for all_cases, ignored in (
            ({"first", "launcher::laws::cgroup_lifecycle"}, set()),
            ({"opt_in"}, {"opt_in"}),
            ({"first"}, {"unknown_ignore"}),
        ):
            with (self.subTest(all_cases=all_cases, ignored=ignored),
                  patch.object(mac_native, "driver_inventory", side_effect=[all_cases, ignored])):
                with self.assertRaisesRegex(SystemExit, "Unexpected Mac driver inventory"):
                    mac_native.driver_cases(self.harness, {})


class FastMacTest(unittest.TestCase):
    def test_build_uses_only_cli_and_asan_runtime_harnesses(self):
        with tempfile.TemporaryDirectory() as scratch, patch.object(
            mac_native, "cargo_executable", side_effect=["cli", "runtime"],
        ) as cargo:
            manifest = Path(scratch) / "native-tests.json"
            mac_native.build(manifest, mac_native.FAST_SUITES)
            self.assertEqual(json.loads(manifest.read_text()), {"hirsel-cli": "cli", "hirsel-core-rt": "runtime"})
            cli, runtime = cargo.call_args_list
            self.assertEqual(cli.args[0], ["cargo", "test", "--locked", "--no-run", "-p", "hirsel-cli", "--lib"])
            self.assertEqual(runtime.args[0], ["cargo", "test", "--locked", "--no-run", "-p",
                                               "hirsel-core-rt", "--lib", "--target=aarch64-apple-darwin"])
            self.assertIn("-Zsanitizer=address", runtime.args[1]["RUSTFLAGS"])

    def test_runs_every_fast_selector_and_refuses_a_zero_body(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            harness = root / "harness"
            harness.write_text(f"#!{sys.executable}\n" + '''\
import os, sys
flag, case, capture = sys.argv[1:]
assert flag == "--exact" and capture == "--nocapture"
with open(os.environ["FAST_TEST_TRACE"], "a") as trace:
    print(case, file=trace)
count = int(case != os.environ["ZERO_BODY"])
print(f"test result: ok. {count} passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; finished in 0s")
''')
            harness.chmod(0o755)
            manifest = root / "native-tests.json"
            manifest.write_text(json.dumps({"hirsel-cli": str(harness), "hirsel-core-rt": str(harness)}))
            trace = root / "trace"
            output = root / "output"
            absent = "launcher::supervision_laws::slow_exec_does_not_block_unrelated_start"
            with patch.dict(os.environ, GITHUB_OUTPUT=str(output), FAST_TEST_TRACE=str(trace), ZERO_BODY=absent):
                with redirect_stdout(StringIO()):
                    self.assertTrue(mac_native.run(manifest, mac_native.FAST_SUITES))
            self.assertCountEqual(trace.read_text().splitlines(), (
                "launcher::supervision_laws::old_readiness_batch_cannot_fire_a_replacement_watch",
                absent,
                "host::tls::tests::platform::system_trust_laws",
                "provider_tests::exec_group_identity_and_early_exit_schedules",
                "provider_tests::exec_release_and_signal_under_transport_backpressure",
                "provider_tests::exec_helper_releases_groups_on_caller_death",
                "provider_tests::exec_provider_tests::exec_provider_runs_in_place_and_uses_directional_pipes",
                "provider_tests::paths_cannot_escape_grants_and_tree_drop_never_follows_links",
                "host::entry::startup_host_tests::sealed_grant_enters_only_with_its_pipe_right",
            ))
            self.assertEqual(json.loads(output.read_text().removeprefix("failures=")),
                             ["slow_exec_does_not_block_unrelated_start"])


if __name__ == "__main__":
    unittest.main()
