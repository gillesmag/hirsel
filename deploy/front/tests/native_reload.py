#!/usr/bin/env python3
"""Exercise the compiled Front through its private control socket.

The HUP law (crates/hirsel-core-driver/src/host/front_hup_law.rs) owns the
signal path: publication, stale/mismatched/invalid/moved refusals, unchanged
records, drain of an admitted exchange, coalescing and listener identity. This
script keeps only what that law does not check: `--check-config`, the asset
mount, the over-cap 413 with nothing forwarded, the control-socket trigger, a
refusal while the previous epoch still drains, an ungranted file route, the
`rollback` manifest, forwarded-header stripping, recovery from the
committed record after a restart, a new lineage when a deploy removes a committed
File route's file or changes an intake ceiling, response gzip in the shape of nginx-tests
`gzip.t`, replies of unknown length in the shape of `proxy_chunked.t` and
`http_keepalive.t`, and admission in the shape of `limit_req.t` and `limit_conn.t`. The
transform and the admission are taken from `fixtures/registry.hcfg`, and
`--check-config` must accept that file and refuse what a reload refuses.
"""

import argparse
import contextlib
import gzip
import hashlib
import http.client
import http.server
import json
import os
import queue
import random
from pathlib import Path
import re
import socket
import subprocess
import sys
import tempfile
import threading
import time


PACKAGE = Path(__file__).resolve().parents[1]
ADDRESS = b"Host: front.example\r\nCF-Connecting-IP: 192.0.2.1\r\n"
# The Registry's response transform, verbatim: the law's oracle is its configured values.
TRANSFORM = re.search(r'\(\s*"text-gzip",\s*(Gzip\(.*?\)),\s*\)',
                      (PACKAGE / "fixtures/registry.hcfg").read_text(), re.S)[1]
MIN_BYTES = int(re.search(r"min_bytes: (\d+)", TRANSFORM)[1])
MAX_BYTES = int(re.search(r"max_bytes: (\d+)", TRANSFORM)[1])
MEDIA = re.search(r'media_prefixes: \["([^"]+)"', TRANSFORM)[1]


def balanced(text, start):
    """The parenthesized expression that opens at the first `(` from start."""
    depth, at = 0, text.index("(", start)
    for end in range(at, len(text)):
        depth += {"(": 1, ")": -1}.get(text[end], 0)
        if depth == 0:
            return text[start:end + 1]
    raise AssertionError("unbalanced")


REGISTRY = (PACKAGE / "fixtures/registry.hcfg").read_text()
# The Registry's admission, verbatim, with its submit class's client bucket and caps.
ADMISSION = balanced(REGISTRY, REGISTRY.index("Admission("))
SUBMIT = balanced(ADMISSION, re.search(r'"submit",\s*Class\(', ADMISSION).end() - 1)
CLIENT = re.search(r'client: "([^"]+)"', SUBMIT)[1]
INTERVAL_NS, BURST = map(int, re.search(
    r'\("%s", Bucket\(interval_ns: (\d+), burst: (\d+)\)\)' % CLIENT, ADMISSION).groups())
PER_CLIENT = int(re.search(r"active_per_client: Some\((\d+)\)", SUBMIT)[1])
ACTIVE = int(re.search(r"\bactive: Some\((\d+)\)", SUBMIT)[1])
# Incompressible: its gzip stream is longer than the input, the codec's worst case.
NOISE = random.Random(4492).randbytes(MAX_BYTES + 1)
# Served by the upstream on GET and HEAD; `ETag` is strong so its weakening is visible.
TEXTS = {
    "/text/large": b"".join(b"line %d of a compressible document\n" % i for i in range(200)),
    "/text/small": b"s" * (MIN_BYTES - 1),
    "/text/ceiling": NOISE[:MAX_BYTES],
    "/text/over": NOISE,
}
# Upstream bodies whose length the head does not give: chunked, ended by close, a
# chunked body cut before its last chunk, or a slow one. Each block is one upstream chunk
# or write.
BLOCKS = [b"first block\n", b"second block\n" * 40, b"third\n"]
UNMEASURED = b"".join(BLOCKS)
# The origin intake's handler_ms, which is also its write_ms (front_serving `limits`).
HANDLER_MS = 2000
# The slow upstream waits this long before each block: under the route's 2000 ms deadline
# (each read's idle bound) and under write_ms, while the whole body outlasts write_ms.
SLOW_GAP_S = 0.8


