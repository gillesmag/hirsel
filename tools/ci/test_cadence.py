"""The host timer dispatches darwin-antirot.yml for a landing that touches a Darwin path since its
last run, not for one that touches none, and never while a run of it is in flight; and each daily
workflow once after its own slot."""

from datetime import datetime, timezone
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
import unittest.mock

import cadence

NOW = datetime(2026, 12, 6, 12, tzinfo=timezone.utc)


def git(repo, *args):
    return subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True, text=True).stdout.strip()


def run(sha, status="completed", conclusion="success"):
    return {"databaseId": 1, "status": status, "conclusion": conclusion, "headSha": sha,
            "url": f"https://example.invalid/{sha[:7]}", "createdAt": "2026-12-06T11:00:00Z"}


class DarwinGate(unittest.TestCase):
    def setUp(self):
        if tool := os.environ.get("HIRSEL_TEST_GIT"):  # Buck's pinned git; off Buck, the host's
            path = os.pathsep.join((str(Path(tool).resolve() / "bin"), os.environ.get("PATH", os.defpath)))
            self.enterContext(unittest.mock.patch.dict(os.environ, {"PATH": path}))
        self.repo = Path(self.enterContext(tempfile.TemporaryDirectory()))
        git(self.repo, "init", "--quiet", "--template=")
        for key, value in (("user.email", "t@example.invalid"), ("user.name", "t"), ("commit.gpgsign", "false")):
            git(self.repo, "config", key, value)

    def land(self, path):
        file = self.repo / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(file.read_text() + "x" if file.exists() else "x")
        git(self.repo, "add", "-A")
        git(self.repo, "commit", "--quiet", "-m", path)
        return git(self.repo, "rev-parse", "HEAD")

    def due(self, head, recent):
        return cadence.not_due(cadence.DARWIN, self.repo, head, recent, NOW) is None

    def test_a_darwin_path_landed_since_the_last_run_dispatches(self):
        base = self.land("README.md")
        head = self.land("crates/hirsel-rt-host/src/host/darwin/fs.rs")
        self.assertTrue(self.due(head, [run(base)]))

    def test_a_landing_that_touches_no_darwin_path_does_not(self):
        base = self.land("README.md")
        head = self.land("crates/hirsel-store/src/lib.rs")
        self.assertFalse(self.due(head, [run(base)]))

    def test_a_cancelled_run_does_not_count_as_tested(self):
        base = self.land("README.md")
        middle = self.land("crates/hirsel-native-link/src/macho_input.rs")
        head = self.land("crates/hirsel-store/src/lib.rs")
        self.assertTrue(self.due(head, [run(middle, conclusion="cancelled"), run(base)]))

    def test_a_second_tick_while_a_run_is_in_flight_does_not(self):
        base = self.land("README.md")
        head = self.land("tools/buck2/native-toolchain/link_kit.py")
        for status in ("queued", "in_progress"):
            self.assertFalse(self.due(head, [run(head, status, None), run(base)]))
            self.assertFalse(self.due(head, [run(base, status, None)]))


class DailySlots(unittest.TestCase):
    def test_each_daily_workflow_is_due_once_after_its_own_slot(self):
        sha = "a" * 40
        before_vopr = datetime(2026, 12, 6, 1, tzinfo=timezone.utc)
        yesterday = run(sha) | {"createdAt": "2026-12-05T01:20:00Z"}
        for workflow, due_at_one in ((cadence.TIER_N, True), (cadence.VOPR, False)):
            with self.subTest(workflow=workflow):
                self.assertEqual(cadence.not_due(workflow, None, sha, [yesterday], before_vopr) is None, due_at_one)
                self.assertIsNone(cadence.not_due(workflow, None, sha, [yesterday], NOW))
                today = run(sha) | {"createdAt": "2026-12-06T01:20:00Z"}
                self.assertIsNotNone(cadence.not_due(workflow, None, sha, [today], NOW))


if __name__ == "__main__":
    unittest.main()
