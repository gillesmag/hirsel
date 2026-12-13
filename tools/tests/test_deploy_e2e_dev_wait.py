#!/usr/bin/env python3
"""Law: the golden path's `hirsel dev` wait ends at once on a failed first build or an exit."""

from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from deploy_e2e_golden_path import wait_dev_listening  # noqa: E402

# The lines `hirsel dev` prints when its first release fails (PACK-7).
FAILED_FIRST_BUILD = (
    "hirsel dev desired plan d5c45fd9\n"
    "hirsel dev: Building the first release...\n"
    "PACK-7: serving pool refuses import row 187 (hirsel_core_launch_word, class launch)\n"
    "hirsel dev: build failed: the compiler refused the package\n"
    "hirsel dev starter place: watching for changes. Save a fix to try again.\n"
)


class DevWait(unittest.TestCase):
    def wait(self, lines, *, then_sleep=60.0, limit=30.0):
        """Run a stand-in `hirsel dev` that prints `lines` in steps, then idles like the real one."""
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "dev.log"
            script = (
                "import sys, time\n"
                f"for line in {lines!r}:\n"
                "    sys.stdout.write(line); sys.stdout.flush(); time.sleep(0.2)\n"
                f"time.sleep({then_sleep})\n"
            )
            with log.open("wb") as output:
                proc = subprocess.Popen([sys.executable, "-c", script], stdout=output, stderr=output)
                start = time.monotonic()
                try:
                    return wait_dev_listening(proc, log, limit=limit), time.monotonic() - start
                finally:
                    proc.kill()
                    proc.wait()

    def test_a_failed_first_build_fails_fast_while_dev_keeps_watching(self):
        with self.assertRaises(AssertionError) as caught:
            self.wait(FAILED_FIRST_BUILD.splitlines(keepends=True))
        message = str(caught.exception)
        self.assertTrue(message.startswith("hirsel dev failed its first build ('hirsel dev: build failed:')"), message)
        self.assertIn("PACK-7", message)

    def test_an_exit_before_listening_fails_fast(self):
        start = time.monotonic()
        with self.assertRaises(AssertionError) as caught:
            self.wait(["hirsel dev: Building the first release...\n"], then_sleep=0.0)
        self.assertLess(time.monotonic() - start, 10.0)
        self.assertIn("exited 0 before it listened", str(caught.exception))

    def test_a_clean_start_returns_the_address_after_progress_lines(self):
        addr, elapsed = self.wait([
            "hirsel dev: Building the first release...\n",
            "warning: unused binding `x`\n",
            "hirsel dev: install starting\n",
            "listener service=public address=127.0.0.1:45123\n",
        ])
        self.assertEqual(addr, "127.0.0.1:45123")
        self.assertLess(elapsed, 10.0)


if __name__ == "__main__":
    unittest.main()
