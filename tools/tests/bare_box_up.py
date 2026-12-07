#!/usr/bin/env python3
"""Exercise hirsel up on a fresh systemd VM, as root, using an installed release."""
import hashlib
import json
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys

STATE = Path('/var/lib/hirsel')
UNITS = Path('/etc/systemd/system')
HTTP_SOCKET = 'hirsel-http.socket'
PUBLIC_SOCKETS = (HTTP_SOCKET, 'hirsel-https.socket', 'hirsel-quic.socket')
ACTIVATION_ENV = ('LISTEN_PID', 'LISTEN_PIDFDID', 'LISTEN_FDS', 'LISTEN_FDNAMES')


def run(*args, **kwargs):
    result = subprocess.run(args, text=True, capture_output=True, **kwargs)
    if result.returncode:
        raise RuntimeError(f'{args} exited {result.returncode}\n{result.stdout}\n{result.stderr}')
    return result.stdout.strip()


def public_sockets(host):
    def sockets(pid):
        links = set()
        for descriptor in Path(f'/proc/{pid}/fd').iterdir():
            try:
                links.add(str(descriptor.readlink()))
            except FileNotFoundError:
                pass
        return links

    expected = set()
    for table, port, state in [('tcp6', 80, '0A'), ('tcp6', 443, '0A'), ('udp6', 443, '07')]:
        rows = [line.split() for line in Path(f'/proc/net/{table}').read_text().splitlines()[1:]]
        inode, = [r[9] for r in rows if r[1] == f'{"0" * 32}:{port:04X}' and r[3] == state]
        expected.add(f'socket:[{inode}]')
    assert expected <= sockets(1), 'system manager lost its public sockets'
    assert expected <= sockets(host), 'launcher lost its public sockets'
    # Connect through the listener before inspecting the live ingress process.
    with socket.create_connection(('127.0.0.1', 80), timeout=10) as client:
        client.sendall(b'GET /probe HTTP/1.1\r\nHost: bare.test\r\nConnection: close\r\n\r\n')
        status = client.makefile('rb').readline()
        assert status.startswith(b'HTTP/1.1 308 '), status
    children = Path(f'/proc/{host}/task/{host}/children').read_text().split()
    ingress, = [p for p in children if b'ingress' in Path(f'/proc/{p}/cmdline').read_bytes().split(b'\0')]
    assert expected <= sockets(ingress), 'ingress did not receive all three manager sockets'
    return expected


def detached_http(hirsel):
    with socket.socket(socket.AF_INET6, socket.SOCK_STREAM) as probe:
        probe.bind(('::', 0))
        port = probe.getsockname()[1]
    env = {key: value for key, value in os.environ.items() if key not in ACTIVATION_ENV}
    unit = 'hirsel-bare-box-detached.service'
    try:
        run('systemd-run', f'--unit={unit}', '--uid=hirsel', '--property=Delegate=yes',
            '--property=Type=exec', hirsel, 'host', 'run', '--ports', str(port), env=env)
        pid = run('systemctl', 'show', '-p', 'MainPID', '--value', unit)
        assert int(pid) > 1, run('journalctl', '-u', unit, '--no-pager')
        run('runuser', '-u', 'hirsel', '--', 'env', f'MAINPID={pid}', hirsel, 'host', 'ready')
        for address in ('127.0.0.1', '::1'):
            with socket.create_connection((address, port), timeout=10) as client:
                client.sendall(b'GET /probe HTTP/1.1\r\nHost: bare.test\r\nConnection: close\r\n\r\n')
                with client.makefile('rb') as reply:
                    status = reply.readline()
                assert status.startswith(b'HTTP/1.1 '), status
    finally:
        run('systemctl', 'stop', unit)