def settings(port, upstream, path="one.txt", cap=1, endpoint="old", ready_body_ms=1500):
    return f'''front_v1.Config(
    host: "front.example",
    intakes: [
        ("origin", Intake(listener: Unix(grant: "tunnel", path: "origin.sock", backlog: 8),
            source: RestrictedConnector(field: "cf-connecting-ip", pending_heads: 2),
            authority: ExactHost("front.example"), table: "public",
            limits: Limits(sockets: 8, per_source: 8, body_max: 64, body_ms: 1500,
                handler_ms: {HANDLER_MS}, handler_bytes: 4194304))),
        ("ready", Intake(listener: TcpPair(port: {port}, backlog: 8), source: TransportPeer,
            authority: AnyAuthority, table: "private",
            limits: Limits(sockets: 4, per_source: 4, body_max: 64, body_ms: {ready_body_ms},
                handler_ms: 2000, handler_bytes: 262144))),
    ],
    queries: [], admission: {ADMISSION},
    transforms: [("text-gzip", {TRANSFORM})], cache: CachePolicy(private_request_fields: [], private_upstream_fields: [],
        overrides: []),
    files: [
        ("payload", SmallFile(dir: "front-config", path: "{path}", cap: 64, media: "text/plain")),
        ("ready", SmallFile(dir: "front-config", path: "ready.txt", cap: 64, media: "text/plain")),
    ],
    upstreams: [
        ("old", Upstream(port: {upstream}, authority: "old.example")),
        ("next", Upstream(port: {upstream}, authority: "next.example")),
    ],
    assets: [("static", AssetMount(dir: "registry-assets", mount: "/static"))],
    forwarding: Forwarding(strip: []),
    route_defaults: RouteDefaults(methods: [Get, Head], request_body_max: 0,
        deadline_ms: 2000, cache: NoStore),
    routes: [
        ("ready", Route(table: "private", paths: [Exact("/ready")], action: File("ready"))),
        ("payload", Route(table: "public", paths: [Exact("/payload")], action: File("payload"))),
        ("static", Route(table: "public", paths: [Pattern("/static/{{path...}}")],
            action: Assets("static"), cache: Some(AssetValidators))),
        ("relay", Route(table: "public", paths: [Exact("/relay")], methods: Some([Post]),
            action: Proxy(upstream: "{endpoint}", failure: Gateway), cookie: Some(Strip),
            request_body_max: Some({cap}), response_body_max: Some(64))),
        ("reference", Route(table: "public", paths: [Exact("/reference")],
            action: Proxy(upstream: "next", failure: Gateway), response_body_max: Some(64))),
        ("submit", Route(table: "public", paths: [Exact("/v1/submit")], methods: Some([Post]),
            admission: Some("submit"), action: Proxy(upstream: "old", failure: Gateway),
            request_body_max: Some(1), response_body_max: Some(64))),
        ("unmeasured", Route(table: "public", paths: [Exact("/unmeasured/chunked"),
            Exact("/unmeasured/eof"), Exact("/unmeasured/cut"), Exact("/unmeasured/slow")],
            action: Proxy(upstream: "old", failure: Gateway))),
        ("text", Route(table: "public", paths: [Exact("/text/large"), Exact("/text/small"),
            Exact("/text/ceiling"), Exact("/text/over")],
            action: Proxy(upstream: "old", failure: Gateway), transform: Some("text-gzip"))),
    ],
)
'''.encode()


def write_atomic(path, data):
    pending = path.with_suffix(".pending")
    pending.write_bytes(data)
    pending.replace(path)


def bundle(state, data):
    digest = hashlib.sha256(data).hexdigest()
    write_atomic(state / f"bundle-{digest}.hcfg", data)
    return digest


def manifest(state, expected, digest="", rollback=False):
    write_atomic(state / "reload.json", json.dumps({
        "expected": str(expected), "digest": digest, "rollback": rollback,
    }).encode())


