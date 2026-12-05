"""ci/main is green iff the failing labels are a subset of the known reds."""

import json
from pathlib import Path
import tempfile
import unittest

import tier_m

BASELINE = {
    "//:core-store-s2-llvm-c-1": {"ticket": "FIG-1", "owner": "S&R", "first_red": "aaaa"},
    "gate:fmt-full-tree": {"ticket": "FIG-2", "owner": "Compiler", "first_red": "bbbb"},
}
AREAS = {"//:core-": "Compiler", "//:core-store-": "S&R", "gate:": "Verification"}
WINDOW = "1111111..2222222"


class StatusRule(unittest.TestCase):
    def test_known_reds_only_is_green_and_counted(self):
        state, description, _ = tier_m.evaluate(
            {"//:core-store-s2-llvm-c-1", "gate:fmt-full-tree"}, [], BASELINE, AREAS, WINDOW)
        self.assertEqual((state, description), ("success", "green, 2 known reds"))

    def test_no_reds_is_green(self):
        self.assertEqual(tier_m.evaluate(set(), [], BASELINE, AREAS, WINDOW)[:2], ("success", "green, 0 known reds"))

    def test_a_label_outside_the_baseline_is_red_with_window_and_owner(self):
        state, description, lines = tier_m.evaluate(
            {"//:core-store-s2-llvm-c-1", "//:core-store-no-sync"}, [], BASELINE, AREAS, WINDOW)
        self.assertEqual(state, "failure")
        self.assertEqual(description, f"1 new red: //:core-store-no-sync (S&R) in {WINDOW}")
        self.assertIn("| `//:core-store-no-sync` | S&R |", lines)

    def test_a_shard_with_no_report_is_red(self):
        state, description, _ = tier_m.evaluate(set(), ["2/4"], BASELINE, AREAS, WINDOW)
        self.assertEqual(state, "failure")
        self.assertTrue(description.startswith("1 new red: shard:2/4"), description)

    def test_failures_read_gates_jobs_and_every_non_pass_verdict(self):
        needs = {
            "plan": {"result": "success", "outputs": {}},
            "shards": {"result": "failure", "outputs": {}},
            "core": {"result": "failure", "outputs": {"gates": json.dumps(
                {"build": "success", "fmt-full-tree": "failure", "h2spec": "skipped"})}},
            "cargo": {"result": "failure", "outputs": {}},
            "proofs": {"result": "success", "outputs": {}},
        }
        with tempfile.TemporaryDirectory() as reports:
            for index, verdicts in ((1, {"//:a": "pass", "//:b": "fail"}), (2, {"//:c": "unknown"})):
                path = Path(reports) / f"tier-m-verdicts-{index}"
                path.mkdir()
                (path / "verdicts.json").write_text(json.dumps({"verdicts": verdicts}))
            failing, missing = tier_m.failures(needs, reports, 3)
        self.assertEqual(failing, {"gate:fmt-full-tree", "job:cargo", "//:b", "//:c"})
        self.assertEqual(missing, ["3/3"])

    def test_an_entry_without_an_owner_is_refused(self):
        with tempfile.NamedTemporaryFile("w", suffix=".toml") as baseline:
            baseline.write('[areas]\n[reds."//:x"]\nticket = "FIG-1"\nfirst_red = "aaaa"\n')
            baseline.flush()
            with self.assertRaises(ValueError):
                tier_m.load_baseline(baseline.name)


if __name__ == "__main__":
    unittest.main()
