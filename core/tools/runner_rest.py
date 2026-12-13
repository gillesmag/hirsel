"""L31 no_secret_at_rest and L68 jwt_no_token_at_rest (RUNNER-SPEC §8, §15.10): byte searches
of a disk store after credential-bound calls.

L68: 
Each run mints a fresh P-256 key and an ES256 token with openssl, with hand-written claims and a
random marker claim. After the harness's bound calls and checkpoint, no file in the store
directory, and nothing the harness printed, holds the token's payload or signature segment, the
marker, or the key's x or y (base64url or raw).
"""
import base64
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import tempfile
import time

from case_progress import run_case
from store_crash_tests import CRASH_LIMIT, checked, run_crashes
from store_tests import place_fixture


def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b'=').decode('ascii')


def der_ints(der):
    """The two INTEGERs of a DER ECDSA-Sig-Value (RFC 3279), as 32-byte big-endian values."""
    assert der[0] == 0x30
    at = 3 if der[1] & 0x80 else 2
    out = []
    for _ in range(2):
        assert der[at] == 0x02
        size = der[at + 1]
        out.append(int.from_bytes(der[at + 2:at + 2 + size], 'big').to_bytes(32, 'big'))
        at += 2 + size
    return out


def mint(work):
    """A JWKS document, the token, and the byte strings L68 searches for."""
    key = work / 'l68-key.pem'
    subprocess.run(['openssl', 'genpkey', '-algorithm', 'EC', '-pkeyopt', 'ec_paramgen_curve:P-256', '-out', str(key)],
                   check=True, capture_output=True)
    spki = subprocess.run(['openssl', 'pkey', '-in', str(key), '-pubout', '-outform', 'DER'],
                          check=True, capture_output=True).stdout
    point = spki[-65:]
    assert point[0] == 0x04
    x, y = point[1:33], point[33:]
    jwks = json.dumps({'keys': [{'kty': 'EC', 'crv': 'P-256', 'kid': 'l68', 'use': 'sig', 'alg': 'ES256',
                                 'x': b64(x), 'y': b64(y)}]}, separators=(',', ':'))
    marker = os.urandom(16).hex()
    claims = {'iss': 'https://issuer.example', 'aud': 'place-a', 'sub': 'user-42',
              'exp': int(time.time()) + 600, 'l68': marker}
    header = b64(json.dumps({'alg': 'ES256', 'kid': 'l68'}, separators=(',', ':')).encode())
    payload = b64(json.dumps(claims, separators=(',', ':')).encode())
    der = subprocess.run(['openssl', 'pkeyutl', '-sign', '-inkey', str(key), '-digest', 'sha256', '-rawin'],
                         input=f'{header}.{payload}'.encode(), check=True, capture_output=True).stdout
    r, s = der_ints(der)
    signature = b64(r + s)
    key.unlink()
    needles = {'payload': payload.encode(), 'signature': signature.encode(), 'marker': marker.encode(),
               'x': b64(x).encode(), 'y': b64(y).encode(), 'x_raw': x, 'y_raw': y}
    return jwks, f'{header}.{payload}.{signature}', needles


def no_jwt_at_rest(args, work, engine, selection, row):
    name = 'no_jwt_at_rest'
    directory = work / f'{name}-{engine}-disk'
    directory.mkdir()
    binary = work / f'{name}-{engine}'
    package = place_fixture(work / f'{name}-{engine}-package', json.loads(selection.read_text()),
                            'hirsel.ai/store_crash@1/runner_crash/no_jwt_at_rest')
    command = [str(args.compiler.resolve()), 'build', *package, '--source-core',
               '--source-std', '--backend', engine,
               '--runtime', str(args.runtime.resolve()), '--store', str(work / f'l68-objects-{engine}'),
               '--set', f'build.root_limit={64 * 1024 * 1024}', '--dir', str(directory), '-o', str(binary),
               '--grant', 'Clock', '--grant', 'Tasks', '--grant', 'Random', '--grant', 'Telemetry',
               '--grant', 'Net=Listen 127.0.0.0/8 0-65535;Connect 127.0.0.0/8 0-65535']
    if args.cc:
        command += ['--cc', str(args.cc.resolve())]
    checked(command, os.environ, engine=engine, case=f'{name}:build')
    jwks, token, needles = mint(work)
    ran = run_case(name, engine, [str(binary), jwks, token], capture_output=True)
    files = [p for p in directory.rglob('*') if p.is_file()]
    found = sorted(f'{p.relative_to(directory)}:{what}' for p in files for what, needle in needles.items()
                   if needle in p.read_bytes())
    logged = sorted(what for what, needle in needles.items() if needle in ran.stdout or needle in ran.stderr)
    passed = ran.returncode == 0 and bool(files) and not found and not logged
    row(engine=engine, law=name, passed=passed,
        result={'exit': ran.returncode, 'files': len(files), 'matches': found, 'logged': logged,
                'stderr': ran.stderr.decode('utf-8', 'replace')[-2000:]})


