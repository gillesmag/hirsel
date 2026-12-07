#!/usr/bin/env python3
"""Exercise the periodic sentinel against a scratch origin and a Buck2 fixture."""

from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import fcntl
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
RUNNER = entry.Runner
# The test runner's transport: runs the script it is given here, as ssh runs it there, unless
# transport.json makes the chunk named in it misbehave the way a remote chunk can.
TRANSPORT = dedent("""\
    import json, os, subprocess, sys, time
    from pathlib import Path
    script = ' '.join(sys.argv[1:])
    mode = json.loads((Path(__file__).parent / 'transport.json').read_text() or '{}')
    if mode.get('chunk') == 'any' or mode.get('chunk') and f"--shard {mode['chunk']} " in script:
        if mode['mode'] == 'unreachable':
            sys.exit(print('ssh: connect to host runner-fixture port 22: Connection refused', file=sys.stderr) or 255)
        if mode['mode'] == 'hang':
            time.sleep(60)
        if mode['mode'] == 'silent':
            sys.exit(0)
        if mode['mode'] == 'stale':
            done = subprocess.run(['sh', '-c', script], capture_output=True, text=True)
            sys.stdout.write(json.dumps({**json.loads(done.stdout), 'sha': mode['sha']}))
            sys.exit(done.returncode)
    os.execvp('sh', ['sh', '-c', script])
    """)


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
    KNOWN_REDS = dedent("""\
        [areas]
        "//:qual-" = "Verification"

        [reds."//:qual-test-03"]
        ticket = "FIG-1"
        owner = "Verification"
        first_red = "0000000000000000000000000000000000000000"
        """)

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
        shutil.copyfile(ROOT / 'tools/buck2/sentinel_depot.py', self.author / 'tools/buck2/sentinel_depot.py')
        shutil.copyfile(ROOT / 'tools/buck2/test_qualification.py', self.author / 'tools/buck2/test_qualification.py')
        shutil.copyfile(ROOT / 'tools/buck2/test_supervisor.py', self.author / 'tools/buck2/test_supervisor.py')
        self.base = self.commit('base', notes='base', **{entry.KNOWN_REDS: self.KNOWN_REDS})
        for name in ('checkout', 'aggregate-checkout', 'tests-checkout'):
            self.git('worktree', 'add', '-q', '--detach', self.share / name, self.base)
            self.fake_buck(self.share / name)
        # The runner's checkout is its own clone of origin; its Buck is the fixture's.
        self.runner = self.top / 'runner'
        self.git('clone', '-q', self.origin, self.runner / 'checkout')
        self.fake_buck(self.runner / 'checkout')
        transport = self.top / 'ssh'
        transport.write_text(f'#!{sys.executable}\n' + TRANSPORT)
        transport.chmod(0o755)
        (self.top / 'transport.json').write_text('{}')
        self.enterContext(patch.object(entry, 'Runner', lambda: RUNNER(
            transport=[str(transport)], host='runner-fixture', root=str(self.runner),
            scratch=str(self.top / 'runner-scratch'), isolate=False)))
        self.enterContext(patch.object(entry, 'RUNNER_PREPARE', ()))
        self.jobs = []
        self.enterContext(patch.object(entry, 'SHARE', self.share))
        self.enterContext(patch.object(entry, 'SCRATCH', self.top / 'scratch'))
        self.enterContext(patch.object(entry, 'start_worker', side_effect=lambda *job: self.jobs.append(job)))
        self.enterContext(patch.object(entry, 'TEST_CHUNKS', 4))
        self.posted = []
        self.enterContext(patch.object(entry, 'post_status', side_effect=lambda sha, state, _: (
            self.posted.append((sha, state)) or {'state': state})))
        self.enterContext(patch.object(entry.Checkout, 'stale', return_value=False))
        self.enterContext(patch.object(entry.Checkout, 'prepare', return_value=None))
        # The fixture checkouts have no Clippy twins; tier M's gate:clippy law covers the gate.
        self.enterContext(patch.object(entry.Checkout, 'clippy', return_value=('green', [], [])))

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

    def commit_on(self, branch, base, subject, **files):
        self.git('checkout', '-q', '-B', branch, base)
        try:
            for name, contents in files.items():
                target = self.author / name
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(contents)
            self.git('add', '.')
            self.git('commit', '-qm', subject)
            self.git('push', '-q', 'origin', f'HEAD:{branch}')
            return self.git('rev-parse', 'HEAD')
        finally:
            self.git('checkout', '-q', 'main')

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
                    log.write(str(Path.cwd()) + '\\n')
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
                    if mode == 'infra':
                        results[target] = {{'success': 'FAIL'}}
                        any_infra = True
                        exit_code = 3
                        print('Remote Execution Error')
                    elif mode == 'hang':
                        # The body ignores SIGTERM and leaves a detached descendant; Buck reports
                        # the launcher's supervisor exit as a failed TestRun.
                        hang = ('import os, signal, sys\\n'
                                'signal.signal(signal.SIGTERM, signal.SIG_IGN)\\n'
                                'if os.fork() == 0:\\n'
                                '    os.setsid()\\n'
                                '    print(os.getpid(), flush=True)\\n'
                                'while True:\\n'
                                '    signal.pause()\\n')
                        done = subprocess.run([sys.executable, 'tools/buck2/test_supervisor.py', '--timeout', '1',
                                               '--', sys.executable, '-c', hang], capture_output=True, text=True)
                        with Path({str(self.top / 'hung')!r}).open('a') as log:
                            log.write(done.stdout)
                        results[target] = dict(success='SUCCESS', configured={{platform: dict(success='SUCCESS')}})
                        exit_code = exit_code or 32
                        name = target.split(':')[1]
                        run = dict(suite=dict(suite_name=name, target_label=dict(
                                       label=dict(name=name), configuration=dict(full_name=platform))),
                                   command_report=dict(status=dict(Failure={{}}), details=dict(
                                       command_kind=dict(command=dict(LocalCommand={{}})),
                                       signed_exit_code=done.returncode)))
                        events.append(event('SpanEnd', TestRun=run))
                        events.append(event('Instant', TestResult=dict(name=target, status=2, duration_us=1000,
                                                                       details='')))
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
            for target, marker in {[(entry.TARGET, 'broken-toolchain'),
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
        head = self.commit('break distribution', **{'broken-dist': ''})
        self.tick()
        newer = self.commit('advance main', notes='latest')
        state = self.tick()
        self.assertEqual((state['sha'], state['state'], state['last_green_sha']), (newer, 'green', newer))
        self.assertEqual([sha for _, sha, _ in self.calls()], [self.base, head, newer])

        self.finish('aggregate', self.base)
        state = self.finish('aggregate', head)
        self.assertEqual((state['sha'], state['state'], state['aggregate_green_sha'], state['aggregate_red_sha']),
                         (newer, 'green', self.base, head))
        self.assertEqual(self.calls()[-1][:2], ['aggregate-checkout', head])
        self.assertEqual([(alert['kind'], alert['sha']) for alert in self.alerts()], [('aggregate-red', head)])

    def test_pool_failures_are_unknown_and_do_not_emit_compile_alerts(self):
        self.tick()
        head = self.commit('pool unavailable', **{'broken-toolchain': 'infra', 'broken-dist': 'infra'})
        state = self.tick()
        self.assertEqual((state['sha'], state['state'], state['last_green_sha']), (head, 'unknown', self.base))
        self.assertIn('Remote Execution Error', state['errors'])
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

    def run_tests(self):
        """Run the tests worker the tick queued; return the state."""
        self.jobs.remove(('tests',))
        self.assertEqual(entry.worker(SimpleNamespace(track='tests', sha=None)), 0)
        return self.state()

    def test_unchanged_head_is_due_when_a_reviewed_leaf_needs_its_next_uncached_check(self):
        label = "//:hirsel-zstd-unittest"
        today = entry.sentinel_depot.utc_day()
        rotation = entry.sentinel_depot.rot_day(label, today)
        claim = {"rotation": rotation}
        tests = dict(sha=self.base, gate="success",
                     leaf_receipts=[{"leaf_evidence": {"claims": {label: claim}}}])
        self.assertFalse(entry.should_run_tests({"tests": tests}, self.base))
        claim["rotation"] -= 7
        self.assertTrue(entry.should_run_tests({"tests": tests}, self.base))

    def test_one_accepted_sha_runs_the_whole_universe_and_alone_posts_success(self):
        (self.share / 'state.json').write_text(json.dumps({
            'aggregate_green_sha': self.base, 'full_test_next_shard': 5,
            'full_test_reds': {'//:qual-test-03': {'sha': self.base}}}))
        self.tick()
        state = self.run_tests()
        self.assertEqual((state['tests']['sha'], state['tests']['verdict']), (self.base, 'green'))
        self.assertEqual(state['aggregate_green_sha'], self.base)
        self.assertFalse([key for key in state if key.startswith('full_test_')])
        self.calls_before = len(self.calls())

        skipped = [self.commit('one', notes='1'), self.commit('two', notes='2')]
        accepted = self.commit('three', notes='3')
        self.tick()
        run_chunk = RUNNER.run_chunk

        def land_during_run(runner, index, total):
            if index == 1:
                self.commit('lands while the run is in flight', notes='4')
            return run_chunk(runner, index, total)
        with patch.object(RUNNER, 'run_chunk', land_during_run):
            state = self.run_tests()
        tests = state['tests']
        self.assertEqual((tests['sha'], tests['verdict'], tests['superseded'], tests['previous_sha']),
                         (accepted, 'green', len(skipped), self.base))
        self.assertEqual((tests['pass'], tests['fail'], tests['unknown'], tests['universe']), (16, 0, 0, 16))
        runs = [call for call in self.calls()[self.calls_before:] if call[2][0].startswith('root//:qual-')]
        self.assertEqual({sha for _, sha, _ in runs}, {accepted})
        tested = [target for _, _, targets in runs for target in targets]
        self.assertEqual(sorted(tested), sorted(self.TEST_TARGETS))
        self.assertEqual(self.posted, [(self.base, 'success'), (accepted, 'success')])
        self.assertEqual((state['tests_green_sha'], tests['status']['state']), (accepted, 'success'))
        self.assertGreaterEqual(tests['queue_lag_s'], 0)
        self.assertLessEqual(tests['accepted_at'], tests['prepared_at'])
        self.assertLessEqual(tests['prepared_at'], tests['finished_at'])

    def test_unknown_leaf_missing_chunk_or_other_sha_posts_nothing(self):
        self.tick()
        self.run_tests()
        run_chunk = RUNNER.run_chunk
        newer = None

        def chunk_two_elsewhere(runner, index, total):
            if index != 2:
                return run_chunk(runner, index, total)
            accepted = self.git('-C', self.runner / 'checkout', 'rev-parse', 'HEAD')
            self.git('-C', self.runner / 'checkout', 'fetch', '-q', 'origin', newer)
            self.git('-C', self.runner / 'checkout', 'checkout', '-q', '--detach', newer)
            try:
                return run_chunk(runner, index, total)
            finally:
                self.git('-C', self.runner / 'checkout', 'checkout', '-q', '--detach', accepted)

        def chunk_two_missing(runner, index, total):
            return ({}, 'killed', 'chunk 2/4 was lost') if index == 2 else run_chunk(runner, index, total)
        clean = {'test-outcomes.json': '{}'}
        # Chunk 2/4 holds qual-test-01: its red at the later SHA must not count for the accepted one.
        later_red = {'test-outcomes.json': json.dumps({'root//:qual-test-01': 'fail'})}
        cases = {
            'infra leaf': (None, {'test-outcomes.json': json.dumps({'root//:qual-test-05': 'infra'})}, clean),
            'missing chunk': (chunk_two_missing, clean, {'notes': 'later'}),
            'chunk at another sha': (chunk_two_elsewhere, {'notes': 'mixed'}, later_red),
        }
        for case, (runner, files, later) in cases.items():
            with self.subTest(case=case):
                sha = self.commit(case, **files)
                newer = self.commit('a later main', **later)
                self.git('push', '-q', '-f', 'origin', f'{sha}:main')
                self.tick()
                with patch.object(RUNNER, 'run_chunk', runner or run_chunk):
                    state = self.run_tests()
                self.assertEqual((state['tests']['sha'], state['tests']['verdict'], state['tests']['status']),
                                 (sha, 'unknown', None))
                self.assertEqual(state['tests_green_sha'], self.base)
                self.assertTrue(state['tests']['errors'])
                self.assertTrue(entry.should_run_tests(state, sha))
                self.git('reset', '-q', '--hard', sha)
        self.assertEqual(self.posted, [(self.base, 'success')])

    def test_only_known_reds_post_success_on_a_complete_run_and_nothing_on_a_partial_one(self):
        known = {'test-outcomes.json': json.dumps({'root//:qual-test-03': 'fail'})}
        sha = self.commit('a known red', **known)
        self.tick()
        tests = self.run_tests()['tests']
        self.assertEqual((tests['verdict'], tests['gate'], tests['reds'], tests['new_reds'], tests['status']),
                         ('red', 'success', {'//:qual-test-03': sha}, [], {'state': 'success'}))
        self.assertEqual(self.alerts(), [])

        # Chunk 2/4 (qual-test-01) never reports: the known red alone cannot vouch for the run.
        partial = self.commit('a known red, one chunk lost', notes='partial')
        self.tick()
        run_chunk = RUNNER.run_chunk
        with patch.object(RUNNER, 'run_chunk', lambda runner, index, total: (
                ({}, 'killed', 'chunk 2/4 was lost') if index == 2 else run_chunk(runner, index, total))):
            state = self.run_tests()
        self.assertEqual((state['tests']['verdict'], state['tests']['gate'], state['tests']['status']),
                         ('red', None, None))
        self.assertTrue(entry.should_run_tests(state, partial))

        # A baseline that does not load decides nothing, even on a complete run with a red.
        broken = self.commit('drop the baseline owner', **{
            entry.KNOWN_REDS: self.KNOWN_REDS.replace('owner = "Verification"\n', ''),
            'test-outcomes.json': json.dumps({'root//:qual-test-03': 'fail', 'root//:qual-test-04': 'fail'})})
        self.tick()
        tests = self.run_tests()['tests']
        self.assertEqual((tests['verdict'], tests['gate'], tests['status']), ('red', None, None))
        self.assertIn(f'{entry.KNOWN_REDS} at {broken[:12]} does not load', ' '.join(tests['errors']))
        self.assertEqual((self.posted, self.alerts()), ([(sha, 'success')], []))

    def test_a_hung_leaf_is_a_timeout_red_and_its_run_still_decides(self):
        # 5361: //:core-store-no-sync hung, so its chunk never ended and its known red never let
        # ci/sentinel post. Past its budget it must be killed with its descendants and count as red.
        known = self.commit('a known red hangs', **{'test-outcomes.json': json.dumps({'root//:qual-test-03': 'hang'})})
        self.tick()
        tests = self.run_tests()['tests']
        self.assertEqual((tests['verdict'], tests['gate'], tests['reds'], tests['new_reds'], tests['errors']),
                         ('red', 'success', {'//:qual-test-03': known}, [], []))
        self.assertEqual((tests['pass'], tests['fail'], tests['timeout'], tests['unknown']), (15, 0, 1, 0))
        new = self.commit('a new leaf hangs', **{'test-outcomes.json': json.dumps({'root//:qual-test-05': 'hang'})})
        self.tick()
        tests = self.run_tests()['tests']
        self.assertEqual((tests['gate'], tests['new_reds']), ('failure', ['//:qual-test-05']))
        self.assertEqual(self.posted, [(known, 'success'), (new, 'failure')])
        for pid in (self.top / 'hung').read_text().split():
            self.assertFalse((Path('/proc') / pid).exists(), f'hung descendant {pid} survived its timeout')

    def test_any_red_posts_failure_and_keeps_each_first_red(self):
        red1 = self.commit('break qual-test-00', **{'test-outcomes.json': json.dumps({
            'root//:qual-test-00': 'fail', 'root//:qual-test-07': 'infra'})})
        self.tick()
        state = self.run_tests()
        tests = state['tests']
        self.assertEqual((tests['sha'], tests['verdict'], tests['reds'], tests['new_reds'], tests['status']['state']),
                         (red1, 'red', {'//:qual-test-00': red1}, ['//:qual-test-00'], 'failure'))
        self.assertNotIn('tests_green_sha', state)
        self.assertEqual((state['state'], state['last_green_sha']), ('green', red1))

        red2 = self.commit('break another', **{'test-outcomes.json': json.dumps({
            'root//:qual-test-00': 'fail', 'root//:qual-test-09': 'fail', 'root//:qual-test-03': 'fail'})})
        self.tick()
        state = self.run_tests()
        self.assertEqual(state['tests']['reds'], {'//:qual-test-00': red1, '//:qual-test-03': red2,
                                                  '//:qual-test-09': red2})
        self.assertEqual([(alert['kind'], alert['sha'], alert['targets']) for alert in self.alerts()],
                         [('tests-red', red1, ['//:qual-test-00']), ('tests-red', red2, ['//:qual-test-09'])])
        self.assertEqual(self.posted, [(red1, 'failure'), (red2, 'failure')])
        self.assertIn(str(self.runner / 'checkout'), self.kills.read_text().splitlines())
        self.assertFalse(entry.should_run_tests(state, red2))

    def test_a_remote_chunk_that_cannot_start_times_out_or_returns_no_receipt_is_never_green(self):
        # 5378: the chunks run on a remote runner. A chunk lost there must name why and leave the
        # run incomplete, or red when another chunk holds a new red; it must never let it go green.
        self.tick()
        accepted = self.run_tests()['tests']['sha']
        cases = {
            'cannot start': ('unreachable', 'chunk 2/4 could not run on runner-fixture: ssh: connect to host'),
            'outlives its bound': ('hang', 'chunk 2/4 did not return from runner-fixture within 2 s; stopped it'),
            'returns no receipt': ('silent', 'chunk 2/4 on runner-fixture returned no verdict report (exit 0)'),
            'returns a stale receipt': ('stale', f'chunk 2/4 tested {accepted[:12]}, not '),
        }
        for case, (mode, error) in cases.items():
            for other, verdict, gate in (('pass', 'unknown', None), ('fail', 'red', 'failure')):
                with self.subTest(case=case, other_chunk=other):
                    # Chunk 1/4 holds qual-test-00.
                    sha = self.commit(f'{case}, other chunk {other}', **{'test-outcomes.json': json.dumps(
                        {'root//:qual-test-00': other})})
                    (self.top / 'transport.json').write_text(json.dumps({'chunk': '2/4', 'mode': mode,
                                                                        'sha': accepted}))
                    posted = len(self.posted)
                    self.tick()
                    with patch.object(entry, 'CHUNK_BOUND', 1), patch.object(entry, 'CHUNK_MARGIN', 1):
                        state = self.run_tests()
                    tests = state['tests']
                    self.assertEqual((tests['sha'], tests['verdict'], tests['gate']), (sha, verdict, gate))
                    self.assertIn(error, ' | '.join(tests['errors']))
                    self.assertNotEqual(state.get('tests_green_sha'), sha)
                    self.assertTrue(gate or entry.should_run_tests(state, sha))
                    # The other chunks still ran.
                    self.assertEqual([run['chunk'] for run in tests['chunk_runs']], ['1/4', '2/4', '3/4', '4/4'])
                    self.assertEqual(self.posted[posted:], [(sha, 'failure')] if gate else [])
        # A runner that cannot be reached at all fails in preparation: no chunk runs.
        sha = self.commit('runner down', **{'test-outcomes.json': json.dumps({'root//:qual-test-01': 'fail'})})
        (self.top / 'transport.json').write_text(json.dumps({'chunk': 'any', 'mode': 'unreachable'}))
        posted = len(self.posted)
        self.tick()
        state = self.run_tests()
        tests = state['tests']
        self.assertEqual((tests['sha'], tests['verdict'], tests['gate'], tests['chunk_runs']), (sha, 'unknown', None, []))
        self.assertIn('could not reach the test runner runner-fixture: ssh: connect to host', tests['errors'][0])
        self.assertEqual(self.posted[posted:], [])
        self.assertTrue(entry.should_run_tests(state, sha))
        (self.top / 'transport.json').write_text('{}')

    def test_release_cycle_refuses_any_sha_other_than_origin_release_head(self):
        self.tick()
        self.run_tests()
        self.jobs.clear()
        with patch.object(entry, 'stop_worker') as stop:
            self.assertEqual(entry.release_cycle(SimpleNamespace(series='0.4.5', sha=self.base, preempt=False)), 1)
            rel1 = self.commit_on('release/0.4.5', self.base, 'release fix 1', notes='rel1')
            rel2 = self.commit_on('release/0.4.5', rel1, 'release fix 2', notes='rel2')
            main_head = self.commit('main moves on', notes='main')
            for series, sha, preempt in (
                ('0.4.5', main_head, False),
                ('0.4.5', rel1, False),
                ('0.4.5', rel1, True),
                ('release/0.4.5', rel2, False),
                ('../main', rel2, False),
                ('0.4.5', rel2[:12], False),
            ):
                with self.subTest(series=series, sha=sha, preempt=preempt):
                    self.assertNotEqual(
                        entry.release_cycle(SimpleNamespace(series=series, sha=sha, preempt=preempt)), 0)
            stop.assert_not_called()
        self.assertFalse((self.share / entry.REQUEST).exists())
        self.assertEqual(self.jobs, [])

        # If origin release/<series> moves before the worker starts, the stale request is refused and cleared.
        self.assertEqual(entry.release_cycle(SimpleNamespace(series='0.4.5', sha=rel2, preempt=False)), 0)
        self.assertTrue((self.share / entry.REQUEST).exists())
        self.commit_on('release/0.4.5', rel2, 'release fix 3', notes='rel3')
        before = self.state()
        state = self.run_tests()
        self.assertEqual(state['tests'], before['tests'])
        self.assertFalse((self.share / entry.REQUEST).exists())

    def test_release_cycle_runs_once_at_requested_sha_then_returns_to_main(self):
        self.tick()
        state = self.run_tests()
        self.assertEqual((state['tests_finished']['sha'], state['tests_finished']['ref']), (self.base, 'main'))

        rel_known = self.KNOWN_REDS + dedent("""\
            [reds."//:qual-test-04"]
            ticket = "FIG-2"
            owner = "Verification"
            first_red = "0000000000000000000000000000000000000000"
            """)
        rel1 = self.commit_on('release/0.4.5', self.base, 'release fix 1', notes='rel1')
        rel2 = self.commit_on('release/0.4.5', rel1, 'release fix 2', **{
            entry.KNOWN_REDS: rel_known,
            'test-outcomes.json': json.dumps({'root//:qual-test-04': 'fail'}),
        })
        main_head = self.commit('main moves ahead', notes='main-head')
        self.assertEqual(entry.release_cycle(SimpleNamespace(series='0.4.5', sha=rel2, preempt=False)), 0)
        self.assertTrue((self.share / entry.REQUEST).exists())

        calls_before = len(self.calls())
        state = self.run_tests()
        tests, finished = state['tests'], state['tests_finished']
        self.assertEqual(tests, finished)
        self.assertEqual((finished['sha'], finished['ref'], finished['selection'], finished['chunks']),
                         (rel2, 'release/0.4.5', 'primary', 4))
        self.assertEqual((finished['complete'], finished['verdict'], finished['gate'], finished['superseded']),
                         (True, 'red', 'success', None))
        self.assertEqual((finished['reds'], finished['new_reds'], finished['universe']),
                         ({'//:qual-test-04': rel2}, [], 16))
        self.assertEqual([run['chunk'] for run in finished['chunk_runs']], ['1/4', '2/4', '3/4', '4/4'])
        runs = [call for call in self.calls()[calls_before:] if call[2][0].startswith('root//:qual-')]
        self.assertEqual({sha for _, sha, _ in runs}, {rel2})
        self.assertEqual(self.posted[-1], (rel2, 'success'))
        self.assertFalse((self.share / entry.REQUEST).exists())

        # The next tick returns to newest main with no operator step.
        self.tick()
        state = self.run_tests()
        finished = state['tests_finished']
        self.assertEqual((finished['sha'], finished['ref'], finished['verdict'], finished['superseded']),
                         (main_head, 'main', 'green', None))
        self.assertEqual(self.posted[-1], (main_head, 'success'))

        # A pending release request still starts tests on tick even when main already has a verdict.
        self.assertFalse(entry.should_run_tests(state, main_head))
        entry.write_request(self.share, '0.4.5', rel2)
        self.jobs.clear()
        self.tick()
        self.assertIn(('tests',), self.jobs)
        state = self.run_tests()
        self.assertEqual((state['tests_finished']['sha'], state['tests_finished']['ref']), (rel2, 'release/0.4.5'))
        self.assertFalse((self.share / entry.REQUEST).exists())

    def test_release_cycle_waits_for_running_tests_unless_preempted(self):
        rel = self.commit_on('release/0.4.5', self.base, 'release candidate', notes='rel')
        with patch.object(entry, 'start_worker', return_value=False) as start, \
                patch.object(entry, 'stop_worker') as stop:
            self.assertEqual(entry.release_cycle(SimpleNamespace(series='0.4.5', sha=rel, preempt=False)), 0)
            stop.assert_not_called()
            start.assert_called_once_with('tests')
        self.assertEqual(entry.read_request(self.share)['sha'], rel)

        # A second worker cannot run alongside one holding tests.lock, and leaves the request intact.
        with (self.share / 'tests.lock').open('a') as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            self.assertEqual(entry.worker(SimpleNamespace(track='tests', sha=None)), 0)
        self.assertEqual(entry.read_request(self.share)['sha'], rel)

        # Preempting requires --preempt, stops the running tests unit and runner, then starts tests.
        events = []
        with patch.object(entry, 'stop_worker', side_effect=lambda track: events.append(('stop', track))), \
                patch.object(entry, 'start_worker', side_effect=lambda track: events.append(('start', track)) or True):
            self.assertEqual(entry.release_cycle(SimpleNamespace(series='0.4.5', sha=rel, preempt=True)), 0)
        self.assertEqual(events, [('stop', 'tests'), ('start', 'tests')])

        with patch.object(entry, 'unit_active', return_value=True), \
                patch.object(entry, 'systemctl') as systemctl, \
                patch.object(RUNNER, 'stop') as stop_runner:
            entry.stop_worker('tests')
        systemctl.assert_called_once_with('stop', 'hirsel-main-sentinel-tests.service', check=False)
        stop_runner.assert_called_once_with()

        with patch.object(entry, 'unit_active', return_value=False), \
                patch.object(entry, 'systemctl') as systemctl, \
                patch.object(RUNNER, 'stop') as stop_runner:
            entry.stop_worker('tests')
        systemctl.assert_not_called()
        stop_runner.assert_not_called()


if __name__ == '__main__':
    unittest.main()
