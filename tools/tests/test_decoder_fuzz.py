#!/usr/bin/env python3
"""Unit tests for H2.3 QPACK two-band structured inputs and semantic reach enforcement."""
from pathlib import Path
import random
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/toolchain-dist"))
sys.path.insert(0, str(ROOT / "tools/decoder-fuzz"))
import discover


class FakeQpackTarget:
    name = "qpack"
    warm = False
    accepted = ("accepted",)
    limit = 256
    tokens = discover.NATIVES["qpack"]["tokens"]
    reach_floors = dict(discover.NATIVES["qpack"]["reach_floors"])

    def __init__(self, *, override_status=None, structured=None):
        self.override_status = override_status
        self._structured = structured

    def sites(self, image):
        return {"build": "test-build", "sites": ["qpack#0", "qpack#1"]}

    def schedule(self, raw, seed):
        size = max(0, len(raw) - 1)
        return [size]

    def structured_cases(self):
        return discover.qpack_structured_cases() if self._structured is None else self._structured

    def band_witness(self, case, row):
        return discover.qpack_band_witness(case, row)

    def run(self, image, sites, case, payload, raw_file, **options):
        row = discover.new_row()
        row["started"] = row["entered"] = row["completed"] = row["comparable"] = True
        status = self.override_status(case) if self.override_status else (case.get("expect") or "decompression")
        row["status"] = status
        row["observation"] = f"observed {status}"
        row["reached"] = ["qpack#0" if status == "accepted" else "qpack#1"]
        if case.get("expect") and status != case["expect"]:
            row["failure"] = f"mismatch expectation: observed {status}"
            row["detail"] = f"expected {case['expect']}, got {status}"
        return row

    def replay(self, image, case, payload):
        return f"fake-qpack {payload}"


class DecoderFuzzSemanticReachTest(unittest.TestCase):
    def _args(self, *, max_runs=None):
        return type("Args", (), {"seed": 0, "search_cpu_seconds": 10.0,
                                 "reduction_cpu_seconds": 5.0, "max_runs": max_runs})()

    def test_qpack_structured_cases_cover_both_bands_with_valid_prefix_and_fragments(self):
        cases = discover.qpack_structured_cases()
        accepted = [c for c in cases if c["band"] == "accepted_fragmented_section"]
        refused = [c for c in cases if c["band"] == "refused_prefix_section"]
        self.assertTrue(accepted)
        self.assertTrue(refused)
        for case in accepted:
            self.assertIn(case["input"][0], (0, 3))
            self.assertEqual(case["input"][1:3], b"\x00\x00")
            self.assertEqual(case["expect"], "accepted")
            size = len(case["input"]) - 1
            self.assertEqual(case["schedule"][-1], size)
            self.assertTrue(any(0 < end < size for end in case["schedule"]), case)
        for case in refused:
            self.assertIn(case["input"][0], (0, 3))
            self.assertEqual(case["input"][1:3], b"\x00\x00")
            self.assertIn(case["expect"], ("decompression", "too-large"))
            self.assertEqual(case["schedule"][-1], len(case["input"]) - 1)

    def test_qpack_row_passes_only_when_both_bands_are_witnessed(self):
        image = {"build": "test-build", "decoder_sites": 2, "prepare_cpu": 0.0}
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp)
            target = FakeQpackTarget()
            row = discover.Row(target, image, out / "green", self._args(max_runs=6), out / "alert.txt")
            row.search({}, random.Random(0))
            report = row.report()
            self.assertEqual(report["status"], "green")
            self.assertGreaterEqual(report["semantic_reach"]["bands"]["accepted_fragmented_section"]["checked"], 1)
            self.assertGreaterEqual(report["semantic_reach"]["bands"]["refused_prefix_section"]["checked"], 1)
            self.assertIn("accepted", report["semantic_reach"]["statuses"])

    def test_qpack_row_is_incomplete_when_either_band_is_missing(self):
        image = {"build": "test-build", "decoder_sites": 2, "prepare_cpu": 0.0}
        all_structured = discover.qpack_structured_cases()
        only_refused = [c for c in all_structured if c["band"] == "refused_prefix_section"]
        only_accepted = [c for c in all_structured if c["band"] == "accepted_fragmented_section"]
        for label, subset, missing in [
            ("only-random-rejects", [], "accepted_fragmented_section"),
            ("missing-accepted", only_refused, "accepted_fragmented_section"),
            ("missing-refused", only_accepted, "refused_prefix_section"),
        ]:
            with self.subTest(label), tempfile.TemporaryDirectory() as temp:
                out = Path(temp)
                target = FakeQpackTarget(structured=subset)
                row = discover.Row(target, image, out / label, self._args(max_runs=5), out / "alert.txt")
                seed_case = {"reviewed-seed": {"input": b"\x00\x00\x00\xd1", "schedule": [3]}}
                row.search(seed_case, random.Random(0))
                report = row.report()
                self.assertEqual(report["status"], "incomplete")
                self.assertTrue(any(missing in reason for reason in report["incomplete"]), report["incomplete"])

    def test_qpack_structured_expectation_mismatch_fails_row(self):
        image = {"build": "test-build", "decoder_sites": 2, "prepare_cpu": 0.0}
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp)
            target = FakeQpackTarget(override_status=lambda case: "decompression")
            row = discover.Row(target, image, out / "red", self._args(max_runs=2), out / "alert.txt")
            row.search({}, random.Random(0))
            report = row.report()
            self.assertEqual(report["status"], "failed")
            self.assertEqual(report["red"], 1)
            self.assertEqual(report["confirmed_replays"], 1)


if __name__ == "__main__":
    unittest.main()