def no_secret_at_rest(args, work, engine, selection, row):
    name = 'no_secret_at_rest'
    directory = work / f'{name}-{engine}-disk'
    directory.mkdir()
    binary = work / f'{name}-{engine}'
    package = place_fixture(work / f'{name}-{engine}-package', json.loads(selection.read_text()),
                            'hirsel.ai/store_crash@1/runner_crash/no_secret_at_rest')
    command = [str(args.compiler.resolve()), 'build', *package, '--source-core',
               '--source-std', '--backend', engine,
               '--runtime', str(args.runtime.resolve()), '--store', str(work / f'l31-objects-{engine}'),
               '--set', f'build.root_limit={64 * 1024 * 1024}', '--dir', str(directory), '-o', str(binary),
               '--grant', 'Clock', '--grant', 'Tasks', '--grant', 'Random', '--grant', 'Telemetry',
               '--grant', 'Net=Listen 127.0.0.0/8 0-65535;Connect 127.0.0.0/8 0-65535']
    if args.cc:
        command += ['--cc', str(args.cc.resolve())]
    checked(command, os.environ, engine=engine, case=f'{name}:build')
    nonce = os.urandom(16)
    encoded = base64.b64encode(nonce).decode('ascii')
    ran = run_case(name, engine, [str(binary), encoded], capture_output=True, text=True)
    files = [p for p in directory.rglob('*') if p.is_file()]
    found = sorted(str(p.relative_to(directory)) for p in files if nonce in p.read_bytes())
    passed = ran.returncode == 0 and bool(files) and not found
    row(engine=engine, law='no_secret_at_rest', passed=passed,
        result={'exit': ran.returncode, 'files': len(files), 'matches': found, 'stderr': ran.stderr})


def crash_part(args, root, work, engine, name, inputs_path, stop_cases, part):
    build = work / name
    build.mkdir()
    cases = {
        'deadline': ('hirsel.ai/store_crash@1/runner_crash/stop_main', (), (args.stop_case,) if args.stop_case else stop_cases),
        'activation': ('hirsel.ai/store_crash@1/runner_crash/main', ('runner-activation', 'runner-activation-genesis'),
                       ('runner-unavailable-genesis', 'runner-unavailable-install')),
        'l61-crash': ('runner@1/runner/staged_crash_main', (), ('l61-before-release', 'l61-before-flush')),
        'l61-staged': ('runner@1/runner/staged_crash_main', (), ('l61-before-release', 'l61-before-flush')),
    }
    rows = []
    if part in cases:
        entry, scenarios, count_only = cases[part]
        # Operated-Place crash fixtures fund the Directory Store floor, Front Unit,
        # Serve Unit (including its own default 16 MiB launch n_place registration),
        # and (for deadline) two 1 MiB socket client workers (~81-83 MiB total).
        limit = 128 * 1024 * 1024 if part in ('activation', 'deadline') else CRASH_LIMIT
        rows.extend(run_crashes(root, args.compiler, args.crash_runtime, args.cc, inputs_path, build, engine,
                                entry=entry, adapter='runner_crash.c', scenarios=scenarios, count_only=count_only, limit=limit))
    if part in ('l61-crash', 'l61-events'):
        event_build = build / 'events'
        event_build.mkdir()
        rows.extend(run_crashes(root, args.compiler, args.crash_runtime, args.cc, inputs_path,
                                event_build, engine, entry='runner@1/runner/event_crash_main',
                                adapter='runner_crash.c', receipts=True, scenarios=('event-before-ack', 'event-after-ack')))
    if part in ('l61-crash', 'l61-sessions'):
        sessions = build / 'sessions'
        sessions.mkdir()
        rows.extend(run_crashes(root, args.compiler, args.crash_runtime, args.cc, inputs_path,
                                sessions, engine, entry='runner@1/runner/session_crash_main',
                                adapter='runner_crash.c', receipts=True,
                                scenarios=('session-before-connect', 'session-after-connect',
                                           'session-during-disconnect', 'session-after-disconnect',
                                           'session-during-orphan')))
    return rows


