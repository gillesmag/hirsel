"""Check the evidence oracle rejects incomplete native APFS execution."""

import json
from pathlib import Path
import tempfile
import unittest

from apfs import CASES, DIR_SYNC, FILE_SYNC, SLOTS, aggregate, check_cut, publication_trace


class ApfsEvidence(unittest.TestCase):
    def test_published_primary_alternates_and_requires_mirror_barrier(self):
        for generation in (8, 9):
            old = (generation - 1, 'old')
            new = (generation, 'new')
            slots = check_cut(dict.fromkeys(SLOTS, old), dict.fromkeys(SLOTS, new), None)
            self.assertEqual(slots[0], SLOTS[generation % 2])
            primary, mirror = slots
            trace = [FILE_SYNC, f'RENAME 1 {primary} 0 0', DIR_SYNC,
                     FILE_SYNC, f'RENAME 2 {mirror} 0 0', DIR_SYNC]
            self.assertEqual(publication_trace(trace, slots), trace)
            with self.assertRaisesRegex(ValueError, 'expected publication'):
                publication_trace(trace[:-1], slots)
            with self.assertRaisesRegex(ValueError, 'expected publication'):
                publication_trace(trace[:3] + trace[4:], slots)

    def test_mirror_cut_requires_a_durable_primary_and_the_expected_sibling(self):
        primary, mirror = SLOTS
        before = {primary: (7, 'old'), mirror: (7, 'old')}
        staged = {primary: (8, 'new'), mirror: (7, 'old'), 'MANIFEST.tmp': (8, 'new')}
        self.assertEqual(check_cut(before, staged, '2-before'), SLOTS)
        with self.assertRaisesRegex(ValueError, 'incorrect slots'):
            check_cut(before, staged | {mirror: (8, 'new')}, '2-before')
        trace = [FILE_SYNC, f'RENAME 1 {primary} 0 0', DIR_SYNC,
                 FILE_SYNC, f'CUT 2 before {mirror}']
        self.assertEqual(publication_trace(trace, SLOTS, '2-before'), trace)
        with self.assertRaisesRegex(ValueError, 'expected publication'):
            publication_trace(trace[:2] + trace[3:], SLOTS, '2-before')

    def test_aggregate_requires_every_case_and_shard(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            folder = root / 'store-apfs-evidence-1-0'
            folder.mkdir()
            rows = folder / 'cases.ndjson'
            completed = folder / 'completed.json'
            completed.write_text(json.dumps(dict(mode='qualification', shard=0, cycles=1, elapsed=4)))
            case_rows = []
            for name in CASES:
                count = 4 if name == 'mirrored' else 2
                case_rows.append(json.dumps(dict(cycle=0, case=name, native=['witness'],
                                                 journal_syncs=[['journal witness']] * count,
                                                 acked=count, recovered=count, acked_loss=0)))
            rows.write_text('\n'.join(case_rows))
            self.assertIn('6 passed cases, 14 durable acknowledgements recovered',
                          aggregate(root, 'qualification', 1))
            rows.write_text('\n'.join(case_rows[:-1]))
            with self.assertRaisesRegex(ValueError, 'incomplete APFS case rows'):
                aggregate(root, 'qualification', 1)
            with self.assertRaisesRegex(ValueError, 'expected APFS evidence directories'):
                aggregate(root, 'deep', 1)
            completed.write_text(json.dumps(dict(mode='weekly', shard=0, cycles=1, elapsed=4)))
            with self.assertRaisesRegex(ValueError, 'incomplete APFS shard'):
                aggregate(root, 'weekly', 1)


if __name__ == '__main__':
    unittest.main()
