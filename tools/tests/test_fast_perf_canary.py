#!/usr/bin/env python3
"""Fast canary laws with synthetic RE, probe protocol and host evidence."""
from concurrent.futures import ThreadPoolExecutor
import fcntl
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
import os
from pathlib import Path
import signal
import struct
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from perf_canary_runner import (TARGET, Deadline, Git, Refused, execution_properties, fingerprint, probe_home,
                                properties, run_group, submit_inputs)
from perf_canary_state import (Store, build_key, compare, qualification, read_json, select_candidate,
                               store_scaling, utc, write_json)

loader = SourceFileLoader('fast_perf_canary', str(Path(__file__).resolve().parents[1] / 'fast-perf-canary'))
entry = module_from_spec(spec_from_loader(loader.name, loader))
loader.exec_module(entry)
START = 1_796_000_000
SHA1 = '1' * 40
SHA2 = '2' * 40
SHA3 = '3' * 40
CONTRACT = 'test-contract'
PROVENANCE = {'tools': {'buck2': 'fixture'}, 'mounts': {}}
INPUTS = '//bench/perf-canary:inputs-awfy'
PLAN = [
    dict(id='towers', selector='Towers', group='awfy', oracle={'answer': 7}, work=1, build_target=INPUTS,
         metrics=[dict(name='instructions', rule='instructions-3', units='instructions/run')]),
    dict(id='elf', selector='original', group='awfy', oracle=14, work=1, build_target=INPUTS,
         metrics=[dict(name='size', rule='elf', units='bytes')]),
    dict(id='compile', selector='edit', group='langarena-edit', oracle='checksum', work=1, build_target=INPUTS,
         metrics=[dict(name='rechecked', rule='rechecked', units='bodies')]),
]
FIXTURE = {'version': 'fixture'}
RICHARDS = dict(id='richards', selector='Richards', group='awfy', oracle={'answer': 9}, work=1, build_target=INPUTS,
                metrics=[dict(name='instructions', rule='instructions-3', units='instructions/run')])


def pmu(count, active='100.00'):
    return dict(value=count, active_percent=active, event='cpu_core/instructions/u')


def richards(count, state='ok'):
    return dict(row='richards', state=state, observed=RICHARDS['oracle'], work=1, argv=['fixture', 'Richards'],
                metrics={'instructions': pmu(count)})


def fixture(count=1_000_000, size=100_000, rechecked=2):
    metrics = [{'instructions': pmu(count)}, {'size': size}, {'rechecked': rechecked}]
    return {row['id']: dict(row=row['id'], state='ok', observed=row['oracle'], work=row['work'],
                           argv=['fixture', row['selector']], metrics=values)
            for row, values in zip(PLAN, metrics, strict=True)}