CALLS = ('atomic_migration', 'serve_bounded_and_settled', 'duplicate_own_reply', 'release_digest', 'ready_after_activation', 'drain_answers_once', 'drain_reopened', 'lag_window', 'calls_two_streams', 'calls_group_version', 'calls_joiners', 'calls_duplicate', 'anonymous_fresh', 'granted_copied', 'bind_granted', 'calls_refusals',
         'calls_runs_once', 'calls_session_charge', 'calls_store_refusal', 'calls_one_outcome_per_send', 'calls_deadline_held', 'calls_deadline_hung', 'calls_held_head', 'calls_retired_head', 'calls_session_mismatch', 'subs_wired', 'query_as_caller', 'publisher_never_blocks', 'repair_delivered',
         'local_one_head', 'local_route_during_unload', 'local_idle_unload', 'local_reopen_keeps')
NATIVE_ENGINES = ('cranelift', 'llvm')
ADMISSION_STATE_LAWS = ('unread_client', 'hello_and_slots', 'join_cleanup', 'full_head_waits')
ADMISSION_DURABLE_LAWS = ('gone_slot_v5', 'request_mismatch_wire', 'history_below_latest',
                          'reply_over_done_max', 'wire_replacement_generation')
ADMISSION_PART_GROUPS = {
    'r1-admission-state': ADMISSION_STATE_LAWS,
    'r1-admission-durable': ADMISSION_DURABLE_LAWS,
    'r1-admission-args': ('call_argument_bounds', 'call_argument_crash_recovery', 'call_reply_bounds', 'after_publication'),
    'r1-admission-release': ('dropped_keeps_outcomes', 'removal_waits_for_writer',
                             'repair_coalesced', 'repair_one_unsent', 'join_waits'),
}
SUBS_PART_NAMES = ('r1-subs-a', 'r1-subs-b')
# Fixed groups balanced by measured release evaluator time per law.
FAST_EVAL_CALL_GROUPS = (
    ('duplicate_own_reply', 'repair_delivered'),
    ('query_as_caller', 'release_digest', 'subs_wired'),
    ('calls_held_head', 'granted_copied', 'publisher_never_blocks'),
    ('bind_granted', 'calls_runs_once', 'drain_answers_once'),
    ('anonymous_fresh', 'calls_deadline_held', 'calls_duplicate'),
    ('calls_group_version', 'calls_joiners', 'serve_bounded_and_settled'),
    ('calls_one_outcome_per_send', 'calls_retired_head', 'calls_store_refusal'),
    ('calls_deadline_hung', 'calls_session_mismatch', 'calls_two_streams'),
)
EVAL_CALL_PARTS = {
    **{f'r1-calls-eval-{index}': laws for index, laws in enumerate(FAST_EVAL_CALL_GROUPS, 1)},
    'r1-calls-eval-refusals': ('calls_refusals',),
    'r1-calls-eval-charge': ('calls_session_charge',),
}
R1_CRASH_LAWS = {
    'deadline': 'one_drain_deadline',
    'activation': 'atomic_activation',
    'l61-staged': 'release_after_durable_sigkill_staged',
    'l61-events': 'release_after_durable_sigkill_events',
    'l61-sessions': 'release_after_durable_sigkill_sessions',
}
# The Runner Front's laws (NW-FR3): every `@test` in runner-front-<name>-law.hirsel, run by
# `hirsel test core/programs/runner` so each keeps its package grants, root limit and Secret.
# `--part front-<name>` runs one file. FRONT_GROUPS (file, group, engine) sets laws apart on one
# engine: `--part front-<name>-<group>` runs the group, and `--part front-<name>` leaves it out on
# that engine, so an evaluator known red names one cause and a slow law gets its own leaf.
FRONT_FILES = ('h2', 'h3', 'route', 'edge', 'fairness', 'row', 'h3-early', 'link')
FRONT_ENGINES = ('evaluator', 'cranelift')
# The capability types the evaluator models for a test (hirsel-core-driver test_eval.rs
# MODEL_GRANTS, docs/spec/cli.md "Test engines"). A law that takes another never runs on the
# evaluator: it is in no evaluator leaf, and a file with no other law has none.
EVALUATOR_GRANTS = frozenset({'Clock', 'Random', 'Tasks'})
# threads: the evaluator runs each task on a thread with a 16 MiB stack, counted against the 4 GiB
# memory limit (hirsel-guard's RLIMIT_DATA), so these laws' few hundred live tasks stop it with
# HostMemory.
# idle: one law that takes about 370 s on the evaluator, alone so its file's leaf stays under 5 min
# (about 5 s on Cranelift and LLVM, where a served port indexes its queued calls and notices).
FRONT_GROUPS = {
    ('h3', 'threads', 'evaluator'): ('front_h3_edge_cold_stream_wave',),
    ('edge', 'threads', 'evaluator'): ('edge_slim_idle_connections_and_cap',),
    ('edge', 'idle', 'evaluator'): ('edge_h2_serves_10000_idle_connections',),
    ('edge', 'idle', 'cranelift'): ('edge_h2_serves_10000_idle_connections',),
}
EVAL_ONLY_PARTS = frozenset({
    'r0-eval', 'r0-eval-session', 'r0-eval-laws', 'r0-eval-l12', 'r0-eval-l10',
    'r1-admission', *ADMISSION_PART_GROUPS, 'r1-subs', *SUBS_PART_NAMES,
    'r1-calls-eval', *EVAL_CALL_PARTS,
})
ALL_PARTS = (
    'r0', 'r1', 'wire', 'session', 'admission', 'socket', 'calls', 'deadline', 'activation',
    'l61-crash', 'l61-staged', 'l61-events', 'l61-sessions', 'rc1', 'rc1-secret', 'rc1-jwt',
    'host', 'idle-stop', 'idle-stop-core', 'wake-report', 'shared-views',
    'r0-eval', 'r0-eval-session', 'r0-eval-laws', 'r0-eval-l12', 'r0-eval-l10',
    'r0-l12', 'r0-l12-shared', 'r0-l12-fresh',
    'r0-p19', 'r0-p19-shared', 'r0-p19-fresh',
    'r0-rss', 'r0-l20', 'r0-l20-cover', 'r0-l20-tail',
    'r0-crash', 'r0-crash-cross', 'r0-crash-order',
    'r1-admission', *ADMISSION_PART_GROUPS, 'r1-subs', *SUBS_PART_NAMES,
    'r1-calls-eval', *EVAL_CALL_PARTS,
    'r1-calls-persistent', 'r1-calls-counts', 'r1-calls-placement', 'r1-calls-native', 'r1-crash',
    'front', *(f'front-{name}' for name in FRONT_FILES), *(f'front-{n}-{g}' for n, g, _ in FRONT_GROUPS),
)


