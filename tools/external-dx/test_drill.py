"""Run the public drill entry point with a local installer and CLI fixture."""

import csv
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


HERE = Path(__file__).resolve().parent


class DrillTests(unittest.TestCase):
    def run_drill(self, root, arm="A", replace=None):
        home = root / "home"
        home.mkdir()
        fixture = root / "fixture"
        shutil.copytree(HERE / "fixtures", fixture)
        if replace:
            client = fixture / "hirsel"
            before, after = replace
            source = client.read_text()
            self.assertIn(before, source)
            client.write_text(source.replace(before, after))
        output = root / "output"
        result = subprocess.run(
            [HERE / "drill.sh", "--arm", arm, "--release", "v0.4.4-pre", "--fixture", fixture,
             "--output", output],
            env=dict(os.environ, HOME=str(home)), stdin=subprocess.DEVNULL,
            capture_output=True, text=True,
        )
        with (output / "summary.tsv").open() as report:
            rows = {row["name"]: row for row in csv.DictReader(report, delimiter="\t")}
        return result, rows, home, output

    def test_primary_arm_checks_conflicting_label_and_retires_its_publication(self):
        with tempfile.TemporaryDirectory() as work:
            result, rows, home, output = self.run_drill(Path(work))
            self.assertEqual(result.returncode, 0, result.stderr)
            for name in ("test-own", "dev-rebuild", "publish-again", "publish-conflict", "add-own", "retire"):
                self.assertEqual(rows[name]["verdict"], "OK", rows[name])
            self.assertEqual(rows["publish-conflict"]["exit"], "3")
            self.assertEqual(rows["bad-check"]["exit"], "1")
            self.assertFalse((home / ".hirsel/published").exists())
            self.assertTrue((home / ".ssh/id_ed25519").is_file())
            self.assertFalse((output / "workspace").exists())
            self.assertEqual(json.loads((output / "run.json").read_text())["mode"], "fixture")

    def test_host_arms_run_their_assigned_phases(self):
        for arm in "BCD":
            with self.subTest(arm=arm), tempfile.TemporaryDirectory() as work:
                result, rows, _, _ = self.run_drill(Path(work), arm)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("test-deps", rows)
                self.assertEqual("dev-rebuild" in rows, arm == "D")
                self.assertNotIn("enroll", rows)

    def test_failed_add_still_retires_and_fails_the_run(self):
        with tempfile.TemporaryDirectory() as work:
            replaced = ('emit(result={"evidence": {"root": ROOT}})',
                        'emit(result={"evidence": {"root": ROOT if not args[0].startswith(SCOPE) else "bad"}})')
            result, rows, home, _ = self.run_drill(Path(work), replace=replaced)
            self.assertEqual(result.returncode, 1, result.stdout)
            self.assertEqual(rows["add-own"]["verdict"], "FAIL")
            self.assertEqual(rows["retire"]["verdict"], "OK")
            self.assertFalse((home / ".hirsel/published").exists())

    def test_empty_cached_and_multiple_json_reports_fail(self):
        cases = [
            ('source="executed"', 'source="cached"'),
            ('tests=[dict(definition="starter", passed=True, source="executed")]', 'tests=[]'),
            ('emit(passed=True', 'print("{}"); emit(passed=True'),
        ]
        for change in cases:
            with self.subTest(change=change), tempfile.TemporaryDirectory() as work:
                result, rows, _, _ = self.run_drill(Path(work), "B", replace=change)
                self.assertEqual(result.returncode, 1, result.stdout)
                self.assertEqual(rows["test"]["verdict"], "FAIL")

    def test_live_requires_registry_confirmation_before_writing(self):
        with tempfile.TemporaryDirectory() as work:
            output = Path(work) / "output"
            result = subprocess.run([HERE / "drill.sh", "--arm", "A", "--release", "v0.4.4-pre",
                                     "--live", "--output", output], capture_output=True, text=True)
            self.assertEqual(result.returncode, 2)
            self.assertIn("--registry-open", result.stderr)
            self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