def loopback_case(hirsel):
    """Seat a packed release through the founder, then inspect its streamed bucket head."""
    from datetime import datetime, timezone
    import pwd
    import shutil

    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
    from fleet_deploy_delivery import address, deploy_fixture, descendants, submit_fixture, until
    from fleet_host_erase import fetch_object
    from fleet_journal_law import build_cell_place, head_frames, swap
    from scratch_xdg import scratch_xdg

    account = pwd.getpwnam('hirsel')
    user = dict(user=account.pw_uid, group=account.pw_gid, extra_groups=[])
    work = STATE / 'loopback-law'
    work.mkdir(mode=0o700)
    shutil.chown(work, user=account.pw_uid, group=account.pw_gid)
    env = dict(os.environ, HOME=str(work), TMPDIR=str(work),
               XDG_CONFIG_HOME='/var/lib/hirsel-credentials',
               **scratch_xdg(work / 'operator-cache', work / 'operator'))
    pin = work / 'context.hcfg'
    identity = run(sys.executable, Path(__file__).resolve(), '--pin', pin, env=env, **user)

    def operator(*args):
        return json.loads(run(hirsel, *args, '--context', pin, '--json', env=env, cwd=work, **user))['result']

    node = operator('host', 'show')
    assert node['node'] == '1' and node['bucket'] and node['journal_ready'], node
    bucket = node['bucket']
    endpoint = bucket['endpoint']
    bucket_dir = STATE / 'bucket'
    port = (bucket_dir / 'port.json').read_bytes()
    assert endpoint == f'http://127.0.0.1:{json.loads(port)}', bucket
    assert (bucket_dir / 'index').is_dir()
    credential_file = STATE / 'credentials.json'
    assert credential_file.stat().st_mode & 0o777 == 0o600
    credentials = credential_file.read_bytes()
    roles = json.loads(credentials)
    assert set(roles) == {'control', 'worker', 'restore'}
    for field in ('access_key_id', 'secret_access_key'):
        assert len({r[field] for r in roles.values()}) == 3, f'role {field} reused'

    # The CLI runs the same managed launcher as the unit. It must refuse before
    # delegating a child, persisting credentials, or spawning the bucket helper.
    bad_state = work / 'nonzero-cache'
    refused = subprocess.run(
        [hirsel, 'host', 'run', '--state', bad_state, '--ports', address().rsplit(':', 1)[1],
         '--set', 'host.objects_cache_bytes=1'], env=env, cwd=work, **user,
        capture_output=True, text=True, timeout=10,
    )
    assert refused.returncode and 'objects-cache=0' in refused.stderr, refused
    assert not (bad_state / 'bucket').exists()

    recipe, code = build_cell_place(hirsel, work, env, packed=True, **user)
    addr = address()
    binding = deploy_fixture(work / 'manifest', 'loopback', addr)
    submit_fixture([str(hirsel), 'deploy', '--recipe', recipe, '--code-store', str(code),
                    '--context', str(pin), *binding, '--wait', '--json'],
                   env=env, cwd=work, placed=False, **user)
    # An ordinary deploy registers the group without its Store; ask the controller
    # to assign it to the founder so the real signed delivery admits the journal slot.
    run(sys.executable, Path(__file__).resolve(), '--place', identity, env=env, **user)

    def status():
        return operator('status', '--group', 'loopback')

    def served():
        return (row := status())['health'] == 'Serving' and row

    installed = until('the founder did not seat its first Place', served)
    assert installed['store_id'], installed
    assignment, = [a for a in operator('host', 'show')['assignments']
                   if a['group'] == 'loopback' and a['current']]
    restore = roles['restore']
    key = f"{bucket['prefix']}place/{assignment['place']}/head"

    def check_streamed_packed(store_id):
        pid = run('systemctl', 'show', '-p', 'MainPID', '--value', 'hirsel.service')
        assert int(pid) > 1
        children = [argv for _, argv in descendants(pid) if argv]
        assert any(Path(argv[0]).name == 'pack_host' for argv in children), children
        assert not any('--hirsel-wake' in argv for argv in children), children
        head = fetch_object(endpoint, key, bucket=bucket['name'], access=restore['access_key_id'],
                            secret=restore['secret_access_key'].encode(), region=bucket['aws_region'],
                            stamp=datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%SZ'))
        assert 0x0100 in head_frames(head), 'the Fleet Place head has no streamed attachment'
        hi, lo = struct.unpack_from('<QQ', head, 32)
        assert f'{hi:016x}{lo:016x}' == store_id

    assert swap(hirsel, env, STATE, addr, 9441, **user) == 0
    check_streamed_packed(installed['store_id'])

    def check_restart():
        assert (bucket_dir / 'port.json').read_bytes() == port
        assert credential_file.read_bytes() == credentials
        assert operator('host', 'show')['bucket'] == bucket
        recovered = until('the founder did not reseat its Place after restart', served)
        assert recovered['store_id'] == installed['store_id']
        assert swap(hirsel, env, STATE, addr, 9442, **user) == 9441
        check_streamed_packed(recovered['store_id'])

    return check_restart


def exercise(hirsel):
    if STATE.exists() or any(UNITS.glob('hirsel*.socket')) or (UNITS / 'hirsel.service').exists():
        raise ValueError('this law needs a fresh systemd VM')
    # host run rejects invalid activation metadata before creating state.
    activation = dict(os.environ, LISTEN_PID=str(os.getpid()), LISTEN_FDS='3', LISTEN_FDNAMES='quic:http:https')
    refused = subprocess.run([hirsel, 'host', 'run'], env=activation, capture_output=True, text=True)
    assert refused.returncode and 'for this process' in refused.stderr, refused
    assert not STATE.exists()
    # A refused install must leave the original listener usable.
    with socket.socket() as busy:
        busy.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        busy.bind(('127.0.0.1', 80))
        busy.listen()
        refused = subprocess.run([hirsel, 'up'], capture_output=True, text=True)
        assert refused.returncode and '80' in refused.stderr, refused
        with socket.create_connection(busy.getsockname()) as client, busy.accept()[0] as peer:
            client.sendall(b'x')
            assert peer.recv(1) == b'x'
    run(hirsel, 'up')
    assert run('systemctl', 'is-enabled', 'hirsel.service') == 'enabled'
    assert run('systemctl', 'is-active', 'hirsel.service') == 'active'
    unit = (UNITS / 'hirsel.service').read_text()
    for setting in ('Delegate=yes', 'Restart=always', 'User=hirsel', 'NoNewPrivileges=yes', 'CapabilityBoundingSet=\n'):
        assert setting in unit, setting
    for name, kind, port in [('http', 'Stream', 80), ('https', 'Stream', 443), ('quic', 'Datagram', 443)]:
        path = UNITS / f'hirsel-{name}.socket'
        assert f'FileDescriptorName={name}' in path.read_text()
        assert f'Listen{kind}=[::]:{port}' in path.read_text()
        assert run('systemctl', 'is-active', path.name) == 'active'

    def snapshot():
        def digest(name):
            path = STATE / 'identity' / name
            assert path.stat().st_mode & 0o077 == 0
            return hashlib.sha256(path.read_bytes()).digest()

        keys = [digest(k) for k in ('cert.der', 'key.der', 'assign.der', 'assign.pub')]
        status = json.loads(run('runuser', '-u', 'hirsel', '--', hirsel, 'fleet', 'status', '--state', STATE, '--json'))['result']
        assert status['controller'] == 1 and status['controller_incarnation'] > 0, status
        assert [(node['node'], node['state']) for node in status['nodes']] == [(1, 'serving')], status
        return keys, status['controller_incarnation']

    check_restart = loopback_case(hirsel)
    keys, epoch = snapshot()
    pid = run('systemctl', 'show', '-p', 'MainPID', '--value', 'hirsel.service')
    assert int(pid) > 1
    listeners = public_sockets(pid)
    assert int(next(l.split()[1] for l in Path(f'/proc/{pid}/status').read_text().splitlines() if l.startswith('CapEff:')), 16) == 0
    run(hirsel, 'up')
    assert snapshot() == (keys, epoch)
    assert run('systemctl', 'show', '-p', 'MainPID', '--value', 'hirsel.service') == pid
    run('systemctl', 'restart', 'hirsel.service')
    recovered, new_epoch = snapshot()
    assert recovered == keys and new_epoch == epoch + 1
    check_restart()
    assert public_sockets(run('systemctl', 'show', '-p', 'MainPID', '--value', 'hirsel.service')) == listeners
    run('systemctl', 'stop', HTTP_SOCKET)
    for name in ('hirsel.service', *PUBLIC_SOCKETS):
        state = run('systemctl', 'show', '-p', 'ActiveState,Result', name)
        assert set(state.splitlines()) == {'ActiveState=inactive', 'Result=success'}, (name, state)
    detached_http(hirsel)
    print('passed occupied-port refusal, activation, streamed loopback startup, repeated install, '
          'recovery, default stop transaction, and detached HTTP')


if __name__ == '__main__':
    if sys.argv[1] == '--pin':
        sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'core/tools'))
        from operator_fixture import pin_host
        print(pin_host(STATE, Path(sys.argv[2])))
    elif sys.argv[1] == '--place':
        sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
        from fleet_deploy_delivery import place_host
        identity = sys.argv[2]
        catalog = struct.pack('<QQ', int(identity[:16], 16), int(identity[16:], 16))
        place_host(STATE, catalog, 'loopback', 1, target=1)
    else:
        exercise(Path(sys.argv[1]).resolve())