def unix(address):
    sock = socket.socket(socket.AF_UNIX)
    sock.settimeout(4)
    directory = None
    try:
        if sys.platform == "linux":
            directory = os.open(address.parent, os.O_RDONLY | os.O_DIRECTORY)
            sock.connect(f"/proc/self/fd/{directory}/{address.name}")
        else:
            sock.connect(str(address))
    except BaseException:
        sock.close()
        raise
    finally:
        if directory is not None:
            os.close(directory)
    return sock


def wake(control, state, expected, digest="", rollback=False):
    manifest(state, expected, digest, rollback)
    with unix(control) as sock, sock.makefile("rb") as incoming:
        return incoming.readline().strip()


def settled(control, state, expected, digest):
    """Wake until epoch 1 has drained: a handler drops its generation just after its reply."""
    deadline = time.monotonic() + 4
    while (outcome := wake(control, state, expected, digest)).startswith(b"error epoch 1 still draining"):
        assert time.monotonic() < deadline, outcome
        time.sleep(0.02)
    return outcome


def read_response(incoming, method="GET"):
    status, _, body = read_full(incoming, method)
    return status, body


def read_full(incoming, method="GET"):
    head = incoming.readline().split()
    assert head and head[0] == b"HTTP/1.1", head
    headers = http.client.parse_headers(incoming)
    status = int(head[1])
    body = b""
    if status >= 200 and method != "HEAD":
        body = incoming.read(int(headers.get("Content-Length", 0)))
    return status, headers, body


def request(sock, incoming, method="GET", path="/payload", source=ADDRESS):
    sock.sendall(f"{method} {path} HTTP/1.1\r\n".encode() + source + b"\r\n")
    return read_response(incoming, method)


def get(path):
    with unix(path) as sock, sock.makefile("rb") as incoming:
        return request(sock, incoming)


class Upstream(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_POST(self):
        assert self.headers.get("CF-Connecting-IP") is None
        assert self.headers.get("X-Forwarded-For") is None
        assert self.headers.get("Cookie") is None
        length = int(self.headers.get("Content-Length", 0))
        body = self.rfile.read(length)
        if self.path == "/v1/submit":
            if body == b"w":
                # Slow-sink response: handler already returned; wire settles only on gate.
                gate = threading.Event()
                self.server.gates.put(gate)
                self.send_response(200)
                self.send_header("Content-Length", "8")
                self.end_headers()
                self.wfile.write(b"abcd")
                self.wfile.flush()
                gate.wait(timeout=8)
                try:
                    self.wfile.write(b"efgh")
                    self.wfile.flush()
                except BrokenPipeError:
                    pass
                return
            # An empty reply and a relayed body both end their exchange Completed.
            reply = b"ok" if body == b"s" else b""
            self.send_response(200)
            self.send_header("Content-Length", str(len(reply)))
            self.end_headers()
            if reply:
                self.wfile.write(reply)
            return
        self.server.transfers.append((self.headers["Host"], body))
        if len(body) != length:
            return
        payload = self.headers["Host"].encode() + b":" + body
        self.send_response(200)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        try:
            self.wfile.write(payload)
        except BrokenPipeError:
            pass

    def do_GET(self):
        self.text(True)

    def do_HEAD(self):
        self.text(False)

    def unmeasured(self, body):
        """An unknown-length reply: chunked, close-delimited, chunked and cut mid-body, or
        chunked with a pause before each block."""
        kind = self.path.rsplit("/", 1)[1]
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        if kind == "eof":
            self.send_header("Connection", "close")
            self.close_connection = True
        else:
            self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        if not body:
            return
        for block in BLOCKS[:1] if kind == "cut" else BLOCKS:
            if kind == "slow":
                time.sleep(SLOW_GAP_S)
            self.wfile.write(block if kind == "eof" else b"%x\r\n%s\r\n" % (len(block), block))
            self.wfile.flush()
        if kind in ("chunked", "slow"):
            self.wfile.write(b"0\r\n\r\n")
        self.close_connection = kind not in ("chunked", "slow")

    def text(self, body):
        if self.path.startswith("/unmeasured/"):
            return self.unmeasured(body)
        payload = TEXTS[self.path]
        self.send_response(200)
        self.send_header("Content-Type", f"{MEDIA}plain; charset=utf-8")
        self.send_header("Content-Length", str(len(payload)))
        self.send_header("ETag", '"v1"')
        self.end_headers()
        if body:
            self.wfile.write(payload)

    def log_message(self, _format, *_args):
        pass


@contextlib.contextmanager
def upstream():
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Upstream) as server:
        server.transfers = []
        server.gates = queue.Queue()
        task = threading.Thread(target=server.serve_forever)
        task.start()
        try:
            yield server
        finally:
            server.shutdown()
            task.join()


