#!/usr/bin/env python3
"""tls_front_stream (launch.md "The Front terminates public TLS"): the ingress edge routes by SNI.

The edge runs on 127.0.0.1:443 and :80 in a private loopback namespace, with web.test as an
Http route, stream.test as a Stream route, and challenges for acme.test and one token.
Behind it, a Hirsel listener accepts with std.proxy.accept and logs every accept. The
oracles are OpenSSL's s_client, the address the kernel gave its socket, RFC 8737's
acmeIdentifier layout and RFC 8555 §8.1's key authorisation, never Hirsel's decoder.
"""
import argparse
import contextlib
import fcntl
import hashlib
import json
import os
from pathlib import Path
import queue
import re
import select
import shutil
import signal
import socket
import ssl
import struct
import subprocess
import sys
import tempfile
import threading
import time

from wire_process import in_docker_loopback, start_listening, stop_process

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'core/tools'))
from operator_fixture import listening, pin_host, submit_fixture

ANCHOR = 'nginx:1.31.4-alpine'
CLIENT = '127.0.0.5'  # not the edge's address, so a direct dial is untrusted
FRONT = ('127.0.0.1', 443)
CC = ROOT / 'tools/buck2/toolchains/llvm-files/bin/hirsel-clang'
# RFC 8555 §8.3's example token, and its key authorisation under RFC 7638 §3.1's thumbprint.
TOKEN = 'evaGxfADs6pSRb2LAv9IZf17Dt3juxGJ-PCt92wr-oA'
AUTHORIZATION = TOKEN + '.NzbLsXh8uDCcd-6MNwXF4W_7noWXFZAfHkxZsRGC9Xs'


def build(compiler, runtime, work, only=None):
    built = {}
    net = ['Net=Listen 127.0.0.1/32 0-65535', 'Net=Connect 127.0.0.1/32 0-65535']
    host_net = (
        'Net=UnixRoot ctl /proc/self/cwd;'
        'UnixConnect ctl launcher.sock;'
        'UnixListen ctl operator.sock;'
        'UnixListen ctl fleet-link.sock;'
        'Connect 127.0.0.0/8 1-65535;'
        'Connect ::1/128 1-65535'
    )
    specs = [
        ('edge', ['Stdout', 'Clock', 'Random', 'Tasks', *net], [], '268435456'),
        ('listener', ['Stdout', 'Clock', 'Net=Listen 127.0.0.1/32 0-65535'], [], '268435456'),
        ('host', ['Clock', 'Random', 'Tasks', host_net], ['/proc/self/cwd/catalog'], '1073741824'),
    ]
    for entry, grants, dirs, root_limit in specs:
        if only is not None and entry != only:
            continue
        command = [str(compiler), 'build', str(ROOT / 'core/programs/wire'), '--libraries', str(ROOT / 'core'),
                   '--source-core', '--store', str(work / 'store'),
                   '--entry', 'hirsel.ai/wire@1/edge/' + entry, '--backend', 'cranelift', '--runtime', str(runtime),
                   '--set', f'build.root_limit={root_limit}', '--cc', str(CC), '-o', str(work / entry)]
        for grant in grants:
            command += ['--grant', grant]
        for directory in dirs:
            command += ['--dir', directory]
        subprocess.run(command, cwd=ROOT, check=True)
        built[entry] = work / entry
    return built


class Lines:
    """The Hirsel listener's log, one line per accept, header, refusal or end."""

    def __init__(self, process):
        self.queue = queue.Queue()
        threading.Thread(target=self.pump, args=(process.stdout,), daemon=True).start()

    def pump(self, stream):
        for line in stream:
            self.queue.put(line.decode().strip())

    def next(self, timeout=5):
        return self.queue.get(timeout=timeout)

    def none(self, wait=.5):
        time.sleep(wait)
        assert self.queue.empty(), f'the stream listener saw {self.queue.get()}'


def s_client(port, *flags):
    return subprocess.Popen(['openssl', 's_client', '-nocommands', '-connect', '%s:%d' % FRONT, '-bind', f'{CLIENT}:{port}', *flags],
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)


def check_echo(client, lines, token):
    client.stdin.write(token)
    client.stdin.flush()
    echoed = b''
    deadline = time.monotonic() + 5
    while token not in echoed:
        assert time.monotonic() < deadline, echoed[-200:]
        echoed += client.stdout.read1(4096)
    client.stdin.close()  # s_client sends close_notify and exits
    assert client.wait(5) == 0
    end = lines.next()
    assert end == f'end {len(token)}', end


