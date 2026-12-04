#!/usr/bin/env python3
"""Exercise manual dispatch and tag cuts against a scratch origin."""

from pathlib import Path
import os
import shutil
import subprocess
import sys
import tempfile
import unittest


class Dispatch(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(dir='/tmp')
        self.addCleanup(scratch.cleanup)
        self.top = Path(scratch.name)
        self.root, self.origin = self.top / 'checkout', self.top / 'origin.git'
        self.root.mkdir()
        self.home = self.top / 'home'
        self.calls = self.top / 'calls'
        self.env = {**os.environ, 'HOME': str(self.home),
                    'PATH': f'{self.top / "bin"}:{os.environ["PATH"]}'}
        self.git('init', '-q', '--bare', '-b', 'main', self.origin)
        self.git('init', '-q', '-b', 'main')
        self.git('config', 'user.name', 'Fixture')
        self.git('config', 'user.email', 'fixture@example.invalid')
        self.git('remote', 'add', 'origin', self.origin)
        for workflow in ('nightly.yml', 'release.yml', 'release-macos.yml'):
            self.file(f'.github/workflows/{workflow}', '# fixture\n')
        self.file('tools/check_workflows.py', 'def check(root): return True\n')
        self.executable('tools/toolchain-dist/link-probe/check', f'echo probe >> "{self.calls}"')
        self.executable('../bin/gh', f'echo "$*" >> "{self.calls}"\n'
                        'if [ "$1 $2" = "run list" ]; then echo "[]"; fi')
        tools = Path(__file__).resolve().parents[1]
        shutil.copyfile(tools / 'ci-dispatch', self.root / 'tools/ci-dispatch')
        shutil.copyfile(tools / 'toolchain-dist/release_version.py',
                        self.root / 'tools/toolchain-dist/release_version.py')
        self.file('docs/spec/package-minimum-base', '1.2.0\n')
        self.git('add', '.')
        self.git('commit', '-qm', 'candidate')
        self.git('push', '-q', 'origin', 'main')
        self.head = self.git('rev-parse', 'HEAD')
        self.file('../home/.local/share/hirsel-main-sentinel/state.json',
                  f'{{"state": "red", "sha": "{self.head}", "errors": ["Action failed: toolchain"]}}\n')

    def file(self, relative, contents):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(contents)
        return path

    def executable(self, relative, contents):
        self.file(relative, '#!/bin/sh\n' + contents + '\n').chmod(0o755)

    def git(self, *args):
        return subprocess.run(['git', *args], cwd=self.root, env=self.env, check=True,
                              capture_output=True, text=True).stdout.strip()

    def dispatch(self, *args):
        result = subprocess.run([sys.executable, '-B', 'tools/ci-dispatch', *args], cwd=self.root,
                                env=self.env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_red_sentinel_does_not_block_manual_dispatch(self):
        self.dispatch('nightly.yml', 'main', '-f', 'fixture=value')
        self.assertEqual(self.calls.read_text().splitlines(), [
            'run list --workflow nightly.yml --branch main --limit 50 --json databaseId,status,headSha,createdAt',
            'probe', 'workflow run nightly.yml --ref main -f fixture=value',
        ])

    def test_macos_candidate_dispatches_from_the_exact_branch_head(self):
        tag = 'candidate_tag=v1.2.3-pre'
        commit = f'candidate_commit={self.head}'
        self.dispatch('release-macos.yml', 'main', '-f', tag, '-f', commit)
        self.assertEqual(self.calls.read_text().splitlines()[-1],
                         f'workflow run release-macos.yml --ref main -f {tag} -f {commit}')
        self.assertEqual(self.git('tag', '--list'), '')

        result = subprocess.run(
            [sys.executable, '-B', 'tools/ci-dispatch', 'release-macos.yml', 'main',
             '-f', tag, '-f', 'candidate_commit=' + '0' * 40],
            cwd=self.root, env=self.env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn('candidate_commit must equal', result.stderr)

    def test_red_sentinel_does_not_block_release_tag(self):
        self.git('push', '-q', 'origin', 'HEAD:release/1.2.3')
        self.dispatch('release.yml', 'v1.2.3', '--push-tag')
        self.assertEqual(self.git('ls-remote', 'origin', 'refs/tags/v1.2.3^{}'),
                         f'{self.head}\trefs/tags/v1.2.3^{{}}')
        self.assertEqual(self.calls.read_text().splitlines()[-1], 'probe')


if __name__ == '__main__':
    unittest.main()
