#!/usr/bin/env python3
"""Contract tests for the fixed transfer producer's count evidence."""

from argparse import Namespace
import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "core/tools"))
sys.path.insert(0, str(Path(__file__).resolve().parent))

import law_board
import producer
import sdk_package


class SdkCountsTest(unittest.TestCase):
    def test_exact_packed_sdk_write_boundary(self):
        contract = json.loads((ROOT / sdk_package.COUNT_CONTRACT).read_text())
        for writes, status in ((3, "failed"), (4, "ok"), (5, "failed")):
            with self.subTest(writes=writes):
                counts = contract["counts"] | {"logicalWrites": writes}
                receipt = contract | {"counts": counts}
                row = law_board.sdk_count_row(json.dumps(receipt))
                self.assertEqual(row["status"], status)
                self.assertEqual(row["contract"], "hirsel.sdk.packed-counts/1")

    def test_wrong_contract_is_incomplete(self):
        contract = json.loads((ROOT / sdk_package.COUNT_CONTRACT).read_text())
        row = law_board.sdk_count_row(json.dumps(contract | {"contract": "hirsel.sdk.packed-counts/0"}))
        self.assertEqual(row["status"], "incomplete")
        self.assertIn("wrong workload or contract", row["reason"])


class EvidenceTest(unittest.TestCase):
    def args(self, calls=producer.CALLS):
        return Namespace(calls=calls)

    def resolved(self):
        return {"counts": {name: ["h" + "0" * 64] for name in ("fetches", "puts", "admissions")},
                "debug_sha256": "0" * 64}

    def test_fixed_counts_pass_with_exact_independent_oracle(self):
        counts = {"fetches": 8192, "puts": 8192, "admissions": 4096}
        row = producer.evidence(self.args(), counts, 1_000_000, self.resolved())
        self.assertEqual(row["status"], "ok")
        self.assertEqual(row["counts"], counts)
        self.assertEqual(row["observations"]["instructions_per_transfer"], round(1_000_000 / producer.CALLS, 3))
        self.assertIsNone(row["observations"]["steps"])

    def test_missing_operation_is_failed(self):
        counts = {"fetches": 8191, "puts": 8192, "admissions": 4096}
        row = producer.evidence(self.args(), counts, None, self.resolved())
        self.assertEqual(row["status"], "failed")
        self.assertIn("fetches=8191", row["reason"])

    def test_serving_trace_totals_reach_board_without_overwriting_operation_counts(self):
        import json
        counts = {"fetches": 8192, "puts": 8192, "admissions": 4096}
        trace = counts | {"copy_bytes": 123456789, "backing_allocations": 12345}
        row = law_board.transfer_count_row(json.dumps(
            producer.evidence(self.args(), trace, None, self.resolved())))
        self.assertEqual(row["counts"], counts)
        self.assertEqual(row["observations"]["copy_bytes"], 123456789)
        self.assertEqual(row["observations"]["backing_allocations"], 12345)

    def test_law_board_accepts_exact_row_shape(self):
        import json
        counts = {"fetches": 8192, "puts": 8192, "admissions": 4096}
        evidence = {"status": "ok", "workload": producer.WORKLOAD, "counts": counts,
                    "observations": dict.fromkeys(producer.OBSERVATION_KEYS)}
        row = law_board.transfer_count_row(json.dumps(evidence))
        self.assertEqual(row["status"], "ok")
        self.assertEqual(row["counts"], counts)

    def test_law_board_rejects_missing_observation_key(self):
        counts = {"fetches": 8192, "puts": 8192, "admissions": 4096}
        observations = dict.fromkeys(producer.OBSERVATION_KEYS)
        del observations["copy_bytes"]
        evidence = {"status": "ok", "workload": producer.WORKLOAD, "counts": counts,
                    "observations": observations}
        row = law_board.transfer_count_row(json.dumps(evidence))
        self.assertEqual(row["status"], "incomplete")
        self.assertNotIn("counts", row)