def law(lines, port):
    # A stream name reaches the stream listener with the client's own socket address.
    client = s_client(port, '-servername', 'stream.test')
    accepted = lines.next()
    assert accepted.startswith('accept 127.0.0.1:'), accepted
    header = lines.next()
    assert header == f'header {CLIENT}:{port} 127.0.0.1:443', header
    token = f'ping {port}\n'.encode()
    check_echo(client, lines, token)
    print(f'PASS stream.test reached the stream listener as {CLIENT}:{port}, echoed, ended', flush=True)

    # An HTTPS name reaches the HTTP route with the client's address as its peer.
    client = s_client(port + 1, '-servername', 'web.test', '-quiet')
    out, _ = client.communicate(b'GET /front HTTP/1.1\r\nHost: web.test\r\nConnection: close\r\n\r\n', 10)
    assert b'200 OK' in out and out.endswith(f'peer {CLIENT}:{port + 1}'.encode()), out[-300:]
    lines.none()
    print(f'PASS web.test reached the HTTP route with peer {CLIENT}:{port + 1}', flush=True)

    # No SNI, or an unknown name, is declined with unrecognized_name and reaches no listener.
    for offset, flags in [(2, ['-noservername']), (3, ['-servername', 'other.test'])]:
        client = s_client(port + offset, *flags)
        out, _ = client.communicate(b'ping\n', 10)
        assert b'unrecognized name' in out, (flags, out[-300:])
        lines.none()
    print('PASS no SNI and other.test were declined and reached no listener', flush=True)


def alpn_challenge(port):
    # TLS-ALPN-01 (RFC 8737 §3): acme.test answers with ALPN acme-tls/1 and a certificate whose
    # critical acmeIdentifier extension holds SHA-256 of the key authorisation.
    client = s_client(port, '-servername', 'acme.test', '-alpn', 'acme-tls/1')
    out, _ = client.communicate(b'', 10)
    assert b'ALPN protocol: acme-tls/1' in out, out[-400:]
    pem = out[out.index(b'-----BEGIN CERTIFICATE-----'):out.index(b'-----END CERTIFICATE-----') + 25]
    der = subprocess.run(['openssl', 'x509', '-outform', 'DER'], input=pem, capture_output=True, check=True).stdout
    # Extension ::= SEQUENCE { id-pe-acmeIdentifier, critical TRUE, OCTET STRING { OCTET STRING (32) } }
    oid = bytes.fromhex('06082b0601050507011f')
    wanted = oid + bytes.fromhex('0101ff04220420') + hashlib.sha256(AUTHORIZATION.encode()).digest()
    assert wanted in der, der.hex()
    names = subprocess.run(['openssl', 'x509', '-noout', '-ext', 'subjectAltName'], input=pem,
                           capture_output=True, check=True).stdout
    assert b'DNS:acme.test' in names, names
    # A name with no challenge is declined.
    client = s_client(port + 1, '-servername', 'other.test', '-alpn', 'acme-tls/1')
    out, _ = client.communicate(b'', 10)
    assert b'BEGIN CERTIFICATE' not in out, out[-300:]
    print('PASS acme.test answered TLS-ALPN-01 with its digest; other.test was declined', flush=True)


def port80(target, host):
    with socket.create_connection(('127.0.0.1', 80), 5) as s:
        s.sendall(f'GET {target} HTTP/1.1\r\nHost: {host}\r\n\r\n'.encode())
        reply = b''
        while chunk := s.recv(4096):
            reply += chunk
    return reply


def http_challenge():
    # HTTP-01 (RFC 8555 §8.3) answers the key authorisation; everything else on 80 is a 308.
    reply = port80(f'/.well-known/acme-challenge/{TOKEN}', 'acme.test')
    assert reply.startswith(b'HTTP/1.1 200 ') and reply.endswith(b'\r\n\r\n' + AUTHORIZATION.encode()), reply
    assert port80('/.well-known/acme-challenge/other', 'acme.test').startswith(b'HTTP/1.1 404 ')
    moved = port80('/a?b=1', 'web.test')
    assert moved.startswith(b'HTTP/1.1 308 ') and b'\r\nLocation: https://web.test/a?b=1\r\n' in moved, moved
    print('PASS port 80 answered HTTP-01 and redirected the rest to https', flush=True)


def direct(lines, stream_port):
    # A connection from outside the trusted edge is closed before any byte is read.
    with socket.socket() as s:
        s.bind((CLIENT, 0))
        s.connect(('127.0.0.1', stream_port))
        port = s.getsockname()[1]
        s.sendall(b'\r\n\r\n\x00\r\nQUIT\n\x21\x11\x00\x0c\x7f\x00\x00\x05\x7f\x00\x00\x01\x9c\x41\x01\xbb')
        assert lines.next() == f'accept {CLIENT}:{port}'
        assert lines.next() == 'refused Untrusted'
        s.settimeout(5)
        try:
            assert s.recv(1) == b''
        except ConnectionResetError:
            pass
    print('PASS a non-edge peer was refused Untrusted and closed', flush=True)


