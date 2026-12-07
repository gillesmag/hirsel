#!/usr/bin/env python3
"""Exercise fleet bucket on two running Directory groups on a fresh systemd VM."""
import json
import os
from pathlib import Path
import pwd
import re
import shutil
import signal
import socket
import subprocess
import sys
import time
from urllib.request import urlopen

from bare_box_up import STATE, UNITS, run
from fleet_deploy_delivery import ObjectServer, KEYS, SeatHandler, address, deploy_fixture, group_dir, pin_host, release_artifact, submit_fixture, verify_code_closure
from scratch_xdg import scratch_xdg


class CutoverBucket(SeatHandler):
    def principal(self, body):
        role = super().principal(body)
        path = re.search(r'/fleet/place/(\d+)/', self.path)
        if role and path and self.server.refuse_second:
            place = path[1]
            if self.server.first is None:
                self.server.first = place
            if self.server.first != place:
                self.server.refused_place = place
                return None
        return role


def until(what, probe):
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        try:
            if value := probe():
                return value
        except (OSError, ValueError):
            pass
        time.sleep(.1)
    raise AssertionError(what)


def restart_catalog():
    launcher = int(run('systemctl', 'show', '-p', 'MainPID', '--value', 'hirsel.service'))
    def children():
        return [int(pid) for pid in Path(f'/proc/{launcher}/task/{launcher}/children').read_text().split()]
    def matching(arg):
        return [pid for pid in children() if arg in Path(f'/proc/{pid}/cmdline').read_bytes().split(b'\0')]
    def controller_pid():
        return int(run('systemctl', 'show', '-p', 'MainPID', '--value', 'hirsel-fleet-control.service'))
    controller = controller_pid()
    assert controller > 1
    catalog, = matching(b'ctl')
    assert Path(f'/proc/{catalog}/cwd').resolve() == STATE
    assert run('ps', '-o', 'comm=', '-p', str(catalog)) in ('platform_main',)
    os.kill(catalog, signal.SIGTERM)
    until('founder failed to restart its Catalog', lambda: set(matching(b'ctl')) - {catalog})
    assert controller_pid() == controller


