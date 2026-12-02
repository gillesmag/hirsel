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

            targets = {'below.py': 1150, 'equal.py': 1200, 'long.hirsel': 2077}
            initial = {'below.py': (1100, 1200), 'equal.py': (1100, 1200),
                       'long.hirsel': (2010, 2040), 'short.hirsel': (1880, 2050)}
            entries = {path: {'lines': cap, 'reason': 'fixture-lane'}
                       for path, (_, cap) in initial.items()}
            (root / RATCHET).write_text(json.dumps(entries))
            for path, (lines, _) in initial.items():
                (root / path).write_text('# line\n' * lines)
            run('git', 'add', '.')
            run('git', '-c', 'core.hooksPath=/dev/null', 'commit', '-qm', 'Fixture with stale caps')
            run('git', 'config', 'core.hooksPath', '.githooks')

            refused = run(sys.executable, '-B', CHECK, '--raise', 'short.hirsel', '2051',
                          '--reason', 'fixture-lane', check=False)
            self.assertIn('short.hirsel must exceed 2,000 lines in HEAD', refused.stderr)
            self.assertEqual(refused.returncode, 2)

            for path, lines in targets.items():
                (root / path).write_text('# line\n' * lines)
            run('git', 'add', *targets)
            refused = run(sys.executable, '-B', CHECK, check=False)
            self.assertIn('equal.py: 1,200 lines, limit 1,100', refused.stderr)
            self.assertEqual(refused.returncode, 1)

            run(sys.executable, '-B', CHECK, '--update-ratchet')
            run('git', 'add', RATCHET)
            refused = run(sys.executable, '-B', CHECK, check=False)
            self.assertIn('below.py: 1,150 lines, limit 1,100', refused.stderr)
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
            self.assertEqual({path: entry['lines'] for path, entry in committed.items()},
                             targets | {'short.hirsel': 2050})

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
            (root / 'moved/equal.py').write_text('# line\n' * 1201)
            run('git', 'add', 'moved/equal.py')
            refused = run(sys.executable, '-B', CHECK, check=False)
            self.assertIn('moved/equal.py: 1,201 lines, limit 1,200', refused.stderr)
            self.assertEqual(refused.returncode, 1)


if __name__ == '__main__':
    unittest.main()