def put_route_string(out, text):
    raw = text.encode()
    out.extend(struct.pack('<I', len(raw)))
    out.extend(raw)


def put_route_name(out, group, incarnation, name, challenge):
    put_route_string(out, group)
    out.extend(struct.pack('<QI', incarnation, 1))
    put_route_string(out, name)
    out.extend(struct.pack('<I', challenge))


def stream_routes_table(rows):
    """Value-codec EdgeRoutesTable at the fixture catalog's first position."""
    out = bytearray(struct.pack('<QQQI', 0, 0, 0, len(rows)))
    for incarnation, (name, listener, idle_ns) in enumerate(rows, 1):
        put_route_name(out, f'group-{incarnation}', incarnation, name, 1)  # TlsAlpn01
        out.extend(struct.pack('<I', 1))  # EdgeFeedStream
        put_route_string(out, listener)
        out.extend(struct.pack('<Q', idle_ns))
    return bytes(out)


def send_routes_order(control, serial, table):
    body = struct.pack('<BQ', 4, serial) + table
    control.sendall(struct.pack('<I', len(body)) + body)


def http_default_routes_table(rows):
    """Value-codec EdgeFeedHttp rows with a single unrestricted fallback policy."""
    out = bytearray(struct.pack('<QQQI', 0, 0, 0, len(rows)))
    for incarnation, (name, group) in enumerate(rows, 1):
        challenge = 2 if name.startswith('*.') else 1  # Dns01 or TlsAlpn01
        put_route_name(out, group, incarnation, name, challenge)
        out.extend(struct.pack('<I', 0))  # EdgeFeedHttp
        put_route_string(out, group)
        out.extend(struct.pack('<IIIBIIIIIIB', 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0))
    return bytes(out)


