#!/usr/bin/env python3
"""Contract tests for the fixed transfer producer's count evidence."""

from argparse import Namespace
import sys
import unittest
from pathlib import Path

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
        import json
        counts = {"fetches": 8192, "puts": 8192, "admissions": 4096}
        observations = dict.fromkeys(producer.OBSERVATION_KEYS)
        del observations["copy_bytes"]
        evidence = {"status": "ok", "workload": producer.WORKLOAD, "counts": counts,
                    "observations": observations}
        row = law_board.transfer_count_row(json.dumps(evidence))
        self.assertEqual(row["status"], "incomplete")
        self.assertNotIn("counts", row)


if __name__ == "__main__":
    unittest.main()
