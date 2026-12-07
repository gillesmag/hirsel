#!/usr/bin/env python3
"""Run the joining host's systemd installer on a fresh VM with a separate Fleet controller."""
import base64
import hashlib
import hmac
import itertools
import json
import os
import re
import signal
import socket
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

from bare_box_up import STATE, UNITS, run
from fleet_deploy_delivery import assignment_key, link_identity, listening, process, seal_writer, staging_catalog, until
from store_object_server import KEYS

P25519 = 2 ** 255 - 19


def x25519_base(scalar):
    """RFC 7748 X25519 of `scalar` with the base point 9."""
    k = bytearray(scalar)
    k[0] &= 248
    k[31] = k[31] & 127 | 64
    n = int.from_bytes(k, 'little')
    x2, z2, x3, z3, swap = 1, 0, 9, 1, 0
    for t in reversed(range(255)):
        bit = n >> t & 1
        if swap ^ bit:
            x2, x3, z2, z3 = x3, x2, z3, z2
        swap = bit
        a, b, c, d = x2 + z2, x2 - z2, x3 + z3, x3 - z3
        aa, bb, da, cb = a * a % P25519, b * b % P25519, d * a % P25519, c * b % P25519
        e = aa - bb
        x3, z3 = (da + cb) ** 2 % P25519, 9 * (da - cb) ** 2 % P25519
        x2, z2 = aa * bb % P25519, e * (aa + 121665 * e) % P25519
    if swap:
        x2, z2 = x3, z3
    return (x2 * pow(z2, P25519 - 2, P25519) % P25519).to_bytes(32, 'little')


def sealing_recipient(root):
    """The public sealing recipient a host derives from its 32-byte sealing root."""
    prk = hmac.digest(b'hirsel host seal v1', root, 'sha256')
    return x25519_base(hmac.digest(prk, b'secret recipient\x01', 'sha256'))


HEX_PAIRS = re.compile(rb'(?:(?:0[xX]|\\x)?[0-9a-fA-F]{2}[\s:,;._-]{0,3}){32,}')
BASE64 = re.compile(rb'[A-Za-z0-9+/_-]{43,}')


def root_candidates(data):
    """Every 32-byte value `data` holds raw, as hex (with or without separators), as
    base64 at any alignment, or as a JSON byte array."""
    def windows(blob):
        return (blob[at:at + 32] for at in range(len(blob) - 31))

    yield from windows(data)
    for text in re.findall(rb'(?=([0-9a-fA-F]{64}))', data):
        yield bytes.fromhex(text.decode())
    for run in HEX_PAIRS.findall(data):
        for parity in (0, 1):
            digits = re.sub(rb'0[xX]|\\x|[^0-9a-fA-F]', b'', run)[parity:]
            yield from windows(bytes.fromhex(digits[:len(digits) & ~1].decode()))
    for run in BASE64.findall(data):
        standard = run.replace(b'-', b'+').replace(b'_', b'/')
        for shift in range(4):
            text = standard[shift:]
            text = text[:len(text) - (len(text) % 4 == 1)]
            yield from windows(base64.b64decode(text + b'=' * (-len(text) % 4)))
    for array in re.findall(rb'\[([0-9,\s]+)\]', data):
        values = [int(v) for v in array.split(b',') if v.strip()]
        if all(v < 256 for v in values):
            yield from windows(bytes(values))