def wildcard_default_group(host_bin, work, tls=False):
    """Exercise the production ingress and its separate Place streams."""
    def frame(sock, body):
        sock.sendall(struct.pack('<I', len(body)) + body)

    def receive(sock):
        def exact(size):
            data = bytearray()
            while len(data) < size:
                part = sock.recv(size - len(data))
                assert part, 'ingress closed its stream'
                data.extend(part)
            return bytes(data)

        size, = struct.unpack('<I', exact(4))
        return exact(size)

    def attach(key, transfer, sockets):
        place, front = socket.socketpair()
        with front:
            socket.send_fds(rights, [b'\x01\x01' + nonce + struct.pack('<Q', transfer)], [front.fileno()])
        sockets.enter_context(place)
        place.settimeout(5)
        frame(place, struct.pack('<II', 0, 0))  # Routes([])
        frame(control, struct.pack('<BQQQ', 1, transfer, 1, 4) + key)
        assert receive(control) == struct.pack('<BQ', 1, transfer)
        return place

    def request(name, target):
        client = socket.create_connection(http.getsockname(), timeout=5)
        client.sendall(f'GET {target} HTTP/1.1\r\nHost: {name}\r\nConnection: close\r\n\r\n'.encode())
        return client

    def open_session(client, place, path):
        wait_for = [control, place] if tls else [client, control, place]
        ready, _, _ = select.select(wait_for, [], [], 5)
        assert ready == [place], f'{path} did not reach its Place stream'
        opening = receive(place)
        tag, session, peer = struct.unpack_from('<IQI', opening)
        assert tag == 0 and peer == 0, opening
        method_len, = struct.unpack_from('<I', opening, 22)
        target_len, = struct.unpack_from('<I', opening, 26 + method_len)
        assert opening[26:26 + method_len] == b'GET', opening
        assert opening[30 + method_len:30 + method_len + target_len] == path, opening
        return session

    def reply_to_place(place, session, body, close=False):
        connection = b'Connection: close\r\n' if close else b''
        reply = (
            b'HTTP/1.1 200 OK\r\n' + connection + b'Content-Length: %d\r\n\r\n' % len(body)
            + body
        )
        frame(place, struct.pack('<IIQQI', 3, 1, session, len(reply), len(reply)) + reply)
        assert receive(place) == struct.pack('<IQQ', 5, session, len(reply))
        frame(place, struct.pack('<IQH', 4, session, 0))
        return reply

    def respond(client, place, path, body):
        reply = reply_to_place(place, open_session(client, place, path), body, close=True)
        with client.makefile('rb') as source:
            assert source.read() == reply

    def h2_frame(kind, flags, stream, payload=b''):
        return len(payload).to_bytes(3, 'big') + struct.pack('!BBI', kind, flags, stream) + payload

    def read_h2(source):
        head = source.read(9)
        assert len(head) == 9, 'TLS H2 handoff closed before a complete frame'
        size = int.from_bytes(head[:3], 'big')
        kind, flags, stream = struct.unpack('!BBI', head[3:])
        payload = source.read(size)
        assert len(payload) == size, (head, payload)
        return kind, flags, stream, payload

    def request_h2(sockets, path):
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        context.check_hostname = False
        context.verify_mode = ssl.CERT_NONE  # The fixture creates its own certificate.
        context.set_alpn_protocols(['h2'])
        raw = sockets.enter_context(socket.create_connection(https.getsockname(), timeout=5))
        client = sockets.enter_context(context.wrap_socket(raw, server_hostname='web.test'))
        assert client.selected_alpn_protocol() == 'h2'
        source = sockets.enter_context(client.makefile('rb'))
        client.sendall(b'PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n' + h2_frame(4, 0, 0))
        assert read_h2(source)[:3] == (4, 0, 0)
        # HPACK dynamic table size update (0), static GET + https, then literal :authority and :path.
        head = b'\x20\x82\x87\x01\x08web.test\x04' + bytes([len(path)]) + path
        client.sendall(h2_frame(4, 1, 0) + h2_frame(1, 5, 1, head))
        return client, source

    def expect_h2(source, body):
        received = bytearray()
        while True:
            kind, flags, stream, payload = read_h2(source)
            if stream == 0:
                continue
            assert stream == 1 and kind in (0, 1), (kind, flags, stream, payload)
            if kind == 0:
                received.extend(payload)
            if flags & 1:
                assert received == body, (received, body)
                return

    with contextlib.ExitStack() as sockets:
        rights, child_rights = map(sockets.enter_context, socket.socketpair(socket.AF_UNIX, socket.SOCK_DGRAM))
        control, child_control = map(sockets.enter_context, socket.socketpair())
        rights.settimeout(5)
        control.settimeout(5)
        http = sockets.enter_context(socket.socket())
        http.bind(('127.0.0.1', 0))
        http.listen(8)
        state = work / ('wildcard-ingress-h2' if tls else 'wildcard-ingress')
        (state / 'catalog').mkdir(parents=True)
        fds = (child_rights.fileno(), child_control.fileno(), http.fileno())
        if tls:
            https = sockets.enter_context(socket.socket())
            https.bind(('127.0.0.1', 0))
            https.listen(8)
            quic = sockets.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
            quic.bind(('127.0.0.1', 0))
            fds = (*fds[:2], https.fileno(), fds[2], quic.fileno())
        # Exec the ingress with the launcher's fixed descriptor slots and the same PID.
        exec_ingress = """
import fcntl, os, sys
fds = [fcntl.fcntl(int(fd), fcntl.F_DUPFD_CLOEXEC, 10) for fd in sys.argv[2:]]
slots = (3, 4, 5, 6, 7) if len(fds) == 5 else (3, 4, 6)
for source, target in zip(fds, slots):
    os.dup2(source, target)
os.environ['HIRSEL_INGRESS'] = ':'.join(map(str, (os.getppid(), *slots)))
os.execv(sys.argv[1], [sys.argv[1], 'ingress'])
"""
        proc = subprocess.Popen(
            [sys.executable, '-c', exec_ingress, str(host_bin), *map(str, fds)], cwd=state, pass_fds=fds,
        )
        sockets.callback(stop_process, proc)
        child_rights.close()
        child_control.close()
        nonce = b'\x23' * 16
        challenge = struct.pack('<I', proc.pid) + nonce
        rights.send(b'\x01\x02' + challenge)
        assert rights.recv(64) == b'\x01\x03' + challenge
        proc.args[0] = str(host_bin)  # The bootstrap has exec'd the ingress.
        if tls:
            send_routes_order(control, 1, http_default_routes_table([('*.test', 'default')]))
            first, first_source = request_h2(sockets, b'/first')
            assert receive(control) == struct.pack('<BQ', 5, 0) + b'default'
            frame(control, struct.pack('<BQ', 3, 3) + b'default')
            default = attach(b'default', 1, sockets)
            first_session = open_session(first, default, b'/first')
            second, second_source = request_h2(sockets, b'/second')
            second_session = open_session(second, default, b'/second')
            reply_to_place(default, second_session, b'second')
            reply_to_place(default, first_session, b'first')
            expect_h2(first_source, b'first')
            expect_h2(second_source, b'second')
            assert not select.select([control, default], [], [], 0)[0]
            print('PASS wildcard_default_group (TLS H2)', flush=True)
            return
        room = attach(b'room', 1, sockets)
        send_routes_order(control, 1, http_default_routes_table([
            ('*.w.test', 'default'),
            ('x.w.test', 'exact'),
        ]))
        with request('a.w.test', '/place/room/path?q=1') as client:
            # A registration still crossing the directory queue may prompt a seek for room.
            ready, _, _ = select.select([control, room, client], [], [], 5)
            if control in ready:
                assert receive(control) == struct.pack('<BQ', 5, 0) + b'room'
                frame(control, struct.pack('<BQ', 3, 3) + b'room')
            respond(client, room, b'/path?q=1', b'room')

        with request('a.w.test', '/') as client:
            assert receive(control) == struct.pack('<BQ', 5, 0) + b'default'
            frame(control, struct.pack('<BQ', 3, 3) + b'default')
            default = attach(b'default', 2, sockets)
            respond(client, default, b'/', b'default')
        with request('x.w.test', '/') as client:
            assert receive(control) == struct.pack('<BQ', 5, 0) + b'exact'
            frame(control, struct.pack('<BQ', 3, 3) + b'exact')
            exact = attach(b'exact', 3, sockets)
            respond(client, exact, b'/', b'exact')
        for name in ('w.test', 'a.b.w.test', '*.w.test'):
            with request(name, '/') as client:
                with client.makefile('rb') as source:
                    assert source.readline().startswith(b'HTTP/1.1 421 ')
        assert not select.select([control, room, default, exact], [], [], 0)[0]
    print('PASS wildcard_default_group', flush=True)


