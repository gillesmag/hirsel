#!/usr/bin/env python3
"""The main sentinel's cycle over a scratch origin: what it records, and when it reverts.

A tree is red when `lib` or `other` holds the word BROKEN; the build is a stand-in
that reads them, and landing is a plain push to the scratch origin.
"""
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
from pathlib import Path
import subprocess
import tempfile
import unittest

loader = SourceFileLoader('main_sentinel', str(Path(__file__).resolve().parents[1] / 'main-sentinel'))
entry = module_from_spec(spec_from_loader(loader.name, loader))
loader.exec_module(entry)


class Tree(entry.Checkout):
    builds = 0

    def build(self, prepared, targets=None):
        self.builds += 1
        broken = [name for name in ('lib', 'other') if 'BROKEN' in (self.root / name).read_text()]
        return ('red', [f'Action failed: {broken[0]}'], ['//:' + broken[0]], prepared) if broken else ('green', [], [], prepared)


class Cycle(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.top = Path(scratch.name)
        self.origin, self.author, self.share = self.top / 'origin.git', self.top / 'author', self.top / 'share'
        self.share.mkdir()
        subprocess.run(['git', 'init', '-q', '--bare', '-b', 'main', self.origin], check=True)
        subprocess.run(['git', 'init', '-q', '-b', 'main', self.author], check=True)
        self.git('remote', 'add', 'origin', str(self.origin))
        for key, value in (('user.name', 'Fixture'), ('user.email', 'fixture@example.invalid')):
            self.git('config', key, value)
        self.commit('base', lib='one\ntwo\nthree\n', other='fine\n', notes='')
        subprocess.run(['git', 'clone', '-q', self.origin, self.top / 'checkout'], check=True)
        self.tree = Tree(self.top / 'checkout', self.top / 'tmp')
        for key, value in (('user.name', 'Fixture'), ('user.email', 'fixture@example.invalid')):
            self.tree.git('config', key, value)
        self.journal = []
        self.sentinel = entry.Sentinel(self.tree, self.share, land=self.land, journal=self.journal.append)

    def git(self, *arguments):
        return subprocess.run(['git', '-C', str(self.author), *arguments], check=True, capture_output=True,
                              text=True).stdout.strip()

    def commit(self, subject, **files):
        for name, text in files.items():
            (self.author / name).write_text(text)
        self.git('add', '.')
        self.git('commit', '-qm', subject)
        self.git('push', '-q', 'origin', 'HEAD:main')
        return self.git('rev-parse', 'HEAD')

    def land(self, root):
        return subprocess.run(['git', '-C', str(root), 'push', '-q', 'origin', 'HEAD:main'], capture_output=True, text=True)

    def tick(self):
        self.tree.git('fetch', '--quiet', 'origin', f'+refs/heads/main:{entry.MAIN}')
        self.sentinel.tick(self.tree.git('rev-parse', entry.MAIN))
        return json.loads((self.share / 'state.json').read_text())

    def settle(self):
        """Cycles until the head is green or its first red commit is known."""
        for _ in range(12):
            state = self.tick()
            if state['state'] == 'green' or state['first_red_sha']:
                return state
        self.fail(f'no verdict after 12 cycles: {state}')

    def main(self):
        self.git('fetch', '-q', 'origin', 'main')
        return self.git('rev-parse', 'FETCH_HEAD')

    def at_main(self, name):
        return self.git('show', f'{self.main()}:{name}')

    def alerts(self):
        path = self.share / 'alerts.log'
        return [json.loads(line)['kind'] for line in path.read_text().splitlines()] if path.exists() else []

    def test_a_break_after_an_observed_green_is_reverted_once_and_its_neighbours_stay(self):
        self.assertEqual(self.tick()['state'], 'green')
        for index in range(3):
            self.commit(f'before {index}', notes=f'before {index}\n')
        offender = self.commit('break', lib='one\nBROKEN\nthree\n')
        for index in range(2):
            last = self.commit(f'after {index}', notes=f'after {index}\n')
        state = self.settle()
        self.assertEqual((state['state'], state['first_red_sha'], state['sha']), ('red', offender, last))
        self.assertEqual(self.at_main('lib'), 'one\ntwo\nthree')
        self.assertEqual(self.at_main('notes'), 'after 1')
        self.assertIn(f'This reverts commit {offender}', self.git('log', '-1', '--format=%B', self.main()))
        self.assertEqual(self.git('rev-list', '--count', f'{last}..{self.main()}'), '1')
        reverted = self.main()
        self.assertEqual(self.tick()['state'], 'green')
        self.assertEqual((self.main(), self.alerts()), (reverted, []))

    def test_a_main_first_seen_red_names_its_first_red_commit_and_reverts_nothing(self):
        for index in range(5):
            self.commit(f'before {index}', notes=f'before {index}\n')
        offender = self.commit('break', lib='one\nBROKEN\nthree\n')
        for index in range(6):
            head = self.commit(f'after {index}', notes=f'after {index}\n')
        # A cycle judges the head and takes one search step, so a moving main is rebuilt soon.
        self.assertEqual((self.tick()['sha'], self.tree.builds), (head, 2))
        state = self.settle()
        self.assertEqual((state['state'], state['first_red_sha']), ('red', offender))
        self.assertIsNone(state['last_green_sha'])
        self.assertEqual(self.main(), head)
        # Still red on a later head: the same first red, and still no revert.
        later = self.commit('later', notes='later\n')
        self.assertEqual(self.tick()['first_red_sha'], offender)
        self.assertEqual(self.main(), later)

    def test_a_conflicting_revert_leaves_main_alone_and_the_tree_closed(self):
        self.tick()
        offender = self.commit('break', lib='one\nBROKEN\nthree\n')
        head = self.commit('edit the same line', lib='one\nBROKEN again\nthree\n')
        state = self.settle()
        self.assertEqual((state['state'], state['first_red_sha']), ('red', offender))
        self.assertEqual((self.main(), self.alerts()), (head, ['revert-conflict']))
        self.assertEqual(self.tree.git('status', '--porcelain'), '')
        # A later red head is not a second chance to revert.
        later = self.commit('later', notes='later\n')
        self.assertEqual(self.tick()['state'], 'red')
        self.assertEqual((self.main(), self.alerts()), (later, ['revert-conflict']))

    def test_an_offender_that_is_a_revert_is_not_reverted(self):
        fix = self.commit('repair', lib='one\ntwo\nthree\nfour\n')
        self.tick()
        self.git('revert', '--no-edit', fix)
        self.git('commit', '-q', '--amend', '--allow-empty', '-m', f'Revert "repair"\n\nThis reverts commit {fix}.')
        (self.author / 'lib').write_text('one\nBROKEN\nthree\n')
        self.git('commit', '-qa', '--amend', '--no-edit')
        self.git('push', '-q', 'origin', 'HEAD:main')
        head = self.git('rev-parse', 'HEAD')
        state = self.settle()
        self.assertEqual((state['state'], state['first_red_sha']), ('red', head))
        self.assertEqual((self.main(), self.alerts()), (head, ['revert-of-revert']))

    def test_a_revert_that_does_not_make_main_green_is_not_landed(self):
        self.tick()
        offender = self.commit('break', lib='one\nBROKEN\nthree\n')
        head = self.commit('break again', other='BROKEN\n')
        state = self.settle()
        self.assertEqual((state['state'], state['first_red_sha']), ('red', offender))
        self.assertEqual((self.main(), self.alerts()), (head, ['revert-still-red']))
        self.assertEqual(self.tree.git('rev-parse', 'HEAD'), head)


if __name__ == '__main__':
    unittest.main()
