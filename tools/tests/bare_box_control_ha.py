#!/usr/bin/env python3
"""Exercise controller publication, a last-moment leader beat, and standby takeover on a systemd VM."""
import json
import os
from pathlib import Path
import pwd
import shutil
import struct
import subprocess
import sys
import tempfile
from threading import Event
from urllib.parse import parse_qs, urlsplit

from bare_box_up import HTTP_SOCKET, STATE, UNITS, run
from fleet_deploy_delivery import SeatHandler, descendants, exchange, link_identity, process, staging_catalog, until
from store_archive_server import ArchiveServer, KEYS


class DelayedWrite:
    def __init__(self):
        self.started, self.release, self.done = Event(), Event(), Event()
        self.status = None


class ControlBucket(SeatHandler):
    def principal(self, body):
        role = super().principal(body)
        path = urlsplit(self.path)
        namespace = parse_qs(path.query).get('prefix', [path.path.removeprefix('/drill/')])[0]
        if namespace.startswith('fleet/control/'):
            if role not in ('active', 'standby'):
                return None
        elif role in ('active', 'standby') and namespace:
            return None
        if self.command == 'PUT' and path.path.endswith('/head') and self.headers.get('If-Match'):
            self.delay = self.server.delays.pop(role, None)
            if self.delay:
                self.delay.started.set()
                if not self.delay.release.wait(30):
                    return None
        return role

    def multipart_allowed(self, key):
        return ((self.role in ('active', 'standby') and key.startswith('fleet/control/'))
                or super().multipart_allowed(key))

    def answer(self, code, data=b'', etag=None, span=None):
        delay = getattr(self, 'delay', None)
        if delay:
            delay.status = code
            delay.done.set()
            self.delay = None
        super().answer(code, data, etag, span)


def credential(role):
    return json.dumps(dict(AccessKeyId=role, SecretAccessKey=KEYS[role].decode(), Token='',
                           Expiration='never')).encode()


def read_claim(state, tenure, store_id):
    # The controller service is node 1. Its writer claim must identify this
    # published Store and tenure before the maintenance task can mint a plan.
    body = exchange(state / 'fleet.sock', struct.pack('<IQQ', 14, 1, tenure))
    prefix = struct.pack('<IQQQQI', 26, *store_id, 1, tenure, 1)
    assert body.startswith(prefix) and len(body) > len(prefix), body.hex()
    return body[4:]


def check_claim(state, claim):
    return exchange(state / 'fleet.sock', struct.pack('<I', 15) + claim)


