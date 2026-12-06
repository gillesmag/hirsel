#!/usr/bin/env python3
"""Host and install-child laws extracted from core/tools/runner_tests.py."""

from contextlib import contextmanager
import fcntl
import hashlib
import json
import os
from pathlib import Path
import shutil
import socket
import struct
import subprocess
import tempfile
import time

from case_progress import run_case
from operator_fixture import check_deploy_plans, deploy_fixture, group_dir, listening, pin_host, submit_fixture
from runner_host import (
    BUCKET_HOST_LAWS,
    cold_wake_trigger,
    cutover_survives_host_loss,
    unpinned,
    wait_ready,
    welcome_n_place,
)
from store_crash_tests import checked
from store_r6 import manifest_exists, select_manifest
from store_tests import place_fixture, runner_manifest as manifest


HOST_LAWS = (
    'targeted_capture', 'two_recipes_one_digest', 'pinned_recording_uses_retained_image', 'foreign_recording_refused',
    'missing_store_mount', 'install_child', 'install_child_crash', 'cutover_survives_host_loss',
    'cold_wake_trigger', *BUCKET_HOST_LAWS,
)


def host_law(args, root, work, engine, name):
    manifest_path = manifest(root, work, name, crash=True)
    compiler = str(args.compiler.resolve())
    if name in BUCKET_HOST_LAWS:
        return BUCKET_HOST_LAWS[name](work, engine, compiler, args.runtime, args.cc, manifest_path, 268435456)
    publish_store = work / 'published'
    state = work / 'host-state'
    state.mkdir(mode=0o700)
    # The launcher starts group `app` in its group directory, which is also its Store.
    launch_store = group_dir(state, 'app')
    launch_store.mkdir(parents=True)
    operator = state / 'operator.sock'

    recovery_law = name == 'cutover_survives_host_loss'
    capture = name == 'targeted_capture'
    capture_env = os.environ.copy()
    if capture:
        key_path = work / 'export-key'
        key_path.write_bytes(os.urandom(32))
        key_path.chmod(0o600)
        capture_env['HIRSEL_TAPE_KEY_FILE'] = str(key_path)
        secret_path = work / 'secret'
        secret_path.write_bytes(os.urandom(32))
        secret_path.chmod(0o600)
    entry = {'targeted_capture': 'capture_main', 'cutover_survives_host_loss': 'identity_main', 'cold_wake_trigger': 'cold_wake_main'}.get(name, 'host_main')
    package = place_fixture(work / 'fixture', json.loads(manifest_path.read_text()),
                            f'hirsel.ai/store_crash@1/runner_crash/{entry}')

    def publish(n_place, root_limit=268435456):
        command = [compiler, 'build', '--emit', 'recipe', *package, '--source-core', '--source-std',
                   '--backend', engine,
                   '--code-store', str(publish_store), '--store', str(work / 'publish-cache'),
                   '--set', f'build.root_limit={root_limit}', '--set', f'place.n_place={n_place}', '--dir', '.',
                   '--grant', 'Net=Listen 127.0.0.0/8 0-65535']
        if capture:
            command += ['--grant', f'Secret:key=file:{secret_path} verify']
        for capability in ('Clock', 'Random', 'Telemetry', 'Tasks', 'Process', 'Stderr'):
            command += ['--grant', capability]
        return checked(command, engine=engine, case=f'{name}:publish-{n_place}').stdout.strip()

    old_n_place, new_n_place = 1048576, 2097152
    old_recipe = publish(old_n_place)
    if name in ('missing_store_mount', 'install_child', 'cold_wake_trigger', 'targeted_capture'):
        new_recipe = old_recipe
    else:
        new_recipe = publish(old_n_place, 269484032) if recovery_law else publish(new_n_place)
        assert old_recipe != new_recipe, 'OLD and NEW must have distinct recipes'

    with socket.socket() as probe:
        probe.bind(('127.0.0.1', 0))
        address = f'127.0.0.1:{probe.getsockname()[1]}'
    context = work / 'job-context.hcfg'
    spec = work / 'deploy-package'

    def create(recording=None):
        binding = deploy_fixture(spec, 'app', address, recording)
        return [compiler, 'deploy', '--recipe', old_recipe, '--context', str(context), *binding, '--code-store', str(publish_store), '--wait', '--json']

    register = create()
    deploy = [compiler, 'deploy', '--recipe', new_recipe, '--context', str(context),
              '--group', 'app', *register[register.index(str(spec)):register.index('--code-store')], '--code-store', str(publish_store), '--wait', '--json']

    def ready():
        return wait_ready(address)

    @contextmanager
    def running_host(idle_ms=None):
        with tempfile.TemporaryFile(mode='w+') as log:
            command = [compiler, 'dev', 'launcher', '--control', str(state / 'launcher.sock'), '--operator-listen', str(state / 'operator.sock'), '--state', str(state), '--set', 'host.max_places=1']
            if idle_ms is not None:
                command += ['--set', f'host.idle_ms={idle_ms}']
            host = subprocess.Popen(command, stdout=log, stderr=log, env=capture_env)
            try:
                deadline = time.monotonic() + 120
                while time.monotonic() < deadline and host.poll() is None and not listening(operator):
                    time.sleep(0.025)
                if not listening(operator):
                    log.seek(0)
                    raise RuntimeError(f'the host did not listen on {operator}: {log.read()}')
                pin_host(state, context)
                yield host, log
            except Exception as error:
                log.seek(0)
                detail = log.read().strip()
                if detail:
                    error.add_note(detail)
                raise
            finally:
                if host.poll() is None:
                    comm = subprocess.check_output(['ps', '-o', 'comm=', '-p', str(host.pid)], text=True)
                    assert comm.strip() == 'hirsel', comm
                    host.kill()
                host.wait(timeout=15)

    def outcome(command, case):
        env = submit_fixture(command, run=lambda cmd, **opts: run_case(case, engine, cmd, **opts))
        return env['operation']['request_id'], env['result']

    if capture:
        from runner_targeted_capture import capture_law
        with running_host(idle_ms=300000):
            _, installed = outcome(register, 'targeted_capture:register')
            capture_law(compiler, state, work, context, address, ready, capture_env,
                        secret_path, installed)
        return

    if name == 'cold_wake_trigger':
        return cold_wake_trigger(compiler, engine, state, address, old_n_place, register, running_host, outcome, ready)

    if recovery_law:
        return cutover_survives_host_loss(root, work, engine, compiler, state, launch_store, register,
                                          deploy, running_host, outcome, ready, lambda: welcome_n_place(address))

    if name in ('install_child', 'install_child_crash'):
        with running_host():
            _, registered = outcome(register, f'{name}:register')
            if name == 'install_child_crash':
                _, deployed = outcome(deploy, f'{name}:publish-new')
        old = bytes.fromhex(registered['assembly'])
        new = bytes.fromhex(deployed['assembly']) if name == 'install_child_crash' else None
        install_child_law(compiler, state, work, old, new)
        return

    if name == 'missing_store_mount':
        live = launch_store

        def store_id(directory):
            # STORE-SPEC §2.2: the store key of the MANIFEST slot the store selects.
            return ''.join(f'{word:016x}' for word in select_manifest(directory)[0])

        with running_host():
            outcome(register, f'{name}:register')
            original = ready()
            expected = store_id(live)

        saved = work / 'unmounted'
        live.rename(saved)
        live.mkdir()
        with running_host() as (_, log):
            # The new launcher has the same catalog and the same directory path. A GET
            # wakes a cold group too. The refused place must never answer it.
            deadline = time.monotonic() + 15
            while True:
                try:
                    peer = socket.create_connection(('127.0.0.1', int(address.split(':')[1])), timeout=5)
                    break
                except ConnectionRefusedError:
                    if time.monotonic() >= deadline:
                        raise
                    time.sleep(0.05)
            with peer:
                peer.sendall(f'GET /hirsel/status HTTP/1.1\r\nHost: {address}\r\n\r\n'.encode())
                deadline = time.monotonic() + 15
                while True:
                    detail = os.pread(log.fileno(), 1 << 20, 0).decode()
                    if 'store identity mismatch' in detail:
                        break
                    assert time.monotonic() < deadline, f'no store identity refusal: {detail}'
                    time.sleep(0.05)
                actual = store_id(live)
                assert actual != expected
                assert f'store identity mismatch (expected {expected}, found {actual})' in detail, detail
                peer.settimeout(0.25)
                try:
                    assert not peer.recv(1), 'a place served a request from the replacement store'
                except TimeoutError:
                    pass

        live.rename(work / 'replacement')
        saved.rename(live)
        with running_host():
            restored = ready()
            assert restored['digest'] == original['digest']
            assert store_id(live) == expected
        return

    if name == 'foreign_recording_refused':
        def framed_hash(domain, payload):
            domain = domain.encode()
            return hashlib.sha256(len(domain).to_bytes(8, 'little') + domain
                                  + len(payload).to_bytes(8, 'little') + payload).digest()

        def text(value):
            return bytes([len(value)]) + value.encode()

        entry = 'app@1/main/main'
        callee = 'hirsel.ai/ffi_laws@1/native/touch'
        target = 'x86_64-unknown-linux-gnu'
        reason = f'FFI-8: a recording build cannot reach foreign code: {entry} reaches {callee}'
        recipe_prefix = (publish_store / 'recipes' / old_recipe).read_bytes()[:13]
        # A complete envelope with an archive object absent from both stores.
        archive = hashlib.sha256(b'abc').digest() + b'\x03'
        frame = (recipe_prefix + text(entry) + b'\0\0' + bytes(32) + b'\0\0\x01'
                 + text('hirsel.ai/ffi_laws@1/native') + text('hfl_') + b'\x01' + text(target) + archive
                 + b'\x01' + text(callee) + b'\0\0' + text('(core@1/core/Foreign[hirsel.ai/ffi_laws@1/laws/Laws])->i32')
                 + b'\x01' + archive + b'\0' + bytes([engine == 'llvm']) + text(target) + bytes(18))
        foreign = framed_hash('hirsel.release-recipe.v3', frame)
        (publish_store / 'recipes' / foreign.hex()).write_bytes(frame)
        with running_host():
            outcome(create(recording=work / 'recordings'), f'{name}:register')
            old = ready()
            foreign_deploy = deploy.copy()
            foreign_deploy[foreign_deploy.index('--recipe') + 1] = foreign.hex()
            refused = run_case(f'{name}:deploy', engine, foreign_deploy, capture_output=True, text=True)
            assert refused.returncode == 1 and reason in refused.stdout, refused
            assert ready()['digest'] == old['digest'], 'the refused deploy changed the serving image'
        assert not (state / 'code' / 'recipes' / foreign.hex()).exists(), 'the refused recipe was published'
        return

    if name == 'pinned_recording_uses_retained_image':
        recordings = work / 'recordings'
        replay_only = work / 'replay-only'
        with running_host():
            outcome(create(recording=recordings), f'{name}:register')
            ready()
            tapes = list(recordings.glob('*.tape'))
            assert len(tapes) == 1, 'the first activation did not start a recording'
            tape = tapes[0]
            outcome(deploy, f'{name}:retire-recording')

            # The replay prefix has the pin reader but no runtime or linker, so it cannot
            # assemble. A successful replay can only use the immutable recording image in
            # the host image store.
            installed = Path(compiler).parent
            replay_only.mkdir()
            shutil.copyfile(compiler, replay_only / 'hirsel')
            (replay_only / 'hirsel').chmod(0o700)
            shutil.copyfile(installed / 'hirsel-core-toolchain.json', replay_only / 'hirsel-core-toolchain.json')
            for directory in ('lib', 'libexec'):
                (replay_only / directory).symlink_to(installed / directory, target_is_directory=True)
            replay = [str(replay_only / 'hirsel'), 'tape', 'replay', '--state', str(state), '--tape', str(tape)]
            result = checked(replay, engine=engine, case=f'{name}:replay-asked')
            assert result.stdout.strip() == 'Sealed', 'replay did not seal against the pinned image'
            gone = [*replay[:-1], str(unpinned(tape, work / 'unpinned.tape'))]
            refused = run_case(f'{name}:gone-asked', engine, gone, capture_output=True, text=True)
            assert refused.returncode == 1 and 'ImageGone' in refused.stderr, refused

            # A host whose operator socket cannot be reached still holds the state, so the
            # offline reader must not run beside it.
            hidden = state / 'operator.sock.hidden'
            operator.rename(hidden)
            try:
                busy = run_case(f'{name}:replay-held', engine, replay, capture_output=True, text=True)
                assert busy.returncode == 75 and 'PinUnavailable' in busy.stderr, busy
            finally:
                hidden.rename(operator)

        result = checked(replay, engine=engine, case=f'{name}:replay-offline')
        assert result.stdout.strip() == 'Sealed', 'offline replay did not seal against the pinned image'
        refused = run_case(f'{name}:gone-offline', engine, gone, capture_output=True, text=True)
        assert refused.returncode == 1 and 'ImageGone' in refused.stderr, refused
        return

    with running_host():
        check_deploy_plans(register)
        _, registered = outcome(register, f'{name}:register')
        assert registered['phase'] == 'installed', registered
        old = ready()
        assert old['n_place'] == old_n_place, 'OLD started with the wrong allowance'
        assert welcome_n_place(address) == old_n_place, 'OLD Welcome used the wrong allowance'
        request, deployed = outcome(deploy, f'{name}:deploy')
        assert deployed['phase'] == 'installed', deployed
        # launch.md "Registering a group": the first release is activation 0.
        assert registered['activation'] == '0', registered
        assert int(deployed['activation']) > 0, ('the deploy did not publish a later activation', deployed)
        assert ready()['n_place'] == new_n_place, 'NEW started with the wrong allowance'
        assert manifest_exists(launch_store), 'place opened outside its group directory'
        # The same request again reports its one outcome and starts nothing new.
        again, resent = outcome([*deploy, '--request-id', request], f'{name}:resend')
        assert (again, resent) == (request, deployed), 'a resent request changed its outcome'

    with running_host():
        new = ready()
        assert new['n_place'] == new_n_place, 'restart did not recover the installed assembly'
        assert welcome_n_place(address) == new_n_place, 'recovered Welcome used the wrong allowance'
        assert new['digest'] == old['digest'], 'varying only n_place changed the image digest'
        assert len(list((state / 'objects' / 'images').iterdir())) == 1, 'the shared image was duplicated or removed'
        op = f"host/{pin_host(state, context)}/{request}"
        status = json.loads(checked([compiler, 'op', 'get', op, '--context', str(context), '--json'],
                                    engine=engine, case=f'{name}:status').stdout)['result']
        assert status == deployed, 'the recovered host forgot the request outcome'


