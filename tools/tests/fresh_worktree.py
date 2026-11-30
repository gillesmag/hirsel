#!/usr/bin/env python3
"""Bootstrap makes a fresh worktree buildable, and the wrapper refuses missing build inputs."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / 'tools/buck2'))
import generated  # noqa: E402

TARGET = '//:hirsel-intern'


def git(*arguments, **kwargs):
    return subprocess.run(['git', *arguments], cwd=REPO, check=True, capture_output=True, text=True,
                          **kwargs).stdout.strip()


def snapshot():
    """A commit of this worktree as it is: its index, then every change and
    untracked file not ignored."""
    with tempfile.TemporaryDirectory() as scratch:
        index = Path(scratch) / 'index'
        shutil.copyfile(REPO / git('rev-parse', '--git-path', 'index'), index)
        env = os.environ | {'GIT_INDEX_FILE': str(index)}
        git('add', '-A', '.', env=env)
        tree = git('write-tree', env=env)
    return git('commit-tree', tree, '-p', 'HEAD', '-m', 'fresh worktree snapshot')


class FreshWorktree(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='hirsel-fresh-')
        self.addCleanup(self.temp.cleanup)
        self.tree = Path(self.temp.name) / 'tree'
        git('worktree', 'add', '-q', '--detach', str(self.tree), snapshot())
        self.addCleanup(git, 'worktree', 'remove', '--force', str(self.tree))
        self.addCleanup(self.stop_daemons)

    def buck2(self, *arguments):
        return subprocess.run([str(self.tree / '.buck2/bin/buck2'), *arguments], cwd=self.tree,
                              capture_output=True, text=True)

    def stop_daemons(self):
        if (self.tree / '.buck2/bin/buck2').exists():
            self.buck2('kill')
            self.buck2('--isolation-dir', 'buck2-bootstrap', 'kill')

    def script(self, name, *arguments, env=None):
        result = subprocess.run([sys.executable, str(self.tree / 'tools/buck2' / name), *arguments], cwd=self.tree,
                                capture_output=True, text=True, env=env)
        return result

    def must_run(self, name, *arguments, env=None):
        result = self.script(name, *arguments, env=env)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_prepare_makes_a_fresh_tree_build_and_the_wrapper_refuses_missing_inputs(self):
        self.assertFalse(any((self.tree / path).exists() for path in generated.BUILD_INPUTS))
        # A daemon started before prepare.py writes `.buckconfig.local` (a query
        # run first) must not keep a remote-execution client with no engine.
        self.must_run('bootstrap.py', '--client-only')
        self.buck2('uquery', TARGET)
        projections = self.tree / '.buck2/config-projections.json'
        self.assertFalse(projections.exists())
        exporter = Path(self.temp.name) / 'exporter'
        started = exporter.with_suffix('.started')
        exporter.write_text('#!/bin/sh\ntouch "$0.started"\nexit 97\n')
        exporter.chmod(0o755)
        env = dict(os.environ, HIRSEL_CONFIG_EXPORTER=str(exporter))
        env.pop('HIRSEL_CONFIG_PROJECTIONS', None)
        self.must_run('prepare.py', env=env)
        self.assertFalse(started.exists())
        self.assertTrue(projections.is_file())
        self.assertTrue(generated.current(self.tree))
        built = self.buck2('build', '--remote-only', '-j4', '--materializations', 'none', TARGET)
        self.assertEqual(built.returncode, 0, built.stderr[-4000:])
        self.assertEqual(subprocess.run(['git', 'status', '--porcelain'], cwd=self.tree, capture_output=True,
                                        text=True, check=True).stdout, '')
        for path in generated.BUILD_INPUTS:
            (self.tree / path).unlink()
        stale = self.buck2('build', '-j4', '--materializations', 'none', TARGET)
        self.assertEqual(stale.returncode, 1)
        self.assertEqual(stale.stderr.strip(),
                         'buck2: generated inputs are stale; run python3 tools/buck2/sync.py --if-stale')
        self.must_run('sync.py', '--if-stale')
        self.assertEqual(self.buck2('uquery', TARGET).returncode, 0)

if __name__ == '__main__':
    unittest.main()