def start_upload(sock, length):
    sock.sendall(b"POST /relay HTTP/1.1\r\n" + ADDRESS +
                 b"X-Forwarded-For: 192.0.2.1\r\nCookie: secret=private\r\n" +
                 f"Content-Length: {length}\r\nExpect: 100-continue\r\n\r\n".encode())


def start(binary, work, origin, control):
    child = subprocess.Popen([binary, "--serve"], cwd=work, stdin=subprocess.DEVNULL, umask=0o077)
    try:
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            assert child.poll() is None, child.returncode
            try:
                if control.is_socket() and get(origin)[0] == 200:
                    return child
            except (FileNotFoundError, ConnectionRefusedError):
                pass
            time.sleep(0.02)
        raise AssertionError("Front did not become ready")
    except BaseException:
        stop(child)
        raise


def stop(child):
    if child.poll() is None:
        owner = subprocess.check_output(["ps", "-o", "comm=", "-p", str(child.pid)], text=True).strip()
        assert owner == Path(child.args[0]).name[:15], owner
        child.terminate()
    assert child.wait(timeout=6) == 0


def compression(origin):
    """nginx-tests gzip.t: compress when asked, keep identity otherwise, and HEAD has no body."""
    def send(sock, method, path, coding):
        accept = f"Accept-Encoding: {coding}\r\n".encode() if coding else b""
        sock.sendall(f"{method} {path} HTTP/1.1\r\n".encode() + ADDRESS + accept + b"\r\n")

    def exchange(method, path, coding):
        with unix(origin) as sock, sock.makefile("rb") as incoming:
            send(sock, method, path, coding)
            return read_full(incoming, method)

    large = TEXTS["/text/large"]
    # Both compressed replies share one connection: a compressed reply keeps it open.
    with unix(origin) as sock, sock.makefile("rb") as incoming:
        for path in ("/text/large", "/text/ceiling"):
            send(sock, "GET", path, "gzip")
            status, headers, body = read_full(incoming)
            assert status == 200 and headers["Content-Encoding"] == "gzip", (path, status, dict(headers), body[:80])
            assert "accept-encoding" in headers["Vary"].lower(), headers
            assert headers["ETag"] == 'W/"v1"', headers
            assert gzip.decompress(body) == TEXTS[path], path
    # One byte past max_bytes stays identity.
    status, headers, body = exchange("GET", "/text/over", "gzip")
    assert (status, body) == (200, NOISE) and "Content-Encoding" not in headers, headers
    # A zero quality refuses gzip (RFC 9110 12.5.3): identity, still varying on the field.
    for coding in (None, "gzip;q=0"):
        status, headers, body = exchange("GET", "/text/large", coding)
        assert (status, body) == (200, large), (coding, status)
        assert "Content-Encoding" not in headers and headers["ETag"] == '"v1"', headers
        assert "accept-encoding" in headers["Vary"].lower(), headers
    # HEAD sends the GET's fields (RFC 9110 9.3.2) without the encoded length, and no body:
    # the next response on its connection parses from its first byte.
    with unix(origin) as sock, sock.makefile("rb") as incoming:
        send(sock, "HEAD", "/text/large", "gzip")
        status, headers, body = read_full(incoming, "HEAD")
        assert status == 200 and body == b"", headers
        assert headers["Content-Encoding"] == "gzip" and headers["ETag"] == 'W/"v1"', headers
        assert "accept-encoding" in headers["Vary"].lower() and "Content-Length" not in headers, headers
        send(sock, "GET", "/text/small", "gzip")
        status, headers, body = read_full(incoming)
    assert (status, body) == (200, TEXTS["/text/small"]), status
    assert "Content-Encoding" not in headers, headers