def exercise(hirsel, prepared):
    if os.getuid() != 0 or STATE.exists() or (UNITS / 'hirsel.service').exists():
        raise ValueError('run as root on a fresh systemd VM with an installed Hirsel release')
    # Exercise the bucketless Fleet conversion, not the single-box Bucket genesis.
    run(hirsel, 'up', '--fleet-listen', address())
    account = pwd.getpwnam('hirsel')
    work = STATE / 'bucket-law'
    work.mkdir(mode=0o700)
    shutil.chown(work, user=account.pw_uid, group=account.pw_gid)
    user = dict(user=account.pw_uid, group=account.pw_gid, extra_groups=[])
    env = dict(os.environ, HOME=str(work), XDG_CONFIG_HOME='/var/lib/hirsel-credentials',
               **scratch_xdg(work / 'operator-cache', work / 'operator'), TMPDIR=str(work))
    def operator(*args):
        return run(hirsel, *args, env=env, cwd=work, **user)

    pin = work / 'context.hcfg'
    run(sys.executable, Path(__file__).resolve(), '--pin', pin, env=env, **user)
    code = work / 'code'
    if prepared:
        recipe, source = prepared
        shutil.copytree(source, code)
        for obj in [code, *code.rglob('*')]:
            shutil.chown(obj, user=account.pw_uid, group=account.pw_gid)
    else:
        source = work / 'release'
        shutil.copytree('tools/tests/fixtures/store-recovery-release', source)
        args = ['build', source, '--entry', 'hirsel.ai/recovery_drill@1/main/main', '--emit', 'recipe',
                '--backend', 'cranelift', '--code-store', code, '--dir', '.',
                '--set', 'build.root_limit=2147483648', '--set', 'place.n_place=1048576']
        for grant in ['Net=Listen 127.0.0.0/8 0-65535', 'Clock', 'Random', 'Telemetry', 'Tasks', 'Process', 'Stderr']:
            args.extend(['--grant', grant])
        recipe = operator(*args)
    groups = {}
    for name in ['amber', 'blue']:
        addr = address()
        binding = deploy_fixture(work / ('manifest-' + name), name, addr)
        deployed = submit_fixture([str(hirsel), 'deploy', '--recipe', recipe, '--code-store', str(code),
                                   '--context', str(pin), *binding, '--wait', '--json'],
                                  env=env, cwd=work, **user)
        groups[name] = (addr, deployed['target']['incarnation'])

    def status(name):
        return json.loads(operator('status', '--group', name + '@' + groups[name][1],
                                   '--context', pin, '--json'))['result']
    def call(name, method, key, expected=None):
        addr = groups[name][0]
        def ready():
            with urlopen(f'http://{addr}/hirsel/status', timeout=2) as response:
                doc = json.load(response)
                return doc['phase'] == 'ready' and release_artifact(STATE, doc['digest'])
        image = until(f'{name} failed to become ready', ready)
        value = (key + 32 * (name == 'blue')) if expected is None else expected
        reply = json.loads(operator('call', image, '--url', f'ws://{addr}/hirsel', '--set', 'place.n_place=1048576',
                                    '--set', 'cli.call_timeout_ms=10000', '--', 'main/' + method, '--arg',
                                    json.dumps([key, ('%02x' % value) * 100])))
        if method == 'row_matches':
            assert reply['tag'] == 'Cut' and reply['complete'], reply
            return reply['value']
        assert reply['tag'] == 'Returned' and reply['value']['tag'] == 'Ok', reply
        return reply['value']['value']

    for name in groups:
        call(name, 'write_row', 1)
    parents = {name: status(name)['store_id'] for name in groups}
    assert all(parents.values()) and len(set(parents.values())) == 2, parents
    restart_catalog()
    objects_fixture = work / 'objects.json'
    objects_fixture.write_text('{}')
    with ObjectServer(objects_fixture) as objects:
        objects.RequestHandlerClass = CutoverBucket
        objects.refuse_second, objects.first, objects.refused_place = False, None, None
        objects.uploads, objects.controller_reads, objects.writer_responses, objects.conditions = {}, [], [], []
        recovery = subprocess.check_output([hirsel, 'secret', 'recovery-public'], input=os.urandom(32)).decode().strip()
        cfg = dict(os.environ, AWS_ACCESS_KEY_ID='expiry', AWS_SECRET_ACCESS_KEY=KEYS['expiry'].decode(),
                   HIRSEL_FLEET_RECOVERY_RECIPIENT=recovery, AWS_REGION='us-east-1',
                   AWS_ENDPOINT_URL_S3=f'http://127.0.0.1:{objects.server_port}')
        command = [hirsel, 'fleet', 'bucket', 's3://drill/fleet']
        for uri in ['s3://drill//other', 's3://drill/fleet//sub', 's3://drill/fleet/%2farchive',
                    's3://drill/fleet/%2e%2e/archive', 's3://drill/fleet/../archive']:
            denied = subprocess.run([*command[:-1], uri], env=cfg, capture_output=True)
            assert denied.returncode and b'invalid Fleet Bucket' in denied.stderr, denied
            assert not objects.requests and not objects.denied
        for owner in ['', '12345678901', '1234567890123', '12345678901X', '１２３４５６７８９０１２']:
            denied = subprocess.run([*command, '--expected-bucket-owner', owner], env=cfg, capture_output=True)
            assert denied.returncode and b'12-digit AWS account ID' in denied.stderr
            assert not objects.requests and not objects.denied
        # The loopback drill endpoint is not AWS, so it takes no expected owner.
        owned = [*command, '--expected-bucket-owner', '012345678901']
        denied = subprocess.run(owned, env=cfg, capture_output=True)
        assert denied.returncode and b'not an AWS endpoint' in denied.stderr, denied
        assert not objects.requests and not objects.denied
        for expiration in ['invalid', '2000-01-01T00:00:00Z']:
            bad = dict(cfg, AWS_SESSION_TOKEN='fixture', AWS_CREDENTIAL_EXPIRATION=expiration)
            denied = subprocess.run(command, env=bad, capture_output=True)
            assert denied.returncode and not objects.requests and not objects.denied, denied
            assert not (STATE / 'sealed/values/fleet_bucket').exists()
            assert all(status(name)['store_id'] == parents[name] for name in groups)
        with socket.socket() as closed_endpoint:
            closed_endpoint.bind(('127.0.0.1', 0))
            endpoint = f'http://127.0.0.1:{closed_endpoint.getsockname()[1]}'
            unreachable = subprocess.run(command, env=dict(cfg, AWS_ENDPOINT_URL_S3=endpoint), capture_output=True)
        assert unreachable.returncode and not objects.requests and not objects.denied, unreachable
        assert not (STATE / 'sealed/values/fleet_bucket').exists()
        assert all(status(name)['store_id'] == parents[name] for name in groups)
        refused = subprocess.run(command, env=dict(cfg, AWS_SECRET_ACCESS_KEY='wrong'), capture_output=True)
        assert refused.returncode and objects.denied, (refused, objects.denied)
        assert not (STATE / 'sealed/values/fleet_bucket').exists()
        for name in groups:
            assert status(name)['store_id'] == parents[name]
            call(name, 'write_row', 2)
        objects.refuse_second = True
        partial = subprocess.run(command, env=cfg, capture_output=True)
        assert partial.returncode and objects.refused_place and objects.first, partial
        assert any(k.startswith(f'fleet/place/{objects.first}/') for k in objects.objects)
        assert not (STATE / 'sealed/values/fleet_bucket').exists()
        for name in groups:
            assert status(name)['store_id'] == parents[name]
            call(name, 'write_row', 5)
        pending_plan = STATE / 'fleet-bucket-pending/plan'
        saved_pending = pending_plan.read_bytes()
        def service_pid():
            return run('systemctl', 'show', '-p', 'MainPID', '--value', 'hirsel.service')

        def mutations():
            return [r for r in objects.requests + objects.denied if r[1] not in ('GET', 'HEAD')]

        pid, before_mutations = service_pid(), mutations()
        conflict = subprocess.run(owned, env=cfg, capture_output=True)
        assert conflict.returncode and b'not an AWS endpoint' in conflict.stderr, conflict.stderr
        assert service_pid() == pid and pending_plan.read_bytes() == saved_pending
        assert mutations() == before_mutations
        # Each recovery or cutover restarts the public sockets. Let systemd's
        # start-limit interval elapse after the burst of deliberate failures.
        _, interval_us = run('busctl', 'get-property', 'org.freedesktop.systemd1',
                             '/org/freedesktop/systemd1/unit/hirsel_2dhttp_2esocket',
                             'org.freedesktop.systemd1.Unit', 'StartLimitIntervalUSec').split()
        time.sleep(int(interval_us) / 1_000_000)
        objects.refuse_second = False
        run(*command, env=cfg)
        verify_code_closure(objects.objects, code, recipe)
        children = {name: status(name)['store_id'] for name in groups}
        assert all(children.values()) and len(set(children.values()) | set(parents.values())) == 4, children
        before = {name: operator('store', 'inspect', group_dir(STATE, name)) for name in groups}
        copied = set(objects.objects)
        for name in groups:
            assert parents[name] in before[name]
            for key in [1, 2, 5]:
                assert call(name, 'row_matches', key) is True
                assert call(name, 'row_matches', key, 255) is False
            call(name, 'write_row', 3)
        written = [key for key in set(objects.objects) - copied if '/e-' in key]
        assert len({key.split('/')[2] for key in written}) == 2, (written, objects.objects.keys())
        run('systemctl', 'restart', 'hirsel.service')
        run(*command, env=cfg)
        for name in groups:
            assert status(name)['store_id'] == children[name]
            assert call(name, 'row_matches', 3) is True
            call(name, 'write_row', 4)
            assert call(name, 'row_matches', 4) is True
            assert operator('store', 'inspect', group_dir(STATE, name)) == before[name]
        profile = STATE / 'fleet-bucket/plan'
        saved = profile.read_bytes()
        assert json.loads(saved)['expected_bucket_owner'] is None
        pid, before_mutations = service_pid(), mutations()
        conflict = subprocess.run(owned, env=cfg, capture_output=True)
        assert conflict.returncode and b'not an AWS endpoint' in conflict.stderr, conflict.stderr
        assert service_pid() == pid and profile.read_bytes() == saved and mutations() == before_mutations
        print('fenced two acknowledged Directory Stores, recovered both Bucket seats, preserved all rows', children)


if __name__ == '__main__':
    if sys.argv[1] == '--pin':
        pin_host(STATE, Path(sys.argv[2]))
    else:
        exercise(Path(sys.argv[1]).resolve(), sys.argv[2:])