def split_subs(subs):
    mid = (len(subs) + 1) // 2
    return {'r1-subs-a': subs[:mid], 'r1-subs-b': subs[mid:]}


def case_refusal(part, cases, partitions, calls):
    """Why `--case` cannot narrow `--part`, or None. A selector outside the part fails loudly."""
    laws = {law for _, law in partitions.get(part, ())}
    if unknown := sorted(set(cases) - laws):
        return f'--case {", ".join(unknown)} names no law of --part {part}; its laws: {", ".join(sorted(laws))}'
    if laws - set(cases) and not set(cases) <= set(calls):
        return f'--part {part} narrows only to call laws; run it whole'
    return None


def build_partitions(session_laws, laws, subs, calls, persistent_calls, counts, placement_observers):
    r0_eval_session = ('shared_view_once', *session_laws, 'frame_vectors_current', 'frame_vectors', 'live_byte_grant')
    r0_eval_laws = (*laws, 'p19_place_twice')
    r0_native = {
        'r0-l12-shared': ('l12', 'l12_permuted'),
        'r0-l12-fresh': ('shared_view_once', 'l12_permuted_fresh'),
        'r0-p19-shared': ('p19',),
        'r0-p19-fresh': ('p19_fresh',),
        'r0-rss': ('l4_peak_retained',),
        'r0-l20-cover': ('l20_cover_only_retention',),
        'r0-l20-tail': ('l20_tail_retention',),
        'r0-crash-cross': ('l1_crash_cross',),
        'r0-crash-order': ('l1_crash_order',),
    }
    r0_partition = {
        'r0-eval-session': tuple(('evaluator', item) for item in r0_eval_session),
        'r0-eval-laws': tuple(('evaluator', item) for item in r0_eval_laws),
        'r0-eval-l12': (('evaluator', 'l12'), ('evaluator', 'l12_revision')),
        'r0-eval-l10': (('evaluator', 'l10_e_only'),),
        **{part: tuple((eng, item) for eng in NATIVE_ENGINES for item in items)
           for part, items in r0_native.items()},
    }
    subs_parts = split_subs(subs)
    r1_persistent = tuple(n for n in calls if n in persistent_calls)
    r1_counts = tuple(n for n in calls if n in counts)
    r1_placement = tuple(n for n in calls if n in placement_observers)
    r1_partition = {
        'r1-admission-state': (*(('evaluator', n) for n in ADMISSION_PART_GROUPS['r1-admission-state']),
                               ('checker', 'mint_waits')),
        **{part: tuple(('evaluator', n) for n in names)
           for part, names in ADMISSION_PART_GROUPS.items() if part != 'r1-admission-state'},
        **{part: tuple(('evaluator', name) for name in names) for part, names in subs_parts.items()},
        **{part: tuple(('evaluator', name) for name in names) for part, names in EVAL_CALL_PARTS.items()},
        'r1-calls-persistent': (*(('evaluator', name) for name in r1_persistent),
                                *(('cranelift', name) for name in r1_persistent if name in placement_observers)),
        'r1-calls-counts': tuple((eng, name) for eng in NATIVE_ENGINES for name in r1_counts),
        'r1-calls-placement': tuple(
            (eng, name) for eng in NATIVE_ENGINES for name in r1_placement
            if not (eng == 'cranelift' and name in persistent_calls)
        ),
        'idle-stop-core': tuple((eng, 'idle_stop_core') for eng in NATIVE_ENGINES),
        'wake-report': tuple((eng, 'wake_report') for eng in NATIVE_ENGINES),
        **{part: tuple((eng, law) for eng in NATIVE_ENGINES) for part, law in R1_CRASH_LAWS.items()},
        'rc1-secret': tuple((eng, 'no_secret_at_rest') for eng in NATIVE_ENGINES),
        'rc1-jwt': tuple((eng, 'no_jwt_at_rest') for eng in NATIVE_ENGINES),
    }
    return r0_partition, r1_partition