class ProduceMeasureCohortTest(unittest.TestCase):
    def test_measure_cohort_failure_reports_failed_evidence_without_reusing_counts_oracle(self):
        good_counts = {"fetches": 8192, "puts": 8192, "admissions": 4096,
                       "copy_bytes": 1024, "backing_allocations": 12}
        counts_oracle = {"acks": producer.CALLS, "balances_sha256": "counts-oracle-sha"}
        resolved = {"counts": {name: ["h" + "0" * 64] for name in ("fetches", "puts", "admissions")},
                    "debug_sha256": "0" * 64}
        cases = (
            ValueError("fixed transfer balance oracle failed"),
            ValueError("serving cohort exited early: -11"),
            ValueError("fixed transfer client failed"),
            OSError("perf unavailable"),
        )
        for problem in cases:
            with self.subTest(problem=str(problem)), tempfile.TemporaryDirectory() as tmp:
                out = Path(tmp) / "out"
                args = Namespace(calls=producer.CALLS, inflight=1, out=out, compile_store=None)
                calls = []

                def fake_run_cohort(_args, cohort_out, *_rest, measure_instructions=False, **_kw):
                    calls.append((cohort_out.name, measure_instructions))
                    if not measure_instructions:
                        return good_counts, None, counts_oracle
                    raise problem

                with patch.object(producer, "cost_linker", return_value=Path("/bin/true")), \
                     patch.object(producer, "build_place", return_value=Path("/bin/true")), \
                     patch.object(producer, "build_client", return_value=Path("/bin/true")), \
                     patch.object(producer, "write_symbols", return_value=resolved), \
                     patch.object(producer, "run_cohort", side_effect=fake_run_cohort), \
                     contextlib.redirect_stdout(io.StringIO()) as stdout:
                    code = producer.produce(args)

                self.assertEqual(code, 1)
                self.assertEqual(calls, [("counts", False), ("measure", True)])
                evidence_file = out / "transfer-body.json"
                self.assertTrue(evidence_file.is_file())
                written = json.loads(evidence_file.read_text())
                self.assertEqual(written, json.loads(stdout.getvalue()))
                self.assertEqual(written["status"], "failed")
                self.assertIn(str(problem), written["reason"])
                self.assertNotIn("acks", written["producer"])
                self.assertNotIn("balances_sha256", written["producer"])
                board_row = law_board.transfer_count_row(evidence_file.read_text())
                self.assertEqual(board_row["status"], "failed")
                self.assertIn(str(problem), board_row["reason"])

    def test_measure_cohort_success_records_measure_oracle_and_exits_zero(self):
        good_counts = {"fetches": 8192, "puts": 8192, "admissions": 4096,
                       "copy_bytes": 1024, "backing_allocations": 12}
        counts_oracle = {"acks": producer.CALLS, "balances_sha256": "counts-oracle-sha"}
        measure_oracle = {"acks": producer.CALLS, "balances_sha256": "measure-oracle-sha"}
        resolved = {"counts": {name: ["h" + "0" * 64] for name in ("fetches", "puts", "admissions")},
                    "debug_sha256": "0" * 64}
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "out"
            args = Namespace(calls=producer.CALLS, inflight=1, out=out, compile_store=None)

            def fake_run_cohort(_args, _cohort_out, *_rest, measure_instructions=False, **_kw):
                if not measure_instructions:
                    return good_counts, None, counts_oracle
                return None, 4_096_000, measure_oracle

            with patch.object(producer, "cost_linker", return_value=Path("/bin/true")), \
                 patch.object(producer, "build_place", return_value=Path("/bin/true")), \
                 patch.object(producer, "build_client", return_value=Path("/bin/true")), \
                 patch.object(producer, "write_symbols", return_value=resolved), \
                 patch.object(producer, "run_cohort", side_effect=fake_run_cohort), \
                 contextlib.redirect_stdout(io.StringIO()):
                code = producer.produce(args)

            self.assertEqual(code, 0)
            written = json.loads((out / "transfer-body.json").read_text())
            self.assertEqual(written["status"], "ok")
            self.assertEqual(written["producer"]["balances_sha256"], "measure-oracle-sha")
            self.assertEqual(written["observations"]["instructions_per_transfer"], 1000.0)