def install_child_law(compiler, state, work, old, new):
    """Drive the actual launcher by the value-codec control session."""
    place = work / 'install-place'
    place.mkdir(parents=True)
    # An install child's Store is its group's directory (launch.md "Group directories").
    live = group_dir(state, 'g')
    control = state / 'install-control.sock'
    group = struct.pack('<I1sQ', 1, b'g', 1)
    pack = struct.pack

    def blob(raw):
        return pack('<I', len(raw)) + raw

    def child(tag, generation):
        return group + pack('<IQ', tag, generation)

    def start(assembly, identity, mode_args, args=()):
        payload = (group + blob(assembly) + blob(os.fsencode(place))
                   + pack('<I', len(args)) + b''.join(map(blob, args))
                   + identity[len(group):] + mode_args + pack('<I', 0))
        send(3, payload)
        assert receive() == pack('<I', 1) + identity + pack('<I', 0)

    def send(tag, payload=b''):
        peer.sendall(blob(pack('<I', tag) + payload))

    def receive():
        header = stream.read(4)
        assert len(header) == 4, 'launcher closed its control stream'
        length, = struct.unpack('<I', header)
        assert length <= 2**20
        value = stream.read(length)
        assert len(value) == length, 'launcher frame was truncated'
        return value

    def placed(identity, reply):
        frame = receive()
        assert frame == pack('<I', 9) + identity + reply, frame.hex()

    def end(identity, exit_kind, code):
        assert receive() == pack('<I', 3) + identity + pack('<IiIB', exit_kind, code, 0, 0)
        send(6, identity)

    def probe(assembly, gen, activation, found):
        identity = child(1, gen)
        start(assembly, identity, pack('<QQIII', activation, 60_000, 0, 0, 0))
        frame = receive()
        prefix = pack('<I', 9) + identity + pack('<I', 0 if activation == found else 1)
        assert frame.startswith(prefix) and frame[len(prefix):len(prefix) + 8] == pack('<Q', found), frame
        if found == activation:
            send(5, identity)
            end(identity, 1, 9)
        else:
            end(identity, 0, 1)

    with tempfile.TemporaryFile() as log:
        launcher = subprocess.Popen([compiler, 'dev', 'launcher', '--control', str(control), '--state', str(state)],
                                    stdout=log, stderr=log)
        try:
            deadline = time.monotonic() + 10
            with socket.socket(socket.AF_UNIX) as peer:
                peer.settimeout(15)
                while True:
                    try:
                        peer.connect(str(control))
                        break
                    except (FileNotFoundError, ConnectionRefusedError):
                        assert launcher.poll() is None and time.monotonic() < deadline
                        time.sleep(0.025)
                with peer.makefile('rb') as stream:
                    send(0)
                    assert receive() == bytes(16), 'a fresh launcher has an empty inventory'
                    send(1, group + blob(b'127.0.0.1:0'))
                    assert receive() == pack('<I', 5) + group
                    # Genesis on an empty store commits exactly activation 1.
                    genesis = child(0, 1)
                    start(old, genesis, pack('<I', 0))
                    installed = pack('<IQB', 5, 1, 0)
                    placed(genesis, installed)
                    exited = pack('<IiIB', 0, 0, 0, 0)
                    assert receive() == pack('<I', 3) + genesis + exited
                    # The result is replayable until the host acknowledges the end.
                    send(0)
                    assert receive() == pack('<II', 0, 1) + genesis + pack('<I', 1) + exited + bytes(16)
                    placed(genesis, installed)
                    send(6, genesis)
                    if new is None:
                        # There have been no data commits. A request for 3 must refuse
                        # with the store's next version 2, and leave activation 1 intact.
                        wrong = child(0, 2)
                        start(old, wrong, pack('<IQ', 1, 3))
                        placed(wrong, pack('<IIQ', 11, 8, 2))
                        end(wrong, 0, 1)
                        probe(old, 3, 1, 1)
                        upgrade = child(0, 4)
                        start(old, upgrade, pack('<IQ', 1, 2))
                        placed(upgrade, pack('<IQB', 5, 2, 0))
                        end(upgrade, 0, 0)
                        probe(old, 5, 2, 2)
                        return

                    # The child is in the install's LOCK interval and is unable to
                    # finish migrate. Kill it once. An end without proof is uncertain.
                    crash = child(0, 2)
                    with (live / 'LOCK').open('rb') as lock:
                        start(new, crash, pack('<IQ', 1, 2), [b'hold-install'])
                        deadline = time.monotonic() + 10
                        while True:
                            try:
                                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                            except BlockingIOError:
                                break
                            fcntl.flock(lock, fcntl.LOCK_UN)
                            assert time.monotonic() < deadline, 'install did not take the store lock'
                            time.sleep(0.005)
                    send(5, crash)
                    end(crash, 1, 9)
                    # Undecided recovery first probes NEW at 2. Its Current(1)
                    # selects OLD's pair. Only OLD's successful open proves refusal.
                    probe(new, 3, 2, 1)
                    probe(old, 4, 1, 1)
        except Exception as error:
            log.seek(0)
            error.add_note(log.read().decode(errors='replace'))
            raise
        finally:
            if launcher.poll() is None:
                comm = subprocess.check_output(['ps', '-o', 'comm=', '-p', str(launcher.pid)], text=True)
                assert comm.strip() == 'hirsel', comm
                launcher.kill()
            launcher.wait(timeout=15)