class CanaryFixture(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.store = Store(self.root)
        self.now = START
        self.serial = 0
        self.observed = fixture()
        self.rows_measured = []

    def report(self, sha, observations=None, *, contract=CONTRACT, failure=None, kind='main', tip=None, plan=PLAN):
        state = self.store.state()
        self.serial += 1
        self.now += 1
        return (dict(schema=1, epoch=1, id=entry.run_id(self.now, sha, f'{self.serial:012x}'),
                     kind=kind, candidate_sha=sha, started_epoch=self.now, finished=utc(self.now), duration_s=1,
                     contract=contract,
                     previous_green_sha=(state.get('green') or {}).get('sha'), tip=tip or sha,
                     failed_stage='measure' if failure else None, range_shas=[sha])
                | compare(plan, fixture() if observations is None else observations, state, contract, failure))

    def seed(self, contract=CONTRACT):
        runs = [self.store.publish(self.report(SHA1, contract=contract)) for _ in range(3)]
        self.assertTrue(all(run['status'] == 'unbaselined' for run in runs))
        self.store.seed(runs, note='synthetic law')


class CanaryLaw(CanaryFixture):
    def test_known_ten_percent_slowdown_queues_one_routed_alert(self):
        self.seed()
        red = self.store.publish(self.report(SHA2, fixture(1_100_000)))
        self.assertEqual(red['status'], 'red')
        references = {f['reference'] for f in red['rows'][0]['findings']}
        self.assertEqual(references, {'previous-green', 'pinned-anchor', 'confirmed-best'})
        self.assertEqual(red['previous_green_sha'], SHA1)
        self.store.publish(self.report(SHA2, fixture(1_100_000)))
        self.assertEqual(self.store.state()['green']['sha'], SHA1)
        alerts = [item for item in self.store.deliveries() if item['type'] == 'alert']
        self.assertEqual(len(alerts), 1)
        self.assertEqual(alerts[0]['recipients'], ['verification', 'store-runner'])
        self.assertEqual(alerts[0]['range'], [SHA1, SHA2])

    def test_threshold_equality_passes(self):
        self.seed()
        report = self.report(SHA2, fixture(1_030_000, 102_048))
        self.assertEqual(report['status'], 'green')
        self.assertTrue(report['complete'])

    def test_additional_elf_byte_goes_red(self):
        self.seed()
        report = self.report(SHA2, fixture(size=102_049))
        self.assertEqual(report['status'], 'red')
        self.assertEqual(report['rows'][1]['findings'][0]['rule'], 'elf')

    def test_extra_rechecked_body_goes_red(self):
        self.seed()
        report = self.report(SHA2, fixture(rechecked=3))
        self.assertIn('rechecked', [item['rule'] for item in report['rows'][2]['findings']])
        self.assertEqual(report['status'], 'red')

    def test_repeated_one_percent_creep_crosses_anchor(self):
        self.seed()
        count = 1_000_000
        for step in range(2, 6):
            count = count * 101 // 100
            report = self.store.publish(self.report(f'{step:040x}', fixture(count=count)))
        self.assertEqual(report['status'], 'red')
        findings = report['rows'][0]['findings']
        self.assertNotIn('previous-green', [item['reference'] for item in findings])
        self.assertIn('pinned-anchor', [item['reference'] for item in findings])

    def test_confirmed_improvement_catches_loss(self):
        self.seed()
        first = self.store.publish(self.report(SHA2, fixture(900_000)))
        self.assertEqual(self.store.state()['best']['towers/instructions']['sha'], SHA1)
        second = self.store.publish(self.report(SHA2, fixture(910_000), kind='confirmation'))
        best = self.store.state()['best']['towers/instructions']
        self.assertEqual(best['ids'], [first['id'], second['id']])
        self.assertEqual(best['values']['towers/instructions'], [910_000, 1])
        red = self.report(SHA3, fixture(940_000))
        self.assertEqual(red['status'], 'red')

    def test_missing_row_cannot_go_green_and_does_not_erase_red(self):
        self.seed()
        absent = fixture()
        absent.pop('elf')
        report = self.report(SHA2, absent)
        self.assertEqual((report['status'], report['complete']), ('incomplete', False))
        self.assertEqual(report['rows'][1]['state'], 'unavailable')
        absent['towers']['metrics']['instructions'] = pmu(1_100_000)
        report = self.store.publish(self.report(SHA2, absent))
        self.assertEqual((report['status'], report['complete']), ('red', False))
        self.assertEqual(self.store.state()['green']['sha'], SHA1)

    def test_bad_oracle_never_compares_uncorroborated_count(self):
        self.seed()
        observations = fixture(1_100_000)
        observations['towers']['observed'] = False
        report = self.report(SHA2, observations)
        self.assertEqual(report['status'], 'red')
        row = report['rows'][0]
        self.assertEqual(row['findings'][0]['rule'], 'oracle')
        self.assertFalse(row['comparisons'])

    def test_missing_multiplexed_or_zero_pmu_is_infrastructure(self):
        self.seed()
        for value in (None, pmu(1_100_000, '99.99'), pmu(0)):
            with self.subTest(value=value):
                observations = fixture()
                observations['towers']['metrics']['instructions'] = value
                result = self.report(SHA2, observations)
                self.assertEqual(result['status'], 'pmu-invalid')
                self.assertFalse(result['rows'][0]['metrics'])

    def test_cap_refusal_has_no_count(self):
        self.seed()
        observations = fixture()
        observations['towers']['state'] = 'cap-exceeded'
        result = self.store.publish(self.report(SHA2, observations))
        self.assertEqual(result['status'], 'cap-exceeded')
        self.assertEqual(self.store.state()['green']['sha'], SHA1)
        event = next(item for item in self.store.deliveries() if item['type'] == 'alert')
        self.assertEqual(event['recipients'], ['verification'])

    def test_warn_only_after_two_isolated_matched_pairs(self):
        self.seed()
        finding = dict(rule='dev-time', metric='devel/save', reference='pinned-anchor', sha=SHA1,
                       reference_value=[200_000_000, 1], value=[400_000_000, 1], severity='warning')
        original = self.report(SHA2) | {'status': 'warning',
            'rows': [{'row': 'devel', 'state': 'ok', 'findings': [finding]}]}
        self.store.publish(original)
        key, job = entry.warning_work(self.store.state())
        self.assertEqual(job['arms'], [SHA1, SHA2, SHA1, SHA2])
        self.assertFalse([item for item in self.store.deliveries() if item['type'] == 'alert'])
        for sha in job['arms']:
            check = self.report(sha, kind='confirmation') | {'status': 'unbaselined',
                'warning_check': key, 'values': {'devel/save': finding['reference_value'] if sha == SHA1
                                                else finding['value']}}
            self.store.publish(check)
        alerts = [item for item in self.store.deliveries() if item['type'] == 'alert']
        self.assertEqual([item['category'] for item in alerts], ['confirmed-warning'])
        self.assertEqual(self.store.state()['green']['sha'], SHA1)

    def test_changed_cpu_contract_and_admission_hold_anchor(self):
        self.seed()
        result = self.store.publish(self.report(SHA2, fixture(1_100_000), contract='different'))
        self.assertEqual(result['status'], 'contract-mismatch')
        self.assertEqual(self.store.state()['green']['sha'], SHA1)
        deferred = self.report(SHA3, {}, contract=None, failure='host-deferred')
        self.assertEqual(deferred['status'], 'host-deferred')

    def test_first_parent_burst_drains_at_25_50_60(self):
        shas = [f'{index:040x}' for index in range(61)]
        baseline = shas[0]
        selected = []
        while baseline != shas[-1]:
            successors = shas[shas.index(baseline) + 1:]
            candidate = select_candidate(shas[-1], successors, {}, 'hourly')['sha']
            selected.append(candidate)
            baseline = candidate
        self.assertEqual(selected, [shas[25], shas[50], shas[60]])
        self.assertIsNone(select_candidate(shas[4], shas[1:5], {'green': {} | {'sha': baseline}}, 'pending'))
        self.assertEqual(select_candidate(shas[4], shas[1:5], {}, 'hourly')['sha'], shas[4])

    def test_validated_store_rungs(self):
        rungs = [256, 2048, 8192]
        self.assertEqual(store_scaling({n: 13 * n for n in rungs}), [])
        red = store_scaling({n: 13 * n * (n + 1) // 2 for n in rungs[:2]})
        self.assertEqual([(item['a'], item['b']) for item in red], [(256, 2048)])
        self.assertGreater(red[0]['left'], red[0]['right'])
        self.assertEqual(store_scaling({256: 256 * 4, 2048: 2048 * 5}), [])

    def test_duplicate_triggers_record_coalescence_without_checkout(self):
        c = entry.Controller(self.root, clock=lambda: 20, wall=lambda: self.now)
        with entry.lock(self.root / 'run.lock'):
            c.supervise('hourly', 'main', None, None)
        entries = list((self.root / 'triggers').glob('*.json'))
        self.assertEqual(len(entries), 1)
        self.assertEqual(read_json(entries[0])['status'], 'coalesced')
        self.assertFalse(c.active.exists())

    def test_crash_after_json_reconciles_pointer_and_outbox(self):
        self.seed()
        before = (self.root / 'current').resolve()
        report = self.report(SHA2)
        failure = RuntimeError('power loss')

        def interrupt():
            raise failure

        with self.assertRaisesRegex(RuntimeError, 'power loss'):
            self.store.publish(report, after_json=interrupt)
        self.assertEqual((self.root / 'current').resolve(), before)
        self.assertEqual(self.store.state()['green']['sha'], SHA1)
        self.store.publish(report)
        self.store.publish(report)
        self.assertEqual(self.store.state()['green']['sha'], SHA2)
        self.assertEqual((self.root / 'current').resolve().name, report['id'])
        self.assertEqual(sum(item['id'] == f'run:{report["id"]}' for item in self.store.deliveries()), 1)

    def test_alert_retry_is_idempotent_and_keeps_owner_pickup_separate(self):
        self.seed()
        report = self.store.publish(self.report(SHA2, fixture(1_100_000)))
        destination = self.root / 'briefs'
        lost_ack = True

        def transport(item, deadline):
            nonlocal lost_ack
            deadline.remaining()
            entry.receive(destination, item)
            if item['type'] == 'alert' and lost_ack:
                lost_ack = False
                raise OSError('disconnected after atomic write')

        with self.assertRaisesRegex(OSError, 'disconnected'):
            entry.deliver(self.store, transport, clock=lambda: 20, wall=lambda: self.now)
        entry.deliver(self.store, transport, clock=lambda: 20, wall=lambda: self.now)
        self.assertEqual(self.store.deliveries(), [])
        self.assertIn(report['id'], (destination / 'CURRENT-CANARY.md').read_text())
        for lane in ('verification', 'store-runner'):
            files = list((destination / 'fast-perf-canary' / 'alerts' / lane).glob('*.json'))
            self.assertEqual(len(files), 1)
            self.assertFalse((files[0].parent / 'acknowledged').exists())
            entry.acknowledge(destination, lane, files[0].stem)
            self.assertTrue((files[0].parent / 'acknowledged' / files[0].name).is_file())

    def test_late_diagnostic_and_old_delivery_leave_latest_main_visible(self):
        first = self.store.publish(self.report(SHA1))
        newest = self.store.publish(self.report(SHA2))
        diagnostic = self.store.publish(self.report(SHA1, kind='historical'))
        destination = self.root / 'briefs'
        for report in (newest, first, diagnostic):
            entry.receive(destination, {'type': 'run', 'report': report})
        self.assertIn(newest['id'], (destination / 'CURRENT-CANARY.md').read_text())
        self.assertEqual((self.root / 'current').resolve().name, newest['id'])

    def test_watchdog_terminal_receipt_preserves_baseline(self):
        self.seed()
        clock = iter([10, 345, 345, 345])
        c = entry.Controller(self.root, clock=lambda: next(clock), wall=lambda: self.now)
        receipt = c.new('hourly', 'main', SHA2)
        receipt['stage'] = 'build'
        write_json(c.active, receipt)
        c.recover(Deadline(c.clock, 370))
        report = read_json(self.root / 'runs' / receipt['id'] / 'canary.json')
        self.assertEqual((report['status'], report['failed_stage']), ('timeout', 'build'))
        self.assertEqual(self.store.state()['green']['sha'], SHA1)
        self.assertEqual(report['duration_s'], 335)
        self.assertFalse(c.active.exists())

    def test_re_requires_exact_capability_and_preserves_other_properties(self):
        self.assertEqual(properties('kiln_executor_runtime=pin,budget=custom'),
                         'kiln_executor_runtime=pin,budget=custom,cpu_class_exact=fast')
        exact = b'cpu_class_exact'
        value = b'\x10\x01\x22' + bytes([len(exact)]) + exact
        body = bytes([18, len(value)]) + value
        self.assertEqual(execution_properties(struct.pack('>BI', 0, len(body)) + body), [exact.decode()])
        with self.assertRaisesRegex(ValueError, 'invalid gRPC'):
            execution_properties(b'\x01\x00\x00\x00\x00')

    def ready(self, sha, *, age=60):
        self.store.prebuild(build_key(sha, TARGET), sha=sha, target=TARGET, status='ready', submitted=self.now,
                            landed=self.now + 5 - age, ready=self.now + 5, duration_s=age / 2)

    def measuring(self, git):
        """A controller whose fake RE, host and probes produce a complete green run."""
        measured = []

        def measurements(host, plan, *args):
            asked = [row['id'] for row in plan['rows']]
            measured.append(git.selected)
            self.rows_measured.append(asked)
            return {row: value for row, value in self.observed.items() if row in asked}, {}

        c = entry.Controller(self.root, clock=lambda: 10, wall=lambda: self.now + 5, git=git, host=FakeHost,
                             build=lambda *args: dict(bundle='fake', provenance={
                                 'installed': PROVENANCE, 'candidate': PROVENANCE}),
                             measurements=measurements)
        c.pmu = lambda *_: None
        for home in (probe_home(self.root), git.checkout / 'bench/perf-canary'):
            write_json(home / 'rows.json', {'version': 1, 'contract': FIXTURE, 'rows': PLAN})
            (home / 'probes.py').write_text('fake probes')
        self.seed(fingerprint(self.root / 'contract', FIXTURE, FakeHost().lease(), PROVENANCE))
        return c, measured

    def test_pinned_candidate_survives_burst_of_sixty_driver_commits(self):
        shas = [f'{0xa0 + index:040x}' for index in range(61)]
        git = FakeGit(self.root / 'main', history=shas[:1])
        c, measured = self.measuring(git)
        launched, held = [], []

        def launch(root, slot, sha, target, deadline):
            handle = (root / f'prebuild-{slot}.lock').open('a')
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            held.append(handle)
            write_json(root / f'prebuild-{slot}.json', {'key': build_key(sha, target)})
            launched.append((slot, sha))

        c.launch = launch
        self.assertFalse(c.pending())
        git.history = shas
        self.assertFalse(c.pending())
        self.assertEqual(self.store.state()['pinned'], shas[0])
        self.assertEqual(launched, [(0, shas[0]), (1, shas[25])])
        for handle in held:
            handle.close()
        c.prebuilder = lambda *args: {'executors': {'Re': 52, 'Cache': 1276}}
        self.assertEqual(c.prebuild(0, shas[0], TARGET)['status'], 'ready')
        write_json(c.active, c.new('hourly', 'main'))
        c.work()
        final = read_json(self.root / 'current/canary.json')
        self.assertEqual((final['candidate_sha'], final['status']), (shas[0], 'green'), final.get('reason'))
        self.assertEqual(measured, [shas[0]])
        self.assertIsNone(self.store.state()['pinned'])

    def test_not_ready_candidate_is_never_measured(self):
        git = FakeGit(self.root / 'main')
        c, measured = self.measuring(git)
        c.build = lambda *args: self.fail('a not-ready candidate reached the build stage')
        self.store.pin(SHA2)
        self.store.prebuild(build_key(SHA2, TARGET), sha=SHA2, target=TARGET, status='submitted',
                            submitted=self.now, landed=self.now)
        write_json(c.active, c.new('hourly', 'main'))
        c.work()
        final = read_json(self.root / 'current/canary.json')
        self.assertEqual((final['candidate_sha'], final['status']), (SHA2, 'not-ready'))
        self.assertEqual(measured, [])
        self.assertEqual(self.store.state()['pinned'], SHA2)
        self.assertEqual(self.store.state()['green']['sha'], SHA1)

    def test_unbuildable_cap_candidate_steps_back_and_is_reported(self):
        shas = [f'{0xa0 + index:040x}' for index in range(26)]
        git = FakeGit(self.root / 'main', history=shas)
        c, measured = self.measuring(git)
        self.store.pin(shas[24])

        head, tail = 'error[E0308]: mismatched types', 'bootstrap compilation failed'
        stderr = f'{head}\n' + 'a' * 5000 + f'\n{tail}'

        def compile_error(slot, sha, target, work, deadline):
            fetch = subprocess.CompletedProcess('cargo fetch', 0, '', '')
            prepare = subprocess.CompletedProcess('prepare.py', 1, '', stderr)
            with patch('perf_canary_runner.subprocess.run', side_effect=[fetch, prepare]):
                return submit_inputs(git.checkout, work, deadline, target, materialize=False)

        c.prebuilder = compile_error
        c.prebuild(0, shas[24], TARGET)
        self.ready(shas[23])
        write_json(c.active, c.new('hourly', 'main'))
        c.work()
        self.assertEqual(measured, [shas[23]])
        final = read_json(self.root / 'current/canary.json')
        skipped, = final['skipped_prebuilds']
        self.assertEqual(skipped['sha'], shas[24])
        self.assertIn(head, skipped['reason'])
        self.assertTrue(skipped['reason'].endswith(tail))
        self.assertIn(shas[24], (self.root / 'current/CURRENT-CANARY.md').read_text())

    def test_cap_prebuild_timeout_is_retried_at_the_same_sha(self):
        shas = [f'{0xa0 + index:040x}' for index in range(26)]
        git = FakeGit(self.root / 'main', history=shas)
        c, measured = self.measuring(git)
        self.store.pin(shas[24])
        (git.checkout / '.buckconfig.local').write_text(
            '[buck2_re_client]\n[hirsel]\nremote_properties = kiln_executor_runtime=fixture\n')

        def failed_build(slot, sha, target, work, deadline):
            ok = subprocess.CompletedProcess('bootstrap', 0, '', '')
            audit = subprocess.CompletedProcess('cquery', 0, json.dumps({
                target: {'buck.execution_platform': 'root//tools/buck2:pool_fixture'}}), '')
            with patch('perf_canary_runner.check_execution_capability'), patch(
                    'perf_canary_runner.subprocess.run', side_effect=[ok, ok, audit, failure]):
                return submit_inputs(git.checkout, work, deadline, target, materialize=False)

        c.prebuilder = failed_build
        for failure in (subprocess.CompletedProcess('buck2', 2, '', 'Kiln RE unavailable'),
                        subprocess.TimeoutExpired('buck2', entry.PREBUILD_LIMIT)):
            with self.subTest(failure=failure):
                self.assertEqual(c.prebuild(0, shas[24], TARGET)['status'], 'deferred')
                launched = []
                c.launch = lambda root, slot, sha, target, deadline: launched.append(sha)
                with patch.object(entry, 'command', side_effect=AssertionError('started the measurement unit')):
                    self.assertFalse(c.pending())
                self.assertEqual(launched[0], shas[24])
                self.assertEqual(select_candidate(shas[-1], shas, self.store.state(), 'pending')['sha'], shas[24])
        self.assertEqual(measured, [])

    def test_exhausted_cap_window_selects_tip(self):
        shas = [f'{0xa0 + index:040x}' for index in range(27)]
        self.store.pin(shas[24])
        for sha in shas[:25]:
            self.store.prebuild(build_key(sha, TARGET), sha=sha, target=TARGET, status='unbuildable',
                                submitted=self.now, reason='deterministic link failure')
        self.assertEqual(select_candidate(shas[-1], shas, self.store.state(), 'hourly')['sha'], shas[-1])

    def test_stale_readiness_age_alerts_coverage_on_scheduled_runs(self):
        for age, trigger, alerts in ((900, 'hourly', 0), (901, 'hourly', 1), (901, 'manual', 0)):
            with self.subTest(age=age, trigger=trigger):
                self.setUp()
                git = FakeGit(self.root / 'main')
                c, measured = self.measuring(git)
                self.ready(SHA2, age=age)
                # A forced run measures an anchor that landed long ago; its age is not a backlog.
                write_json(c.active, c.new(trigger, 'main', SHA2 if trigger == 'manual' else None))
                c.work()
                final = read_json(self.root / 'current/canary.json')
                self.assertEqual((final['status'], final['readiness_age_s']), ('green', age))
                coverage = [item for item in self.store.deliveries()
                            if item['type'] == 'alert' and item['category'] == 'coverage']
                self.assertEqual(len(coverage), alerts)
                self.assertEqual([item['readiness_age_s'] for item in coverage], [age] * alerts)

    def candidate(self, git, rows):
        write_json(git.checkout / 'bench/perf-canary/rows.json', {'version': 1, 'contract': FIXTURE, 'rows': rows})

    def test_unqualified_row_is_measured_beside_gated_rows(self):
        git = FakeGit(self.root / 'main', history=(SHA2, SHA3))
        c, _ = self.measuring(git)
        self.candidate(git, [*PLAN, RICHARDS])
        for sha, count, status in ((SHA2, 1_000_000, 'green'), (SHA3, 1_100_000, 'red')):
            self.observed = fixture(count) | {'richards': richards(2_000_000)}
            self.ready(sha)
            write_json(c.active, c.new('manual', 'main', sha))
            c.work()
            final = read_json(self.root / 'current/canary.json')
            rows = {row['row']: row for row in final['rows']}
            self.assertEqual((final['candidate_sha'], final['status'], final['complete']), (sha, status, True),
                             final.get('reason'))
            self.assertEqual(rows['richards']['state'], 'unbaselined')
            self.assertEqual(final['qualification']['rows']['richards']['values'],
                             {'richards/instructions': [2_000_000, 1]})
        self.assertEqual(self.rows_measured, [[row['id'] for row in PLAN], ['richards']] * 2)
        self.assertEqual(self.store.state()['green']['sha'], SHA2)

    def test_anchored_controller_measures_candidate_rows_when_installed_contract_changed(self):
        git = FakeGit(self.root / 'main')
        c, _ = self.measuring(git)
        # A tool or driver change: the installed contract no longer matches the anchor's.
        for home in (probe_home(self.root), git.checkout / 'bench/perf-canary'):
            (home / 'probes.py').write_text('changed probes')
        self.candidate(git, [*PLAN, RICHARDS])
        self.observed = fixture() | {'richards': richards(2_000_000)}
        self.ready(SHA2)
        write_json(c.active, c.new('hourly', 'main'))
        c.work()
        final = read_json(self.root / 'current/canary.json')
        self.assertEqual(final['status'], 'contract-mismatch', final.get('reason'))
        self.assertEqual(self.rows_measured, [[*(row['id'] for row in PLAN), 'richards']])
        samples = self.store.state()['qualifying']['rows']
        self.assertEqual(samples['towers']['samples'][0]['values'], {'towers/instructions': [1_000_000, 1]})
        self.assertEqual(samples['richards']['samples'][0]['values'], {'richards/instructions': [2_000_000, 1]})
        self.assertEqual(self.store.state()['green']['sha'], SHA1)

    def qualifying(self, sha, specs, observations, *, contract=CONTRACT, gate=None):
        report = self.report(sha, gate)
        return self.store.publish(report | {'qualification': qualification(contract, sha, specs, observations)})

    def test_new_row_promotes_at_exactly_three_steady_samples(self):
        self.seed()
        counts = [1_000_000, 1_010_000, None, 2_000_000, 2_020_000]
        for index, count in enumerate(counts):
            sample = richards(1, 'timeout') if count is None else richards(count)
            self.qualifying(f'{index + 2:040x}', [RICHARDS], {'richards': sample})
            self.assertEqual(self.store.state()['epoch'], 1, index)
        self.qualifying(SHA3, [RICHARDS], {'richards': richards(2_010_000)})
        state = self.store.state()
        self.assertEqual(state['epoch'], 2)
        self.assertEqual(state['anchor']['values']['richards/instructions'], [2_010_000, 1])
        self.assertEqual(state['anchor']['values']['towers/instructions'], [1_000_000, 1])
        # The promoted row gates at its median: 2,080,000 is above 2,010,000 plus 3%.
        promoted = self.report(SHA3, fixture() | {'richards': richards(2_080_000)}, plan=[*PLAN, RICHARDS])
        self.assertEqual((promoted['status'], promoted['rows'][3]['findings'][0]['metric']),
                         ('red', 'richards/instructions'))

    def test_contract_change_promotes_without_loosening_installed_rows(self):
        self.seed()
        # The candidate driver counts the installed row 1% higher; re-anchoring would admit 4% over the anchor.
        candidate = fixture(1_010_000) | {'richards': richards(2_000_000)}
        for index in range(3):
            self.qualifying(f'{index + 2:040x}', [*PLAN, RICHARDS], candidate, contract='next-contract')
        state = self.store.state()
        self.assertEqual((state['epoch'], state['anchor']['contract']), (2, 'next-contract'))
        regressed = self.report(SHA3, fixture(1_031_000) | {'richards': richards(2_000_000)},
                                contract='next-contract')
        self.assertEqual(regressed['status'], 'red')
        self.assertEqual({f['reference'] for f in regressed['rows'][0]['findings']},
                         {'previous-green', 'pinned-anchor', 'confirmed-best'})

    def test_changed_installed_row_leaves_other_rows_gated(self):
        git = FakeGit(self.root / 'main')
        c, _ = self.measuring(git)
        self.candidate(git, [PLAN[0] | {'oracle': {'answer': 8}}, *PLAN[1:]])
        self.observed = fixture(1_100_000, size=102_049)
        self.ready(SHA2)
        write_json(c.active, c.new('hourly', 'main'))
        c.work()
        final = read_json(self.root / 'current/canary.json')
        rows = {row['row']: row for row in final['rows']}
        self.assertEqual(final['status'], 'red', final.get('reason'))
        self.assertEqual((rows['towers']['state'], rows['towers']['metrics']), ('contract-mismatch', {}))
        self.assertEqual([finding['rule'] for finding in rows['elf']['findings']], ['elf'] * 3)
        self.assertEqual(self.rows_measured, [['elf', 'compile'], ['towers']])
        self.assertEqual(self.store.state()['green']['sha'], SHA1)


class CanaryHostLaw(CanaryFixture):
    def test_dirty_checkout_and_rewritten_first_parent(self):
        def git(*args):
            return subprocess.check_output(['git', '-C', self.root, *args], text=True).strip()

        git('init', '-q')
        identity = 'Samuel Galanakis <47306720+SamGalanakis@users.noreply.github.com>'
        subprocess.run(['git', '-C', self.root, 'fast-import', '--quiet'], input=(
            f'commit refs/heads/fixture\nmark :1\ncommitter {identity} 1 +0000\ndata 6\nanchor\n\n'
            f'commit refs/heads/fixture\ncommitter {identity} 2 +0000\ndata 3\ntip\nfrom :1\n\n'),
            text=True, check=True)
        tip = git('rev-parse', 'fixture')
        anchor = git('rev-parse', 'fixture^')
        git('checkout', '-q', '--detach', tip)
        deadline = Deadline(time.monotonic, time.monotonic() + 1)
        client = Git(self.root)
        self.assertEqual(client.first_parent(anchor, tip, deadline), [tip])
        self.assertIsNone(client.first_parent(tip, anchor, deadline))
        self.assertEqual(select_candidate(anchor, None, {}, 'hourly')['refuse'], 'rewritten-history')
        with self.assertRaisesRegex(Refused, 'tracked or untracked'):
            client.clean(deadline)

    def test_hanging_groups_stop_owned_children_and_allow_independent_probe(self):
        self.seed()
        script = Path(__file__).resolve()
        for hang in ('before-ready', 'after-done', 'child'):
            with self.subTest(hang=hang), ThreadPoolExecutor(max_workers=2) as pool:
                bad, good = (self.root / f'{hang}-{suffix}' for suffix in ('bad', 'good'))
                for folder in (bad, good):
                    folder.mkdir()
                expired_scope, other_scope = ProcessFixture('awfy'), ProcessFixture('awfy')
                def run(mode, folder, scope):
                    deadline = Deadline(time.monotonic, time.monotonic() + 0.45)
                    return run_group(scope, [sys.executable, script, 'probe', mode, folder], PLAN[:1],
                                     deadline, folder)
                slow = pool.submit(run, hang, bad, expired_scope)
                independent = pool.submit(run, 'ok', good, other_scope)
                observed, receipt = slow.result()
                self.assertEqual(receipt['state'], 'timeout')
                self.assertEqual(observed['towers']['state'], 'timeout')
                self.assertNotIn('metrics', observed['towers'])
                self.assertIsNotNone(expired_scope.process.poll())
                if hang == 'child':
                    child = int((bad / 'child.pid').read_text())
                    status = Path(f'/proc/{child}/stat')
                    self.assertTrue(not status.exists() or status.read_text().split(') ')[1].startswith('Z '))
                self.assertEqual(independent.result()[0]['towers']['state'], 'ok')
                self.assertEqual(self.store.state()['green']['sha'], SHA1)


class FakeGit:
    def __init__(self, checkout, history=(SHA2,)):
        self.checkout = checkout
        self.checkout.mkdir()
        self.history = list(history)
        self.selected = None

    def fetch(self, deadline):
        deadline.remaining()
        return self.history[-1]

    def first_parent(self, base, tip, deadline):
        deadline.remaining()
        chain = [SHA1, *self.history]
        if not base or base == tip:
            return []
        if base not in chain or tip not in chain:
            return None
        return chain[chain.index(base) + 1:chain.index(tip) + 1]

    def landed(self, sha, deadline):
        deadline.remaining()
        return START

    def clean(self, deadline):
        deadline.remaining()

    def checkout_sha(self, sha, deadline):
        deadline.remaining()
        self.selected = sha

    def run(self, deadline, *args):
        deadline.remaining()
        return '2222222 fixture commit'


class FakeHost:
    def __init__(self, *_):
        pass

    def admit(self, **_):
        pass

    def lease(self):
        return {'host': 'fake', 'affinity': [12, 14]}


class ProcessFixture:
    def __init__(self, group):
        self.group = group

    def start(self, argv, deadline, error):
        self.process = subprocess.Popen([str(part) for part in argv], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=error, start_new_session=True)
        return self.process

    def result(self, deadline):
        return ''

    def stop(self, deadline):
        if self.process.poll() is None:
            command = subprocess.check_output(['ps', '-o', 'comm=', '-p', str(self.process.pid)], text=True)
            if command.strip().startswith('python'):
                os.killpg(self.process.pid, signal.SIGKILL)
        self.process.wait(timeout=deadline.remaining())


def fixture_process(mode, folder):
    if mode == 'before-ready':
        time.sleep(30)
    if mode == 'child':
        process = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(30)'])
        (Path(folder) / 'child.pid').write_text(str(process.pid))
        process.wait()
    print('{"event":"ready"}', flush=True)
    print(json.dumps(fixture()['towers'] | {'event': 'result'}), flush=True)
    sys.stdin.readline()
    print('{"event":"done"}', flush=True)
    if mode == 'after-done':
        time.sleep(30)


if __name__ == '__main__':
    if sys.argv[1:2] == ['probe']:
        fixture_process(*sys.argv[2:])
    else:
        unittest.main()