class LawBoardDispatchedFixtureTest(unittest.TestCase):
    def test_dispatched_fixture_outside_any_checkout_runs_the_checkout_producer(self):
        # The perf dispatcher snapshots //:bench-store-transfer with `cp -aL` into a directory
        # outside every checkout; the producer must still import its core/tools helpers and run.
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            fixture = tmp / "artifacts/bench-store-transfer"
            for name in ("libhirsel_core_rt.a", "node/bin/node", "typescript.tgz", "node-types.tgz",
                         "undici-types.tgz"):
                (fixture / name).parent.mkdir(parents=True, exist_ok=True)
                (fixture / name).write_bytes(b"")
            logs, scratch, work = tmp / "logs", tmp / "scratch", tmp / "work"
            for directory in (logs, scratch, work):
                directory.mkdir()
            row = law_board.run_transfer_counts(tmp / "missing-hirsel", logs, os.environ | {"TMPDIR": str(work)},
                                                scratch, fixture)
            stderr = (logs / "transfer.stderr").read_text()
        self.assertEqual(row["status"], "incomplete")
        self.assertIn(", in produce\n", stderr)
        self.assertNotIn("ModuleNotFoundError", stderr)
        # The board reason names the producer's own failure, not the empty evidence's parse error.
        last = [line for line in stderr.splitlines() if line.strip()][-1].strip()
        self.assertEqual(row["reason"], f"fixed transfer producer exit 1: {last[:300]}. See the nightly log.")
        self.assertNotIn("Expecting value", row["reason"])


class LawBoardS4CliTest(unittest.TestCase):
    def test_s4_cli_exits_nonzero_on_failed_incomplete_or_empty_rows(self):
        bad_cases = (
            ("failed", {"transfer/body": {"status": "failed", "reason": "fetches=0"}}),
            ("incomplete", {"sdk/steady/one": {"status": "incomplete", "reason": "missing receipt"}}),
            ("mixed", {"transfer/body": {"status": "ok"}, "durable/retry": {"status": "incomplete", "reason": "timeout"}}),
            ("empty", {}),
        )
        for label, rows in bad_cases:
            with self.subTest(case=label), tempfile.TemporaryDirectory() as tmp:
                logs = Path(tmp) / "logs"
                argv = ["law_board.py", "s4", "--compiler", "/bin/true", "--logs", str(logs)]
                with patch.object(sys, "argv", argv), \
                     patch.object(law_board, "collect_s4", return_value=rows), \
                     contextlib.redirect_stderr(io.StringIO()):
                    code = law_board.main()
                self.assertNotEqual(code, 0)
                self.assertEqual(json.loads((logs / "s4.json").read_text()), rows)

    def test_s4_cli_exits_zero_only_when_every_row_is_ok(self):
        rows = {
            "transfer/body": {"status": "ok"},
            "sdk/steady/one": {"status": "ok"},
            "durable/retry": {"status": "ok"},
        }
        with tempfile.TemporaryDirectory() as tmp:
            logs = Path(tmp) / "logs"
            argv = ["law_board.py", "s4", "--compiler", "/bin/true", "--logs", str(logs)]
            with patch.object(sys, "argv", argv), \
                 patch.object(law_board, "collect_s4", return_value=rows):
                code = law_board.main()
            self.assertEqual(code, 0)
            self.assertEqual(json.loads((logs / "s4.json").read_text()), rows)


