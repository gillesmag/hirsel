#!/usr/bin/env python3
"""The test supervisor's deadline: a past-budget leaf exits 124 with its whole process tree reaped."""
import os
from pathlib import Path
import subprocess
import unittest

ROOT = Path(__file__).resolve().parents[2]


class TestSupervisor(unittest.TestCase):
    def command(self, body):
        supervisor = os.environ.get(
            'HIRSEL_TEST_SUPERVISOR', ROOT / 'tools/buck2/test_supervisor.py')
        return ['python3', str(supervisor), '--timeout', '2', '--', 'python3', '-c', body]

    def test_deadline_reaps_detached_descendant_and_preserves_output(self):
        result = subprocess.run(self.command('''
import os
import signal
import sys

signal.signal(signal.SIGTERM, signal.SIG_IGN)
if os.fork() == 0:
    os.setsid()
    print(os.getpid(), flush=True)
    print("diagnostic before timeout", file=sys.stderr, flush=True)
while True:
    signal.pause()
'''), capture_output=True, text=True, timeout=12)
        self.assertEqual(result.returncode, 124, result.stderr)
        self.assertIn('diagnostic before timeout', result.stderr)
        self.assertIn('execution timed out after 2 s', result.stderr)
        pid = int(result.stdout)
        self.assertFalse((Path('/proc') / str(pid)).exists(), result)

    def test_child_cannot_impersonate_supervisor_verdict(self):
        for status in (124, 125):
            with self.subTest(status=status):
                result = subprocess.run(self.command(f'raise SystemExit({status})'),
                                        capture_output=True, timeout=12)
                self.assertEqual(result.returncode, 1, result.stderr)


if __name__ == '__main__':
    unittest.main()
