#!/usr/bin/env python3
"""Run core and std source contract oracles on native engines and the evaluator.
Example: std_native.py --compiler PATH --runtime PATH --filter file --backend both
Confined filesystem cases run on the host, which needs openat2 (Linux >= 5.6).
--engines-agree checks coverage and MEM-30 on Cranelift, LLVM dev and LLVM release.
"""
import argparse
import base64
import contextlib
import dataclasses
from concurrent.futures import Future, ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import socket
import ssl
import struct
import subprocess
import sys
import tempfile
import time
import tomllib

from std_contracts import (Contract, NativeOnly, discover, evaluator_meter, host_parameter, matches_filter,
                           native_meter, reached_sites, test_module, contract_dir_fixture, native_compiler_contract)
from case_progress import Case
# library_sources and wait_load are re-exported for the bench scripts.
from contract_exec import (Evaluator, build_result, command_envelope, first_stop, library_sources,
                           native_build, source_manifest, wait_load)  # noqa: F401

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools'))
from loopback_peer import accept_from

LOOPBACK_RULES = ('Connect 127.0.0.0/8 1-65535', 'Listen 127.0.0.0/8 1-65535', 'Tls *.test 0-65535 System')


def fixture_source(file):
    """A contract file's source, with its generated vectors when it opts in."""
    source = file.read_text()
    if source.startswith('// test-vectors\n'):
        generator = file.parent / 'vectors' / file.stem / 'generate.py'
        source += '\n' + subprocess.check_output([sys.executable, generator], text=True)
    return source


def reviewed_cases(root, contracts):
    for case in contracts:
        if not case.call.endswith('(reviewed)'):
            yield case
            continue
        artifact = os.environ.get('HIRSEL_REVIEWED_HTTP1')
        if artifact:
            rows = json.loads(Path(artifact).read_bytes())
        else:
            rows = json.loads(subprocess.check_output([
                sys.executable, root / 'tools/decoder-fuzz/fixtures.py', 'http1',
                root / 'core/tests/decoder-corpus/http1.json',
            ]))
        if not rows:
            raise ValueError('empty reviewed HTTP projection')
        for row in rows:
            yield dataclasses.replace(case, reviewed_id=row['id'],
                                      reviewed_source=row['source'])


def simulation_support(module, *, queue_bytes=None):
    """Hirsel declarations shared by source-only simulation adapters."""
    return f"""
type ContractSimulationWorker: send {{
    port: Served[NetOp],
    clock: Clock,
    window: u64,
    seed: u64,
    tasks: Tasks,
    network: Net
}}

fn contract_simulation_clock(take input: {module}.world.World) waits {{
    let mut world = take input
    {module}.world.run(mut world)
}}

fn contract_simulation_network(take input: ContractSimulationWorker) waits {{
    let ContractSimulationWorker(port: take port, clock: time, window: window, seed, tasks, network) = take input
    let config = {module}.net.Config(queue_bytes: {queue_bytes if queue_bytes is not None else "window"}, fragment_bytes: window, latency_ns: 0)
    let mut plan = {module}.world.plan(seed)
    let _ = {module}.net.serve(tasks, network, {module}.net.new(config), mut plan, time, take port)
}}

fn start_contract_simulation(tasks: Tasks, window: u64) -> (Net, Clock, Task[()], Task[()]) {{
    start_seeded_simulation(tasks, window, 1)
}}

fn start_seeded_simulation(tasks: Tasks, window: u64, seed: u64) -> (Net, Clock, Task[()], Task[()]) {{
    let (world, time) = {module}.world.new(seed, 0, 0)
    let (network, port) = provide.net(bytes 65536)
    let driver = task.spawn(tasks, bytes 65536, take world, contract_simulation_clock)
    let server = task.spawn(tasks, bytes 4194304,
        ContractSimulationWorker(port: take port, clock: time, window: window, seed, tasks,
            network), contract_simulation_network)
    (network, time, take server, take driver)
}}
"""


def network_adapter(call, expected, module):
    return simulation_support(module) + f"""
@test
pub fn native_contract(tasks: Tasks) -> Result[(), ()] waits {{
    let (network, time, server, driver) = start_contract_simulation(tasks, 8)
    let verdict = {call}
    result.unwrap(task.join(take server))
    result.unwrap(task.join(take driver))
    if verdict == {expected} {{ Ok(()) }} else {{ Error(()) }}
}}
"""


def network_case(case):
    return '(network)' in case.call


def simulated_network_case(case, evaluating=False):
    return network_case(case) and (evaluating or (case.net_grants is None and case.call != 'net_parity(network)'))


def loopback_grants(case):
    return ['--grant', 'Net=' + (case.net_grants or ';'.join(LOOPBACK_RULES)),
            '--grant', 'Clock', '--grant', 'Tasks']


def evaluator_exclusion(case):
    if case.native_only:
        return case.native_only
    # This law creates its own contents; handle 0 of the model world supplies
    # the same empty root as the native fixture, without an OS grant.
    if case.call == 'byte_components(dir)':
        return None
    if not network_case(case):
        parameters, _ = host_parameter(case)
        capabilities = [parameter.split(':')[1] for parameter in parameters.split(',') if parameter]
        host = [kind for kind in capabilities if kind not in ('Tasks', 'Clock', 'Compiler')]
        if host:
            return NativeOnly('host-capability', f"entry takes {', '.join(host)}")
    return None


def still_excluded(marker, report):
    outcome = report.get('outcome')
    if marker.kind == 'budget':
        return outcome == {'kind': 'fault', 'message': 'evaluator instruction budget exhausted'}
    return marker.kind == 'until R8b' and outcome == {'kind': 'stopped', 'name': 'UnitSocket'}

def exec_fixture_digest(profiles):
    """Encode the fixture profiles: one empty argument form, no env, one work directory."""
    def field(data):
        return struct.pack('<I', len(data)) + data

    digest = hashlib.sha256(b'hirsel.exec-policy.v2' + struct.pack('<I', len(profiles)))
    for name, image, pin, argv0, work, terminal in sorted(profiles):
        digest.update(field(name) + field(image) + pin + field(argv0))
        digest.update(struct.pack('<IIIII', 1, 0, 0, 0, 1))
        digest.update(field(b'work') + field(work) + bytes([terminal]))
    return digest.hexdigest()


