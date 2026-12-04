#!/usr/bin/env python3
"""Run the joining host's systemd installer on a fresh VM with a separate Fleet controller."""
import hashlib
import json
import os
import socket
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from bare_box_up import STATE, UNITS, run
from fleet_deploy_delivery import assignment_key, link_identity, listening, process, seal_writer, staging_catalog, until
from store_archive_server import KEYS


def exercise(hirsel):
    credentials = Path('/var/lib/hirsel-credentials')
    if STATE.exists() or credentials.exists() or any(UNITS.glob('hirsel*')):
        raise RuntimeError('this law needs a fresh systemd VM')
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
            return json.loads(run(hirsel, 'fleet', 'invite', '--state', control, '--json', *extra, env=env))['token']

        def up(token, *, refused=None):
            result = subprocess.run([hirsel, 'up', '--join', token], capture_output=True, text=True)
            if refused is None:
                assert result.returncode == 0, result.stderr
            else:
                assert result.returncode and refused in result.stderr, result.stderr
                assert not STATE.exists() and not credentials.exists() and not any(UNITS.glob('hirsel*'))

        def roster():
            return json.loads(run(hirsel, 'fleet', 'status', '--state', control, '--json', env=env))['nodes']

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
            print('passed systemd join, sealed delivery, monotonic node, replay, expiry, repeat and restart')


if __name__ == '__main__':
    exercise(Path(sys.argv[1]).resolve())