class LawBoardLabelsTest(unittest.TestCase):
    def test_each_red_row_is_its_own_label_and_a_failed_member_without_one_is_infra(self):
        def row(definition, passed=True, source="executed"):
            return {"definition": definition, "passed": passed, "source": source}
        runner = {"tests": [
            row("runner@1/runner/http_stream_route_round_trip", passed=False),
            row("runner@1/runner_calls/lifecycle_close_causes", passed=False),
            row("runner@1/runner/test_l16"),
            row("runner@1/runner/test_release_after_durable", source="cached"),
            row("refusals/ctx-escape.hirsel", source="checked"),
            row("refusals/ctx-send.hirsel", passed=False, source="checked"),
        ]}
        cases = {
            "red rows": ("runner@1", 1, runner, [
                "law:runner@1/refusals/ctx-send.hirsel",
                "law:runner@1/runner/http_stream_route_round_trip",
                "law:runner@1/runner/test_release_after_durable",
                "law:runner@1/runner_calls/lifecycle_close_causes"]),
            "green": ("runner@1", 0, {"tests": [row("runner@1/runner/test_l16"),
                                                row("refusals/ctx-escape.hirsel", source="checked")]}, []),
            "no tests declared": ("hirsel.ai/compute@1", 2, {"tests": []}, []),
            "no or a bad report": ("hirsel.ai/fleet@1", 71, {}, ["law:hirsel.ai/fleet@1:infra"]),
            "crash after green rows": ("store@1", 101, {"tests": [row("store@1/store/a")]}, ["law:store@1:infra"]),
        }
        for name, (package, status, report, expected) in cases.items():
            with self.subTest(name):
                self.assertEqual(law_board.law_labels(package, status, report), expected)


class LawBoardEnvironmentTest(unittest.TestCase):
    def test_package_environment_uses_ephemeral_tmpdir_and_preserves_persistent_cache(self):
        with tempfile.TemporaryDirectory() as tmp:
            scratch_parent = Path(tmp) / "shm-scratch"
            scratch_parent.mkdir()
            compiler_scratch = Path(tmp) / "compiler-scratch"
            compiler_scratch.mkdir()
            persistent_xdg = Path(tmp) / "persistent-xdg"
            persistent_cache = Path(tmp) / "persistent-store"

            # Unset cache vars stay unset (Hirsel falls back to ~/.cache/hirsel/store).
            base_env = {"PATH": os.environ.get("PATH", ""), "HOME": tmp,
                        "HIRSEL_LAWS_SCRATCH_DIR": str(scratch_parent)}
            with patch.dict(os.environ, base_env, clear=True):
                with law_board.package_environment("store", None) as env:
                    tmpdir = Path(env["TMPDIR"])
                    self.assertTrue(tmpdir.is_dir())
                    self.assertEqual(tmpdir.parent, scratch_parent)
                    self.assertNotIn("XDG_CACHE_HOME", env)
                    self.assertNotIn("HIRSEL_CACHE_DIR", env)
                self.assertFalse(tmpdir.exists())

            # Persistent XDG_CACHE_HOME and HIRSEL_CACHE_DIR are never redirected into scratch,
            # even when compiler_scratch is supplied.
            for scratch_arg in (None, compiler_scratch):
                with self.subTest(compiler_scratch=scratch_arg):
                    with patch.dict(os.environ, base_env | {
                        "XDG_CACHE_HOME": str(persistent_xdg),
                        "HIRSEL_CACHE_DIR": str(persistent_cache),
                    }, clear=True):
                        with law_board.package_environment("runner", scratch_arg) as env:
                            tmpdir = Path(env["TMPDIR"])
                            self.assertEqual(tmpdir.parent, scratch_parent)
                            self.assertEqual(env["XDG_CACHE_HOME"], str(persistent_xdg))
                            self.assertEqual(env["HIRSEL_CACHE_DIR"], str(persistent_cache))
                            self.assertFalse(Path(env["XDG_CACHE_HOME"]).is_relative_to(scratch_parent))
                            self.assertFalse(Path(env["HIRSEL_CACHE_DIR"]).is_relative_to(scratch_parent))
                        self.assertFalse(tmpdir.exists())

    def test_default_compiler_store_matches_hirsel_env_precedence(self):
        self.assertEqual(
            law_board.default_compiler_store({
                "HOME": "/home/alice",
                "XDG_CACHE_HOME": "/var/cache/xdg",
                "HIRSEL_CACHE_DIR": "/opt/hirsel/store",
            }),
            Path("/opt/hirsel/store"),
        )
        with self.assertRaisesRegex(ValueError, "HIRSEL_CACHE_DIR must be absolute"):
            law_board.default_compiler_store({
                "HOME": "/home/alice",
                "XDG_CACHE_HOME": "/var/cache/xdg",
                "HIRSEL_CACHE_DIR": "relative/refused",
            })
        self.assertEqual(
            law_board.default_compiler_store({
                "HOME": "/home/alice",
                "XDG_CACHE_HOME": "relative/ignored",
            }),
            Path("/home/alice/.cache/hirsel/store"),
        )

    def test_default_stores_stay_on_disk_and_each_member_store_is_removed(self):
        # Keep Stores on disk-backed scratch; only a law's TMPDIR is tmpfs.
        import external_pins
        with tempfile.TemporaryDirectory() as tmp:
            home, shm = Path(tmp) / "home", Path(tmp) / "shm"
            shm.mkdir()
            members = [external_pins.Member("cohort", alias, "p", ".", "u", "r", ".") for alias in ("a", "b")]
            stores, seen = [], []

            def materialize(_compiler, _members, _scratch, package_store, _env, _cohorts):
                package_store.mkdir(parents=True)
                (package_store / "segment").write_text("x")
                stores.append(package_store)
                return [(member, Path(tmp)) for member in members]

            def run_tests(_label, command, env, _logs):
                store = Path(command[command.index("--store") + 1])
                store.mkdir(parents=True)
                (store / "segment").write_text("x")
                seen.append([path.exists() for path in stores])
                stores.append(store)
                self.assertTrue(Path(env["TMPDIR"]).is_relative_to(shm))
                return 0

            argv = ["law_board.py", "nightly", "--compiler", "/bin/true", "--logs", str(Path(tmp) / "logs"),
                    "--pinset", "cohort"]
            environment = {"PATH": os.environ.get("PATH", ""), "HOME": str(home),
                           "HIRSEL_LAWS_SCRATCH_DIR": str(shm)}
            with patch.dict(os.environ, environment, clear=True), patch.object(sys, "argv", argv), \
                 patch.object(external_pins, "pinned_members", lambda *_: members), \
                 patch.object(external_pins, "materialize", materialize), \
                 patch.object(law_board, "run_tests", run_tests):
                self.assertEqual(law_board.main(), 0)

            scratch = home / ".cache/hirsel-scratch"
            self.assertEqual(len(stores), 3)
            for store in stores:
                self.assertTrue(store.is_relative_to(scratch), store)
            # The shared package store lives through the cohort; a member's build store does not.
            self.assertEqual(seen, [[True], [True, False]])
            self.assertEqual(list(scratch.iterdir()), [])
            self.assertEqual(list(shm.iterdir()), [])