def exec_fixture(scratch, host):
    """Pin a host executable with a known exit and derive its EXEC-1 approval."""
    image = Path('/usr/bin/true').resolve()
    contents = image.read_bytes()
    pin = hashlib.sha256(contents)
    policy = scratch / 'exec.hcfg'
    policy.write_text(f'exec_v1.Policy(profiles: [("parity", Profile(image: {json.dumps(str(image))}, '
                      f'sha256: "{pin.hexdigest()}", argv0: "true", args: [[]], env: [], '
                      f'dirs: [("work", {json.dumps(str(host))})]))])')

    digest = exec_fixture_digest([(b'parity', os.fsencode(image), pin.digest(), b'true',
                                   os.fsencode(host), False)])
    interpreter = b'none'
    start = struct.unpack_from('<Q', contents, 32)[0]
    stride, count = struct.unpack_from('<HH', contents, 54)
    for at in range(start, start + stride * count, stride):
        if struct.unpack_from('<I', contents, at)[0] == 3:  # ELF64 PT_INTERP
            offset, _, _, length = struct.unpack_from('<QQQQ', contents, at + 8)
            interpreter = contents[offset:offset + length].rstrip(b'\0')
            break
    approval = (f'exec: parity: image {image}, sha256 {pin.hexdigest()}, interpreter '.encode()
                + interpreter + f', policy {digest}\n'.encode())
    return f'Exec={policy} parity', approval


LANES = {'895': 'core-check-895', '910': 'core-check-calls-910', '912': 'core-check-index-912',
         '913': 'core-check-callables-913', '914': 'core-ops-914'}


@contextlib.contextmanager
def https_fixture(root):
    """TLS-2, TL10, TL11 and TL17 use one real peer and literal HTTP/1.1 wire oracles."""
    certs = root / 'crates/hirsel-core-rt/testdata/tls'
    config = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    config.load_cert_chain(certs / 'alpha.pem', certs / 'alpha.key.pem')
    config.set_alpn_protocols(['http/1.1'])
    raw = os.urandom(32)
    token = raw.hex().encode()
    client = Future()

    def exchange(stream, request, response):
        remaining = memoryview(request)
        while remaining:
            data = stream.recv(len(remaining))
            if not data or data != remaining[:len(data)]:
                raise ValueError('HTTPS request differs from the wire oracle')
            remaining = remaining[len(data):]
        stream.sendall(response)

    def refuse(listener):
        # TL11: a refused body secret sends nothing after the handshake.
        connection = accept_from(listener, client.result(), descendants=True)
        with connection, config.wrap_socket(connection, server_side=True) as stream:
            with contextlib.suppress(ssl.SSLError, OSError):
                if stream.recv(1):
                    raise ValueError('a refused request sent bytes')

    def serve(listener):
        connection = accept_from(listener, client.result(), descendants=True)
        # The second connection must not wait for this one's teardown.
        refused = ThreadPoolExecutor(max_workers=1)
        second = refused.submit(refuse, listener)
        refused.shutdown(wait=False)
        with connection, config.wrap_socket(connection, server_side=True) as stream:
            if stream.selected_alpn_protocol() != 'http/1.1':
                raise ValueError('HTTPS client did not negotiate HTTP/1.1')
            exchange(stream, b'POST /upload HTTP/1.1\r\nHost: alpha.test\r\nContent-Length: 5\r\n\r\nhello',
                     b'HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nworld\r\n0\r\n\r\n')
            # WHATWG URL 5.2 by hand: the sealed "a b+c&d=e%f" and 0xFF is
            # a+b%2Bc%26d%3De%25f%FF (22 bytes); the hex token is unchanged.
            # Content-Length: 39 + 64 + 15 + 22 = 140; the chunk is 2 + 22 = 0x18.
            ok = b'HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok'
            exchange(stream, b'POST /token HTTP/1.1\r\nHost: alpha.test\r\nContent-Type: application/x-www-form-urlencoded'
                     b'\r\nContent-Length: 140\r\n\r\ngrant_type=refresh_token&refresh_token=' + token
                     + b'&client_secret=a+b%2Bc%26d%3De%25f%FF', ok)
            exchange(stream, b'POST /chunk HTTP/1.1\r\nHost: alpha.test\r\nTransfer-Encoding: chunked\r\n\r\n'
                     b'18\r\nv=a+b%2Bc%26d%3De%25f%FF\r\n0\r\n\r\n', ok)
            exchange(stream, b'POST /json HTTP/1.1\r\nHost: alpha.test\r\nAuthorization: Bearer ' + token
                     + b'\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{"ok":true}', ok)
            exchange(stream, b'GET /reject HTTP/1.1\r\nHost: alpha.test\r\nAuthorization: Bearer ' + token
                     + b'\r\nX-Trace: enabled\r\nX-Second: ' + token + b'\r\nContent-Length: 0\r\n\r\n',
                     b'HTTP/1.1 200 OK\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n')
            with contextlib.suppress(OSError):
                stream.unwrap().close()
        second.result()

    with socket.socket() as listener, ThreadPoolExecutor(max_workers=1) as executor:
        listener.bind(('127.0.0.1', 0))
        listener.listen()
        peer = executor.submit(serve, listener)
        try:
            yield listener.getsockname()[1], (certs / 'ca.pem').resolve(), raw, token, peer, client
        finally:
            client.cancel()
            listener.shutdown(socket.SHUT_RDWR)


def https_observation(case, result, guest_output, tape, raw, token, peer):
    sealed = tape.read_bytes() if tape.is_file() else b''
    for value in (raw, token):
        for form in (value, base64.b64encode(value)):
            if any(form in output for output in (result.stdout, result.stderr, *guest_output, sealed)):
                return bool(sealed), 'a Secret representation escaped'
    ran, cause = entry_observation(case, result, guest_output)
    if not ran or cause:
        return ran and bool(sealed), cause
    if not sealed:
        return False, 'HTTPS run did not record a tape'
    try:
        peer.result()
    except (OSError, ValueError) as error:
        return True, str(error)
    return True, None


def entry_observation(case, result, guest_output):
    try:
        envelope = command_envelope(result, 'run')
    except ValueError as error:
        return False, str(error)
    reply = envelope.get('result') or {}
    product = reply.get('build') or {}
    refusal = (envelope.get('error') or {}).get('message')
    if not isinstance(product, dict):
        return False, f'run reported an invalid build result: {product!r}'
    if not product.get('native'):
        return False, refusal or first_stop(product)
    guest = reply.get('guest')
    if guest is None:
        return False, refusal or 'guest did not run'
    if not isinstance(guest, dict) or not {'exit', 'signal'} <= guest.keys():
        return False, f'run reported an invalid guest outcome: {guest!r}'
    exit_code, signal = guest['exit'], guest['signal']
    # A forwarded guest failure has a top-level refusal and diagnostics, but
    # still supplies a real guest status and streams to compare to the oracle.
    if type(exit_code) is int and 0 <= exit_code <= 255 and signal is None:
        status = exit_code
    elif exit_code is None and type(signal) is int and signal > 0:
        status = 128 + signal
    else:
        return False, f'run reported an invalid guest outcome: {guest!r}'
    if status != result.returncode:
        return True, f'run exited {result.returncode} but reported guest exit {status}'
    return True, observation(case, subprocess.CompletedProcess([], status, *guest_output))