def exercise(hirsel):
    if os.getuid() != 0 or STATE.exists():
        raise ValueError('run as root on a fresh systemd VM')
    KEYS.update(active=b'active-control-test', standby=b'standby-control-test')
    # Both processes have the same scheduling policy. Only the simulator decides
    # when the two outstanding conditional PUTs become visible.
    dropin = UNITS / 'hirsel.service.d'
    dropin.mkdir()
    (dropin / 'test-clock.conf').write_text('[Service]\nEnvironment=HIRSEL_CONTROL_BEAT_MS=200 '
            'HIRSEL_CONTROL_WINDOW_MS=1500 HIRSEL_CONTROL_JITTER_MS=50\n')
    run(hirsel, 'up')
    account = pwd.getpwnam('hirsel')
    user = dict(user=account.pw_uid, group=account.pw_gid, extra_groups=[])
    host_env = dict(os.environ, XDG_CONFIG_HOME='/var/lib/hirsel-credentials')
    def owner(*args, **kw):
        return run(hirsel, *args, env=host_env, **user, **kw)
    def set_value(state, name, role, env, **kwargs):
        subprocess.run([hirsel, 'secret', 'set', name, '--state', state], env=env,
                       input=credential(role), check=True, **kwargs)
    def status(state, **kwargs):
        return json.loads(run(hirsel, 'fleet', 'status', '--state', state, '--json', **kwargs))
    recovery = subprocess.check_output([hirsel, 'secret', 'recovery-public'], input=os.urandom(32)).decode().strip()
    owner('secret', 'init', '--state', STATE, '--recovery-recipient', recovery)
    set_value(STATE, 'fleet_control_write', 'active', host_env, **user)
    with tempfile.TemporaryDirectory() as name:
        work = Path(name)
        fixture = work / 'objects.json'
        fixture.write_text('{}')
        with ArchiveServer(fixture) as objects:
            objects.RequestHandlerClass = ControlBucket
            objects.delays, objects.uploads = {}, {}
            objects.controller_reads, objects.writer_responses, objects.conditions = [], [], []
            cfg = dict(os.environ, AWS_REGION='us-east-1', AWS_ENDPOINT_URL_S3=f'http://127.0.0.1:{objects.server_port}')
            attach = [hirsel, 'fleet', 'bucket', 's3://drill/fleet']
            bad = dict(cfg, AWS_ACCESS_KEY_ID='expiry', AWS_SECRET_ACCESS_KEY='wrong')
            refused = subprocess.run(attach, env=bad, capture_output=True)
            assert refused.returncode and objects.denied and (STATE / 'store').is_dir()
            assert not (STATE / 'fleet-bucket').exists()
            set_value(STATE, 'fleet_bucket', 'expiry', host_env, **user)
            run(*attach, env=cfg)
            boot = json.loads((STATE / 'store').read_text())
            assert boot['coordinates']['prefix'].startswith('fleet/control/')
            assert (STATE / 'retired-control/LOCK').is_file()
            # Redeem over the public QUIC path. The sealed response can only be opened by this worker.
            invitation = json.loads(owner('fleet', 'invite', '--state', STATE, '--json'))['token']
            worker = work / 'worker'
            worker.mkdir(mode=0o700)
            link_identity(worker / 'fleet', 'worker')
            wenv = dict(os.environ, XDG_CONFIG_HOME=str(work / 'worker-config'))
            info = run(hirsel, 'secret', 'init', '--state', worker, '--recovery-recipient', recovery, env=wenv)
            key = dict(v.split('=') for v in info.split())['recipient']
            with staging_catalog(hirsel, worker, wenv):
                reply = subprocess.check_output([hirsel.parent / 'libexec/hirsel/fleet_redeem',
                        '127.0.0.2:7443', key], input=invitation.encode(), cwd=worker, env=wenv)
            size = int.from_bytes(reply[:4], 'little')
            subprocess.run([hirsel, 'secret', 'set', 'fleet_bucket', '--encrypted', '--state', worker],
                           input=reply[4+size+32:], check=True, env=wenv)
            assert not (worker / 'sealed/values/fleet_control_write').exists()
            before = status(STATE, env=host_env, **user)
            assert [r['node'] for r in before['nodes']] == [1, 2], before
            old = read_claim(STATE, before['controller_incarnation'], boot['store'])
            start = len(objects.requests)
            assert check_claim(STATE, old) == struct.pack('<I', 26) + old
            assert any(role == 'active' and verb == 'GET' and key.endswith('/head')
                       for role, verb, key, _ in objects.requests[start:])
            replica = work / 'standby'
            replica.mkdir(mode=0o700)
            shutil.copytree(STATE / 'identity', replica / 'identity')
            shutil.copyfile(STATE / 'store', replica / 'store')
            (replica / 'fleet-bucket').mkdir()
            shutil.copyfile(STATE / 'fleet-bucket/plan', replica / 'fleet-bucket/plan')
            env = dict(os.environ, XDG_CONFIG_HOME=str(work / 'standby-config'),
                       HIRSEL_CONTROL_BEAT_MS='200', HIRSEL_CONTROL_WINDOW_MS='1500',
                       HIRSEL_CONTROL_JITTER_MS='50')
            run(hirsel, 'secret', 'init', '--state', replica, '--recovery-recipient', recovery, env=env)
            set_value(replica, 'fleet_bucket', 'expiry', env)
            set_value(replica, 'fleet_control_write', 'standby', env)
            launcher = int(run('systemctl', 'show', '-p', 'MainPID', '--value', 'hirsel.service'))
            _, argv = next((pid, argv) for pid, argv in descendants(launcher)
                           if Path(argv[0]).name == 'fleet_control_ha')
            with process([hirsel, 'fleet', 'control', '--state', replica, '--listen', argv[1]], env):
                until('standby never observed the head', lambda: any(
                    role == 'standby' and verb == 'GET' and key.endswith('/head')
                    for role, verb, key, _ in objects.requests))
                leader, follower = DelayedWrite(), DelayedWrite()
                objects.delays.update(active=leader, standby=follower)
                assert leader.started.wait(10) and follower.started.wait(10)
                leader.release.set()
                assert leader.done.wait(5) and leader.status == 200
                follower.release.set()
                assert follower.done.wait(5) and follower.status == 412
                assert not (replica / 'fleet.sock').exists()
                # Stop the old service with a conditional beat already at S3. Deliver
                # that request after the standby has claimed and served its recovered DB.
                late = DelayedWrite()
                objects.delays['active'] = late
                assert late.started.wait(10)
                run('systemctl', 'stop', HTTP_SOCKET)
                until('standby never became controller', lambda: (replica / 'fleet.sock').exists())
                after = status(replica, env=env)
                assert after['controller_incarnation'] > before['controller_incarnation']
                assert check_claim(replica, old) == struct.pack('<I', 27)
                current = read_claim(replica, after['controller_incarnation'], boot['store'])
                assert current != old and check_claim(replica, current) == struct.pack('<I', 26) + current
                assert [(r['node'], r['incarnation']) for r in before['nodes'] if r['node'] != 1] == [
                    (r['node'], r['incarnation']) for r in after['nodes'] if r['node'] != 1]
                late.release.set()
                assert late.done.wait(5) and late.status == 412
                with staging_catalog(hirsel, replica, env):
                    denied = subprocess.run([hirsel.parent / 'libexec/hirsel/fleet_ask', 'bucket-founder', 'json'],
                                            cwd=replica, env=env, capture_output=True)
                    assert denied.returncode and b'controller refused founder enrollment' in denied.stderr
            assert all(role in ('active', 'standby') for role, _, key, _ in objects.requests
                       if key.startswith('fleet/control/'))
            print('resumed beat vetoed takeover; restricted standby recovered the roster and fenced the delayed writer')


if __name__ == '__main__':
    exercise(Path(sys.argv[1]).resolve())
