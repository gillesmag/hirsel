#!/usr/bin/env python3
"""Contract tests for the fixed transfer producer's count evidence."""

from argparse import Namespace
import contextlib
import io
import json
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


if __name__ == "__main__":
    unittest.main()
