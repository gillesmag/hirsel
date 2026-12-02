#!/usr/bin/env python3
"""The main sentinel's cycle over a scratch origin: what it records, when it reverts, and\nwhat it alerts.

A tree is red when `lib` or `other` holds the word BROKEN, and its canary inputs are
red when `canary` does; the build is a stand-in that reads them, and landing is a
plain push to the scratch origin. Canary builds start in a stand-in unit and finish
when a test says so, in a second clone.
"""
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
from pathlib import Path
import sys
import subprocess
import tempfile
from textwrap import dedent
import unittest
from unittest.mock import patch

loader = SourceFileLoader('main_sentinel', str(Path(__file__).resolve().parents[1] / 'main-sentinel'))
entry = module_from_spec(spec_from_loader(loader.name, loader))
loader.exec_module(entry)


class Tree(entry.Checkout):
    builds = 0

    def build(self, prepared, targets=None, distribute=None):
        self.builds += 1
        names = ('canary',) if targets == [entry.CANARY] else ('lib', 'other')
        broken = [name for name in names if 'BROKEN' in (self.root / name).read_text()]
        return ('red', [f'Action failed: {broken[0]}'], ['//:' + broken[0]], prepared) if broken else ('green', [], [], prepared)


class Unit:
    """A canary unit whose builds run when the test finishes them."""

    def __init__(self):
        self.runs, self.busy = [], False

    def running(self):
        return self.busy

    def start(self, sha, full, token):
        self.runs.append((sha, full, token))


