#!/usr/bin/env python3
"""Exercise the periodic sentinel against a scratch origin and a Buck2 fixture."""

from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from textwrap import dedent
from types import SimpleNamespace
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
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
    TEST_TARGETS = [f'root//:qual-test-{i:02d}' for i in range(16)]

    def setUp(self):
        scratch = tempfile.TemporaryDirectory(dir='/tmp')
        self.addCleanup(scratch.cleanup)
        self.top = Path(scratch.name)
        self.share, self.origin, self.author = (self.top / name for name in ('share', 'origin.git', 'author'))
        self.share.mkdir()
        self.author.mkdir()
        self.builds = self.top / 'builds'
        self.kills = self.top / 'kills'
        self.git('init', '-q', '--bare', '-b', 'main', self.origin)
        self.git('init', '-q', '-b', 'main')
        self.git('config', 'user.name', 'Fixture')
        self.git('config', 'user.email', 'fixture@example.invalid')
        self.git('remote', 'add', 'origin', self.origin)
        (self.author / 'tools/toolchain-dist').mkdir(parents=True)
        (self.author / 'tools/buck2').mkdir(parents=True)
        shutil.copyfile(ROOT / 'tools/toolchain-dist/full-tests', self.author / 'tools/toolchain-dist/full-tests')
        (self.author / 'tools/toolchain-dist/full-tests').chmod(0o755)
        shutil.copyfile(ROOT / 'tools/buck2/event_logs.py', self.author / 'tools/buck2/event_logs.py')
        shutil.copyfile(ROOT / 'tools/buck2/test_qualification.py', self.author / 'tools/buck2/test_qualification.py')
        self.base = self.commit('base', notes='base')
        for name in ('checkout', 'aggregate-checkout', 'canary-checkout', 'fleet-handoff-checkout', 'tests-checkout'):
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
            target = self.author / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(contents)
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

            if sys.argv[1] == 'kill':
                with Path({str(self.kills)!r}).open('a') as log:
                    log.write(Path.cwd().name + '\\n')
                sys.exit(0)
            if sys.argv[1] == 'log' and sys.argv[2] == 'show':
                sys.stdout.write(Path(sys.argv[3]).read_text())
                sys.exit(0)
            if sys.argv[1] == 'uquery':
                if sys.argv[-1] == '//... - //third-party/...':
                    census = {self.CENSUS!r}
                    print(json.dumps({{name: {{'buck.type': kind}} for name, kind in census.items()
                                      if not name.startswith('root//third-party:')}}))
                    sys.exit(0)
                test_targets = (json.loads(Path('test-universe.json').read_text())
                                if Path('test-universe.json').exists() else {self.TEST_TARGETS!r})
                if 'sentinel-only' not in sys.argv[-1]:
                    test_targets = [*test_targets, 'root' + {entry.FLEET_HANDOFF!r}]
                for target in test_targets:
                    print(target)
                sys.exit(0)
            platform = 'root//tools/buck2:checked#1234'
            if sys.argv[1] == 'cquery':
                for target in sys.argv[-1].removeprefix('set(').removesuffix(')').split():
                    print(f'{{target}} ({{platform}})')
                sys.exit(0)
            if sys.argv[1] == 'test':
                targets = [arg for arg in sys.argv[2:] if arg.startswith(('root//', '//'))]
                head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip()
                with Path({str(self.builds)!r}).open('a') as log:
                    log.write(json.dumps([Path.cwd().name, head, targets]) + '\\n')
                outcomes = (json.loads(Path('test-outcomes.json').read_text())
                            if Path('test-outcomes.json').exists() else {{}})
                report_path = Path(sys.argv[sys.argv.index('--build-report') + 1])
                event_path = Path(sys.argv[sys.argv.index('--event-log') + 1])
                def event(kind, **row):
                    return dict(Event=dict(timestamp=[1796247514, 0], data={{kind: dict(data=row)}}))

                results, exit_code = {{}}, 0
                events = [
                    event('SpanStart', Command={{}}),
                    event('Instant', VersionControlRevision=dict(git_revision=head, has_local_changes=False),
                          TargetPatterns=dict(target_patterns=[dict(value=target) for target in targets]),
                          BuildPhaseEnd=dict(status=1)),
                ]
                any_infra = False
                for target in targets:
                    mode = outcomes.get(target, 'pass')
                    if target == 'root' + {entry.FLEET_HANDOFF!r}:
                        assert '--no-remote-cache' not in sys.argv
                    if mode == 'infra':
                        results[target] = {{'success': 'FAIL'}}
                        any_infra = True
                        exit_code = 3
                        print('Remote Execution Error')
                    elif mode == 'fail':
                        results[target] = dict(success='SUCCESS', configured={{platform: dict(success='SUCCESS')}})
                        exit_code = exit_code or 32
                        events.append({{
                            'Event': {{
                                'timestamp': [1796247514, 0],
                                'data': {{'Instant': {{'data': {{'TestResult': {{
                                    'name': target, 'status': 2, 'duration_us': 1000, 'details': '',
                                }}}}}}}},
                            }}
                        }})
                    else:
                        results[target] = dict(success='SUCCESS', configured={{platform: dict(success='SUCCESS')}})
                        name = target.split(':')[1]
                        command = (dict(RemoteCommand=dict(cache_hit=True)) if mode == 'cached'
                                   else dict(LocalCommand={{}}))
                        run = dict(suite=dict(suite_name=name, target_label=dict(
                                       label=dict(name=name), configuration=dict(full_name=platform))),
                                   command_report=dict(status=dict(Success={{}}), details=dict(
                                       command_kind=dict(command=command), signed_exit_code=0)))
                        events.append(event('SpanEnd', TestRun=run))
                        events.append({{
                            'Event': {{
                                'timestamp': [1796247514, 0],
                                'data': {{'Instant': {{'data': {{'TestResult': {{
                                    'name': target, 'status': 1, 'duration_us': 1000, 'details': '',
                                }}}}}}}},
                            }}
                        }})
                events.append(event('SpanEnd', Command={{}}))
                report_path.write_text(json.dumps({{
                    'success': not any_infra,
                    'error_category': 'INFRA' if any_infra else None,
                    'results': results,
                }}))
                event_path.write_text(''.join(json.dumps(ev) + '\\n' for ev in events))
                sys.exit(exit_code)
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

    def test_fleet_handoff_requires_a_fresh_exact_verdict_for_each_sampled_head(self):
        track, target = 'fleet-handoff', 'root' + entry.FLEET_HANDOFF
        self.tick()
        state = self.finish(track, self.base)
        self.assertEqual(state[f'{track}_green_sha'], self.base)
        self.assertEqual(self.calls()[-1], [f'{track}-checkout', self.base, [target]])
        self.tick()
        self.assertNotIn((track, self.base), self.jobs)

        for outcome in ('cached', 'fail'):
            sha = self.commit(outcome, **{'test-outcomes.json': json.dumps({target: outcome})})
            self.tick()
            state = self.finish(track, sha)
            self.assertEqual(state['last_green_sha'], sha)
            self.assertEqual(state[f'{track}_green_sha'], self.base)
            self.assertEqual(state[f'{track}_red_sha'], sha if outcome == 'fail' else None)
            self.assertEqual(self.calls()[-1], [f'{track}-checkout', sha, [target]])
        alert, = self.alerts()
        self.assertEqual((alert['kind'], alert['sha'], alert['targets']), (f'{track}-red', sha, [entry.FLEET_HANDOFF]))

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

    def test_tests_worker_rotates_eight_shards_and_covers_entire_target_set(self):
        seen_targets = []
        for expected_shard in range(1, 9):
            self.tick()
            self.assertIn(('tests', self.base), self.jobs)
            state = self.finish('tests', self.base)
            expected_next = (expected_shard % 8) + 1
            self.assertEqual(state['full_test_next_shard'], expected_next)
            shard_info = state['full_test_shards'][f'{expected_shard}/8']
            self.assertEqual((shard_info['sha'], shard_info['verdict'], shard_info['pass'], shard_info['fail']),
                             (self.base, 'green', 2, 0))
            root, sha, targets = self.calls()[-1]
            self.assertEqual((root, sha), ('tests-checkout', self.base))
            seen_targets.extend(targets)

        # Exact disjoint union of all 16 targets across 1/8..8/8.
        self.assertEqual(len(seen_targets), len(set(seen_targets)))
        self.assertEqual(sorted(seen_targets), sorted(self.TEST_TARGETS))
        self.assertEqual(len(state['full_test_targets']), 16)
        self.assertEqual(state['full_test_reds'], {})
        self.assertTrue(all(entry_val['verdict'] == 'pass' and 'first_red_sha' not in entry_val
                            for entry_val in state['full_test_targets'].values()))

        # All 8 shards are already green at self.base: a 9th tick skips redundant test work.
        self.jobs.clear()
        self.tick()
        self.assertNotIn(('tests', self.base), self.jobs)

        # Once a new commit lands, rotation resumes at shard 1/8.
        newer = self.commit('next commit', notes='v2')
        self.tick()
        self.assertIn(('tests', newer), self.jobs)
        state = self.finish('tests', newer)
        self.assertEqual(state['full_test_next_shard'], 2)
        self.assertEqual(state['full_test_shards']['1/8']['sha'], newer)

    def test_per_target_first_red_sha_persists_across_reds_and_clears_on_recovery(self):
        # Shard 1/8 owns qual-test-00 and qual-test-08.
        self.tick()
        state = self.finish('tests', self.base)
        self.assertEqual(state['full_test_targets']['//:qual-test-00']['verdict'], 'pass')
        self.assertEqual(state['full_test_reds'], {})

        # Pin rotation back to shard 1 to exercise green -> red -> red -> infra -> green transitions.
        def force_shard_1():
            current = self.state()
            current['full_test_next_shard'] = 1
            (self.share / 'state.json').write_text(json.dumps(current))

        # Transition green -> red at red1.
        force_shard_1()
        red1 = self.commit('break qual-test-00', **{'test-outcomes.json': json.dumps({'root//:qual-test-00': 'fail'})})
        self.tick()
        state = self.finish('tests', red1)
        # Primary build green is untouched (non-blocking).
        self.assertEqual((state['state'], state['last_green_sha']), ('green', red1))
        self.assertEqual(state['full_test_shards']['1/8']['verdict'], 'red')
        self.assertEqual(state['full_test_targets']['//:qual-test-00']['verdict'], 'fail')
        self.assertEqual(state['full_test_targets']['//:qual-test-00']['first_red_sha'], red1)
        self.assertEqual(state['full_test_targets']['//:qual-test-08']['verdict'], 'pass')
        self.assertEqual(state['full_test_reds']['//:qual-test-00']['first_red_sha'], red1)
        self.assertEqual(state['full_test_reds']['//:qual-test-00']['sha'], red1)
        self.assertEqual([(a['kind'], a['shard'], a['targets'], a['first_red_sha']) for a in self.alerts()],
                         [('tests-red', '1/8', ['//:qual-test-00'], red1)])

        # Remains red at red2: first_red_sha stays red1 and no duplicate alert is emitted.
        force_shard_1()
        red2 = self.commit('still broken', notes='still broken')
        self.tick()
        state = self.finish('tests', red2)
        self.assertEqual(state['full_test_targets']['//:qual-test-00']['sha'], red2)
        self.assertEqual(state['full_test_targets']['//:qual-test-00']['first_red_sha'], red1)
        self.assertEqual(state['full_test_reds']['//:qual-test-00']['first_red_sha'], red1)
        self.assertEqual(len(self.alerts()), 1)

        # Infra blip on qual-test-00 at infra_sha must not clear first_red_sha.
        force_shard_1()
        infra_sha = self.commit('re blip', **{'test-outcomes.json': json.dumps({'root//:qual-test-00': 'infra'})})
        self.tick()
        state = self.finish('tests', infra_sha)
        self.assertEqual(state['full_test_targets']['//:qual-test-00']['verdict'], 'fail')
        self.assertEqual(state['full_test_targets']['//:qual-test-00']['first_red_sha'], red1)
        self.assertIn('//:qual-test-00', state['full_test_reds'])

        # Recovery at fix_sha clears first_red_sha and removes target from full_test_reds.
        force_shard_1()
        fix_sha = self.commit('fix qual-test-00', **{'test-outcomes.json': json.dumps({})})
        self.tick()
        state = self.finish('tests', fix_sha)
        self.assertEqual(state['full_test_targets']['//:qual-test-00']['verdict'], 'pass')
        self.assertEqual(state['full_test_targets']['//:qual-test-00']['sha'], fix_sha)
        self.assertNotIn('first_red_sha', state['full_test_targets']['//:qual-test-00'])
        self.assertEqual(state['full_test_reds'], {})
        self.assertEqual(state['full_test_shards']['1/8']['verdict'], 'green')

    def test_total_infra_unknown_holds_shard_and_cleans_scratch_and_buck_daemon(self):
        infra = self.commit('pool outage', **{
            'test-outcomes.json': json.dumps({'root//:qual-test-00': 'infra', 'root//:qual-test-08': 'infra'}),
        })
        self.tick()
        state = self.finish('tests', infra)
        self.assertEqual(state['full_test_shards']['1/8']['verdict'], 'incomplete')
        self.assertEqual(state['full_test_next_shard'], 1)
        self.assertEqual(state['full_test_reds'], {})
        self.assertFalse((self.top / 'scratch-tests').exists())
        self.assertIn('tests-checkout', self.kills.read_text().splitlines())

    def test_partial_shard_identifies_missing_targets_at_the_attempted_sha(self):
        self.tick()
        self.finish('tests', self.base)
        current = self.state()
        current['full_test_next_shard'] = 1
        (self.share / 'state.json').write_text(json.dumps(current))
        for observed, definite in [('pass', {}), ('fail', {'root//:qual-test-00': 'fail'})]:
            with self.subTest(observed=observed):
                sha = self.commit(observed, **{
                    'test-outcomes.json': json.dumps(definite | {'root//:qual-test-08': 'infra'}),
                })
                self.tick()
                state = self.finish('tests', sha)
                attempt = state['full_test_shards']['1/8']
                self.assertEqual((attempt['sha'], attempt['verdict']), (sha, 'incomplete'))
                self.assertEqual(attempt['selected'], {
                    '//:qual-test-00': observed, '//:qual-test-08': 'unknown',
                })
                self.assertEqual(state['full_test_targets']['//:qual-test-08']['sha'], self.base)
                self.assertEqual(state['full_test_next_shard'], 1)
                self.assertTrue(entry.should_run_tests(state, sha))
                if observed == 'fail':
                    self.assertEqual(state['full_test_reds']['//:qual-test-00']['sha'], sha)
        self.assertEqual([alert['sha'] for alert in self.alerts()], [sha])

    def test_backwards_compatible_upgrade_from_legacy_state_json_and_target_pruning(self):
        legacy = {
            'aggregate_errors': [],
            'aggregate_green_sha': self.base,
            'aggregate_red_sha': None,
            'canary_errors': [],
            'canary_green_sha': self.base,
            'canary_red_sha': None,
            'checked_at': '2026-12-02T20:00:00Z',
            'errors': [],
            'last_green_sha': self.base,
            'sha': self.base,
            'state': 'green',
        }
        (self.share / 'state.json').write_text(json.dumps(legacy))
        self.tick()
        state = self.finish('tests', self.base)
        self.assertEqual(state['state'], 'green')
        for key in ('sha', 'last_green_sha', 'aggregate_green_sha', 'canary_green_sha'):
            self.assertEqual(state[key], self.base)
        self.assertEqual(state['full_test_next_shard'], 2)

        # A subsequent build publish must preserve full_test_* fields.
        newer = self.commit('touch something', **{'test-outcomes.json': json.dumps({'root//:qual-test-01': 'fail'})})
        state = self.tick()
        self.assertEqual(state['full_test_next_shard'], 2)
        self.assertIn('1/8', state['full_test_shards'])

        # Run shard 2/8 so qual-test-01 becomes red, then remove qual-test-01 from universe and verify pruning.
        state = self.finish('tests', newer)
        self.assertIn('//:qual-test-01', state['full_test_reds'])
        pruned_universe = [t for t in self.TEST_TARGETS if t != 'root//:qual-test-01']
        pruned_sha = self.commit('delete qual-test-01', **{'test-universe.json': json.dumps(pruned_universe)})
        self.tick()
        state = self.finish('tests', pruned_sha)
        self.assertNotIn('//:qual-test-01', state['full_test_targets'])
        self.assertNotIn('//:qual-test-01', state['full_test_reds'])


if __name__ == '__main__':
    unittest.main()
