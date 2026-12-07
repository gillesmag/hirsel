#!/usr/bin/env python3
"""Unit tests for the seeded `test_store_crash_sim` gate wrapper."""

from __future__ import annotations

import contextlib
import io
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/tests"))
import store_crash_sim_gate as gate  # noqa: E402


def encode_verdict(result):
    return json.dumps({"v": 2, "command": "test", "exit": 0 if result["passed"] else 1, "result": result})


def write_fake_compiler(directory: Path, *, exit_code: int, stdout_text: str, stderr_text: str = "") -> tuple[Path, Path]:
    args_log = directory / "args.json"
    script = directory / "fake-hirsel"
    script.write_text(
        "#!/usr/bin/env python3\n"
        "import json, pathlib, sys\n"
        f"pathlib.Path({str(args_log)!r}).write_text(json.dumps(sys.argv[1:]))\n"
        f"sys.stdout.write({stdout_text!r})\n"
        f"sys.stderr.write({stderr_text!r})\n"
        f"raise SystemExit({exit_code})\n",
        encoding="utf-8",
    )
    script.chmod(script.stat().st_mode | stat.S_IXUSR)
    return script, args_log


class StoreCrashSimGateTest(unittest.TestCase):
    def test_repro_line_matches_cli_spec(self):
        self.assertEqual(
            gate.repro_line(42),
            "hirsel test core/programs/store --exact store@1/store/test_store_crash_sim --seed 42 --libraries core",
        )
        self.assertEqual(
            gate.repro_line(7, "llvm"),
            "hirsel test core/programs/store --exact store@1/store/test_store_crash_sim --seed 7 --backend llvm --libraries core",
        )

    def test_seed_resolution_precedence_and_validation(self):
        self.assertEqual(gate.resolve_seed(None, {}, None, None), 0)
        derived = gate.resolve_seed(None, {}, "0123456789abcdef0123456789abcdef01234567", "19")
        self.assertEqual(derived, (0x01234567 ^ 19) & 0xFFFFFFFF)
        self.assertNotEqual(
            derived,
            gate.resolve_seed(None, {}, "0123456789abcdef0123456789abcdef01234567", "20"),
        )
        self.assertNotEqual(
            derived,
            gate.resolve_seed(None, {}, "0123456789abcdef0123456789abcdef01234568", "19"),
        )
        self.assertEqual(
            gate.resolve_seed(
                None,
                {gate.SEED_ENV: "99"},
                "0123456789abcdef0123456789abcdef01234567",
                "19",
            ),
            99,
        )
        self.assertEqual(
            gate.resolve_seed(
                "123",
                {gate.SEED_ENV: "99"},
                "0123456789abcdef0123456789abcdef01234567",
                "19",
            ),
            123,
        )
        for bad_seed in ("-1", "abc", str(1 << 64)):
            with self.assertRaises(ValueError):
                gate.resolve_seed(bad_seed, {}, None, None)
        with self.assertRaises(ValueError):
            gate.resolve_seed(None, {}, "deadbeef", None)
        with self.assertRaises(ValueError):
            gate.resolve_seed(None, {}, "not-hex!", "1")

    def test_green_run_prints_seed_repro_and_writes_step_summary(self):
        with tempfile.TemporaryDirectory(prefix="crash-sim-gate-green-") as tmp:
            work = Path(tmp)
            runtime = work / "libhirsel_core_rt.a"
            runtime.write_bytes(b"")
            summary = work / "step-summary.md"
            payload = encode_verdict(
                {
                    "passed": True,
                    "summary": {"cached": 0, "failed": 0, "not_run": 0, "passed": 1, "timed_out": 0},
                    "tests": [
                        {
                            "definition": gate.TEST_DEFINITION,
                            "passed": True,
                            "seed": 17,
                            "source": "executed",
                            "status": 0,
                            "stdout": "",
                            "timed_out": False,
                            "wall_ms": 1234.5,
                            "laws": [
                                {"callee": "sometimes", "witnessed": {
                                    "crash sim trace world=9 1:commit/go 2:cut/power": 1,
                                    "crash sim reached fault power cut@2": 1,
                                }},
                            ],
                        }
                    ],
                }
            )
            compiler, args_log = write_fake_compiler(work, exit_code=0, stdout_text=payload)
            stdout, stderr = io.StringIO(), io.StringIO()
            env = {**os.environ, "GITHUB_STEP_SUMMARY": str(summary), gate.SEED_ENV: "17"}
            with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                code = gate.run_gate(["--compiler", str(compiler), "--runtime", str(runtime), "--root", str(work)], env=env)
            self.assertEqual(code, 0, stderr.getvalue())
            expected_repro = gate.repro_line(17)
            out = stdout.getvalue()
            self.assertIn("STORE CRASH SIM: seed=17", out)
            self.assertIn(f"repro: {expected_repro}", out)
            self.assertIn("STORE CRASH SIM: PASS", out)
            self.assertIn("identical_traces=2, reached_fault=power cut@2", out)
            logged = json.loads(args_log.read_text())
            self.assertEqual(logged[:9], [
                "test", "core/programs/store", "--libraries", "core",
                "--exact", gate.TEST_DEFINITION, "--seed", "17", "--runtime",
            ])
            self.assertIn("--rerun", logged)
            self.assertIn("--frozen", logged)
            self.assertIn("--json", logged)
            self.assertIn("--laws", logged)
            summary_text = summary.read_text()
            self.assertIn("`PASS`", summary_text)
            self.assertIn("`17`", summary_text)
            self.assertIn(expected_repro, summary_text)

    def test_refusal_checks_are_counted_separately_from_the_executed_body(self):
        refusal = dict(definition="refusals/index-rows-tree.hirsel", source="checked",
                       refusal=True, passed=True, failures=[])
        witnesses = {"crash sim trace world=9": 1, "crash sim reached fault disk@2.49:rot": 1}
        body = dict(definition=gate.TEST_DEFINITION, seed=19, source="executed", passed=True,
                    status=0, laws=[dict(callee="sometimes", witnessed=witnesses)])
        for rows, passed in [
            ([refusal, body], True),
            ([body, refusal], True),
            ([refusal], False),
            ([body, body], False),
            ([dict(refusal, passed=False), body], False),
        ]:
            with self.subTest(rows=rows):
                summary = dict(passed=len(rows), failed=0, cached=0, not_run=0, timed_out=0)
                report = encode_verdict(dict(passed=True, tests=rows, summary=summary))
                self.assertEqual(gate.evaluate_report(0, report, 19)[0], passed)
                if passed:
                    self.assertEqual(gate.trace_receipt(report), ("crash sim trace world=9", "disk@2.49:rot"))

    def test_nonzero_exit_fails_and_prints_runnable_repro(self):
        with tempfile.TemporaryDirectory(prefix="crash-sim-gate-fail-") as tmp:
            work = Path(tmp)
            runtime = work / "libhirsel_core_rt.a"
            runtime.write_bytes(b"")
            summary = work / "step-summary.md"
            payload = encode_verdict(
                {
                    "passed": False,
                    "summary": {"cached": 0, "failed": 1, "not_run": 0, "passed": 0, "timed_out": 0},
                    "tests": [
                        {
                            "definition": gate.TEST_DEFINITION,
                            "passed": False,
                            "seed": 31415,
                            "source": "executed",
                            "status": 1,
                            "stdout": "",
                            "timed_out": False,
                            "wall_ms": 512.0,
                            "failure": {"kind": "error", "site": None, "detail": "crash sim seed failed"},
                            "repro": gate.repro_line(31415),
                        }
                    ],
                }
            )
            compiler, _ = write_fake_compiler(work, exit_code=1, stdout_text=payload, stderr_text="error: crash sim seed failed\n")
            stdout, stderr = io.StringIO(), io.StringIO()
            env = {**os.environ, "GITHUB_STEP_SUMMARY": str(summary)}
            with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                code = gate.run_gate(
                    ["--compiler", str(compiler), "--runtime", str(runtime), "--seed", "31415", "--root", str(work)],
                    env=env,
                )
            self.assertEqual(code, 1)
            expected_repro = gate.repro_line(31415)
            out = stdout.getvalue()
            self.assertIn("STORE CRASH SIM: FAIL", out)
            self.assertIn("crash sim seed failed", out)
            self.assertIn(f"repro: {expected_repro}", out)
            self.assertIn("error: crash sim seed failed", stderr.getvalue())
            summary_text = summary.read_text()
            self.assertIn("`FAIL`", summary_text)
            self.assertIn("`31415`", summary_text)
            self.assertIn(expected_repro, summary_text)

    def test_zero_executed_cached_and_malformed_verdicts_fail_loudly(self):
        cases = [
            ("empty-stdout", ""),
            ("zero-tests", encode_verdict({"passed": True, "summary": {"passed": 0}, "tests": []})),
            (
                "cached-pass",
                encode_verdict(
                    {
                        "passed": True,
                        "summary": {"cached": 1, "failed": 0, "not_run": 0, "passed": 1, "timed_out": 0},
                        "tests": [
                            {
                                "definition": gate.TEST_DEFINITION,
                                "passed": True,
                                "seed": 5,
                                "source": "cached",
                                "status": 0,
                                "timed_out": False,
                            }
                        ],
                    }
                ),
            ),
            (
                "wrong-seed",
                encode_verdict(
                    {
                        "passed": True,
                        "summary": {"cached": 0, "failed": 0, "not_run": 0, "passed": 1, "timed_out": 0},
                        "tests": [
                            {
                                "definition": gate.TEST_DEFINITION,
                                "passed": True,
                                "seed": 6,
                                "source": "executed",
                                "status": 0,
                                "timed_out": False,
                            }
                        ],
                    }
                ),
            ),
            (
                "timed-out",
                encode_verdict(
                    {
                        "passed": True,
                        "summary": {"cached": 0, "failed": 0, "not_run": 0, "passed": 1, "timed_out": 0},
                        "tests": [
                            {
                                "definition": gate.TEST_DEFINITION,
                                "passed": True,
                                "seed": 5,
                                "source": "executed",
                                "status": 0,
                                "timed_out": True,
                            }
                        ],
                    }
                ),
            ),
        ]
        for label, payload in cases:
            with self.subTest(case=label), tempfile.TemporaryDirectory(prefix="crash-sim-gate-bad-") as tmp:
                work = Path(tmp)
                runtime = work / "libhirsel_core_rt.a"
                runtime.write_bytes(b"")
                compiler, _ = write_fake_compiler(work, exit_code=0, stdout_text=payload)
                stdout, stderr = io.StringIO(), io.StringIO()
                with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                    code = gate.run_gate(
                        ["--compiler", str(compiler), "--runtime", str(runtime), "--seed", "5", "--root", str(work)],
                        env={},
                    )
                self.assertEqual(code, 1, label)
                self.assertIn("STORE CRASH SIM: FAIL", stdout.getvalue())
                self.assertIn(f"repro: {gate.repro_line(5)}", stdout.getvalue())

    def test_two_executed_runs_must_reach_the_same_trace(self):
        def result(trace, fault=True):
            witnessed = {f"crash sim trace world=9 {trace}": 1}
            if fault:
                witnessed["crash sim reached fault power cut@2"] = 1
            row = dict(definition=gate.TEST_DEFINITION, passed=True, source="executed", seed=0,
                       status=0, laws=[dict(callee="sometimes", witnessed=witnessed)])
            return subprocess.CompletedProcess([], 0, encode_verdict(dict(passed=True, tests=[row])), "")

        for second, reason in [(result("1:commit/go 2:cut/power"), "trace differs"),
                               (result("1:cut/power", fault=False), "0 fault(s)")]:
            with self.subTest(reason=reason), patch.object(gate.subprocess, "run", side_effect=[
                result("1:cut/power"), second,
            ]) as run, contextlib.redirect_stdout(io.StringIO()) as out, contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(gate.run_gate(["--compiler", "/fake-hirsel", "--runtime", "/fake-runtime"],
                                               env={}), 1)
                self.assertEqual(run.call_count, 2)
                self.assertIn(reason, out.getvalue())


if __name__ == "__main__":
    unittest.main()