class ScratchOrigin(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(dir='/tmp')
        self.addCleanup(scratch.cleanup)
        self.top = Path(scratch.name)
        self.origin, self.author, self.share = self.top / 'origin.git', self.top / 'author', self.top / 'share'
        self.share.mkdir()
        subprocess.run(['git', 'init', '-q', '--bare', '-b', 'main', self.origin], check=True)
        subprocess.run(['git', 'init', '-q', '-b', 'main', self.author], check=True)
        self.git('remote', 'add', 'origin', str(self.origin))
        for key, value in (('user.name', 'Fixture'), ('user.email', 'fixture@example.invalid')):
            self.git('config', key, value)
        self.base = self.commit('base', lib='one\ntwo\nthree\n', other='fine\n', canary='fine\n', notes='')
        for name in ('checkout', 'canary-checkout'):
            subprocess.run(['git', 'clone', '-q', self.origin, self.top / name], check=True)
        self.tree = Tree(self.top / 'checkout', self.top / 'tmp')
        self.canary_tree = Tree(self.top / 'canary-checkout', self.top / 'canary-tmp')
        for key, value in (('user.name', 'Fixture'), ('user.email', 'fixture@example.invalid')):
            self.tree.git('config', key, value)
        self.journal, self.unit = [], Unit()
        self.sentinel = entry.Sentinel(self.tree, self.share, land=self.land, journal=self.journal.append,
                                       canary=self.unit)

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

    def finish(self):
        """Run the canary build the sentinel started; the SHA it judged."""
        sha, full, token = self.unit.runs[-1]
        entry.judge_canary(self.canary_tree, self.share, sha, full, token)
        return sha

    def main(self):
        self.git('fetch', '-q', 'origin', 'main')
        return self.git('rev-parse', 'FETCH_HEAD')

    def at_main(self, name):
        return self.git('show', f'{self.main()}:{name}')

    def alerts(self):
        path = self.share / 'alerts.log'
        return [json.loads(line)['kind'] for line in path.read_text().splitlines()] if path.exists() else []


class Cycle(ScratchOrigin):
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

    def test_a_canary_red_leaves_state_green_and_moves_nothing_but_the_canary_fields(self):
        self.assertEqual(self.tick()['state'], 'green')
        self.assertEqual(self.finish(), self.base)
        self.assertEqual(self.tick()['canary_green_sha'], self.base)
        self.commit('before', notes='before\n')
        offender = self.commit('break the canary inputs', canary='BROKEN\n')
        last = self.commit('after', notes='after\n')
        # The toolchain verdict comes first: green, with the canary build of `last` started.
        state = self.tick()
        self.assertEqual((state['sha'], state['state'], self.unit.runs[-1][:2]), (last, 'green', (last, False)))
        toolchain = {key: state[key] for key in ('sha', 'state', 'last_green_sha', 'first_red_sha', 'errors')}
        self.finish()
        state = self.tick()
        for _ in range(6):
            self.assertEqual({key: state[key] for key in toolchain}, toolchain)
            self.assertEqual((state['canary_green_sha'], state['canary_red_sha']), (self.base, last))
            if state['canary_first_red_sha']:
                break
            self.finish()
            state = self.tick()
        self.assertEqual(state['canary_first_red_sha'], offender)
        self.assertEqual(state['canary_errors'], ['Action failed: canary'])
        # Nothing is reverted; the alert names the commit's owner.
        self.assertEqual(self.main(), last)
        alerts = [json.loads(line) for line in (self.share / 'alerts.log').read_text().splitlines()]
        self.assertEqual([(alert['kind'], alert['first_red_sha'], alert['author'], alert['subject'])
                          for alert in alerts],
                         [('canary-red', offender, 'Fixture <fixture@example.invalid>', 'break the canary inputs')])
        # The next head green on both stages clears the canary fields.
        repair = self.commit('repair the canary inputs', canary='fine\n')
        self.tick()
        self.finish()
        state = self.tick()
        self.assertEqual((state['state'], state['canary_green_sha'], state['canary_red_sha'],
                          state['canary_first_red_sha'], state['canary_errors']), ('green', repair, None, None, []))

    def test_newer_heads_get_their_toolchain_verdicts_while_a_canary_build_is_in_flight(self):
        self.tick()
        self.unit.busy = True
        for index in range(2):
            green = self.commit(f'next {index}', notes=f'next {index}\n')
            state = self.tick()
            self.assertEqual((state['sha'], state['state'], state['last_green_sha']), (green, 'green', green))
        # One canary build at a time: the base's is still the only one started.
        self.assertEqual([run[0] for run in self.unit.runs], [self.base])
        self.unit.busy = False
        self.finish()
        self.tick()
        self.assertEqual([run[0] for run in self.unit.runs], [self.base, green])

    def test_a_canary_red_behind_toolchain_reds_is_alerted_as_hidden(self):
        self.tick()
        self.finish()
        self.tick()
        self.commit('break the toolchain', lib='one\nBROKEN\nthree\n')
        self.commit('break the canary inputs', canary='BROKEN\n')
        repair = self.commit('repair the toolchain', lib='one\ntwo\nthree\n')
        self.assertEqual(self.tick()['state'], 'green')
        self.finish()
        state = self.tick()
        for _ in range(6):
            if state['canary_first_red_sha']:
                break
            self.finish()
            state = self.tick()
        # Both commits before the repair are red on the toolchain, so the canary break cannot be placed.
        self.assertEqual((state['state'], state['canary_first_red_sha']), ('green', repair))
        self.assertEqual((self.main(), self.alerts()), (repair, ['canary-hidden']))


class Aggregate(ScratchOrigin):
    """The builds a cycle derives from Buck2's census of rule kinds."""

    # Kinds as `buck2 uquery --output-attribute buck.type '//... - //third-party/...'` gave them at
    # 87179b97. The hirsel-core-driver E0599 of 88129cae was red in the feature variant and in the
    # Apple check that fmt.py --check builds; the old aggregate held only rust_* kinds under root//:.
    CENSUS = {
        'root//:hirsel-toolchain': 'hirsel_toolchain_bundle',
        'root//:hirsel-toolchain-dist': 'hirsel_toolchain_bundle',
        'root//:hirsel-toolchain-base': '_toolchain_base',
        'root//:hirsel-toolchain-dist-base': '_toolchain_base',
        'root//:std-release-aarch64-apple-darwin': '_std_release',
        'root//:toolchain-packages': 'hirsel_toolchain_packages',
        'root//:toolchain-package-certs': '_toolchain_package',
        'root//:apple-check': 'filegroup',
        'root//:apple-check-aarch64-apple-darwin': 'apple_metadata_check',
        'root//:core-driver-runtime-pic': '_pic_staticlib',
        'root//:hirsel-core-driver': 'rust_library',
        'root//:hirsel-core-driver-features-1c406dea5077': 'rust_library',
        'root//:hirsel-core-rt-standalone': 'rust_library',
        'root//:hirsel-core-driver-unittest-harness': 'rust_binary',
        'root//:hirsel-core-driver-unittest-shard-1': '_rust_test',
        'root//tools/toolchain-dist/link-probe:probe': 'rust_binary',
        'root//bench/perf-canary:board-awfy': 'genrule',
        'root//:hirsel-core-rt-archives-darwin-import-law': '_darwin_import_law',
    }

    def test_every_first_party_rust_variant_and_every_shipped_or_gating_target_is_in_it(self):
        self.tree = entry.Checkout(self.tree.root, self.tree.scratch)
        with patch.object(entry, 'REPOSITORY', self.tree.root):
            secondary = entry.canary_checkout(self.share, self.canary_tree.scratch)
        unit = entry.CanaryUnit(self.share)
        self.sentinel = entry.Sentinel(self.tree, self.share, land=self.land, journal=self.journal.append, canary=unit)
        infra = self.share / 'dist-infra'
        builds = self.share / 'builds'
        dist = {'//:hirsel-toolchain-base', '//:hirsel-toolchain-dist', '//:hirsel-toolchain-dist-base'}
        for checkout in (self.tree, secondary):
            buck2 = checkout.root / '.buck2/bin/buck2'
            buck2.parent.mkdir(parents=True)
            census = {name: {'buck.type': kind} for name, kind in self.CENSUS.items()}
            buck2.write_text(f'#!{sys.executable}\n' + dedent(f"""\
                import json
                from pathlib import Path
                import sys

                if sys.argv[1] == 'uquery':
                    print({json.dumps(census)!r})
                    sys.exit(0)
                assert sys.argv[1] == 'build'
                targets = Path(sys.argv[-1][1:]).read_text().splitlines()
                with Path({str(builds)!r}).open('a') as log:
                    log.write(json.dumps([Path.cwd().name, targets]) + '\\n')
                if '//:hirsel-toolchain-dist' in targets:
                    infra = Path({str(infra)!r}).exists()
                    if infra or Path('broken-dist').exists():
                        report = Path(sys.argv[sys.argv.index('--build-report') + 1])
                        report.write_text(json.dumps({{'error_category': 'USER', 'results': {{
                            'root//:hirsel-toolchain-dist': {{'success': 'FAIL'}}}}}}))
                        print('Action failed: dist')
                        if infra:
                            print('Remote Execution Error')
                        sys.exit(3)
                """))
            buck2.chmod(0o755)
        with patch.object(entry, 'CANARY_SCRATCH', secondary.scratch), \
                patch.object(entry.Checkout, 'stale', return_value=False), \
                patch.object(entry.Checkout, 'prepare', return_value=None), \
                patch.object(unit, 'start', return_value=None):
            self.assertEqual(self.tick()['state'], 'green')
            self.assert_census_builds(builds, dist, secondary)

            next_head = self.commit('edit', notes='edit\n')
            infra.touch()
            state = self.tick()
            self.assertEqual((state['sha'], state['state'], state['last_green_sha'], state['first_red_sha']),
                             (next_head, 'unknown', self.base, None))
            self.assertEqual(state['errors'], ['Action failed: dist', 'Remote Execution Error'])
            infra.unlink()
            state = self.tick()
            self.assertEqual((state['state'], state['last_green_sha']), ('green', next_head), state)

            self.commit('before break', notes='before\n')
            offender = self.commit('break dist', **{'broken-dist': ''})
            head = self.commit('after break', notes='after\n')
            state = self.settle()
            self.assertEqual((state['sha'], state['state'], state['first_red_sha'], state['errors']),
                             (head, 'red', offender, ['Action failed: dist']))
            self.assertIn(f'This reverts commit {offender}', self.git('log', '-1', '--format=%B', self.main()))

    def assert_census_builds(self, builds, dist, secondary):
        calls = [json.loads(line) for line in builds.read_text().splitlines()]
        targets = {target for _, group in calls for target in group}
        self.assertEqual(targets, {
            '//:apple-check-aarch64-apple-darwin',
            '//:core-driver-runtime-pic',
            '//:hirsel-core-driver-features-1c406dea5077[check]',
            '//:hirsel-core-driver-unittest-harness[check]',
            '//:hirsel-core-driver[check]',
            '//:hirsel-core-rt-standalone[check]',
            '//:hirsel-toolchain',
            '//:hirsel-toolchain-base',
            '//:hirsel-toolchain-dist',
            '//:hirsel-toolchain-dist-base',
            '//:toolchain-package-certs',
            '//:toolchain-packages',
            '//tools/toolchain-dist/link-probe:probe[check]',
        })
        self.assertEqual(calls[0], [self.tree.root.name, ['//:hirsel-toolchain']])
        self.assertEqual({target for root, group in calls if root == secondary.root.name for target in group}, dist)
        self.assertTrue(dist.isdisjoint(target for root, group in calls if root == self.tree.root.name for target in group))


if __name__ == '__main__':
    unittest.main()