FRONT_TEST = re.compile(r'^@test\n(?:pub )?fn ([a-z_0-9]+)\(([^)]*)\)', re.M)


def front_laws(root, name):
    """Each `@test` law of runner-front-<name>-law.hirsel, in source order, with the
    capability types of its parameters."""
    text = (root / f'core/programs/runner/runner-front-{name}-law.hirsel').read_text()
    return {law: frozenset(p.split(':')[1].strip() for p in params.split(',') if p.strip())
            for law, params in FRONT_TEST.findall(text)}


def front_selection(root, part, cases, engine):
    """(file, law) pairs `--part` runs on `engine`, narrowed to `cases` when given. A FRONT_GROUPS
    group runs as its own part; `front-<name>` leaves out the file's groups for `engine`. On the
    evaluator only laws whose parameters are all EVALUATOR_GRANTS run."""
    groups = {f'front-{name}-{group}': (name, laws) for (name, group, _), laws in FRONT_GROUPS.items()}
    if part in groups:
        name, laws = groups[part]
        selected = [(name, law) for law in laws]
    else:
        files = FRONT_FILES if part == 'front' else (part.removeprefix('front-'),)
        apart = set()
        if part != 'front':
            apart = {law for (name, _, eng), laws in FRONT_GROUPS.items() if name in files and eng == engine for law in laws}
        selected = [(name, law) for name in files for law in front_laws(root, name) if law not in apart]
    if engine == 'evaluator':
        grants = {law: g for name in {name for name, _ in selected} for law, g in front_laws(root, name).items()}
        selected = [(name, law) for name, law in selected if grants[law] <= EVALUATOR_GRANTS]
    if cases:
        if unknown := sorted(set(cases) - {law for _, law in selected}):
            raise ValueError(f'--case {", ".join(unknown)} names no law of --part {part} on {engine}')
        selected = [(name, law) for name, law in selected if law in cases]
    return selected


