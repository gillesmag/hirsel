#!/usr/bin/env python3
"""Independent registrations preserve additions and removals in real Git merges and rebases."""
from pathlib import Path
import os
import json
from types import SimpleNamespace
from unittest.mock import patch
import runpy
import shutil
import sys
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools/buck2'))
import merging

CHECK = runpy.run_path(str(ROOT / 'tools/check-hot-files'))['check']


class HotFiles(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='hot-files-test-')
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.env = {k: v for k, v in os.environ.items() if not k.startswith('GIT_')} | dict(
            GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL='/dev/null',
            GIT_AUTHOR_NAME='test', GIT_AUTHOR_EMAIL='test@example.org',
            GIT_COMMITTER_NAME='test', GIT_COMMITTER_EMAIL='test@example.org', GIT_EDITOR='true')
        self.git('init', '-q', '-b', 'main')
        self.registry = self.root / 'crates/example/tests/it/modules.rs'
        self.registry.parent.mkdir(parents=True)
        self.registry.write_text('mod first;\n')
        self.registry.with_name('main.rs').write_text('include!("modules.rs");\n')
        (self.root / '.gitattributes').write_text((ROOT / '.gitattributes').read_text())
        driver = self.root / 'tools/buck2/merging.py'
        driver.parent.mkdir(parents=True)
        shutil.copyfile(ROOT / 'tools/buck2/merging.py', driver)
        merging.install(self.root)
        self.commit('base')

    def git(self, *args):
        return subprocess.run(['git', *args], cwd=self.root, env=self.env, check=True,
                              capture_output=True, text=True).stdout

    def commit(self, message):
        self.git('add', '-A')
        self.git('commit', '-qm', message)

    def lane(self, name):
        self.git('checkout', '-qb', name, 'main')
        with self.registry.open('a') as out:
            out.write(f'mod {name};\n')
        self.registry.with_name(name + '.rs').write_text('#[test]\nfn passes() {}\n')
        self.commit(name)

    def check_both_orders(self, expected_modules):
        for first, second in [('alpha', 'beta'), ('beta', 'alpha')]:
            for operation in ['merge', 'rebase']:
                with self.subTest(first=first, second=second, operation=operation):
                    self.git('checkout', '-q', '-B', 'proof', second)
                    self.git(operation, first)
                    self.assertEqual(set(self.registry.read_text().splitlines()), expected_modules)
                    self.assertEqual(CHECK(self.root), [])

    def delete_first(self, name):
        self.git('checkout', '-qb', name, 'main')
        self.registry.write_text('')
        self.commit(name)

    def test_linked_worktree_prepare_needs_no_config_write_when_configured(self):
        checkout = self.root / 'linked'
        self.git('worktree', 'add', '--detach', str(checkout))
        lock = self.root / '.git/config.lock'
        with lock.open('x'):
            try:
                merging.install(checkout)
            finally:
                lock.unlink()

    def test_add_against_add(self):
        self.lane('alpha')
        self.lane('beta')
        self.check_both_orders({'mod first;', 'mod alpha;', 'mod beta;'})

    def test_delete_against_add(self):
        self.delete_first('alpha')
        self.lane('beta')
        self.check_both_orders({'mod beta;'})

    def test_delete_against_delete(self):
        self.delete_first('alpha')
        self.delete_first('beta')
        self.check_both_orders(set())

    def test_duplicate_declarations_are_rejected(self):
        with self.registry.open('a') as out:
            out.write('mod first;\n')
        errors = '\n'.join(CHECK(self.root))
        self.assertIn('duplicate line', errors)

    def test_formatting_checks_module_bodies_without_sorting_declarations(self):
        self.registry.write_text('mod zed;\nmod alpha;\n')
        for name in ['zed', 'alpha']:
            self.registry.with_name(name + '.rs').write_text('#[test]\nfn passes() {}\n')
        fmt = runpy.run_path(str(ROOT / 'tools/buck2/fmt.py'))['main']
        query = {'example': {'crate_root': 'crates/example/tests/it/main.rs', 'edition': '2024'}}

        commands = []

        def finished(command, *args, **kwargs):
            commands.append(command)
            if command[:1] == ['git']:
                return SimpleNamespace(stdout=b'', returncode=0)
            stdout = json.dumps(query) if 'uquery' in command else ''
            return SimpleNamespace(stdout=stdout, returncode=0)

        with patch.dict(fmt.__globals__, ROOT=self.root, call=finished,
                        check_boundaries=lambda root: True,
                        check_file_lengths=lambda root: True,
                        check_repo_hygiene=lambda root: True,
                        check_spec_narration=lambda root, blocking: True,
                        check_target=lambda root: True,
                        check_workflows=lambda root: True,
                        check_ci_reach=lambda root: True,
                        check_notices=lambda: True,
                        check_pool_budgets=lambda root: True,
                        check_compiler_metadata=lambda change: 0,
                        check_settings_reference=lambda change: 0,
                        check_runners=lambda root: True,
                        changed_cases=lambda: []), \
                patch.object(fmt.__globals__['apple_check'], 'rust_changed', return_value=False), \
                patch.object(sys, 'argv', ['fmt.py']), \
                patch('subprocess.run', side_effect=finished):
            self.assertEqual(fmt(), 0)
        [command] = [command for command in commands if Path(command[0]).name == 'rustfmt']
        self.assertIn('crates/example/tests/it/zed.rs', command)
        self.assertIn('crates/example/tests/it/alpha.rs', command)
        self.assertNotIn('crates/example/tests/it/modules.rs', command)

    def test_attributes_cannot_enter_an_independent_registry(self):
        self.registry.write_text('#[cfg(unix)]\nmod first;\n')
        self.assertIn('expected one independent mod declaration', '\n'.join(CHECK(self.root)))


if __name__ == '__main__':
    unittest.main()