def wrapper(case, port=None, metering=False):
    # The adapter lives in the original module, so private helpers remain private.
    call = 'reviewed_input()' if case.reviewed_id is not None else case.call
    call = call.replace('(dir)', '(native_dir)').replace('(out)', '(native_out)').replace('(err)', '(native_err)').replace('(clock)', '(native_clock)').replace('(tasks)', '(native_tasks)')
    call = call.replace('(dir, tasks)', '(native_dir,native_tasks)').replace('(network)', '(native_net,native_clock,native_tasks)').replace('(env)', '(native_env)')
    call = call.replace('(out, tasks)', '(native_out,native_tasks)')
    call = call.replace('(compiler)', '(native_compiler)').replace('(random)', '(native_random)')
    call = call.replace('(clock, tasks)', '(native_clock,native_tasks)')
    call = call.replace('(unix, dir, tasks)', '(native_net,native_dir,native_tasks)')
    call = call.replace('(exec, tasks)', '(native_exec,native_tasks)')
    call = call.replace('(granted, tasks)', '(native_granted,native_tasks)')
    parameters, _ = host_parameter(case)
    effect = ' waits' if case.waits else ''
    if case.argv is not None:
        call = call.replace('(args', '(native_args', 1).replace(', env', ', native_env', 1)
    if port is not None:
        address = f'Addr(ip: V4(127, 0, 0, 1), port: {port}u16)'
        call = call.replace('(https)', f'(native_net,native_clock,{address},token,native_out,native_err)')
    if port is not None or case.argv is not None:
        return f'\npub fn native_contract({parameters})->Result[(),Exit]{effect} {{\nif {call} == {case.expected} {{Ok(())}} else {{Error(Exit(status: 1))}}\n}}\n'
    if case.expected.startswith(('fail ', 'fault ', 'stop ')):
        body = f'let _ = {call}\nOk(())'
    else:
        body = f'if {call} == {case.expected} {{Ok(())}} else {{Error(())}}'
    if metering:
        body = ('let native_contract_meter_scope = bound steps 18446744073709551615u64 {\n'
                + 'let native_contract_meter_value: Result[(),()] = {\n' + body
                + '\n}\nnative_contract_meter_value\n}\nmatch native_contract_meter_scope {'
                + ' Ok(native_contract_meter_result) => native_contract_meter_result, Error(_) => Error(()) }')
    return f'\n@test\npub fn native_contract({parameters})->Result[(),()]{effect} {{\n{body}\n}}\n'


def simulated_case(root, case, source, adapted, scratch):
    module = case.test_of or 'tests/' + case.file.stem
    call = case.call.replace('(network)', '(network,time,tasks)')
    if case.package != 'core':
        adapted.write_text(source + network_adapter(call, case.expected, 'sim' if case.package == 'std' else 'std.sim'))
        return manifest(root, case, adapted), f'{case.package}@1/{module}/native_contract'

    entry = case.call.split('(')[0]
    adapted.write_text(source + f"""
pub fn simulation_case(n: Net, c: Clock, tasks: Tasks) -> bool waits {{
    {entry}(n,c,tasks)
}}
""")
    bridge = scratch / 'sim_contract.hirsel'
    bridge_call = f"core.{module.replace('/', '.')}.simulation_case(network,time,tasks)"
    bridge.write_text(network_adapter(bridge_call, case.expected, 'sim'))
    inputs = manifest(root, case, adapted)
    std = next(p for p in inputs['packages'] if p['package']['name'] == 'std')
    std['sources'].append({'file': str(bridge), 'modules': ['tests', 'sim_contract'], 'signatures': False})
    return inputs, 'std@1/tests/sim_contract/native_contract'


def manifest(root, case, adapted):
    if case.test_of:
        return source_manifest(root, case.package, [case.test_of], adapted, replace=True)
    return source_manifest(root, case.package, ['tests', case.file.stem], adapted)


def owner(message, owners):
    # Rows are copied from the public NOT-BUILT census, not inferred from test success.
    for row in owners:
        if row['message'] in message:
            return f"{row['row']} {LANES[row['owner']]}"
    if any(word in message for word in ['LLVM', 'llvm', 'verify', 'emit release']):
        return 'core-llvm-905'
    if 'cranelift' in message.lower():
        return 'core-cranelift-904'
    return 'unassigned (route first cause)'


def expected_stop_stderr(case):
    name = case.expected.removeprefix('stop ').encode()
    return case.stderr + b'run stop: ' + name + b'\n'


def stream_diff(case, engine, stream, actual, expected):
    at = next((i for i, (got, want) in enumerate(zip(actual, expected))
               if got != want), min(len(actual), len(expected)))
    got = actual[at:at + 1].hex() or 'EOF'
    want = expected[at:at + 1].hex() or 'EOF'
    return (f'{case.file}:{case.line} {engine}: {stream} byte {at} (zero-based): '
            f'got {got}, expected {want} (actual {actual[:64]!r}, expected {expected[:64]!r})')


def observation(case, result, *, engine=None):
    if case.expected.startswith('fail '):
        kind = case.expected.removeprefix('fail ').encode()
        diagnostics = result.stderr[len(case.stderr):]
        good = (result.returncode == 101 and result.stdout == case.stdout
                and result.stderr.startswith(case.stderr)
                and re.match(re.escape(kind) + rb'(?:\s|$|:|\()', diagnostics))
    elif case.expected.startswith('stop '):
        good = (result.returncode == 102 and result.stdout == case.stdout
                and result.stderr == expected_stop_stderr(case))
    else:
        good = result.returncode == 0 and result.stdout == case.stdout and result.stderr == case.stderr
    if good:
        return None
    message = f'exit {result.returncode}, stdout {result.stdout!r}, stderr {result.stderr!r}; expected {case.expected}'
    if result.stdout != case.stdout:
        message = f'{stream_diff(case, engine, "stdout", result.stdout, case.stdout)}. {message}'
    elif case.expected.startswith('stop ') and result.stderr != expected_stop_stderr(case):
        message = f'{stream_diff(case, engine, "stderr", result.stderr, expected_stop_stderr(case))}. {message}'
    elif not case.expected.startswith('fail ') and result.stderr != case.stderr:
        message = f'{stream_diff(case, engine, "stderr", result.stderr, case.stderr)}. {message}'
    return message