def edge_feed_serial_and_gate(host_bin, lines, stream_port, work):
    """Direct ingress check: start gate holds 443 until first Routes, older/equal serials are dropped."""
    rights_a, rights_b = socket.socketpair(socket.AF_UNIX, socket.SOCK_DGRAM)
    ctrl_a, ctrl_b = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
    https = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    https.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    https.bind(FRONT)
    https.listen(64)
    http = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    http.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    http.bind(('127.0.0.1', 80))
    http.listen(64)
    quic = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    quic.bind(FRONT)
    state_dir = work / 'direct-ingress'
    (state_dir / 'catalog').mkdir(parents=True)
    proc = None
    try:
        slots = [sock.fileno() for sock in (rights_b, ctrl_b, https, http, quic)]

        def bind_slots():
            # Dup at >= 10 first so no slot overwrites another source fd (including 3..7).
            temps = [fcntl.fcntl(fd, fcntl.F_DUPFD, 10) for fd in slots]
            for idx, temp in enumerate(temps):
                os.dup2(temp, 3 + idx)
                os.close(temp)

        env = dict(os.environ, HIRSEL_INGRESS=f'{os.getpid()}:3:4:5:6:7')
        proc = subprocess.Popen(
            [str(host_bin), 'ingress'],
            cwd=state_dir,
            env=env,
            pass_fds=tuple(range(3, 8)),
            preexec_fn=bind_slots,
        )
        # Challenge on rights socket: version 1, kind 2, child pid u32 LE, 16-byte nonce.
        nonce = b'\x11' * 16
        rights_a.send(b'\x01\x02' + struct.pack('<I', proc.pid) + nonce)
        pidfd = os.pidfd_open(proc.pid)
        try:
            ready, _, _ = select.select([rights_a, pidfd], [], [])
            assert rights_a in ready, f'ingress exited during bootstrap ({proc.wait()})'
            reply = rights_a.recv(64)
        finally:
            os.close(pidfd)
        assert reply == b'\x01\x03' + struct.pack('<I', proc.pid) + nonce, reply

        # Start gate: a client dialing 443 before any Routes waits in the backlog.
        gated = s_client(41000, '-servername', 'stream.test')
        time.sleep(0.4)
        assert gated.poll() is None, 'ingress accepted or rejected before its first Routes table'
        lines.none(wait=0.2)

        # First Routes (serial 2) opens the gate and routes the waiting connection to stream_port.
        route = ('stream.test', f'127.0.0.1:{stream_port}', 60_000_000_000)
        stream_table = stream_routes_table([route])
        send_routes_order(ctrl_a, 2, stream_table)
        accepted = lines.next()
        assert accepted.startswith('accept 127.0.0.1:'), accepted
        assert lines.next() == f'header {CLIENT}:41000 127.0.0.1:443'
        check_echo(gated, lines, b'gated\n')

        # Older serial (1) and equal serial (2) with an empty table must be dropped.
        empty_table = stream_routes_table([])
        send_routes_order(ctrl_a, 1, empty_table)
        send_routes_order(ctrl_a, 2, empty_table)
        # A conflicting candidate at serial 3 leaves serial 2 serving and serial 3 reusable.
        send_routes_order(ctrl_a, 3, stream_routes_table([route, route]))
        kept = s_client(41001, '-servername', 'stream.test')
        assert lines.next().startswith('accept 127.0.0.1:')
        assert lines.next() == f'header {CLIENT}:41001 127.0.0.1:443'
        check_echo(kept, lines, b'kept\n')

        # Higher serial (3) with empty table removes the route.
        send_routes_order(ctrl_a, 3, empty_table)
        time.sleep(0.2)
        gone = s_client(41002, '-servername', 'stream.test')
        out, _ = gone.communicate(b'ping\n', 10)
        assert b'unrecognized name' in out, out[-300:]
        lines.none()
        print('PASS start gate held 443 until Routes(2), kept serial 2 through a conflicting candidate, applied corrected serial 3', flush=True)
    finally:
        if proc is not None:
            stop_process(proc)
        for sock in (rights_a, rights_b, ctrl_a, ctrl_b, https, http, quic):
            sock.close()