class PreparePhase0aTest(unittest.TestCase):
    def test_prepare_phase0a_passes_port_4110_and_generates_ts_bindings(self):
        import prepare_phase0a

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            out = root / "out"
            data_dir = root / "store"
            data_dir.mkdir()
            compiler = root / "hirsel"
            runtime = root / "libhirsel_core_rt.a"
            place = out / "store-transfer-place"
            calls = []

            def fake_build_place(args, build_out, *, directory_grant=None, listen_ports=None, **_kw):
                calls.append(("build_place", build_out, directory_grant, listen_ports, args.compiler, args.runtime))
                return place

            def fake_checked(command, **_kw):
                calls.append(("checked", command))

            argv = [
                "prepare_phase0a.py",
                "--compiler", str(compiler),
                "--runtime", str(runtime),
                "--out", str(out),
                "--directory", str(data_dir),
            ]
            with patch.object(sys, "argv", argv), \
                 patch.object(prepare_phase0a, "build_place", side_effect=fake_build_place), \
                 patch.object(prepare_phase0a, "checked", side_effect=fake_checked):
                prepare_phase0a.main()

            self.assertEqual(
                calls,
                [
                    ("build_place", out.resolve(), data_dir.resolve(), "4110-4110", compiler.resolve(), runtime.resolve()),
                    ("checked", [compiler.resolve(), "sdk", "ts", place, "--output", out.resolve() / "bindings"]),
                ],
            )


if __name__ == "__main__":
    unittest.main()
