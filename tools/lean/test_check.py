"""Focused regression for the Lean checker's verdict boundary."""

from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import check


class LeanVerdict(unittest.TestCase):
    def test_warm_hit_skips_verification_and_changed_proof_stays_red(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            here = root / 'lean'
            here.mkdir()
            proof = here / 'ExampleProofs.lean'
            proof.write_text('theorem example : True := True.intro\n')
            for name in ('lean-toolchain', 'lakefile.toml', 'check.py'):
                (here / name).touch()
            (here / 'diff').mkdir()
            source = root / 'input.hirsel'
            source.write_text('initial input\n')
            hirsel, evaluator = root / 'hirsel', root / 'evaluator'
            hirsel.touch()
            evaluator.touch()
            inputs = {'packages': [{'sources': [{'file': str(source)}]}]}
            stored = {}

            def invoke(args, **kwargs):
                if list(args[1:3]) == ['cache', 'verdict']:
                    self.assertEqual(args[args.index('--domain') + 1], 'tool:lean-v1')
                    key = args[args.index('--key') + 1]
                    if args[3] == 'put':
                        stored[key] = json.loads(args[args.index('--outcome') + 1])
                    else:
                        outcome = stored.get(key)
                        return subprocess.CompletedProcess(args, 0 if outcome else 1,
                                                           json.dumps({'hit': bool(outcome), 'outcome': outcome}), '')
                if list(args[:2]) == ['lake', 'build'] and 'bad change' in proof.read_text():
                    return subprocess.CompletedProcess(args, 1, 'Lean rejected the changed proof', None)
                return subprocess.CompletedProcess(args, 0, '', '')

            argv = ['check.py', '--hirsel', str(hirsel), '--evaluator', str(evaluator),
                    '--scratch', str(root / 'scratch')]
            with (patch.object(check, 'HERE', here), patch.object(check, 'ROOT', root / 'repo'),
                  patch.object(check.sys, 'argv', argv), patch.object(check.shutil, 'which', side_effect=lambda name: name),
                  patch.object(check.store_tests, 'inputs', return_value=inputs),
                  patch.object(check.subprocess, 'run', side_effect=invoke),
                  patch.object(check, 'verify_extractions') as extract,
                  patch.object(check, 'check_axioms', return_value=[]),
                  patch.object(check, 'sensitivity'), patch.object(check, 'differential', return_value=True),
                  redirect_stdout(io.StringIO())):
                check.main()
                check.main()
                extract.assert_called_once()
                self.assertEqual(len(stored), 1)

                def reject(*args):
                    if 'bad change' in source.read_text():
                        raise RuntimeError('extractor rejected the changed input')

                extract.side_effect = reject
                for changed in (proof, source):
                    before = changed.read_text()
                    changed.write_text(before + 'bad change\n')
                    for _ in range(2):
                        with self.assertRaisesRegex(RuntimeError, 'rejected the changed'):
                            check.main()
                    changed.write_text(before)
                self.assertEqual(extract.call_count, 5)
                self.assertEqual(len(stored), 1)


if __name__ == '__main__':
    unittest.main()
