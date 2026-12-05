"""Exercise the file length hook in a fixture repository."""

import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
RATCHET = 'tools/file_length_ratchet.json'
CHECK = 'tools/check_file_lengths.py'


class FileLengthRatchet(unittest.TestCase):
    def test_raise_stale_caps_in_one_commit(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)

            def run(*args, check=True):
                return subprocess.run(args, cwd=root, check=check, capture_output=True, text=True)

            run('git', 'init', '-q')
            run('git', 'config', 'user.name', 'test')
            run('git', 'config', 'user.email', 'test@example.invalid')
            for path in (CHECK, 'tools/check_workflows.py', '.githooks/pre-commit'):
                (root / path).parent.mkdir(exist_ok=True)
                shutil.copy2(ROOT / path, root / path)
            (root / 'tools/check_boundaries.py').write_text('# No Hirsel packages in this fixture.\n')

            targets = {'below.py': 1120, 'equal.py': 1140, 'long.hirsel': 2077}
            initial = {'below.py': (1100, 1140), 'equal.py': (1100, 1140),
                       'long.hirsel': (2010, 2040)}
            entries = {path: {'lines': cap, 'reason': 'fixture-lane'}
                       for path, (_, cap) in initial.items()}
            (root / RATCHET).write_text(json.dumps(entries))
            for path, (lines, _) in initial.items():
                (root / path).write_text('# line\n' * lines)
            run('git', 'add', '.')
            run('git', '-c', 'core.hooksPath=/dev/null', 'commit', '-qm', 'Fixture with stale caps')
            run('git', 'config', 'core.hooksPath', '.githooks')

            for path, lines in targets.items():
                (root / path).write_text('# line\n' * lines)
            run('git', 'add', *targets)
            refused = run(sys.executable, '-B', CHECK, check=False)
            self.assertIn('equal.py: 1,140 lines, limit 1,100', refused.stderr)
            self.assertEqual(refused.returncode, 1)

            run(sys.executable, '-B', CHECK, '--update-ratchet')
            run('git', 'add', RATCHET)
            refused = run(sys.executable, '-B', CHECK, check=False)
            self.assertIn('below.py: 1,120 lines, limit 1,100', refused.stderr)
            self.assertEqual(refused.returncode, 1)
            run('git', 'restore', '--source=HEAD', '--staged', '--worktree', RATCHET)

            for path, lines in targets.items():
                run(sys.executable, '-B', CHECK, '--raise', path, str(lines), '--reason', 'fixture-lane')
            run('git', 'add', RATCHET)

            (root / 'new.py').write_text('# line\n' * 1001)
            run('git', 'add', 'new.py')
            refused = run(sys.executable, '-B', CHECK, check=False)
            self.assertIn('new.py: 1,001 lines, limit 1,000', refused.stderr)
            self.assertEqual(refused.returncode, 1)
            run('git', 'restore', '--staged', 'new.py')

            for suffix in ('.bzl', '.sh'):
                long_script = f'new{suffix}'
                (root / long_script).write_text('# line\n' * 1001)
                run('git', 'add', long_script)
                refused = run(sys.executable, '-B', CHECK, check=False)
                self.assertIn(f'{long_script}: 1,001 lines, limit 1,000', refused.stderr)
                self.assertEqual(refused.returncode, 1)
                run('git', 'restore', '--staged', long_script)
                (root / long_script).unlink()

            source = root / 'new.hirsel'
            source.write_text('// line\n' * 2000)
            run('git', 'add', 'new.hirsel')
            run(sys.executable, '-B', CHECK)
            source.write_text(source.read_text() + '// line\n')
            run('git', 'add', 'new.hirsel')
            refused = run(sys.executable, '-B', CHECK, check=False)
            self.assertIn('new.hirsel: 2,001 lines, limit 2,000', refused.stderr)
            self.assertEqual(refused.returncode, 1)
            run('git', 'restore', '--staged', 'new.hirsel')

            run('git', 'commit', '-qm', 'Grow both files with explicit raises')
            self.assertEqual(run('git', 'rev-list', '--count', 'HEAD').stdout.strip(), '2')
            committed = json.loads(run('git', 'show', f'HEAD:{RATCHET}').stdout)
            self.assertEqual({path: entry['lines'] for path, entry in committed.items()}, targets)

            redundant = committed | {'new.hirsel': {'lines': 2000}}
            (root / RATCHET).write_text(json.dumps(redundant))
            run('git', 'add', RATCHET)
            refused = run(sys.executable, '-B', CHECK, check=False)
            self.assertIn('invalid cap for new.hirsel', refused.stderr)
            self.assertEqual(refused.returncode, 1)
            run('git', 'restore', '--source=HEAD', '--staged', '--worktree', RATCHET)

            # A move keeps the file's cap under its new path and does not lift it.
            (root / 'moved').mkdir()
            run('git', 'mv', 'equal.py', 'moved/equal.py')
            entries = json.loads((root / RATCHET).read_text())
            entries['moved/equal.py'] = entries.pop('equal.py')
            (root / RATCHET).write_text(json.dumps(entries))
            run('git', 'add', RATCHET)
            run(sys.executable, '-B', CHECK)
            (root / 'moved/equal.py').write_text('# line\n' * 1141)
            run('git', 'add', 'moved/equal.py')
            refused = run(sys.executable, '-B', CHECK, check=False)
            self.assertIn('moved/equal.py: 1,141 lines, limit 1,140', refused.stderr)
            self.assertEqual(refused.returncode, 1)

    def test_a_change_tightens_only_the_caps_of_the_paths_it_touches(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)

            def run(*args, check=True):
                return subprocess.run(args, cwd=root, check=check, capture_output=True, text=True)

            run('git', 'init', '-q')
            run('git', 'config', 'user.name', 'test')
            run('git', 'config', 'user.email', 'test@example.invalid')
            (root / 'tools').mkdir(exist_ok=True)
            shutil.copy2(ROOT / CHECK, root / CHECK)
            (root / 'short.hirsel').write_text('// line\n' * 1880)
            (root / 'slack.py').write_text('# line\n' * 1050)
            (root / 'missing.py').write_text('# line\n' * 1090)
            (root / RATCHET).write_text(json.dumps({
                'short.hirsel': {'lines': 2050, 'reason': 'fixture-lane'},
                'slack.py': {'lines': 1150, 'reason': 'fixture-lane'},
                'missing.py': {'lines': 1100, 'reason': 'fixture-lane'},
            }))
            run('git', 'add', '.')
            run('git', 'commit', '-qm', 'Seed stale ratchet')

            refused = run(sys.executable, '-B', CHECK, '--raise', 'short.hirsel', '2051',
                          '--reason', 'fixture-lane', check=False)
            self.assertIn('short.hirsel must exceed 2,000 lines in HEAD', refused.stderr)
            self.assertEqual(refused.returncode, 2)

            # Stale caps on files a change does not touch never fail it.
            (root / 'other.py').write_text('# line\n')
            run('git', 'add', 'other.py')
            run(sys.executable, '-B', CHECK)

            (root / 'short.hirsel').write_text('// line\n' * 1881)
            (root / 'slack.py').write_text('# line\n' * 1049)
            run('git', 'rm', '-q', 'missing.py')
            run('git', 'add', 'short.hirsel', 'slack.py')
            refused = run(sys.executable, '-B', CHECK, check=False)
            self.assertEqual(refused.returncode, 1)
            self.assertIn('missing.py does not exist', refused.stderr)
            self.assertIn('short.hirsel is 1,881 lines (<= 2,000 default limit)', refused.stderr)
            self.assertIn('slack.py is 1,049 lines, 101 below cap 1,150 (> 50 slack)', refused.stderr)

            run(sys.executable, '-B', CHECK, '--update-ratchet')
            run('git', 'add', RATCHET)
            run(sys.executable, '-B', CHECK)
            cleaned = json.loads((root / RATCHET).read_text())
            self.assertEqual(list(cleaned.keys()), ['slack.py'])
            self.assertEqual(cleaned['slack.py']['lines'], 1049)

if __name__ == '__main__':
    unittest.main()
