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
import tarfile
import tempfile
import time
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from perf_canary_runner import (TARGET, Deadline, Git, Host, Refused, Scope, build_bundle, execution_properties, fingerprint, probe_home,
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
                     kind=kind, trigger="hourly", candidate_sha=sha, started_epoch=self.now, finished=utc(self.now), duration_s=1,
                     contract=contract,
                     previous_green_sha=(state.get('green') or {}).get('sha'), tip=tip or sha,
                     failed_stage='measure' if failure else None, range_shas=[sha])
                | compare(plan, fixture() if observations is None else observations, state, contract, failure))

    def seed(self, contract=CONTRACT):
        runs = [self.store.publish(self.report(SHA1, contract=contract)) for _ in range(3)]
        self.assertTrue(all(run['status'] == 'unbaselined' for run in runs))
        self.store.seed(runs, note='synthetic law')


class CanaryLaw(CanaryFixture):
    def test_host_admission_matches_the_configured_machine(self):
        write_json(self.root / "host.json", {"hostname": "canary-fixture.example"})
        host = Host(self.root, self.root, self.root)
        with (patch("perf_canary_runner.Path.read_text", return_value="MemAvailable: 48000000 kB\n"),
              patch("perf_canary_runner.os.getloadavg", return_value=(0, 0, 0)),
              patch("perf_canary_runner.shutil.disk_usage") as disk,
              patch("perf_canary_runner.socket.gethostname", return_value="canary-fixture.example") as hostname):
            disk.return_value.free = 20 * 1024**3
            host.admit(build=True)
            hostname.return_value = "other-fixture.example"
            with self.assertRaisesRegex(Refused, "controller host changed"):
                host.admit(build=False)

    def test_measurement_scopes_allocate_only_required_write_authority(self):
        work = self.root / 'runs' / 'fixture'
        shared = work / 'qualify-compile'
        shared.mkdir(parents=True)
        for group in ('qualify-langarena-cold', 'qualify-langarena-edit', 'qualify-runner', 'awfy'):
            with self.subTest(group=group), patch('perf_canary_runner.subprocess.Popen') as launch:
                scratch = work / group
                scratch.mkdir()
                compile_scratch = shared if 'langarena' in group else None
                scope = Scope(work, group, self.root, 12, shared_scratch=compile_scratch)
                scope.start(['probe'], Deadline(time.monotonic, time.monotonic() + 5), None)
                argv = launch.call_args.args[0]
                writable = f'{scratch} {shared}' if compile_scratch else str(scratch)
                self.assertIn(f'ReadWritePaths={writable}', argv)
                self.assertIn('ProtectHome=read-only', argv)
                self.assertIn('MemoryMax=2G', argv)
                self.assertIn('Delegate=yes', argv)
                self.assertIn('DelegateSubgroup=guest', argv)

    def test_kiln_dispatch_keeps_the_four_core_lease_and_returns_evidence(self):
        import hashlib
        import tarfile

        from perf_schedule_worker import kiln_unit, work_attempt

        source = self.root / "snapshot"
        (source / "awfy").mkdir(parents=True)
        (source / "awfy/hirsel-harness").write_bytes(b"pinned size image")
        (source / "kit.json").write_bytes(b"prepared recipe")
        request = {"id": "physical-fixture", "phase": "measure", "pool": "kiln-fixture.example", "seconds": 10,
                   "reservation": {"physical": True, "hostname": "kiln-fixture.example", "slice": "hirsel_perf.slice",
                                   "reserved_cpus": [2, 3, 4, 5, 10, 11, 12, 13]},
                   "kit": [{"target": "//:recipe", "destination": "language"}],
                   "artifacts": {"//:recipe": {"path": str(source), "sha256": "tree-digest", "checkout": "/build"}}}
        captured = {}

        def transport(argv, work, deadline, **options):
            if "stdin" in options:
                with tarfile.open(fileobj=options["stdin"], mode="r:gz") as bundle:
                    captured.update(json.load(bundle.extractfile("perf-request.json")))
            return 0

        with (patch("perf_schedule_worker.run_logged", side_effect=transport) as run,
              patch("perf_schedule_worker.reproduce_events") as replay):
            outcome, detail = work_attempt(request, self.root, self.root, None, ["receiver"])
        _, launch, fetch, _ = [call.args[0] for call in run.call_args_list]
        self.assertEqual((outcome, detail["host"]), ("ok", "kiln-fixture.example"))
        self.assertIn(f"--unit={kiln_unit(request['id'])}", launch[-1])
        self.assertIn("--property=AllowedCPUs=2,3,4,5,10,11,12,13", launch[-1])
        self.assertTrue(fetch[-2].endswith("/perf-evidence"))
        self.assertEqual(captured["artifacts"]["//:recipe"]["files"], {
            "language/awfy/hirsel-harness": hashlib.sha256(b"pinned size image").hexdigest(),
            "language/kit.json": hashlib.sha256(b"prepared recipe").hexdigest()})
        replay.assert_called_once_with(self.root, ["receiver"], request["id"])

    def test_board_build_audits_provider_and_materializes_its_subtarget(self):
        provider = '//:core-store-crash-provider'
        shared = f'{provider}[shared]'
        outputs = {f'root{shared}': 'buck-out/shared', f'root{INPUTS}': 'buck-out/inputs'}
        (self.root / '.buckconfig.local').write_text('[hirsel]\nremote_properties = fixture\n')

        def buck(argv, _deadline, **_kwargs):
            from perf_canary_runner import CommandError

            if argv[1] == 'cquery':
                expression = argv[2]
                if '[' in expression:
                    raise CommandError(argv, subprocess.CompletedProcess(
                        argv, 3, '', "expected ')', found ["))
                nodes = {f'root{label}': {'buck.execution_platform': 'root//tools/buck2:pool_fixture'}
                         for label in (provider, INPUTS) if label in expression}
                self.assertEqual(set(nodes), {f'root{provider}', f'root{INPUTS}'})
                return subprocess.CompletedProcess(argv, 0, json.dumps(nodes), '')
            if argv[1] == 'build':
                return subprocess.CompletedProcess(
                    argv, 0, json.dumps({key: value for key, value in outputs.items() if key[4:] in argv}), '')
            return subprocess.CompletedProcess(argv, 0, '', '')

        with patch('perf_canary_runner.command', side_effect=buck):
            result = submit_inputs(self.root, self.root, Deadline(lambda: 0, 1), (INPUTS, shared),
                                   materialize=True, fast_class=False, fetch_registry=False)
        self.assertEqual(result['outputs'], outputs)

    def test_board_prebuild_reuses_canary_inputs_after_a_transient_failure(self):
        from perf_schedule import Schedule
        from perf_schedule_worker import build

        schedule = Schedule(self.root)
        self.addCleanup(schedule.close)
        schedule.select(SHA2, (), self.now, {SHA2: 0}, canonical=(), canary_target=TARGET, canary_sha=SHA2)
        for tick, status in ((self.now, "infrastructure"), (self.now + 61, "ok")):
            request, = schedule.claim(tick)
            self.assertTrue(schedule.start(request["id"], tick))
            result = {"outputs": {"root" + TARGET: ""}, "returncode": 0, "executors": {"Cache": 12, "Re": 2}}
            with (patch("perf_schedule_worker.command"),
                  patch("perf_schedule_worker.submit_inputs",
                        side_effect=OSError("executor unavailable") if status == "infrastructure" else None,
                        return_value=result) as submitted):
                if status == "infrastructure":
                    with self.assertRaisesRegex(OSError, "executor unavailable"):
                        build(request, self.root, self.root, None)
                    outcome, detail = "infrastructure", {"reason": "executor unavailable"}
                else:
                    outcome, detail = build(request, self.root, self.root, None)
                    self.assertEqual(detail["artifacts"][TARGET]["execution"]["executors"], {"Cache": 12, "Re": 2})
                positional, options = submitted.call_args
                self.assertEqual(positional[-1], [TARGET])
                self.assertEqual((options["materialize"], options["fast_class"]), (False, True))
            self.assertEqual(outcome, status)
            schedule.finish(request["id"], outcome, tick + 1, detail)
            schedule.select(SHA2, (), tick + 2, {SHA2: 0}, canonical=(), canary_target=TARGET, canary_sha=SHA2)
        self.assertEqual(schedule.claim(self.now + 122), [])

    def test_board_prebuild_builds_the_newest_canary_green_head_not_the_newest_green_head(self):
        from perf_schedule import Schedule

        schedule = Schedule(self.root)
        self.addCleanup(schedule.close)
        # SHA2 is green on the toolchain and red on its canary inputs; SHA1 is green on both.
        schedule.select(SHA2, (), self.now, {SHA2: 0, SHA1: 1}, canonical=(), canary_target=TARGET, canary_sha=SHA1)
        request, = schedule.claim(self.now)
        self.assertEqual((request["phase"], request["sha"]), ("canary-prebuild", SHA1))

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

    def test_common_feed_keeps_qualified_rows_and_initial_acquisition_times(self):
        from uuid import UUID

        from perf_canary_feed import publish

        starts = "2026-11-30T08:13:11.100001Z"
        ends = "2026-11-30T08:13:11.100019Z"
        found = fixture()
        found["towers"] |= {"started_at": starts, "measured_at": ends}
        del found["elf"]
        found["compile"] |= {"observed": "stale"}
        report = self.report(SHA1, found) | {
            "contract": "e" * 64, "trigger": "hourly", "reason": None,
            "host": {"host": "fixture-05", "cpu_model": "fixture i9", "affinity": [8, 10],
                     "reserved": [8, 9, 10, 11], "kernel": "6.17"}}
        ticket = {"attempt_id": str(UUID(int=1)), "suite": "canary", "shard": "main",
                  "purpose": "ordinary", "commit": SHA1, "host_class": "kiln-i9-p",
                  "catalog_revision": "c" * 64, "cohort": "fixture-05"}
        events = self.root / "feed"
        publish(report, ticket, PLAN, events, "/evidence/canary")
        saved = {path.name: path.read_bytes() for path in events.iterdir()}
        publish(report, ticket, PLAN, events, "/evidence/canary")
        self.assertEqual(saved, {path.name: path.read_bytes() for path in events.iterdir()})
        documents = {event["kind"]: event for event in map(json.loads, saved.values())}
        sample = documents["sample"]
        self.assertEqual((sample["row"], sample["started_at"], sample["measured_at"], sample["metrics"]),
                         ("towers", starts, ends, {"instructions": {"value": 1_000_000, "unit": "instructions:u"}}))
        self.assertEqual(documents["finish"]["sample_event_ids"], [sample["event_id"]])
        self.assertEqual(documents["finish"]["disposition"], "failed")

    def test_board_import_counts_non_ok_attempts_and_replays_undelivered_samples(self):
        from perf_board.catalog import Catalog
        from perf_board.live import canary_pending
        from perf_board.store import Store as BoardStore
        from perf_canary_feed import catalog

        contract = "e" * 64
        self.seed(contract)
        host = {"host": "fixture-05", "cpu_model": "fixture i9", "affinity": [8, 10],
                "reserved": [8, 9, 10, 11], "kernel": "6.17"}
        shard = {"kind": "perf", "hosts": ["fixture"], "rows": catalog(PLAN)}
        board_catalog = Catalog({"hosts": {"fixture": {}}, "suites": {"canary": {
            "owner": "canary", "shards": {"main": shard}}}})
        briefs = self.root / "briefs"
        board = BoardStore(self.root / "board")
        for failure in ("host-deferred", "not-ready"):
            report = self.report(SHA2, {}, failure=failure, contract=contract) | {"host": None, "reason": failure}
            entry.receive(briefs, {"type": "run", "report": report})

        def ingest():
            with (patch("perf_board.live.subprocess.check_output", return_value=f"{SHA1}\n{SHA2}\n"),
                  patch("perf_canary_feed.specs", return_value=PLAN)):
                canary_pending(board, board_catalog, self.root, briefs, START)

        def streak():
            with board.snapshot() as db:
                from perf_board.reader import snapshot

                scope, = snapshot(db, board_catalog, board._terminal)["scopes"]
                return scope["non_ok_streak"]

        ingest()
        self.assertEqual(streak(), {"not-ready": 1, "deferred": 1})
        incomplete = self.report(SHA2, {}, contract=contract)
        entry.receive(briefs, {"type": "run", "report": incomplete | {
            "host": None, "reason": None, "status": "incomplete"}})
        ingest()
        self.assertEqual(streak(), {"partial": 1, "not-ready": 1, "deferred": 1})
        measured = fixture()
        for row in measured.values():
            row.update(started_at=utc(self.now - 1), measured_at=utc(self.now))
        green = self.report(SHA2, measured, contract=contract) | {"host": host, "reason": None,
                                             "oldest_undelivered": utc(START)}
        entry.receive(briefs, {"type": "run", "report": green})
        submit = board.submit

        def interrupt(owner, raw):
            if json.loads(raw)["kind"] == "sample":
                raise OSError("receiver interrupted")
            return submit(owner, raw)

        with patch.object(board, "submit", side_effect=interrupt):
            with self.assertRaisesRegex(OSError, "receiver interrupted"):
                ingest()
        self.assertEqual(streak(), {"undelivered": 1, "partial": 1, "not-ready": 1, "deferred": 1})
        ingest()
        self.assertEqual(streak(), {})
        inbox = briefs / "fast-perf-canary/perf-inbox"
        self.assertEqual(list(inbox.glob("*.json")), [])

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

    def test_far_behind_green_selects_tip(self):
        shas = [f'{index:040x}' for index in range(61)]
        successors = shas[1:]
        state = {'green': {'sha': shas[0]}}
        for trigger in ('hourly', 'pending'):
            with self.subTest(trigger=trigger):
                self.assertEqual(select_candidate(shas[-1], successors, state, trigger),
                                 {'sha': shas[-1], 'distance': len(successors)})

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
        canary = destination / 'fast-perf-canary'
        self.assertEqual(read_json(canary / 'perf-inbox' / f'{report["id"]}.json'), report)
        entry.deliver(self.store, transport, clock=lambda: 20, wall=lambda: self.now)
        self.assertEqual(self.store.deliveries(), [])
        for lane in ('verification', 'store-runner'):
            files = list((destination / 'fast-perf-canary' / 'alerts' / lane).glob('*.json'))
            self.assertEqual(len(files), 1)
            self.assertFalse((files[0].parent / 'acknowledged').exists())
            entry.acknowledge(destination, lane, files[0].stem)
            self.assertTrue((files[0].parent / 'acknowledged' / files[0].name).is_file())

    def test_diagnostic_delivery_keeps_only_nightly_candidates_in_the_feed_inbox(self):
        first = self.store.publish(self.report(SHA1))
        newest = self.store.publish(self.report(SHA2))
        diagnostic = self.store.publish(self.report(SHA1, kind='historical'))
        destination = self.root / 'briefs'
        for report in (newest, first, diagnostic):
            entry.receive(destination, {'type': 'run', 'report': report})
        inbox = destination / 'fast-perf-canary/perf-inbox'
        self.assertEqual({p.stem for p in inbox.glob('*.json')}, {first['id'], newest['id']})
        for report in (newest, first, diagnostic):
            path = destination / 'fast-perf-canary/runs' / report['id'] / 'canary.json'
            self.assertEqual(read_json(path), report)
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
        self.assertEqual(launched, [(0, shas[0]), (1, shas[-1])])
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

    def test_unbuildable_tip_waits_for_a_new_tip(self):
        shas = [f'{0xa0 + index:040x}' for index in range(26)]
        git = FakeGit(self.root / 'main', history=shas)
        c, measured = self.measuring(git)
        self.ready(shas[-2])
        c.prebuilder = lambda *args: self.fail('a known unbuildable tip cannot be retried')
        self.store.prebuild(build_key(shas[-1], TARGET), sha=shas[-1], target=TARGET, status='unbuildable',
                            submitted=self.now, reason='deterministic link failure')
        write_json(c.active, c.new('hourly', 'main'))
        c.work()
        final = read_json(self.root / 'current/canary.json')
        self.assertEqual((final['candidate_sha'], final['status']), (shas[-1], 'build-failure'))
        self.assertEqual(measured, [])
        self.assertIsNone(select_candidate(shas[-1], shas, self.store.state(), 'hourly'))
        self.assertEqual(select_candidate(SHA3, [*shas, SHA3], self.store.state(), 'hourly')['sha'], SHA3)

    def test_projection_bootstrap_loop_releases_the_pinned_candidate(self):
        git = FakeGit(self.root / 'main', history=[SHA2, SHA3])
        c, _ = self.measuring(git)
        c.prebuilder = lambda slot, sha, target, work, deadline: submit_inputs(
            git.checkout, work, deadline, target, materialize=False)
        self.store.pin(SHA2)
        missing = (
            f"FileNotFoundError: [Errno 2] No such file or directory: "
            f"'{git.checkout}/.buck2/config-projections.json'\n"
            f"ValueError: {git.checkout}/tools/toolchain-dist/product.hcfg: cannot read RE config "
            f"projections in {git.checkout}/.buck2/config-projections.json. "
            "Run `python3 tools/buck2/project_config.py`.\n"
        )
        for stderr, status in (("remote cache unavailable", "deferred"), (missing, "unbuildable")):
            with self.subTest(status=status):
                with patch("perf_canary_runner.subprocess.run", side_effect=[
                    subprocess.CompletedProcess([], 0, "", ""),
                    subprocess.CompletedProcess([], 1, "", stderr),
                ]):
                    build = c.prebuild(0, SHA2, TARGET)
                self.assertEqual(build["status"], status, build["reason"])
                selection = select_candidate(SHA3, [SHA2, SHA3], self.store.state(), "hourly")
                self.assertEqual(selection["sha"], SHA2 if status == "deferred" else SHA3)

    def test_materialized_place_recipe_preserves_the_probe_inputs(self):
        checkout, work = self.root / 'main', self.root / 'run'
        built, prepared = checkout / 'built', self.root / 'prepared'
        built.mkdir(parents=True)
        work.mkdir()
        (prepared / 'cas').mkdir(parents=True)
        (prepared / 'cas/object').write_bytes(b'assembly object')
        (prepared / 'recipe').write_text('expected recipe\n')
        (prepared / 'code').symlink_to('cas', target_is_directory=True)
        with tarfile.open(built / 'place-recipe.tar.gz', 'w:gz') as tar:
            tar.add(prepared, arcname='.')

        def inspect(_driver, bundle, _scratch, _deadline, _checkout):
            self.assertEqual((bundle / 'place-recipe/recipe').read_text(), 'expected recipe\n')
            self.assertEqual((bundle / 'place-recipe/code/object').read_bytes(), b'assembly object')
            return {}

        with (patch('perf_canary_runner.submit_inputs', return_value={'outputs': {TARGET: 'built'}}),
              patch('perf_canary_runner.load_plan'),
              patch('perf_canary_runner.stage', side_effect=inspect)):
            build_bundle(checkout, self.root, work, Deadline(time.monotonic, time.monotonic() + 10))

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

    def test_qualifying_row_reports_the_measured_value(self):
        git = FakeGit(self.root / 'main')
        c, _ = self.measuring(git)
        row_id = 'structures/hashmap/get_hit/100k'
        spec = RICHARDS | {'id': row_id, 'selector': row_id, 'group': 'structures'}
        self.candidate(git, [*PLAN, spec])
        observed = richards(2_134_567) | {'row': row_id}
        self.observed[row_id] = observed
        self.ready(SHA2)
        write_json(c.active, c.new('hourly', 'main'))
        c.work()

        current = self.root / 'current'
        final = read_json(current / 'canary.json')
        row = next(row for row in final['rows'] if row['row'] == row_id)
        count = observed['metrics']['instructions']['value']
        units = spec['metrics'][0]['units']
        expected = f'| {row_id} | {count:,} {units} | — | — | qualifying 1/3 |'
        with self.subTest(format='Markdown'):
            self.assertIn(expected, (current / 'CURRENT-CANARY.md').read_text().splitlines())
        with self.subTest(format='JSON'):
            self.assertEqual(row['metrics'], {'instructions': [count, observed['work']]})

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