def exercise(hirsel):
    credentials = Path('/var/lib/hirsel-credentials')
    if STATE.exists() or credentials.exists() or any(UNITS.glob('hirsel*')):
        raise RuntimeError('this law needs a fresh systemd VM')
    if not shutil.which('strace'):
        raise RuntimeError('this law needs strace')
    with tempfile.TemporaryDirectory() as work:
        control = Path(work)
        identity = control / 'identity'
        link_identity(identity, 'controller')
        assignment_key(identity)
        (identity / 'bucket.key').write_bytes(KEYS['reader'])
        (identity / 'bucket.key').chmod(0o600)
        env = dict(os.environ, XDG_CONFIG_HOME=str(control / 'config'),
                   HIRSEL_FLEET_BUCKET_ENDPOINT='http://127.0.0.2:7700',
                   HIRSEL_FLEET_BUCKET_REGION='us-east-1', HIRSEL_FLEET_BUCKET_NAME='drill',
                   HIRSEL_FLEET_BUCKET_PREFIX='fleet/', HIRSEL_FLEET_BUCKET_ACCESS='reader')
        seal_writer(hirsel, control, env)

        def invite(*extra):
            return json.loads(run(hirsel, 'fleet', 'invite', '--state', control, '--json', *extra, env=env))['result']['token']

        def up(token, *, refused=None):
            result = subprocess.run([hirsel, 'up', '--join', token], capture_output=True, text=True)
            if refused is None:
                assert result.returncode == 0, result.stderr
            else:
                assert result.returncode and refused in result.stderr, result.stderr
                assert not STATE.exists() and not credentials.exists() and not any(UNITS.glob('hirsel*'))
                left = [p for p in STATE.parent.glob('.hirsel-*') if p.name != '.hirsel-credentials.lock']
                assert not left, left

        def interrupted(call, point, token):
            return subprocess.run(['strace', '-qq', '-o', '/dev/null', '-e', f'trace={call}',
                                   '-e', f'inject={call}:signal=KILL:when={point}',
                                   hirsel, 'up', '--join', token], capture_output=True)

        def roster():
            return json.loads(run(hirsel, 'fleet', 'status', '--state', control, '--json', env=env))['result']['nodes']

        local_env = {name: value for name, value in env.items()
                     if not name.startswith('HIRSEL_FLEET_BUCKET_')}
        with process([hirsel, 'fleet', 'control', '--state', control, '--listen', '127.0.0.2:7444'],
                     local_env, control / 'fleet.sock'):
            before = roster()
            up(invite(), refused='run hirsel fleet bucket')
            assert [(n['node'], n['incarnation']) for n in roster()] == [
                (n['node'], n['incarnation']) for n in before]
        until('previous Fleet controller still owns its sockets',
              lambda: not any(listening(control / name) for name in ('fleet.sock', 'placement.sock')))

        with process([hirsel, 'fleet', 'control', '--state', control, '--listen', '127.0.0.2:7444'],
                     env, control / 'fleet.sock'):
            before = [(n['node'], n['incarnation']) for n in roster()]
            up('invalid', refused='invalid Fleet join token')
            expiry = int(time.time() * 1000) + 1500
            stale = invite('--expires-at', str(expiry))
            time.sleep(max(0, expiry / 1000 - time.time()) + .02)
            up(stale, refused='invitation expired')
            assert [(n['node'], n['incarnation']) for n in roster()] == before
            spent = invite()
            other = control / 'other'
            other.mkdir(mode=0o700)
            link_identity(other / 'fleet', 'other')
            # Only a synthetic recipient is used for this throwaway redemption.
            recipient = run(hirsel, 'secret', 'status', '--state', control, env=env)
            key = dict(v.split('=') for v in recipient.split())['recipient']
            helper = hirsel.parent / 'libexec/hirsel/fleet_redeem'
            with staging_catalog(hirsel, other, env):
                result = subprocess.run([helper, '127.0.0.3:7443', key], input=spent.encode(),
                                        capture_output=True, cwd=other, env=env)
            assert result.returncode == 0, result.stderr
            up(spent, refused='invitation already spent')
            # The refusal removes the pending state. Kill the installer at each unlink it
            # makes, through that removal: the same command refuses again and leaves
            # nothing behind.
            for point in itertools.count(1):
                killed = interrupted('unlinkat', point, spent)
                up(spent, refused='invitation already spent')
                if killed.returncode != -signal.SIGKILL:
                    break
            print(f'refusal repeated after a kill at each of {point - 1} unlinks', flush=True)
            token = invite()
            up(token)

            def serving():
                return next((n for n in roster() if n['node'] == 3 and n['state'] == 'serving'), None)

            joined = until('joined service never entered the roster', serving)
            unit = (UNITS / 'hirsel.service').read_text()
            assert ' host run --joined' in unit and token not in unit
            assert not (STATE / 'identity/assign.der').exists() and not (STATE / 'fleet.sock').exists()
            assert json.loads((STATE / 'fleet/enrollment').read_bytes())['bucket']
            value = STATE / 'sealed/values/fleet_bucket'
            assert value.is_file() and KEYS['expiry'] not in value.read_bytes()
            status = run('runuser', '-u', 'hirsel', '--', hirsel, 'secret', 'status', '--state', STATE)
            assert dict(v.split('=') for v in status.split())['recipient'] != key

            def snapshot():
                files = ['fleet/key.der', 'fleet/cert.der', 'fleet/enrollment', 'sealed/host', 'sealed/values/fleet_bucket']
                return [hashlib.sha256((STATE / f).read_bytes()).digest() for f in files]

            keys = snapshot()
            pid = run('systemctl', 'show', '-p', 'MainPID', '--value', 'hirsel.service')
            up(token)
            assert snapshot() == keys and serving()['incarnation'] == joined['incarnation']
            assert run('systemctl', 'show', '-p', 'MainPID', '--value', 'hirsel.service') == pid
            with socket.socket(socket.AF_INET6, socket.SOCK_STREAM) as probe:
                probe.bind(('::', 0))
                port = str(probe.getsockname()[1])
            conflict = subprocess.run([hirsel, 'host', 'run', '--joined', '--ports', port,
                                       '--set', 'host.bucket.cred=sealed:another'],
                                      capture_output=True, text=True)
            assert conflict.returncode and 'CredentialSourceConflict' in conflict.stderr, conflict.stderr
            assert snapshot() == keys
            # A local declaration of the enrolled seat credential survives restart.
            settings = Path('/etc/hirsel/host.hcfg')
            settings.parent.mkdir(exist_ok=True)
            with settings.open('x') as out:
                out.write('host_v1.Host(bucket: Some(BucketCredentials(cred: "sealed:fleet_bucket")))\n')
            run('systemctl', 'restart', 'hirsel.service')
            until('joined service did not recover its identity',
                  lambda: serving() and serving()['incarnation'] == joined['incarnation'] + 1)
            assert snapshot() == keys
            journal = run('journalctl', '--unit', 'hirsel.service', '--no-pager')
            assert all(value not in journal for value in (token, spent, stale, KEYS['expiry'].decode()))

            def reset():
                units = [unit.name for unit in UNITS.glob('hirsel*')]
                subprocess.run(['systemctl', 'disable', '--now', *units], capture_output=True)
                for unit in UNITS.glob('hirsel*'):
                    shutil.rmtree(unit) if unit.is_dir() else unit.unlink()
                run('systemctl', 'daemon-reload')
                subprocess.run(['systemctl', 'reset-failed'], capture_output=True)
                for path in [STATE, credentials, settings.parent, *STATE.parent.glob('.hirsel-*')]:
                    shutil.rmtree(path, ignore_errors=True)

            # Kill the installer at each rename it makes, before the controller commits and
            # after, until one lands after the host state is published. An invitation names
            # one binding, so the same command must finish the one node it admitted.
            committed = []
            for call in ('rename', 'renameat', 'renameat2'):
                for point in itertools.count(1):
                    reset()
                    known = {n['node'] for n in roster()}
                    token = invite()
                    killed = interrupted(call, point, token)
                    published = STATE.exists()
                    if not published and any(n['node'] not in known for n in roster()):
                        enrolled = (credentials / 'pending-host/fleet/enrollment').exists()
                        committed.append((call, point, enrolled))
                    print(f'{call} {point}: exit {killed.returncode}, committed {bool(committed)}', flush=True)
                    up(token)
                    fresh = [n['node'] for n in roster() if n['node'] not in known]
                    assert len(fresh) == 1, (call, point, fresh)
                    until(f'node {fresh[0]} killed at {call} {point} never served',
                          lambda: any(n['node'] == fresh[0] and n['state'] == 'serving' for n in roster()))
                    if published or not killed.returncode:
                        break
            assert any(not enrolled for *_, enrolled in committed), \
                f'no kill landed between the controller commit and the enrollment record: {committed}'

            # Kill the installer at each fsync it makes, from the first through the one
            # after which the host state is published. No file the installer has written
            # by any of those points may hold the host's sealing root in a readable form.
            reset()
            token = invite()
            seen = {}
            # Each run starts from the phase the last kill left, so the count restarts
            # there: every fsync of prepare, then of resume, is a kill point.
            def phase():
                return credentials.exists(), (credentials / 'pending-host/fleet/enrollment').exists()

            start, point, kills = phase(), 0, 0
            while True:
                point = 1 if phase() != start else point + 1
                start = phase()
                killed = interrupted('fsync', point, token)
                kills += 1
                print(f'fsync {point} from {start}: exit {killed.returncode}', flush=True)
                for top in [credentials, STATE, *STATE.parent.glob('.hirsel-*')]:
                    for path in top.rglob('*') if top.is_dir() else [top]:
                        if path.is_file():
                            data = path.read_bytes()
                            seen.setdefault(hashlib.sha256(data).digest(), (point, path, data))
                if killed.returncode != -signal.SIGKILL or STATE.exists():
                    break
            up(token)
            status = run('runuser', '-u', 'hirsel', '--', hirsel, 'secret', 'status', '--state', STATE)
            recipient = bytes.fromhex(dict(v.split('=') for v in status.split())['recipient'])
            print(f'scanning {sum(len(d) for *_, d in seen.values())} bytes in {len(seen)} distinct'
                  f' files written across {kills} kills', flush=True)
            checked = set()
            for at, path, data in seen.values():
                fresh = set(root_candidates(data)) - checked
                assert not any(sealing_recipient(v) == recipient for v in fresh), \
                    f'{path} holds the host sealing root at fsync {at}'
                checked |= fresh
            reset()
            known = {n['node'] for n in roster()}
            unknown = invite()
        until('previous Fleet controller still owns its sockets',
              lambda: not any(listening(control / name) for name in ('fleet.sock', 'placement.sock')))

        # With no controller to answer, the outcome is unknown: the command exits 75 and
        # keeps the binding, and the same command finishes once the controller is back.
        result = subprocess.run([hirsel, 'up', '--join', unknown], capture_output=True, text=True)
        assert result.returncode == 75 and 'outcome unknown' in result.stderr, (result.returncode, result.stderr)
        assert credentials.exists() and not STATE.exists()
        with process([hirsel, 'fleet', 'control', '--state', control, '--listen', '127.0.0.2:7444'],
                     env, control / 'fleet.sock'):
            up(unknown)
            until('the host whose outcome was unknown never served',
                  lambda: [n['node'] for n in roster() if n['node'] not in known and n['state'] == 'serving'])
        print('passed systemd join, sealed delivery, monotonic node, replay, expiry, repeat, restart,'
              f' interrupted joins at {committed}, an unknown outcome and a sealed pending root')


if __name__ == '__main__':
    exercise(Path(sys.argv[1]).resolve())