def child_pids_by_role(launcher_pid):
    """Return (catalog_pid, ingress_pid) among direct children of launcher_pid."""
    catalog, ingress = None, None
    try:
        children = Path(f'/proc/{launcher_pid}/task/{launcher_pid}/children').read_text().split()
    except FileNotFoundError:
        return None, None
    for pid in children:
        try:
            argv = Path(f'/proc/{pid}/cmdline').read_bytes().split(b'\0')
        except FileNotFoundError:
            continue
        if len(argv) >= 2 and argv[1] == b'ingress':
            ingress = int(pid)
        elif len(argv) >= 2 and argv[1] == b'ctl':
            catalog = int(pid)
    return catalog, ingress


def free_loopback_port():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]


def tcp_established_to_port(port):
    """True when /proc/net/tcp shows an ESTABLISHED (state 01) loopback connection to `port`."""
    want_remote = f'0100007F:{port:04X}'
    for line in Path('/proc/net/tcp').read_text().splitlines()[1:]:
        cols = line.split()
        if len(cols) >= 4 and cols[2] == want_remote and cols[3] == '01':
            return True
    return False


def write_front_group_spec(path, name, address, store_dir, workdir, front_hcfg):
    items = [
        f'name: {json.dumps(name)}',
        'tenant: "operator"',
        f'listen: {json.dumps(address)}',
        f'store: {json.dumps(str(store_dir))}',
        f'workdir: {json.dumps(str(workdir))}',
        'trusted: true',
        'grants: []',
        'package_roots: []',
        'args: []',
        'places: []',
        f'front: Some({front_hcfg})',
    ]
    path.write_text('host_v1.Group(' + ', '.join(items) + ')\n')