def test_observation(case, result, entry, outputs, *, engine, replay=False):
    try:
        envelope = command_envelope(result, 'test')
    except ValueError as error:
        return False, str(error)
    product = envelope.get('result') or {}
    tests = product.get('tests')
    if (not isinstance(tests, list) or len(tests) != 1
            or not isinstance(tests[0], dict) or tests[0].get('definition') != entry):
        refusal = (envelope.get('error') or {}).get('message')
        return False, refusal or f'test discovery must execute exactly {entry}: {product!r}'
    test = tests[0]
    if test.get('engine') != engine:
        return False, f"{entry}: expected {engine} execution, reported {test.get('engine')!r}"
    if (failure := test.get('failure') or {}).get('kind') == 'stopped':
        return False, f"runner stopped the test: {failure['detail']}"
    if test.get('timed_out'):
        return True, 'native test execution timed out'
    if result.returncode != int(not test['passed']):
        return False, f'test aggregate disagrees with its outcome: exit {result.returncode}, {test!r}'
    # JSON's stdout field is text. --test-outputs preserves both streams byte for byte.
    stem = outputs / entry
    stdout = stem.with_name(stem.name + '.stdout').read_bytes()
    stderr = stem.with_name(stem.name + '.stderr').read_bytes()
    if replay and (result.returncode != 0 or test['status'] != 0):
        return True, f"replay did not seal: test exited {test['status']}: {stderr!r}"
    if (wanted := case.arc_releases_after_capacity) is not None:
        observed = re.search(rb'Arc releases after (\d+) capacity refusals: ([01]*)\n\Z', stderr)
        if observed is None:
            return True, f'Arc release observation missing: {stderr!r}'
        if observed.groups() != (b'1', wanted.encode()):
            return True, f'{observed[0].strip().decode()}; expected one refusal and prefix {wanted!r}'
        stderr = stderr[:observed.start()]
    output = subprocess.CompletedProcess([], test['status'], stdout, stderr)
    return True, observation(case, output, engine=engine)


def evaluator_observation(case, result):
    if result.returncode:
        return False, f'evaluator backend exited {result.returncode}: {result.stdout!r} {result.stderr!r}'
    try:
        report = json.loads(result.stdout)
    except ValueError:
        return False, f'evaluator backend did not return JSON: {result.stdout!r}'
    if report.get('error'):
        return False, report['error']
    outcome = report.get('outcome')
    if case.expected.startswith('fault '):
        expected = dict(kind='fault', message=json.loads(case.expected.removeprefix('fault ')))
    elif case.expected.startswith('fail '):
        expected = dict(kind='failed', causes=case.expected.removeprefix('fail ').split(','))
    elif case.expected.startswith('stop '):
        expected = dict(kind='stopped', name=case.expected.removeprefix('stop '))
    else:
        expected = dict(kind='returned', values=[1])
    if outcome != expected:
        return True, f'evaluator got {outcome!r}; expected {expected!r}'
    if expected['kind'] != 'fault':
        stderr = expected_stop_stderr(case) if expected['kind'] == 'stopped' else case.stderr
        actual_stdout = bytes(report.get('stdout', []))
        actual_stderr = bytes(report.get('stderr', []))
        if actual_stdout != case.stdout:
            return True, stream_diff(case, 'evaluator', 'stdout', actual_stdout, case.stdout)
        if actual_stderr != stderr:
            return True, stream_diff(case, 'evaluator', 'stderr', actual_stderr, stderr)
        if expected['kind'] == 'returned' and report.get('used') != 0:
            return True, f"evaluator returned with {report.get('used')} bytes admitted"
    if (wanted := case.arc_releases_after_capacity) is not None:
        refused = False
        releases = []
        for kind, _, _, value in report.get('events', []):
            if kind == 17:  # CAPACITY
                if refused:
                    return True, 'expected one capacity refusal'
                refused = True
            elif refused and kind == 12 and len(releases) < len(wanted):  # ARC_RELEASE
                releases.append(str(value))
        actual = ''.join(releases)
        if actual != wanted:
            return True, f'Arc releases after capacity: {actual!r}; expected prefix {wanted!r}'
    return True, None


# The builds Engines agree compares, the first the reference.
AGREE_BUILDS = (('cranelift', 'dev'), ('llvm', 'dev'), ('llvm', 'release'))


def determined(case):
    """Whether a law's run is a function of its program: no tasks, clock,
    network, scripted schedule, sealed image or entry argv. Its coverage
    profile is then the same on every engine (docs/coverage.md, "Engines agree")."""
    return (case.argv is None and not case.schedule and not network_case(case) and case.package != 'runner'
            and not any(word in case.call for word in ('tasks', 'clock', '(https)', '(exec', '(unix', '(granted')))


def engines_agree(agree, rows, output):
    """One row per determined law and LLVM build: its reached sites equal Cranelift's."""
    reference = AGREE_BUILDS[0]
    for (test, file), builds in agree.items():
        for build in AGREE_BUILDS[1:]:
            row = dict(test=test, file=file, line=None, engine='engines-agree', profile='-'.join(build),
                       ran=True, passed=False, applicable=True, cause=None, owner=None, native_only=False)
            expected, actual = builds.get(reference), builds.get(build)
            if expected is None or actual is None:
                missing = reference if expected is None else build
                row['cause'] = f"no coverage profile from {'-'.join(missing)}"
            elif expected != actual:
                differ = sorted(k for k in expected.keys() | actual.keys() if expected.get(k) != actual.get(k))
                row['cause'] = (f"{len(differ)} sites differ from {'-'.join(reference)}, first {differ[0]}: "
                                f"{'-'.join(reference)} {expected.get(differ[0])}, {'-'.join(build)} {actual.get(differ[0])}")
            row['passed'] = row['cause'] is None
            save_row(rows, row, output)


def save_row(rows, row, output):
    rows.append(row)
    status = 'NOT APPLICABLE' if not row['applicable'] else 'PASS' if row['passed'] else 'FAIL' if row['ran'] else 'NOT RUN'
    print(f"{row['engine']} {row['test']}: {status}" + (f" {row['cause']}" if row['cause'] else '') +
          (f" ({row['seconds']:.3f}s, {row['instruction_budget']} instructions)" if 'instruction_budget' in row else
           f" ({row['seconds']:.3f}s of {row['bound']}s)" if 'seconds' in row else '') +
          (f" [owner {row['owner']}]" if row['owner'] else ''), flush=True)
    if output:
        output.write_text(json.dumps(rows, indent=2) + '\n')


