#!/usr/bin/env python3
"""tls_front_stream (launch.md "The Front terminates public TLS"): the ingress edge routes by SNI.

The edge runs on 127.0.0.1:443 and :80 in a private loopback namespace, with web.test as an
Http route, stream.test as a Stream route, and challenges for acme.test and one token.
Behind it, a Hirsel listener accepts with std.proxy.accept and logs every accept. The
oracles are OpenSSL's s_client, the address the kernel gave its socket, RFC 8737's
acmeIdentifier layout and RFC 8555 §8.1's key authorisation, never Hirsel's decoder.
"""
import argparse
import hashlib
import os
from pathlib import Path
import queue
import socket
import subprocess
import tempfile
import threading
import time

from wire_process import in_docker_loopback, start_listening, stop_process

ROOT = Path(__file__).resolve().parents[2]

ANCHOR = 'nginx:1.31.4-alpine'
CLIENT = '127.0.0.5'  # not the edge's address, so a direct dial is untrusted
FRONT = ('127.0.0.1', 443)
CC = ROOT / 'tools/buck2/toolchains/llvm-files/bin/hirsel-clang'
# RFC 8555 §8.3's example token, and its key authorisation under RFC 7638 §3.1's thumbprint.
TOKEN = 'evaGxfADs6pSRb2LAv9IZf17Dt3juxGJ-PCt92wr-oA'
AUTHORIZATION = TOKEN + '.NzbLsXh8uDCcd-6MNwXF4W_7noWXFZAfHkxZsRGC9Xs'


def build(compiler, runtime, work):
    built = {}
    net = ['Net=Listen 127.0.0.1/32 0-65535', 'Net=Connect 127.0.0.1/32 0-65535']
    for entry, grants in [('edge', ['Stdout', 'Clock', 'Random', 'Tasks', *net]),
                          ('listener', ['Stdout', 'Clock', 'Net=Listen 127.0.0.1/32 0-65535'])]:
        command = [str(compiler), 'build', str(ROOT / 'core/programs/wire'), '--libraries', str(ROOT / 'core'),
                   '--source-core', '--store', str(work / 'store'),
                   '--entry', 'hirsel.ai/wire@1/edge/' + entry, '--backend', 'cranelift', '--runtime', str(runtime),
                   '--set', 'build.root_limit=268435456', '--cc', str(CC), '-o', str(work / entry)]
        for grant in grants:
            command += ['--grant', grant]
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
    return subprocess.Popen(['openssl', 's_client', '-connect', '%s:%d' % FRONT, '-bind', f'{CLIENT}:{port}', *flags],
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)


def law(lines, port):
    # A stream name reaches the stream listener with the client's own socket address.
    client = s_client(port, '-servername', 'stream.test')
    accepted = lines.next()
    assert accepted.startswith('accept 127.0.0.1:'), accepted
    header = lines.next()
    assert header == f'header {CLIENT}:{port} 127.0.0.1:443', header
    token = f'ping {port}\n'.encode()
    client.stdin.write(token)
    client.stdin.flush()
    echoed = b''
    deadline = time.monotonic() + 5
    while token not in echoed:
        assert time.monotonic() < deadline, echoed[-200:]
        echoed += client.stdout.read1(4096)
    client.stdin.close()  # s_client sends close_notify and exits
    assert client.wait(5) == 0
    assert lines.next() == f'end {len(token)}'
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--compiler', type=Path, required=True)
    parser.add_argument('--runtime', type=Path, required=True)
    args = parser.parse_args()
    if os.environ.get('HIRSEL_WIRE_DOCKER_NETWORK') is None:
        return in_docker_loopback(ANCHOR)
    with tempfile.TemporaryDirectory(prefix='ingress-front-') as scratch:
        work = Path(scratch)
        built = build(args.compiler.resolve(), args.runtime.resolve(), work)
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
        finally:
            stop_process(listener)
    print('tls_front_stream: PASS', flush=True)
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