def read_chunked(incoming):
    """A chunked body (RFC 9112 7.1) and whether it ended with its last chunk."""
    body = b""
    while (line := incoming.readline()).endswith(b"\r\n"):
        size = int(line.split(b";")[0], 16)
        if size == 0:
            return body, incoming.readline() == b"\r\n"
        data = incoming.read(size + 2)
        if len(data) < size + 2:
            return body + data[:size], False
        assert data.endswith(b"\r\n"), data[-8:]
        body += data[:size]
    return body, False


def unmeasured(origin):
    """nginx-tests proxy_chunked.t and http_keepalive.t: a reply of unknown length."""
    def send(sock, method, path, version="1.1"):
        sock.sendall(f"{method} /unmeasured/{path} HTTP/{version}\r\n".encode() + ADDRESS + b"\r\n")

    def head(incoming, version="1.1"):
        line = incoming.readline().split()
        assert line and line[0] == f"HTTP/{version}".encode(), line
        return int(line[1]), http.client.parse_headers(incoming)

    # HEAD sends the GET's framing field and no body; the connection reads on.
    with unix(origin) as sock, sock.makefile("rb") as incoming:
        send(sock, "HEAD", "chunked")
        status, headers = head(incoming)
        assert status == 200 and headers["Transfer-Encoding"] == "chunked", dict(headers)
        assert "Content-Length" not in headers, dict(headers)
        assert request(sock, incoming) == (200, b"old\n")
    # HTTP/1.0 cannot carry chunked: no framing field, and the close ends the body.
    with unix(origin) as sock, sock.makefile("rb") as incoming:
        send(sock, "GET", "chunked", "1.0")
        status, headers = head(incoming, "1.0")
        assert status == 200, status
        assert "Transfer-Encoding" not in headers and "Content-Length" not in headers, dict(headers)
        assert incoming.read() == UNMEASURED
    # An upstream cut mid-body gets no last chunk, and the connection closes.
    with unix(origin) as sock, sock.makefile("rb") as incoming:
        send(sock, "GET", "cut")
        status, headers = head(incoming)
        assert status == 200 and headers["Transfer-Encoding"] == "chunked", dict(headers)
        assert read_chunked(incoming) == (BLOCKS[0], False)
        assert incoming.read() == b""
    # HTTP/1.1 frames it chunked and keeps the connection (RFC 9112 6.3, 7.1): the next
    # request on the same socket gets its whole body too.
    with unix(origin) as sock, sock.makefile("rb") as incoming:
        for path in ("chunked", "eof"):
            send(sock, "GET", path)
            status, headers = head(incoming)
            assert status == 200 and headers["Transfer-Encoding"] == "chunked", (path, dict(headers))
            assert "Content-Length" not in headers and headers["Connection"] != "close", dict(headers)
            assert read_chunked(incoming) == (UNMEASURED, True), path
    # nginx proxy_read_timeout and send_timeout bound each read and write, not the whole
    # body: a slow but steady upstream that outlasts write_ms is relayed whole, with its
    # last chunk, and the connection carries the next request.
    assert SLOW_GAP_S * 1000 < HANDLER_MS < SLOW_GAP_S * 1000 * len(BLOCKS)
    with unix(origin) as sock, sock.makefile("rb") as incoming:
        began = time.monotonic()
        send(sock, "GET", "slow")
        status, headers = head(incoming)
        assert status == 200 and headers["Transfer-Encoding"] == "chunked", dict(headers)
        assert read_chunked(incoming) == (UNMEASURED, True)
        assert time.monotonic() - began > HANDLER_MS / 1000
        send(sock, "GET", "chunked")
        assert head(incoming)[0] == 200
        assert read_chunked(incoming) == (UNMEASURED, True)

def source(ip):
    return f"Host: front.example\r\nCF-Connecting-IP: {ip}\r\n".encode()


def submit(sock, incoming, ip):
    sock.sendall(b"POST /v1/submit HTTP/1.1\r\n" + source(ip) + b"Content-Length: 0\r\n\r\n")
    return read_full(incoming)


