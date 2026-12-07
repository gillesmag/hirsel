#!/usr/bin/env python3
"""Exercise hirsel up on a fresh systemd VM, as root, using an installed release."""
import hashlib
import json
import os
from pathlib import Path
import socket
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
    assert public_sockets(run('systemctl', 'show', '-p', 'MainPID', '--value', 'hirsel.service')) == listeners
    run('systemctl', 'stop', HTTP_SOCKET)
    for name in ('hirsel.service', *PUBLIC_SOCKETS):
        state = run('systemctl', 'show', '-p', 'ActiveState,Result', name)
        assert set(state.splitlines()) == {'ActiveState=inactive', 'Result=success'}, (name, state)
    detached_http(hirsel)
    print('passed occupied-port refusal, activation, one-node Directory startup, repeated install, '
          'recovery, default stop transaction, and detached HTTP')


if __name__ == '__main__':
    exercise(Path(sys.argv[1]).resolve())
