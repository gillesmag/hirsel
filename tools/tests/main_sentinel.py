#!/usr/bin/env python3
"""Exercise the periodic sentinel against a scratch origin and a Buck2 fixture."""

from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
from pathlib import Path
import subprocess
import sys
import tempfile
from textwrap import dedent
from types import SimpleNamespace
import unittest
from unittest.mock import patch

loader = SourceFileLoader('main_sentinel', str(Path(__file__).resolve().parents[1] / 'main-sentinel'))
entry = module_from_spec(spec_from_loader(loader.name, loader))
loader.exec_module(entry)


class Cycle(unittest.TestCase):
    CENSUS = {
        'root//:hirsel-toolchain': 'hirsel_toolchain_bundle',
        'root//:hirsel-toolchain-dist': 'hirsel_toolchain_bundle',
        'root//:hirsel-toolchain-base': '_toolchain_base',
        'root//:hirsel-toolchain-dist-base': '_toolchain_base',
        'root//:toolchain-packages': 'hirsel_toolchain_packages',
        'root//:toolchain-package-store': '_toolchain_package',
        'root//:apple-check-aarch64-apple-darwin': 'apple_metadata_check',
        'root//:core-driver-runtime-pic': '_pic_staticlib',
        'root//:hirsel-core-driver': 'rust_library',
        'root//:hirsel-core-driver-features-1c406dea5077': 'rust_library',
        'root//:hirsel-core-driver-example-fixture': 'rust_binary',
        'root//tools/toolchain-dist/link-probe:probe': 'rust_binary',
        'root//:hirsel-core-driver-unittest-shard-1': '_rust_test',
        'root//bench/perf-canary:board-awfy': 'genrule',
        'root//third-party:fixture': 'rust_library',
    }
    TARGETS = {
        '//:apple-check-aarch64-apple-darwin',
        '//:core-driver-runtime-pic',
        '//:hirsel-core-driver[check]',
        '//:hirsel-core-driver-features-1c406dea5077[check]',
        '//:hirsel-core-driver-example-fixture[check]',
        '//:hirsel-toolchain-base',
        '//:hirsel-toolchain-dist',
        '//:hirsel-toolchain-dist-base',
        '//:toolchain-package-store',
        '//:toolchain-packages',
        '//tools/toolchain-dist/link-probe:probe[check]',
    }

    def setUp(self):
        scratch = tempfile.TemporaryDirectory(dir='/tmp')
        self.addCleanup(scratch.cleanup)
        self.top = Path(scratch.name)
        self.share, self.origin, self.author = (self.top / name for name in ('share', 'origin.git', 'author'))
        self.share.mkdir()
        self.author.mkdir()
        self.builds = self.top / 'builds'
        self.git('init', '-q', '--bare', '-b', 'main', self.origin)
        self.git('init', '-q', '-b', 'main')
        self.git('config', 'user.name', 'Fixture')
        self.git('config', 'user.email', 'fixture@example.invalid')
        self.git('remote', 'add', 'origin', self.origin)
        self.base = self.commit('base', notes='base')
        for name in ('checkout', 'aggregate-checkout', 'canary-checkout'):
            self.git('worktree', 'add', '-q', '--detach', self.share / name, self.base)
            self.fake_buck(self.share / name)
        self.jobs = []
        self.enterContext(patch.object(entry, 'SHARE', self.share))
        self.enterContext(patch.object(entry, 'SCRATCH', self.top / 'scratch'))
        self.enterContext(patch.object(entry, 'start_worker', side_effect=lambda *job: self.jobs.append(job)))
        self.enterContext(patch.object(entry.Checkout, 'stale', return_value=False))
        self.enterContext(patch.object(entry.Checkout, 'prepare', return_value=None))

    def git(self, *args):
        return subprocess.run(['git', *args], cwd=self.author, check=True, capture_output=True,
                              text=True).stdout.strip()

    def commit(self, subject, **files):
        for name, contents in files.items():
            (self.author / name).write_text(contents)
        self.git('add', '.')
        self.git('commit', '-qm', subject)
        self.git('push', '-q', 'origin', 'HEAD:main')
        return self.git('rev-parse', 'HEAD')

    def fake_buck(self, checkout):
        buck = checkout / '.buck2/bin/buck2'
        buck.parent.mkdir(parents=True)
        buck.write_text(f'#!{sys.executable}\n' + dedent(f"""\
            import json
            from pathlib import Path
            import subprocess
            import sys

            if sys.argv[1] == 'uquery':
                assert sys.argv[-1] == '//... - //third-party/...'
                census = {self.CENSUS!r}
                print(json.dumps({{name: {{'buck.type': kind}} for name, kind in census.items()
                                  if not name.startswith('root//third-party:')}}))
                sys.exit(0)
            assert sys.argv[1] == 'build'
            targets = Path(sys.argv[-1][1:]).read_text().splitlines()
            head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip()
            with Path({str(self.builds)!r}).open('a') as log:
                log.write(json.dumps([Path.cwd().name, head, targets]) + '\\n')
            for target, marker in {[(entry.TARGET, 'broken-toolchain'), (entry.CANARY, 'broken-canary'),
                                    ('//:hirsel-toolchain-dist', 'broken-dist')]!r}:
                if target not in targets or not Path(marker).exists():
                    continue
                report = Path(sys.argv[sys.argv.index('--build-report') + 1])
                report.write_text(json.dumps({{'error_category': 'USER',
                                              'results': {{'root' + target: {{'success': 'FAIL'}}}}}}))
                print(f'Action failed: {{target}}')
                if Path(marker).read_text() == 'infra':
                    print('Remote Execution Error')
                sys.exit(3)
            """))
        buck.chmod(0o755)

    def state(self):
        return json.loads((self.share / 'state.json').read_text())

    def tick(self):
        self.assertEqual(entry.tick(None), 0)
        return self.state()

    def finish(self, track, sha):
        self.jobs.remove((track, sha))
        self.assertEqual(entry.worker(SimpleNamespace(track=track, sha=sha)), 0)
        return self.state()

    def calls(self):
        return [json.loads(line) for line in self.builds.read_text().splitlines()]

    def alerts(self):
        path = self.share / 'alerts.log'
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def test_primary_builds_only_sampled_heads_and_leaves_main_at_the_red_head(self):
        self.assertEqual(self.tick()['state'], 'green')
        self.commit('break the toolchain', **{'broken-toolchain': ''})
        self.commit('more work', notes='more')
        head = self.commit('keep working', notes='next')
        state = self.tick()
        self.assertEqual((state['sha'], state['state'], state['last_green_sha']), (head, 'red', self.base))
        self.assertEqual(self.calls(), [['checkout', sha, [entry.TARGET]] for sha in (self.base, head)])
        self.assertEqual(self.git('ls-remote', 'origin', 'refs/heads/main'), f'{head}\trefs/heads/main')
        alert, = self.alerts()
        self.assertEqual((alert['kind'], alert['sha'], alert['targets'], alert['errors']),
                         ('toolchain-red', head, [entry.TARGET], [f'Action failed: {entry.TARGET}']))
        self.assertTrue(all('first_red' not in key for key in state))

    def test_aggregate_census_red_is_reported_asynchronously_without_changing_primary(self):
        self.tick()
        self.finish('aggregate', self.base)
        head = self.commit('break the distribution', **{'broken-dist': ''})
        state = self.tick()
        self.assertEqual((state['state'], state['last_green_sha'], state['aggregate_red_sha']),
                         ('green', head, None))
        self.assertEqual(self.calls()[-1], ['checkout', head, [entry.TARGET]])
        self.assertIn(('aggregate', head), self.jobs)
        state = self.finish('aggregate', head)
        self.assertEqual((state['sha'], state['state'], state['last_green_sha'], state['errors']),
                         (head, 'green', head, []))
        self.assertEqual((state['aggregate_green_sha'], state['aggregate_red_sha'], state['aggregate_errors']),
                         (self.base, head, ['Action failed: //:hirsel-toolchain-dist']))
        root, built, targets = self.calls()[-1]
        self.assertEqual((root, built, set(targets)), ('aggregate-checkout', head, self.TARGETS))
        self.assertEqual([(alert['kind'], alert['sha'], alert['targets']) for alert in self.alerts()],
                         [('aggregate-red', head, ['//:hirsel-toolchain-dist'])])
        self.assertEqual(self.git('ls-remote', 'origin', 'refs/heads/main'), f'{head}\trefs/heads/main')

        (self.author / 'broken-dist').unlink()
        repair = self.commit('fix distribution')
        self.tick()
        state = self.finish('aggregate', repair)
        self.assertEqual((state['aggregate_green_sha'], state['aggregate_red_sha'], state['aggregate_errors']),
                         (repair, None, []))

    def test_workers_publish_their_sample_while_newer_heads_keep_getting_primary_verdicts(self):
        self.tick()
        head = self.commit('break canary', **{'broken-canary': ''})
        self.tick()
        newer = self.commit('advance main', notes='latest')
        state = self.tick()
        self.assertEqual((state['sha'], state['state'], state['last_green_sha']), (newer, 'green', newer))
        self.assertEqual([sha for _, sha, _ in self.calls()], [self.base, head, newer])

        self.finish('canary', self.base)
        state = self.finish('canary', head)
        self.assertEqual((state['sha'], state['state'], state['canary_green_sha'], state['canary_red_sha']),
                         (newer, 'green', self.base, head))
        self.assertEqual(self.calls()[-1], ['canary-checkout', head, [entry.CANARY]])
        self.assertEqual([(alert['kind'], alert['sha']) for alert in self.alerts()], [('canary-red', head)])

    def test_pool_failures_are_unknown_and_do_not_emit_compile_alerts(self):
        self.tick()
        head = self.commit('pool unavailable', **{'broken-toolchain': 'infra', 'broken-dist': 'infra'})
        state = self.tick()
        self.assertEqual((state['sha'], state['state'], state['last_green_sha']), (head, 'unknown', self.base))
        self.assertIn('Remote Execution Error', state['errors'])
        self.assertNotIn(('canary', head), self.jobs)
        state = self.finish('aggregate', head)
        self.assertIsNone(state['aggregate_red_sha'])
        self.assertEqual(self.alerts(), [])

    def test_install_writes_the_periodic_timer_and_control_group_service(self):
        units = self.top / 'units'
        with patch.object(entry, 'UNITS', units), patch.object(entry, 'systemctl') as systemctl:
            self.assertEqual(entry.install(None), 0)
        service, timer = [(units / name).read_text() for name in entry.NAMES]
        self.assertIn('\nKillMode=control-group\n', service)
        self.assertIn('\nOnUnitInactiveSec=30min\n', timer)
        self.assertIn('\nAccuracySec=1min\n', timer)
        systemctl.assert_called_with('enable', '--now', entry.NAMES[1])
        self.assertEqual(self.git('-C', self.share / 'checkout', 'rev-parse', 'HEAD'), self.base)


if __name__ == '__main__':
    unittest.main()
