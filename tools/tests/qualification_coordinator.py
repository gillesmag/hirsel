#!/usr/bin/env python3
"""Qualification coordinator admission and partial evidence tests."""

import json
import os
from pathlib import Path
import runpy
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]


class TestCoordinator(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        source = os.environ.get(
            'HIRSEL_TEST_COORDINATOR', ROOT / 'tools/buck2/test_coordinator.py')
        cls.api = runpy.run_path(source)

    def test_wave_admission_reserves_memory_and_cpu_across_placements(self):
        Leaf = self.api['Leaf']
        remote = [Leaf(f'//:remote-{index}', True, 1, 200, index) for index in range(34)]
        local = [Leaf('//:heavy', False, 2, 6 * 1024**2, 50),
                 Leaf('//:another-heavy', False, 1, 3 * 1024**2, 45),
                 Leaf('//:light', False, 2, 1 * 1024**2, 40)]
        first, second = self.api['waves'](remote + local)
        self.assertEqual([leaf.label for leaf in first[:3]],
                         ['//:heavy', '//:light', '//:remote-33'])
        self.assertEqual([leaf.label for leaf in second],
                         ['//:another-heavy', '//:remote-1', '//:remote-0'])

    def test_checkout_admission_expires_before_dispatch(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / '.buck2').mkdir()
            admission = self.api['admission']
            with admission(root), self.assertRaises(self.api['AdmissionTimeout']):
                with admission(root, seconds=0):
                    self.fail('a second coordinator acquired the same checkout')

    def test_queue_deadline_cancels_client_and_retains_completed_evidence(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            buck = root / 'fake-buck'
            buck.write_text('''#!/usr/bin/env python3
import json
from pathlib import Path
import signal
import sys
import time

def event(span, parent, data):
    return {"Event": {"span_id": span, "parent_id": parent,
                      "timestamp": [int(time.time()), 0], "data": data}}

def start(name, datum):
    return {"SpanStart": {"data": {name: datum}}}

report = Path(sys.argv[sys.argv.index("--build-report") + 1])
report.write_text(json.dumps({"results": {"root//:finished": {"success": "SUCCESS"}}}))
events = Path(sys.argv[sys.argv.index("--event-log") + 1])
events.write_text("\\n".join(map(json.dumps, [
    event(1, 0, start("TestRun", {"suite": {"target_label": {"label": {"package": "root//", "name": "queued"}}}})),
    event(2, 1, start("ExecutorStage", {"stage": {"Re": {"stage": {"Queue": {}}}}})),
])) + "\\n")
signal.signal(signal.SIGINT, lambda *_: sys.exit(130))
while True:
    signal.pause()
''')
            buck.chmod(0o700)
            leaf = self.api['Leaf']
            batch = self.api['execute_wave'](root, buck, root / 'wave',
                [leaf('//:queued', True, 1, 200, 1), leaf('//:finished', False, 1, 200, 1)],
                queue_seconds=0.1)
            self.assertNotEqual(batch.returncode, 0)
            self.assertEqual(batch.queue_expired, ('//:queued',))
            self.assertIn('root//:finished', json.loads(batch.build_report.read_text())['results'])


if __name__ == '__main__':
    unittest.main()