def hold(origin, ip):
    """A submit admitted and held open: its 100 (Continue) means the handler has it."""
    sock = unix(origin)
    incoming = sock.makefile("rb")
    sock.sendall(b"POST /v1/submit HTTP/1.1\r\n" + source(ip) +
                 b"Content-Length: 1\r\nExpect: 100-continue\r\n\r\n")
    return sock, incoming, read_full(incoming)[0]


def admitted_again(origin, ip):
    """A released lease reaches the ledger after its reply: retry the refusal briefly."""
    deadline = time.monotonic() + 4
    while True:
        sock, incoming, status = hold(origin, ip)
        if status == 100:
            return sock, incoming
        incoming.close()
        sock.close()
        assert status == 503 and time.monotonic() < deadline, status
        time.sleep(0.02)


def rate(origin):
    """limit_req.t with burst=N nodelay: N+1 pass, N+2 gets 429, and returns the refill time."""
    first = "198.51.100.1"
    with unix(origin) as sock, sock.makefile("rb") as incoming:
        for _ in range(BURST + 1):
            status, headers, _ = submit(sock, incoming, first)
            assert status == 200, (status, dict(headers))
        status, headers, _ = submit(sock, incoming, first)
        refilled = time.monotonic() + INTERVAL_NS / 1e9
        assert status == 429, status
        assert 1 <= int(headers["Retry-After"]) <= -(-INTERVAL_NS // 10**9), dict(headers)
    with unix(origin) as sock, sock.makefile("rb") as incoming:
        assert submit(sock, incoming, "198.51.100.2")[0] == 200
    return first, refilled


def leases(origin):
    """limit_conn.t: a client holds at most its per-client cap, and each end returns a lease."""
    client, other = "198.51.100.3", "198.51.100.4"
    with contextlib.ExitStack() as live:
        held = []
        for _ in range(PER_CLIENT):
            sock, incoming, status = hold(origin, client)
            live.callback(sock.close)
            live.callback(incoming.close)
            assert status == 100, status
            held.append((sock, incoming))
        sock, incoming, status = hold(origin, client)
        incoming.close()
        sock.close()
        assert status == 503, status
        # The class cap is wider than one client's: another source is admitted meanwhile.
        assert PER_CLIENT < ACTIVE
        sock, incoming, status = hold(origin, other)
        live.callback(sock.close)
        live.callback(incoming.close)
        assert status == 100, status
        # A peer that goes away returns its lease.
        lost, lost_reading = held.pop(0)
        lost_reading.close()
        lost.close()
        sock, incoming = admitted_again(origin, client)
        live.callback(sock.close)
        live.callback(incoming.close)
        held.append((sock, incoming))
        # A completed exchange returns its lease while its connection stays open.
        done, done_reading = held.pop(0)
        done.sendall(b"x")
        assert read_full(done_reading)[0] == 200
        sock, incoming = admitted_again(origin, client)
        live.callback(sock.close)
        live.callback(incoming.close)
        held.append((sock, incoming))
        # A relayed reply returns its lease when its body ends.
        streamed, streamed_reading = held.pop(0)
        streamed.sendall(b"s")
        assert read_full(streamed_reading)[::2] == (200, b"ok")
        sock, incoming = admitted_again(origin, client)
        live.callback(sock.close)
        live.callback(incoming.close)


def slow_sink_credits(origin, server):
    """Class SendCredit stays held while responses are mid-wire after the handler returned."""
    def open_slow(ip):
        sock = unix(origin)
        incoming = sock.makefile("rb")
        sock.sendall(b"POST /v1/submit HTTP/1.1\r\n" + source(ip) +
                     b"Content-Length: 1\r\n\r\nw")
        head = incoming.readline().split()
        assert head and head[0] == b"HTTP/1.1" and int(head[1]) == 200, head
        http.client.parse_headers(incoming)
        assert incoming.read(4) == b"abcd"
        gate = server.gates.get(timeout=4)
        return sock, incoming, gate

    with contextlib.ExitStack() as live:
        held = []
        # Fill the class cap (ACTIVE == 4) using distinct clients so per_client (2) is not hit.
        for idx in range(ACTIVE):
            ip = f"198.51.100.{20 + idx // PER_CLIENT}"
            sock, incoming, gate = open_slow(ip)
            live.callback(gate.set)
            live.callback(sock.close)
            live.callback(incoming.close)
            held.append((sock, incoming, gate))
        # A fresh client has zero per-client leases; only the class SendCredit cap refuses it.
        with unix(origin) as sock, sock.makefile("rb") as incoming:
            assert submit(sock, incoming, "198.51.100.99")[0] == 503
        # Settling one response on the wire returns its SendCredit to the class channel.
        _, incoming0, gate0 = held.pop(0)
        gate0.set()
        assert incoming0.read(4) == b"efgh"
        deadline = time.monotonic() + 4
        while True:
            with unix(origin) as sock, sock.makefile("rb") as incoming:
                status = submit(sock, incoming, "198.51.100.99")[0]
            if status == 200:
                break
            assert status == 503 and time.monotonic() < deadline, status
            time.sleep(0.02)
        for _, incoming, gate in held:
            gate.set()
            assert incoming.read(4) == b"efgh"


def run(hirsel, binary, work, libraries, server):
    config, state, tunnel, control_dir, asset_files = [
        work / name for name in ("config", "state", "tunnel", "control", "assets")]
    for directory in (config, state, tunnel, control_dir, asset_files):
        directory.mkdir(mode=0o700)
    with socket.socket() as available:
        available.bind(("127.0.0.1", 0))
        port = available.getsockname()[1]
    origin = tunnel / "origin.sock"
    control = control_dir / "reload.sock"
    upstream_port = server.server_port
    a = settings(port, upstream_port)
    b = settings(port, upstream_port, "two.txt", 2, "next")
    (config / "baseline.hcfg").write_bytes(a)
    for name, body in [("one.txt", b"old\n"), ("two.txt", b"new\n"), ("ready.txt", b"ready\n")]:
        (config / name).write_bytes(body)
    (asset_files / "asset.txt").write_bytes(b"static asset\n")
    first, next_digest = bundle(state, a), bundle(state, b)
    unbound_config = b.replace(b'"front-config"', b'"not-granted"', 1)
    unbound = bundle(state, unbound_config)
    (config / "unbound.hcfg").write_bytes(unbound_config)
    (config / "registry.hcfg").write_text(REGISTRY)
    (config / "enrollment.json").write_bytes(b"{}\n")
    registry_ports = sorted(int(p) for p in re.findall(r"Upstream\(port: (\d+)", REGISTRY))
    ready_port = re.search(r"TcpPair\(port: (\d+)", REGISTRY)[1]
    net = (f"UnixRoot tunnel {tunnel};UnixListen tunnel origin.sock;"
           f"UnixRoot control {control_dir};UnixListen control reload.sock;"
           f"Listen ::/0 {port}-{port};Listen 0.0.0.0/0 {port}-{port};"
           f"Connect 127.0.0.1/32 {upstream_port}-{upstream_port};"
           # The Registry's own listener and upstreams, for `--check-config registry.hcfg`.
           f"Listen ::/0 {ready_port}-{ready_port};Listen 0.0.0.0/0 {ready_port}-{ready_port};"
           f"Connect 127.0.0.1/32 {registry_ports[0]}-{registry_ports[-1]}")
    # `assets@1` comes from the package's committed vendor store, offline.
    command = [hirsel, "build", PACKAGE, "--frozen", "--package-store", PACKAGE / "vendor",
               "--entry", "hirsel.ai/front@1/main/main",
               "--output", binary, "--set", "build.root_limit=134217728"]
    if libraries:
        command.extend(("--libraries", libraries))
    for grant in ("Clock", "Tasks", "Process", "Stdin", "Stdout", "Stderr",
                  f"ReadOnlyDir={config}", f"ReadOnlyDir={asset_files}", f"Net={net}"):
        command.extend(("--grant", grant))
    command.extend(("--dir", state))
    subprocess.run(command, check=True)
    checked = subprocess.check_output([binary, "--check-config", "baseline.hcfg"], cwd=work)
    assert checked.splitlines()[0] == f"sha256={first}".encode(), checked
    subprocess.run([binary, "--check-config", "registry.hcfg"], cwd=work, check=True,
                   stdout=subprocess.DEVNULL)
    unchecked = subprocess.run([binary, "--check-config", "unbound.hcfg"], cwd=work,
                               capture_output=True)
    assert unchecked.returncode == 65, unchecked
    child = start(binary, work, origin, control)
    try:
        # The refill wait outlasts an idle connection, so admission runs before any is held.
        limited_source, refilled = rate(origin)
        leases(origin)
        slow_sink_credits(origin, server)
        time.sleep(max(0, refilled - time.monotonic()) + 0.05)
        with unix(origin) as sock, sock.makefile("rb") as incoming:
            assert submit(sock, incoming, limited_source)[0] == 200
        with contextlib.ExitStack() as live:
            keep = live.enter_context(unix(origin))
            reading = live.enter_context(keep.makefile("rb"))
            held = live.enter_context(unix(origin))
            holding = live.enter_context(held.makefile("rb"))
            assert request(keep, reading) == (200, b"old\n")
            assert request(keep, reading, path="/static/asset.txt") == (200, b"static asset\n")
            compression(origin)
            unmeasured(origin)
            with unix(origin) as limited, limited.makefile("rb") as limiting:
                start_upload(limited, 2)
                assert read_response(limiting)[0] == 413
                assert server.transfers == []
            # Admitted on epoch 1; its body is sent only after epoch 2 publishes.
            start_upload(held, 1)
            assert read_response(holding)[0] == 100
            assert wake(control, state, 1, next_digest) == b"ok 2"
            assert request(keep, reading) == (200, b"new\n")
            assert wake(control, state, 2, first).startswith(b"error epoch 1 still draining")
            held.sendall(b"x")
            # The upstream handler refuses a relayed CF-Connecting-IP, X-Forwarded-For or Cookie.
            assert read_response(holding)[0] == 200
            refused = settled(control, state, 2, unbound)
            assert refused.startswith(b"error file route"), refused
            # `--check-config` refuses with the reload's own diagnostic.
            assert unchecked.stderr == b"Front: " + refused[len(b"error "):] + b"\n", unchecked
            assert wake(control, state, 2, rollback=True) == b"ok 3"
            assert request(keep, reading) == (200, b"old\n")
    finally:
        stop(child)
    child = restart(binary, work, origin, control)
    try:
        assert get(origin) == (200, b"old\n")
        assert wake(control, state, 2, next_digest).startswith(b"error stale epoch")
        assert wake(control, state, 3, next_digest) == b"ok 4"
        assert get(origin) == (200, b"new\n")
        assert wake(control, state, 4, rollback=True) == b"ok 5"
        assert get(origin) == (200, b"old\n")
        (config / "three.txt").write_bytes(b"three\n")
        third = bundle(state, settings(port, upstream_port, "three.txt"))
        assert wake(control, state, 5, third) == b"ok 6"
        assert get(origin) == (200, b"three\n")
    finally:
        stop(child)
    # The next deploy removes the file the committed File route reads. The record names it,
    # so the start serves a new lineage from the deployed baseline instead of exiting 65.
    (config / "three.txt").unlink()
    child = restart(binary, work, origin, control)
    try:
        assert get(origin) == (200, b"old\n")
        assert wake(control, state, 6, third).startswith(b"error stale epoch, current is 7")
        assert wake(control, state, 7, rollback=True) == b"error no previous bundle"
    finally:
        stop(child)
    # The next deploy changes one intake ceiling and only replaces `baseline.hcfg`: the
    # committed epoch was built under the old shape, so the new lineage starts from this one.
    (config / "baseline.hcfg").write_bytes(settings(port, upstream_port, "two.txt",
                                                    ready_body_ms=1400))
    child = restart(binary, work, origin, control)
    try:
        assert get(origin) == (200, b"new\n")
        assert wake(control, state, 7, first).startswith(b"error stale epoch, current is 8")
    finally:
        stop(child)
    print("Front control reload passed")


def restart(binary, work, origin, control):
    for endpoint in (origin, control):
        endpoint.unlink(missing_ok=True)
    return start(binary, work, origin, control)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("hirsel", type=Path)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--libraries", type=Path)
    args = parser.parse_args()
    with upstream() as server, tempfile.TemporaryDirectory(prefix="front-native-") as temporary:
        run(args.hirsel.resolve(), args.binary.resolve(), Path(temporary), args.libraries, server)


if __name__ == "__main__":
    main()
