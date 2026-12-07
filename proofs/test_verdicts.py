#!/usr/bin/env python3
"""Focused cache-boundary checks without any prover/toolchain prerequisite."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import cells
import lean_check
from tlc import Expect, local_closure, run_tlc

ROOT = Path(__file__).resolve().parents[1]
CLOSED = ('Model checking completed. No error has been found.\n'
          '4 states generated, 3 distinct states found, 0 states left on queue.\n'
          'The depth of the complete state graph search is 2.\n')

# Exercise the real CLI adapter, including miss status and the evidence paths.
FAKE_CLI = '''
import json, sys
from pathlib import Path
args = sys.argv[1:]
if args == ['version', '--json']:
    print(json.dumps({'result': {'target': 'x86_64-unknown-linux-gnu', 'compiler': 'a' * 64}}))
    sys.exit(0)
cmd = args[2]
assert args[:2] == ['cache', 'verdict']
option = lambda name: args[args.index(name) + 1]
digest = option('--key')
assert digest == option('--config')
record = Path(__file__).parent / (option('--domain') + ':' + digest)
evidence = Path(option('--stdout')) if '--stdout' in args else None
if cmd == 'put':
    record.write_text(json.dumps([json.loads(option('--outcome')), evidence.read_text() if evidence else None]))
    print('{}')
elif record.exists():
    outcome, saved = json.loads(record.read_text())
    if evidence and saved is not None:
        evidence.write_text(saved)
    print(json.dumps({'hit': True, 'outcome': outcome}))
else:
    print('{"hit": false}')
    sys.exit(1)
'''


class VerdictTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.work = Path(temp.name)
        self.hirsel = self.work / 'hirsel'
        self.write_executable(self.hirsel, FAKE_CLI)
        env = patch.dict(os.environ, {'HIRSEL_VERDICT_CLI': str(self.hirsel)})
        env.start()
        self.addCleanup(env.stop)

    @staticmethod
    def write_executable(path, body):
        path.write_text(f'#!{sys.executable}\n' + body)
        path.chmod(0o700)

    def test_tlc_inputs_hit_miss_and_refused_publication(self):
        model, parent, child, unrelated = (self.work / f'{name}.tla' for name in ('M', 'Parent', 'Child', 'Unrelated'))
        model.write_text('EXTENDS Parent, (* a comment\n (* nested *) *)\n Naturals\n"INSTANCE Unrelated"')
        parent.write_text('LOCAL INSTANCE Child \\* INSTANCE Unrelated\n')
        child.write_text('old')
        unrelated.write_text('other')
        self.assertCountEqual(local_closure(model), [model, parent, child])
        cfg, trace = self.work / 'M.cfg', self.work / 'trace.ndjson'
        cfg.write_text('cfg')
        trace.write_text('trace')
        real_run = subprocess.run
        calls = 0
        observed = subprocess.CompletedProcess([], 0, CLOSED, '')

        def run(cmd, **kwargs):
            nonlocal calls
            if cmd[0] == 'java':
                calls += 1
                return observed
            return real_run(cmd, **kwargs)

        def verify(expect=Expect(), *, workers=2):
            return run_tlc(model, cfg, self.work / 'meta', workers=workers, trace=trace, expect=expect)

        with patch('tlc.tlc_classpath', return_value='jars'), patch('tlc.subprocess.run', side_effect=run):
            fresh, outcome = verify()
            self.assertIn('Exhaustive', outcome)
            unrelated.write_text('independent change')
            warm, same = verify(workers=1)
            self.assertEqual((warm.returncode, warm.stdout, warm.stderr, same), (0, fresh.stdout, fresh.stderr, outcome))
            self.assertEqual(calls, 1)
            for path in (child, cfg, trace):
                path.write_text(path.read_text() + 'changed')
                self.assertIn('Exhaustive', verify()[1])
            self.assertEqual(calls, 4)

            mutant = Expect(violation='BreaksLaw')
            observed = subprocess.CompletedProcess([], 12, 'Error: Invariant OtherLaw is violated.\n', '')
            self.assertIsNone(verify(mutant)[1])
            self.assertIsNone(verify(mutant)[1])
            self.assertEqual(calls, 6)
            observed = subprocess.CompletedProcess([], 12, 'Error: Invariant BreaksLaw is violated.\n', '')
            expected = {'RefutedExpected': {'label': 'BreaksLaw', 'depth': None}}
            self.assertEqual(verify(mutant)[1], expected)
            self.assertEqual(verify(mutant)[1], expected)
            self.assertEqual(calls, 7)
            record = next(p for p in self.work.glob('tool:tlc-v1:*') if 'RefutedExpected' in p.read_text())
            record.write_text(json.dumps([expected, json.dumps([12, 'Error: Invariant OtherLaw is violated.\n', ''])]))
            self.assertEqual(verify(mutant)[1], expected)
            self.assertEqual(calls, 8)
            run_tlc(model, cfg, self.work / 'meta', workers=2, trace=trace, expect=mutant, cacheable=False)
            self.assertEqual(calls, 9)

    def test_tlc_requires_completion_and_exact_failure(self):
        self.assertIsNone(Expect().outcome(subprocess.CompletedProcess([], 0, CLOSED.replace('0 states left', '1 states left'), '')))
        self.assertIsNone(Expect().outcome(subprocess.CompletedProcess([], 0, CLOSED, 'Error: Out of memory\n')))
        expected = Expect(violation='Broken', continue_after_violation=True)
        self.assertIsNone(expected.outcome(subprocess.CompletedProcess([], 0, 'Error: Invariant Broken is violated.\n', '')))
        self.assertIsNone(expected.outcome(subprocess.CompletedProcess([], 151, CLOSED, 'Error: Invariant Broken is violated.\n')))
        temporal = Expect(violation='Eventually', temporal=True)
        refutation = 'Error: Temporal property Eventually was violated.\n'
        self.assertEqual(temporal.outcome(subprocess.CompletedProcess([], 13, refutation, '')),
                         {'RefutedExpected': {'label': 'Eventually', 'depth': None}})
        self.assertIsNone(temporal.outcome(subprocess.CompletedProcess([], 12, refutation, '')))

    def test_lean_proof_miss_stays_red(self):
        (self.work / 'lean-toolchain').write_text('leanprover/lean4:v4.35.0\n')
        seen = []

        def verify(command, env, publishing):
            self.assertTrue(publishing)
            self.assertIn('--no-cache', command)
            seen.append(1)
            if len(seen) > 1:
                raise subprocess.CalledProcessError(1, 'lake')

        with patch('lean_check.subprocess.check_output', return_value='pinned version'):
            lean_check.check('proof', self.work, 'original', verify)
            lean_check.check('proof', self.work, 'original', verify)
            self.assertEqual(len(seen), 1)
            for _ in range(2):
                with self.assertRaises(subprocess.CalledProcessError):
                    lean_check.check('proof', self.work, 'changed', verify)
            self.assertEqual(len(seen), 3)

    def test_vopr_complete_exact_seed_range_only(self):
        law = self.work / 'law'
        calls = self.work / 'calls'
        body = f'''
import os
from pathlib import Path
with Path({str(calls)!r}).open('a') as stream:
    print(os.environ['HIRSEL_TEST_SIM_SEED'], file=stream)
Path(os.environ['HIRSEL_LAWS']).write_text(%r)
'''
        complete = 'hirsel-laws-observation 4\nend\n'
        self.write_executable(law, body % complete)

        def sample(stop=4, *flags):
            return subprocess.run([ROOT / 'tools/sim-campaign', 'run', law, '2', str(stop), '--hirsel', self.hirsel, *flags],
                                  cwd=self.work, text=True, capture_output=True, check=True)

        fresh, warm = sample(), sample()
        self.assertEqual(warm.stdout, fresh.stdout)
        self.assertIn('VOPR verdict hit:', warm.stderr)
        self.assertEqual(calls.read_text().splitlines(), ['2', '3'])
        self.assertNotIn('verdict hit', sample(4, '--coverage', str(self.work / 'raw')).stderr)
        self.assertEqual(calls.read_text().splitlines(), ['2', '3', '2', '3'])
        self.assertNotIn('verdict hit', sample(stop=5).stderr)
        records = list(self.work.glob('host:*'))
        self.assertEqual(len(records), 2)
        for record in records:
            self.assertIn('Sampled', json.loads(record.read_text())[0])
        unclosed = 'hirsel-laws-observation 4\nmodel\texplore\t\tto depth\t3\tdepth=3\nend\n'
        malformed = 'hirsel-laws-observation 4\nmodel\texplore\t\tclosed\nend\n'
        for observation in (unclosed, malformed, 'hirsel-laws-observation 4\n', complete):
            suffix = '\nraise SystemExit(1)\n' if observation == complete else ''
            self.write_executable(law, body % observation + suffix)
            self.assertNotIn('verdict hit', sample().stderr)
            self.assertNotIn('verdict hit', sample().stderr)
        self.assertCountEqual(self.work.glob('host:*'), records)

    def test_planner_selects_dependencies_not_areas(self):
        plan = {cell['cell']: cell for cell in cells.cells()}
        select = lambda name, path: cells.selected(plan[name], {path}, set())
        self.assertTrue(select('fleet-FleetMove', 'proofs/fleet/FleetMove.tla'))
        self.assertFalse(select('fleet-FleetControl', 'proofs/fleet/FleetMove.tla'))
        self.assertFalse(select('fleet-Veil', 'proofs/fleet/FleetMove.tla'))
        self.assertFalse(select('store-StoreRetention', 'core/programs/store/store.hirsel'))
        self.assertTrue(select('store-StoreRetention', 'proofs/store/traces/retention-trace-green.ndjson'))
        self.assertFalse(select('store-StoreRetention-build', 'proofs/store/traces/retention-trace-green.ndjson'))
        self.assertFalse(cells.uncovered(plan.values()))


if __name__ == '__main__':
    unittest.main()