def run(root, compiler, runtime, contracts, engines, output, owners, cc=None, timeout=30, evaluator=None, target=None, emulator=None, sysroot=None, compare_revisions=False, typescript=None, node='node', schedule_runtime=None, record_runtime=None, llvm_profile='release', replay=False, agree=False, probe_native_only=False):
    rows = []
    contracts = list(reviewed_cases(root, contracts))
    requested_engines = set(engines)
    engines = list(engines)
    # Each determined law's reached sites, by (test, file) and build.
    profiles = {}
    evaluator_meters = {}
    typescript_override = typescript
    typescript = typescript or root / 'crates/hirsel-sdk/src/sdk_codec.js'
    frame_codegen = typescript_override is None and any(c.package == 'runner' and c.call.startswith('ts_frame_') for c in contracts)
    if frame_codegen and evaluator is None:
        raise ValueError('Frame codec laws require --evaluator to derive runner.Frame')
    if any(c.evaluator_only for c in contracts) and 'evaluator' not in engines:
        engines.insert(0, 'evaluator')
    if ('evaluator' in engines or agree) and evaluator is None:
        raise ValueError('evaluator laws require --evaluator <hirsel-core-contract-eval>')
    # Private stores are shared across cases only for immutable checked/native products.
    # Each case's host state is fresh and its executable is removed after observation.
    with (tempfile.TemporaryDirectory(prefix='hirsel-std-native-') as temporary,
          contextlib.ExitStack() as processes, contextlib.ExitStack() as active):
        work = Path(temporary)
        protocol_codec = None
        resident = processes.enter_context(Evaluator(evaluator)) if 'evaluator' in engines or frame_codegen or agree else None
        builds = AGREE_BUILDS if agree else [(e, None if e == 'evaluator' else llvm_profile if e == 'llvm' else 'dev') for e in engines]
        for engine, profile in builds:
            started = time.monotonic()
            for index, case in enumerate(contracts):
                active.close()
                # Preserve the historical automatic evaluator-only runs for native
                # selections; ordinary laws run here only when explicitly selected.
                if engine == 'evaluator' and 'evaluator' not in requested_engines and not case.evaluator_only:
                    continue
                row = dict(test=case.name, file=str(case.file.relative_to(root)), line=case.line,
                           engine=engine, profile=profile,
                           call=case.call, expected=case.expected, ran=False, passed=False, applicable=True,
                           cause=None, owner=None, native_only=False)
                if case.reviewed_id is not None:
                    row['cohort'] = dataclasses.replace(case, reviewed_id=None).name
                evaluating = engine == 'evaluator'
                exclusion = evaluator_exclusion(case) if evaluating else None
                probe = exclusion is not None and exclusion.probe and probe_native_only
                if exclusion and not probe:
                    row.update(applicable=False, passed=None, native_only=True,
                               cause=f'{exclusion.kind}: {exclusion.reason}')
                    save_row(rows, row, output)
                    continue
                if emulator and '(exec, tasks)' in case.call:
                    row.update(applicable=False, passed=None, native_only=True,
                               cause='host-capability: sealed Exec image oracle')
                    save_row(rows, row, output)
                    continue
                if engine != 'evaluator' and case.evaluator_only:
                    row.update(applicable=False, passed=None, cause=case.evaluator_only)
                    save_row(rows, row, output)
                    continue
                metering = (agree and determined(case) and not case.native_only
                            and not case.expected.startswith(('stop ', 'fault '))
                            and not host_parameter(case)[0])
                progress = active.enter_context(Case(case.name, engine))
                scratch = work / f'{engine}-{profile}-{index}'
                scratch.mkdir()
                host = scratch / 'host'
                host.mkdir()  # Script: every contract receives one fresh, empty confined Dir.
                contract_dir_fixture(case.name, host, scratch)
                adapted = scratch / case.file.name
                original = (root / 'core' / case.package / (case.test_of + '.hirsel')).read_text() + '\n' if case.test_of else ''
                source = original + fixture_source(case.file) + case.reviewed_source
                if case.call.startswith(('ts_codec_vectors(', 'ts_hirsel_differential(', 'ts_frame_vectors(', 'ts_frame_differential(')):
                    frame = case.package == 'runner'
                    if frame and protocol_codec is None and typescript_override is None:
                        (work / 'package.json').write_text('{"type":"commonjs"}\n')
                        generated = output.with_name(output.stem + '-sdk') if output else work / 'sdk'
                        schema_source = work / 'frame-schema.hirsel'
                        schema_source.write_text(case.file.read_text())
                        probe_inputs = work / 'frame-schema.json'
                        probe_inputs.write_text(json.dumps(manifest(root, case, schema_source)))
                        # The Runner's own encode_describe writes the Describe document the SDK binds.
                        described = resident.evaluate(probe_inputs, 'runner@1/tests/codec_frames/ts_frame_describe',
                                                      progress=progress)
                        report = json.loads(described.stdout)
                        if described.returncode or report.get('outcome') != {'kind': 'returned', 'values': [1]}:
                            resident.errors.seek(0)
                            detail = resident.errors.read().decode(errors='replace')
                            raise ValueError('Frame Describe fixture failed: ' + str(report) + '\n' + detail)
                        description_file = work / 'description.bin'
                        description_file.write_bytes(bytes(report['stdout']))
                        built = resident.evaluate(probe_inputs, 'runner@1/tests/codec_frames/ts_frame_schema', progress=progress,
                                                  sdk_out=generated, sdk_describe=description_file)
                        report = json.loads(built.stdout)
                        if built.returncode or report.get('error'):
                            resident.errors.seek(0)
                            detail = resident.errors.read().decode(errors='replace')
                            raise ValueError('Frame SDK generation failed: ' + str(report) + '\n' + detail)
                        protocol_codec = generated / 'codec.js'
                    module = (typescript_override or protocol_codec) if frame else typescript
                    law = 'vectors' if case.call.startswith(('ts_codec_vectors(', 'ts_frame_vectors(')) else 'differential'
                    partner_module = root / ('core/programs/runner/tests/codec_frames.mjs' if frame else 'core/std/tests/codec.mjs')
                    program = (f'import * as c from {json.dumps(module.resolve().as_uri())};'
                               f'import {{{law}}} from {json.dumps(partner_module.as_uri())};')
                    if frame:
                        program += f'import * as frame from {json.dumps((root / "crates/hirsel-sdk/client/protocol/frame.js").as_uri())};'
                        program += f'import * as entries from {json.dumps(module.with_name("entries.js").resolve().as_uri())};'
                    arguments = 'c'
                    if frame:
                        http_url = module.with_name("http.js").resolve().as_uri()
                        arguments = f'c,frame,entries,new URL({json.dumps(http_url)})'
                    program += f'console.log(JSON.stringify(await {law}({arguments})));'
                    partner = progress.run([str(node), '--input-type=module', '--eval', program], capture_output=True, text=True)
                    if partner.returncode:
                        row.update(ran=True, passed=False, cause='TypeScript codec: ' + partner.stderr, seconds=0, instruction_budget=0)
                        save_row(rows, row, output)
                        continue
                    values = json.loads(partner.stdout)
                    if values.get('cases', 0) <= 0:
                        raise ValueError('TypeScript codec partner executed zero cases')
                    if law == 'differential' and (values['cases'] != 10000 or not values.get('hex')):
                        raise ValueError('TypeScript differential requires 10,000 encoded cases')
                    row['typescript_cases'] = values['cases']
                    if law == 'differential':
                        pattern = (r'(fn ts_frame_bytes\(\) -> String\s*\{\s*)""'
                                   if frame else r'(const TS_DIFFERENTIAL_BYTES: String = )""')
                        source, count = re.subn(pattern, lambda m: m[1] + json.dumps(values['hex']), source)
                        if count != 1:
                            raise ValueError('TypeScript differential must supply exactly one corpus')
                https = '(https)' in case.call
                if https:
                    port, roots, raw, token, peer, client = active.enter_context(https_fixture(root))
                simulated = simulated_network_case(case, evaluating)
                if simulated:
                    source_rows, entry = simulated_case(root, case, source, adapted, scratch)
                else:
                    adapted.write_text(source + wrapper(case, port if https else None, metering))
                    source_rows = manifest(root, case, adapted)
                    entry = f'{case.package}@1/{case.test_of or ("tests/" + case.file.stem)}/native_contract'
                inputs = scratch / 'inputs.json'
                inputs.write_text(json.dumps(source_rows))
                operation = 'run' if https or case.argv is not None else 'test'
                setting_owner = 'build' if operation == 'run' else 'tests'
                command = [str(compiler), operation, '--inputs', str(inputs), '--backend', engine,
                           '--runtime', str((record_runtime or runtime) if https or replay else runtime),
                           '--store', str(work / 'store'), '--json', '--set', f'{setting_owner}.root_limit={case.root_limit}', '-o', str(scratch / 'programs')]
                if replay:
                    command.extend(['--replay', '--expect-verdict', 'Sealed', '--rerun'])
                environment = None
                if https:
                    tape = scratch / 'https.tape'
                    net = f'Net=Connect 127.0.0.1/32 {port}-{port};Tls alpha.test {port}-{port} System'
                    command.extend(['--entry', entry, '--record', str(tape), '--grant', net, '--grant', 'Clock',
                                    '--grant', 'Stdout', '--grant', 'Stderr',
                                    '--grant', 'Secret:token=env:HIRSEL_TL10_TOKEN to alpha.test'])
                    environment = {**os.environ, 'SSL_CERT_FILE': str(roots), 'HIRSEL_TL10_TOKEN': token.decode()}
                    environment.pop('SSL_CERT_DIR', None)
                elif case.argv is not None:
                    command.extend(['--entry', entry])
                else:
                    test_outputs = scratch / 'test-outputs'
                    command.extend(['--exact', entry, '--test-timeout', str(timeout), '--test-outputs', str(test_outputs)])
                    if not case.requires_compiler_worker and case.reviewed_id is None:
                        command.extend(['--dir', str(host)])
                compiler_worker = (compiler or evaluator) if case.requires_compiler_worker else None
                if evaluating:
                    law_started = time.monotonic()
                    result = resident.evaluate(inputs, entry, instructions=case.evaluator_instructions, progress=progress,
                                               root_limit=case.root_limit, compiler_worker=compiler_worker,
                                               events=case.arc_releases_after_capacity is not None)
                    row['ran'], row['cause'] = evaluator_observation(case, result)
                    try:
                        report = json.loads(result.stdout)
                    except ValueError:
                        report = {}
                    row['revision'] = report.get('revision')
                    row['seconds'] = round(time.monotonic() - law_started, 3)
                    row['instruction_budget'] = case.evaluator_instructions
                    if probe:
                        row['native_only'] = True
                        if row['cause'] is None:
                            row['cause'] = f'XPASS ({exclusion.kind}): evaluator matched the oracle; remove the marker'
                        elif row['ran'] and still_excluded(exclusion, report):
                            row.update(applicable=False, passed=None, cause=f'{exclusion.kind}: {exclusion.reason}')
                            save_row(rows, row, output)
                            continue
                        else:
                            row['cause'] = 'engine disagreement: ' + row['cause']
                    if compare_revisions and not probe:
                        grants = [capability for capability in ('Tasks', 'Clock', 'Compiler')
                                  if simulated and capability == 'Tasks' or not simulated and ':' + capability in host_parameter(case)[0]]
                        built = native_build(compiler, runtime, inputs, entry, 'cranelift', work / 'revision-store',
                                             scratch / 'revision-program', limit=case.root_limit, grants=grants,
                                             cc=cc, cwd=host, progress=progress)
                        try:
                            product = build_result(built.stdout)
                        except ValueError:
                            product = {}
                        native_revision = (product.get('native') or {}).get('revision')
                        row['build_revision'] = native_revision
                        row['build_status'] = built.returncode
                        row['revision_matches'] = row['revision'] is not None and row['revision'] == native_revision
                        if not row['revision_matches']:
                            row['revision_cause'] = (f"entry revisions differ: evaluator {row['revision']}, build {native_revision}"
                                                     if native_revision is not None else first_stop(product) if product else
                                                     f'build exited {built.returncode}: {built.stdout!r} {built.stderr!r}')
                            row['cause'] = (row['cause'] + '; L1: ' + row['revision_cause']) if row['cause'] else row['revision_cause']
                        (scratch / 'revision-program').unlink(missing_ok=True)
                    row['passed'] = row['cause'] is None
                    if row['cause'] and not row['cause'].startswith('XPASS'):
                        row['owner'] = ('core-ops-914' if any(message in row['cause'] for message in ('external functions do not run here', 'duplicate closed type rows')) else
                                        'core-check-895' if not row['ran'] else 'core-form-883')
                    save_row(rows, row, output)
                    continue
                if target:
                    command.extend(['--target', target])
                if emulator:
                    command.extend(['--emulator', str(emulator), '--sysroot', str(sysroot)])
                if engine == 'llvm' and profile == 'release':
                    command.append('--release')
                coverage_out = scratch / 'coverage.json' if agree and determined(case) else None
                if coverage_out:
                    command.extend(['--coverage-out', str(coverage_out)])
                if metering:
                    command.append('--rerun')
                # All engines read this manifest's checkout sources, as the
                # resident evaluator does, including temporary @test bodies.
                command.append('--source-core')
                if case.requires_compiler_worker:
                    command.extend(['--grant', 'Compiler'])
                if '(out)' in case.call or '(out, tasks)' in case.call:
                    command.extend(['--grant', 'Stdout'])
                if '(random)' in case.call:
                    command.extend(['--grant', 'Random'])
                if '(err)' in case.call:
                    command.extend(['--grant', 'Stderr'])
                if '(clock)' in case.call or '(clock, tasks)' in case.call:
                    command.extend(['--grant', 'Clock'])
                if any(args in case.call for args in ('(tasks)', '(dir, tasks)', '(clock, tasks)', '(out, tasks)')):
                    command.extend(['--grant', 'Tasks'])
                if '(exec, tasks)' in case.call:
                    grant, approval = exec_fixture(scratch, host)
                    command.extend(['--grant', 'Tasks', '--grant', grant])
                    case = dataclasses.replace(case, stderr=approval + case.stderr)
                if '(granted, tasks)' in case.call:
                    command.extend(['--grant', 'Tasks', '--grant', 'Secret:native_granted=env:HIRSEL_GRANTED_SECRET to alpha.test kdf'])
                    environment = {**os.environb, b'HIRSEL_GRANTED_SECRET': b'granted-token'}
                if ':Env' in host_parameter(case)[0]:
                    command.extend(['--grant', 'Env=' + ','.join(name for name, _ in case.env_fixture)])
                if case.env_fixture:
                    environment = os.environb.copy()
                    for name, value in case.env_fixture:
                        if value is None:
                            environment.pop(name.encode(), None)
                        else:
                            environment[name.encode()] = value
                linker = cc
                scripts = []
                if simulated:
                    command.extend(['--grant', 'Tasks'])
                elif network_case(case):
                    command.extend(loopback_grants(case))
                elif '(unix, dir, tasks)' in case.call:
                    grant = f'Net=UnixRoot parity {host};UnixBind parity packet;UnixSend parity packet'
                    command.extend(['--grant', grant, '--grant', 'Tasks'])
                if case.first_write is not None:
                    wrapped = ['hirsel_core_host_op' if case.host_op else 'hirsel_core_host_io']
                    if case.host_op == 119:
                        wrapped.extend(['hirsel_core_host_rename', 'getrandom'])
                    scripts.append(('std_host.c', [f'-DFIRST={case.first_write}', f'-DFIRST_OP={case.host_op}'],
                                    wrapped))
                if (releases := case.arc_releases_after_capacity) is not None:
                    command.append('--rerun')
                    scripts.append(('std_schedule.c', [f'-DARC_RELEASES_AFTER_CAPACITY={len(releases)}'],
                                    ['hirsel_core_os_run_with_sources']))
                elif case.schedule:
                    seeds, most = case.schedule
                    if schedule_runtime is not None:
                        command[command.index('--runtime') + 1] = str(schedule_runtime)
                    scripts.append(('std_schedule.c', [f'-DSEEDS={seeds}'] + ([f'-DMAX_EVENTS={most}u'] if most is not None else []),
                                    ['hirsel_core_os_run_with_sources']))
                if scripts:
                    (scratch / 'bin').mkdir()
                    linker = scratch / 'bin/scripted-cc'
                    actual = str(cc or Path(shutil.which('cc')))
                    # Prebuilt objects: the direct-link recipe keeps an existing support
                    # object for every C driver, while an appended source is recovered only
                    # from clang's -cc1 lines, never gcc's (the aarch64 cross driver).
                    extra = []
                    for source, defines, wrapped in scripts:
                        support = scratch / source.replace('.c', '.o')
                        built = progress.run([actual, '-c', '-fPIC', str(root / 'core/tools' / source),
                                                '-I' + str(root / 'crates/hirsel-core-rt/include'),
                                                *defines, '-o', str(support)], capture_output=True)
                        if built.returncode:
                            raise RuntimeError(f'{source}: {built.stderr.decode()}')
                        extra += [shlex.quote(str(support)), *['-Wl,--wrap=' + symbol for symbol in wrapped]]
                    linker.write_text('#!/bin/sh\nexec ' + shlex.quote(actual) + ' \"$@\" ' + ' '.join(extra) + '\n')
                    linker.chmod(0o755)
                if linker:
                    command.extend(['--cc', str(linker)])
                if case.argv is not None:
                    command.extend(['--', *case.argv])
                if metering:
                    meter_out = scratch / 'meter.json'
                    environment = {**(os.environb if environment is None else environment),
                                   b'XDG_CACHE_HOME': os.fsencode(work / 'cache'),
                                   b'HIRSEL_TEST_METER_OUT': os.fsencode(meter_out)}
                    environment.pop(b'HIRSEL_TEST_METER_LIMIT', None)
                if operation == 'run':
                    guest_paths = [scratch / 'guest.stdout', scratch / 'guest.stderr']
                    for path in guest_paths:
                        path.write_bytes(b'')
                    command = ['/bin/sh', '-ec', 'exec 3>"$1" 4>"$2"; shift 2; exec "$@"',
                               'hirsel-run', *map(str, guest_paths), *command]
                result = progress.run(command, cwd=host, capture_output=True, env=environment,
                                      on_start=client.set_result if https else None)
                if operation == 'run':
                    guest_output = tuple(path.read_bytes() for path in guest_paths)
                if metering:
                    initial_meter = meter_out.read_text() if meter_out.exists() else None
                if https:
                    row['ran'], row['cause'] = https_observation(case, result, guest_output, tape, raw, token, peer)
                elif case.argv is not None:
                    row['ran'], row['cause'] = entry_observation(case, result, guest_output)
                else:
                    row['ran'], row['cause'] = test_observation(case, result, entry, test_outputs, engine=engine, replay=replay)
                    for name, value in case.run_env if row['cause'] is None else ():
                        test_environment = {**(os.environb if environment is None else environment),
                                            os.fsencode(name): os.fsencode(value)}
                        again = progress.run(command, cwd=host, capture_output=True, env=test_environment)
                        _, cause = test_observation(case, again, entry, test_outputs, engine=engine, replay=replay)
                        if cause:
                            row['cause'] = f'with {name}={value}: {cause}'
                            break
                if row['cause'] is None:
                    row['cause'] = native_compiler_contract(case.name, compiler, runtime, root, scratch,
                                                           progress.run, cc, engine, profile)
                row['passed'] = row['cause'] is None
                if coverage_out and row['passed'] and coverage_out.exists():
                    profiles.setdefault((row['test'], row['file']), {})[(engine, profile)] = reached_sites(coverage_out)
                elif coverage_out and row['passed']:
                    profiles.setdefault((row['test'], row['file']), {})
                if metering and row['passed']:
                    key = (row['test'], row['file'])
                    try:
                        if key not in evaluator_meters:
                            evaluator_meters[key] = evaluator_meter(resident, inputs, entry, case, progress, evaluator_observation,
                                                                  compiler_worker)
                        reference = evaluator_meters[key]
                        if initial_meter is None:
                            raise ValueError('native runtime produced no step report (use the testing runtime archive)')

                        invoke = lambda env: progress.run(command, cwd=host, capture_output=True, env=env)
                        validate = lambda result: test_observation(case, result, entry, test_outputs, engine=engine)[1]
                        row['metering'] = native_meter(invoke, validate, environment, meter_out,
                                                       initial_meter, reference)
                        row['metering']['evaluator'] = reference
                    except (ValueError, KeyError) as error:
                        row.update(passed=False, cause=f'metering differential: {error}')
                if replay and row['passed']:
                    row['replay'] = 'Sealed'
                if row['cause']:
                    row['owner'] = owner(row['cause'], owners)
                save_row(rows, row, output)
                shutil.rmtree(scratch / 'programs', ignore_errors=True)
                shutil.rmtree(scratch / 'test-outputs', ignore_errors=True)
            selected = [r for r in rows if r['engine'] == engine and r['profile'] == profile]
            if compare_revisions and engine == 'evaluator':
                applicable = [r for r in selected if r['applicable']]
                print(f"revision law: {sum(r.get('revision_matches', False) for r in applicable)}/{len(applicable)} match", flush=True)
            print(f"{engine}{'-' + profile if agree else ''}: {len(selected)} selected, {sum(r['ran'] for r in selected)} ran, {sum(bool(r['passed']) for r in selected)} passed, {sum(r['applicable'] and not r['ran'] for r in selected)} not run, {sum(not r['applicable'] for r in selected)} not applicable, {sum(r['native_only'] for r in selected)} native-only; {time.monotonic() - started:.3f}s", flush=True)
    if agree:
        engines_agree(profiles, rows, output)
        agreed = [r for r in rows if r['engine'] == 'engines-agree']
        print(f"engines agree: {sum(r['passed'] for r in agreed)}/{len(agreed)} agree", flush=True)
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--compiler', type=Path)
    parser.add_argument('--runtime', type=Path)
    parser.add_argument('--record-runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_RECORD_ARCHIVE'))
    parser.add_argument('--replay', action='store_true', help='record and replay selected native contracts, requiring Sealed')
    parser.add_argument('--schedule-runtime', type=Path)
    parser.add_argument('--evaluator', type=Path, help='test-only hirsel-core-contract-eval backend')
    parser.add_argument('--root', type=Path, default=ROOT)
    parser.add_argument('--backend', choices=['all', 'evaluator', 'both', 'cranelift', 'llvm'], default='both')
    parser.add_argument('--llvm-profile', choices=['dev', 'release'], default='release')
    parser.add_argument('--engines-agree', action='store_true',
                        help='check coverage and MEM-30 on all native builds with --evaluator and a testing runtime')
    parser.add_argument('--filter', action='append', default=[])
    parser.add_argument('--report', type=Path)
    parser.add_argument('--typescript', type=Path, help='generated codec.js ES module; run its codec corpus partner')
    parser.add_argument('--node', default='node', help='Node >=22 executable, required by the codec corpus')
    parser.add_argument('--cc', type=Path)
    parser.add_argument('--target')
    parser.add_argument('--emulator', type=Path)
    parser.add_argument('--sysroot', type=Path)
    parser.add_argument('--timeout', type=int, default=30, help='native execution bound; never bounds a build')
    args = parser.parse_args()
    if bool(args.emulator) != bool(args.sysroot):
        parser.error("--emulator and --sysroot must be supplied together")
    root = args.root.resolve()
    contracts = discover(root, args.filter)
    owners = json.loads(Path(__file__).with_name('std_native_owners.json').read_text())
    engines = ['evaluator', 'cranelift', 'llvm'] if args.backend == 'all' else ['cranelift', 'llvm'] if args.backend == 'both' else [args.backend]
    if args.backend != 'evaluator' and (args.compiler is None or args.runtime is None):
        parser.error('native backends require --compiler and --runtime')
    if args.engines_agree and (args.replay or args.backend in ('all', 'evaluator')):
        parser.error('--engines-agree runs the native engines without --replay')
    if args.engines_agree and args.evaluator is None:
        parser.error('--engines-agree requires --evaluator for the MEM-30 floor and byte bound')
    if args.replay:
        if args.backend in ('all', 'evaluator') or args.record_runtime is None or not args.filter:
            parser.error('--replay requires a native backend, --record-runtime and a filter')
        if any('(https)' in case.call or case.schedule or case.argv is not None for case in contracts):
            parser.error('--replay requires contracts that run through hirsel test without a scripted scheduler')
    rows = run(root, args.compiler.resolve() if args.compiler else None, args.runtime.resolve() if args.runtime else None, contracts, engines,
               args.report, owners, args.cc.resolve() if args.cc else None, args.timeout, args.evaluator.resolve() if args.evaluator else None, args.target,
               args.emulator.resolve() if args.emulator else None, args.sysroot.resolve() if args.sysroot else None,
               typescript=args.typescript, node=args.node,
               schedule_runtime=args.schedule_runtime.resolve() if args.schedule_runtime else None,
               record_runtime=args.record_runtime.resolve() if args.record_runtime else None,
               llvm_profile=args.llvm_profile, replay=args.replay, agree=args.engines_agree)
    ran = {(row.get('cohort', row['test']), row['file']) for row in rows if row['ran']}
    empty = [selector for selector in args.filter
             if not any(matches_filter(root, case, selector) and
                        (case.name, str(case.file.relative_to(root))) in ran for case in contracts)]
    if empty:
        for selector in empty:
            print(f'no test bodies ran for filter {selector!r}', file=sys.stderr)
        return 1
    return int(any(r['applicable'] and not r['passed'] for r in rows))


if __name__ == '__main__':
    try:
        raise SystemExit(main())
    except (ValueError, OSError) as error:
        print(error, flush=True)
        raise SystemExit(2)
