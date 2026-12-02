"""Exercise the canary CLI against a local Git remote and a scripted builder."""
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent


class CanaryTest(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.home = Path(temporary.name)
        self.remote = self.home / "origin"
        self.remote.mkdir()
        self.git("init", "--quiet", "-b", "main")
        self.git("remote", "add", "origin", str(self.remote))
        self.git("commit", "--quiet", "--allow-empty", "-m", "main")
        with patch.dict(os.environ, HOME=str(self.home), HIRSEL_CANARY_REPOSITORY=str(self.remote),
                        HIRSEL_CANARY_PUBLISH="0", TMPDIR=str(self.home / "tmp")):
            self.main = runpy.run_path(str(HERE / "canary"))["main"]
        self.state = self.home / ".local/state/hirsel-canary/status.json"

    def git(self, *args):
        fixture = dict(os.environ, GIT_AUTHOR_NAME="Fixture", GIT_AUTHOR_EMAIL="fixture@example.invalid",
                       GIT_COMMITTER_NAME="Fixture", GIT_COMMITTER_EMAIL="fixture@example.invalid")
        return subprocess.check_output(["git", "-C", self.remote, *args], text=True, env=fixture).strip()

    def tick(self, build):
        with patch.dict(self.main.__globals__, mem_available=lambda: 10**12, build=build), \
             patch.dict(os.environ, HIRSEL_CANARY_PUBLISH="0", TMPDIR=str(self.home / "tmp")), \
             patch.object(sys, "argv", ["canary", "tick"]):
            return self.main()

    def test_tag_orders_off_main_release_above_main_and_ignores_rolling_tags(self):
        main = self.git("rev-parse", "HEAD")
        self.git("tag", "v0.4.9")
        self.git("checkout", "--quiet", "-b", "release/0.4.10")
        self.git("commit", "--quiet", "--allow-empty", "-m", "release outside main")
        self.git("tag", "-a", "v0.4.10-pre.2+build.1", "-m", "release")
        self.git("tag", "v0.5.0-canary.20261202090000.g0123456")
        self.git("tag", "v0.6.0-nightly.20261202090000.g0123456")
        self.git("tag", "v1.0.0-pre.+build")
        self.git("tag", "v2.0.0-pre.01")
        self.git("checkout", "--quiet", "main")

        def finish_build(*args):
            raise self.main.__globals__["Red"]("test builder stops before signing")

        self.assertEqual(self.tick(finish_build), 1)
        attempt = json.loads(self.state.read_text())["last_attempt"]
        self.assertEqual(attempt["commit"], main)
        self.assertRegex(attempt["tag"], rf"^v0\.4\.11-canary\.[0-9]{{14}}\.g{main[:7]}$")
        self.assertEqual(attempt["reason"], "test builder stops before signing")


if __name__ == "__main__":
    unittest.main()