def front_part(args, part):
    """Run the selected Front laws once per engine; each must execute and pass."""
    root = args.root.resolve()
    engines = args.backend or FRONT_ENGINES
    rows = []
    with tempfile.TemporaryDirectory(prefix='hirsel-runner-front-', dir=os.environ.get('HIRSEL_OPERATOR_TEST_ROOT')) as tmp:
        for engine in engines:
            selected = front_selection(root, part, args.case, engine)
            command = [str(args.compiler.resolve()), 'test', str(root / 'core/programs/runner'),
                       '--libraries', str(root / 'core'), '--source-core', '--source-std',
                       '--backend', 'eval' if engine == 'evaluator' else engine,
                       '--store', str(Path(tmp) / engine), '--runtime', str(args.runtime.resolve()),
                       '--json', '-j', '2']
            if engine != 'evaluator':
                command += ['--test-timeout', '300']
            for _, law in selected:
                command += ['--exact', f'runner@1/runner/{law}']
            result = run_case(f'front {part}', engine, command, capture_output=True, text=True)
            try:
                envelope = json.loads(result.stdout)
                body = envelope.get('result') if isinstance(envelope, dict) and envelope.get('v') == 2 else envelope
                tests = {t['definition']: t for t in (body or {}).get('tests', [])}
            except ValueError:
                tests = {}
            for name, law in selected:
                test = tests.get(f'runner@1/runner/{law}')
                passed = test is not None and test.get('source') == 'executed' and test.get('passed') is True
                rows.append(dict(engine=engine, file=name, law=law, passed=passed,
                                 result=test or (result.stdout[-2000:] + result.stderr[-2000:])))
                print(f'{engine} {name} {law}: {"PASS" if passed else "FAIL"}', flush=True)
    if args.report:
        args.report.write_text(json.dumps(rows, indent=2) + '\n')
    for r in rows:
        if not r['passed']:
            print('FAIL', json.dumps(r)[:4000])
    return int(not rows or any(not r['passed'] for r in rows))


def c_compiler(args):
    return args.cc or (Path(os.environ['LLVM_SYS_231_PREFIX']) / 'bin/clang'
                       if 'LLVM_SYS_231_PREFIX' in os.environ else Path(shutil.which('cc')))


def counting_cc(args, root, inputs_path, name, want=0, placement=None):
    """A --cc wrapper that links core/tools/runner_count.c as the program's event sink."""
    cc = c_compiler(args)
    work = inputs_path.parent.absolute()
    support = work / f'count_{name}.o'
    run_case(f'{name}:observer', 'cc', [str(cc), '-c', '-fPIC', str(root / 'core/tools/runner_count.c'),
                    '-I' + str(root / 'crates/hirsel-core-rt/include'), f'-DTRY_SENDS={want or 0}',
                    f'-DSOURCE_MANIFEST_DIR={json.dumps(str(work), ensure_ascii=False)}',
                    f'-DSOURCE_RUNNER_DIR={json.dumps(str((root / "core/programs/runner").resolve()), ensure_ascii=False)}',
                    *([f'-D{placement}'] if placement else []),
                    *(['-DSHARED_VIEW_ONCE'] if name == 'shared_view_once' else []),
                    '-o', str(support)], check=True)
    wrapper = work / f'count_{name}-cc'
    wrapped = ['os_run_with_sources', 'os_run_with_units', 'spawn', 'channel_new',
               'finalizer_begin', 'finalizer_end']
    if placement:
        wrapped.append('send')
    wrapper.write_text('#!/bin/sh\nexec ' + shlex.quote(str(cc)) + ' "$@" '
                       + shlex.quote(str(support)) + ''.join(' -Wl,--wrap=hirsel_core_' + fn for fn in wrapped) + '\n')
    wrapper.chmod(0o755)
    return wrapper