def edge_feed_follows_catalog(hirsel, host_bin, work):
    """launch.md edge_feed_follows_catalog on production launcher + catalog host + ingress."""
    state = work / 'feed-state'
    state.mkdir(mode=0o700)
    pin = work / 'feed-context.hcfg'
    env = dict(os.environ, XDG_STATE_HOME=str(work / 'feed-operator'), TMPDIR=str(work))

    # Build a Place recipe for hosted groups.
    package = work / 'feed-release'
    shutil.copytree(ROOT / 'tools/tests/fixtures/store-recovery-release', package)
    code = work / 'feed-code'
    recipe_cmd = [
        str(hirsel), 'build', str(package), '--entry', 'hirsel.ai/recovery_drill@1/main/main',
        '--emit', 'recipe', '--backend', 'cranelift', '--code-store', str(code),
        '--dir', 'live', '--set', 'build.root_limit=2147483648', '--set', 'place.n_place=1048576',
    ]
    if not (hirsel.parent / 'core-packages' / 'runner-1.hpkg').is_file():
        recipe_cmd += ['--libraries', str(ROOT / 'core')]
    for grant in ['Net=Listen 127.0.0.0/8 0-65535', 'Clock', 'Random', 'Telemetry', 'Tasks', 'Process', 'Stderr']:
        recipe_cmd += ['--grant', grant]
    recipe = subprocess.check_output(recipe_cmd, cwd=package, env=env, text=True).strip()
    assert re.fullmatch('[0-9a-f]{64}', recipe), recipe

    launcher_cmd = [
        str(hirsel), 'dev', 'launcher',
        '--control', str(state / 'launcher.sock'),
        '--state', str(state),
        '--operator-listen', str(state / 'operator.sock'),
        '--set', 'host.max_places=4',
        '--set', 'host.idle_ms=60000',
        '--platform-host', str(host_bin),
    ]
    activate = ROOT / 'crates/hirsel-cli/src/launcher/fixtures/socket_activation.py'
    launcher = subprocess.Popen([sys.executable, activate, '127.0.0.1', '80', '443', *launcher_cmd], cwd=ROOT, env=env)
    catalog_stopped = False
    catalog_pid = None
    try:
        deadline = time.monotonic() + 60
        while not listening(state / 'operator.sock'):
            assert launcher.poll() is None and time.monotonic() < deadline, 'launcher did not open operator.sock'
            time.sleep(0.05)
        pin_host(state, pin)

        # Wait until initial empty Routes has opened 443 and unknown name gets unrecognized_name.
        client = s_client(42000, '-servername', 'web.test')
        out, _ = client.communicate(b'ping\n', 10)
        assert b'unrecognized name' in out, out[-300:]

        # Register web (Http), web2 (Http) and stream (Stream) through the operator socket.
        web_port = free_loopback_port()
        web2_port = free_loopback_port()
        stream_port = free_loopback_port()
        for name, port, front in [
            ('web', web_port, 'Http([FrontName(name: "web.test", challenge: None)], [EdgePolicy(methods: [], allow_query: true, headers: [], strip_cookie: false)])'),
            ('web2', web2_port, 'Http([FrontName(name: "web2.test", challenge: None)], [EdgePolicy(methods: [], allow_query: true, headers: [], strip_cookie: false)])'),
            ('stream', stream_port, 'Stream([FrontName(name: "stream.test", challenge: None)])'),
        ]:
            gstore = work / f'g-{name}/live'
            gstore.mkdir(parents=True)
            spec = work / f'g-{name}.hcfg'
            write_front_group_spec(spec, name, f'127.0.0.1:{port}', gstore, gstore.parent, front)
            submit_fixture([
                str(hirsel), 'deploy', '--recipe', recipe, '--code-store', str(code),
                '--context', str(pin), '--spec', str(spec), '--create', '--wait', '--json',
            ], env=env)

        # Both Http names reach their groups' Places via 443 with no step on the ingress.
        for idx, host_name in enumerate(['web.test', 'web2.test']):
            deadline = time.monotonic() + 15
            ok = False
            last = b''
            while time.monotonic() < deadline:
                c = s_client(42010 + idx, '-servername', host_name, '-quiet')
                last, _ = c.communicate(
                    f'GET /status HTTP/1.1\r\nHost: {host_name}\r\nConnection: close\r\n\r\n'.encode(), 10
                )
                if b'200 OK' in last:
                    ok = True
                    break
                time.sleep(0.1)
            assert ok, (host_name, last[-400:])
        print('PASS operator Register made web.test and web2.test serve over 443', flush=True)

        # Retire web2 through the operator socket -> web2.test ends with unrecognized_name.
        status_out = subprocess.check_output(
            [str(hirsel), 'status', '--group', 'web2', '--context', str(pin), '--json'],
            env=env, text=True,
        )
        incarnation = json.loads(status_out)['result']['group']['incarnation']
        plan_proc = subprocess.run(
            [str(hirsel), 'host', 'retire', f'web2@{incarnation}', '--context', str(pin), '--delete-store', '--json'],
            env=env, capture_output=True, text=True,
        )
        assert plan_proc.returncode in (0, 75), (plan_proc.returncode, plan_proc.stdout, plan_proc.stderr)
        plan = json.loads(plan_proc.stdout)
        op_id = plan['operation']['id']
        plan_digest = plan['result']['plan_digest']
        doc = f'host_v1.Decision(plan_digest: "{plan_digest}", verdict: Approve, entries: [])'
        dec = subprocess.run(
            [str(hirsel), 'op', 'decide', op_id, '--context', str(pin), '--decision', '-', '--json', '--wait'],
            input=doc, env=env, capture_output=True, text=True,
        )
        assert dec.returncode == 0, (dec.returncode, dec.stdout, dec.stderr)

        deadline = time.monotonic() + 10
        declined = False
        last = b''
        while time.monotonic() < deadline:
            c = s_client(42020, '-servername', 'web2.test')
            last, _ = c.communicate(b'ping\n', 10)
            if b'unrecognized name' in last:
                declined = True
                break
            time.sleep(0.1)
        assert declined, last[-300:]
        print('PASS retiring web2 removed web2.test from the ingress (unrecognized_name)', flush=True)

        # Stop the catalog host (SIGSTOP) and kill the ingress (SIGKILL): launcher restarts
        # the ingress and resends its kept Routes table with the catalog host stopped.
        catalog_pid, old_ingress = child_pids_by_role(launcher.pid)
        assert catalog_pid is not None and old_ingress is not None, (catalog_pid, old_ingress)
        os.kill(catalog_pid, signal.SIGSTOP)
        catalog_stopped = True
        os.kill(old_ingress, signal.SIGKILL)

        deadline = time.monotonic() + 15
        new_ingress = None
        while time.monotonic() < deadline:
            _, current = child_pids_by_role(launcher.pid)
            if current is not None and current != old_ingress:
                new_ingress = current
                break
            time.sleep(0.05)
        assert new_ingress is not None, 'launcher did not restart the ingress'

        # While the catalog host is STILL stopped:
        # 1. Removed route web2.test is still declined.
        c = s_client(42030, '-servername', 'web2.test')
        out, _ = c.communicate(b'ping\n', 10)
        assert b'unrecognized name' in out, out[-300:]

        # 2. Kept stream.test completes TLS and connects in the kernel to stream_port!
        c_stream = s_client(42031, '-servername', 'stream.test')
        try:
            deadline = time.monotonic() + 10
            connected = False
            while time.monotonic() < deadline:
                if tcp_established_to_port(stream_port):
                    connected = True
                    break
                time.sleep(0.05)
            assert connected, f'restarted ingress did not connect to stream listener 127.0.0.1:{stream_port}'
        finally:
            c_stream.stdin.close()
            c_stream.wait(5)

        # 3. Kept web.test completes TLS (proving web.test is still in the restarted table).
        c_web = s_client(42032, '-servername', 'web.test')
        out, _ = c_web.communicate(b'', 10)
        assert b'unrecognized name' not in out and b'Cipher is ' in out, out[-400:]

        # Resume the catalog host -> web restarts/reattaches and serves HTTP 200 over web.test again.
        os.kill(catalog_pid, signal.SIGCONT)
        catalog_stopped = False
        deadline = time.monotonic() + 20
        ok = False
        last = b''
        while time.monotonic() < deadline:
            c = s_client(42033, '-servername', 'web.test', '-quiet')
            last, _ = c.communicate(b'GET /status HTTP/1.1\r\nHost: web.test\r\nConnection: close\r\n\r\n', 10)
            if b'200 OK' in last:
                ok = True
                break
            time.sleep(0.1)
        assert ok, last[-400:]
        print('PASS killed ingress restarted with catalog host stopped and kept its routes', flush=True)
    finally:
        if catalog_stopped and catalog_pid is not None:
            try:
                os.kill(catalog_pid, signal.SIGCONT)
            except ProcessLookupError:
                pass
        if launcher.poll() is None:
            launcher.terminate()
        try:
            launcher.wait(timeout=15)
        except subprocess.TimeoutExpired:
            launcher.kill()
            launcher.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--compiler', type=Path, required=True)
    parser.add_argument('--runtime', type=Path, required=True)
    parser.add_argument('--toolchain', type=Path, help='installed hirsel binary for launcher assembly')
    parser.add_argument('--only', choices=['wildcard_default_group'])
    args = parser.parse_args()
    if args.only:
        with tempfile.TemporaryDirectory(prefix='ingress-front-') as scratch:
            work = Path(scratch)
            host = build(args.compiler.resolve(), args.runtime.resolve(), work, only='host')['host']
            wildcard_default_group(host, work)
            wildcard_default_group(host, work, tls=True)
        return 0
    if os.environ.get('HIRSEL_WIRE_DOCKER_NETWORK') is None:
        return in_docker_loopback(ANCHOR)
    with tempfile.TemporaryDirectory(prefix='ingress-front-') as scratch:
        work = Path(scratch)
        compiler = args.compiler.resolve()
        built = build(compiler, args.runtime.resolve(), work)
        listener, stream_port = start_listening(built['listener'], stderr=None)
        try:
            lines = Lines(listener)
            direct(lines, stream_port)
            digest = hashlib.sha256(AUTHORIZATION.encode()).hexdigest()
            edge = subprocess.Popen([str(built['edge']), str(stream_port), TOKEN, AUTHORIZATION, digest],
                                    stdout=subprocess.PIPE, stderr=None)
            try:
                ready = edge.stdout.readline()
                assert ready == b'listening 443\n', ready
                law(lines, 40100)
                alpn_challenge(40200)
                http_challenge()
            finally:
                stop_process(edge)
            edge_feed_serial_and_gate(built['host'], lines, stream_port, work)
        finally:
            stop_process(listener)
        wildcard_default_group(built['host'], work)
        wildcard_default_group(built['host'], work, tls=True)
        hirsel = (args.toolchain.resolve() if args.toolchain else compiler)
        if (hirsel.parent / 'hirsel-core-toolchain.json').is_file():
            edge_feed_follows_catalog(hirsel, built['host'], work)
        else:
            raise AssertionError(
                'edge_feed_follows_catalog needs an installed hirsel binary (--toolchain or installed --compiler)'
            )
    print('tls_front_stream + edge_feed_follows_catalog: PASS', flush=True)
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
