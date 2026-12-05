#!/usr/bin/env python3
"""Build and exercise one Front on restricted Unix and dual-stack TCP listeners."""

import argparse
import contextlib
import hashlib
import http.client
import http.server
import json
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import time


PACKAGE = Path(__file__).resolve().parents[1]
ADDRESS = b"Host: front.example\r\nCF-Connecting-IP: 192.0.2.1\r\n"


def settings(port, upstream, path="one.txt", cap=1, endpoint="old"):
    return f'''front_v1.Config(
    host: "front.example",
    intakes: [
        ("origin", Intake(listener: Unix(grant: "tunnel", path: "origin.sock", backlog: 8),
            source: RestrictedConnector(field: "cf-connecting-ip", pending_heads: 2),
            authority: ExactHost("front.example"), table: "public",
            limits: Limits(sockets: 8, per_source: 8, body_max: 64, body_ms: 1500,
                handler_ms: 2000, handler_bytes: 262144, streams: 1))),
        ("ready", Intake(listener: TcpPair(port: {port}, backlog: 8), source: TransportPeer,
            authority: AnyAuthority, table: "private",
            limits: Limits(sockets: 4, per_source: 4, body_max: 64, body_ms: 1500,
                handler_ms: 2000, handler_bytes: 262144, streams: 1))),
    ],
    queries: [], admission: Admission(clients_max: 1, clients: [], classes: []),
    transforms: [], cache: CachePolicy(private_request_fields: [], private_upstream_fields: [],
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
    try:
        sock.connect(str(address))
    except BaseException:
        sock.close()
        raise
    return sock


def wake(control, state, expected, digest="", rollback=False):
    manifest(state, expected, digest, rollback)
    with unix(control) as sock, sock.makefile("rb") as incoming:
        return incoming.readline().strip()


def read_response(incoming, method="GET"):
    head = incoming.readline().split()
    assert head and head[0] == b"HTTP/1.1", head
    headers = http.client.parse_headers(incoming)
    status = int(head[1])
    body = b""
    if status >= 200 and method != "HEAD":
        body = incoming.read(int(headers.get("Content-Length", 0)))
    return status, body


def request(sock, incoming, method="GET", path="/payload", source=ADDRESS):
    sock.sendall(f"{method} {path} HTTP/1.1\r\n".encode() + source + b"\r\n")
    return read_response(incoming, method)


def get(path):
    with unix(path) as sock, sock.makefile("rb") as incoming:
        return request(sock, incoming)


def readiness(port):
    for address in ("127.0.0.1", "::1"):
        with socket.create_connection((address, port), timeout=4) as sock, sock.makefile("rb") as incoming:
            assert request(sock, incoming, path="/ready", source=b"Host: ready\r\n") == (200, b"ready\n")


def bound_fds(pid, origin, control, port):
    fds = {}
    for fd in (Path("/proc") / str(pid) / "fd").iterdir():
        try:
            target = str(fd.readlink())
        except FileNotFoundError:
            continue
        if target.startswith("socket:["):
            fds[target[8:-1]] = fd.name
    names = {origin.name, control.name}
    unix_fds = {}
    for row in Path("/proc/net/unix").read_text().splitlines()[1:]:
        cells = row.split()
        if cells[6] in fds and Path(cells[-1]).name in names and cells[3] == "00010000":
            unix_fds[Path(cells[-1]).name] = cells[6]
    assert set(unix_fds) == names, unix_fds
    listening = set(unix_fds.values())
    for protocol in ("tcp", "tcp6"):
        rows = (Path("/proc/net") / protocol).read_text().splitlines()[1:]
        inode, = [row.split()[9] for row in rows
                  if row.split()[1].endswith(f":{port:04X}") and row.split()[3] == "0A"]
        listening.add(inode)
    listeners = {fds[inode]: inode for inode in listening}
    assert len(listeners) == 4, listeners
    return listeners


class Upstream(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_POST(self):
        assert self.headers.get("CF-Connecting-IP") is None
        assert self.headers.get("X-Forwarded-For") is None
        assert self.headers.get("Cookie") is None
        length = int(self.headers["Content-Length"])
        body = self.rfile.read(length)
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

    def log_message(self, _format, *_args):
        pass


@contextlib.contextmanager
def upstream():
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Upstream) as server:
        server.transfers = []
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
    child = subprocess.Popen([binary, "--serve"], cwd=work, stdin=subprocess.PIPE, umask=0o077)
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
    child.stdin.close()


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
    invalid = bundle(state, b"not an HCFG document")
    unbound = bundle(state, b.replace(b'"front-config"', b'"not-granted"', 1))
    moved = bundle(state, b.replace(b'"origin.sock"', b'"moved.sock"'))
    net = (f"UnixRoot tunnel {tunnel};UnixListen tunnel origin.sock;"
           f"UnixRoot control {control_dir};UnixListen control reload.sock;"
           f"Listen ::/0 {port}-{port};Listen 0.0.0.0/0 {port}-{port};"
           f"Connect 127.0.0.1/32 {upstream_port}-{upstream_port}")
    command = [hirsel, "build", PACKAGE, "--frozen", "--entry", "hirsel.ai/front@1/main/main",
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
    binary_digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    child = start(binary, work, origin, control)
    try:
        identity = bound_fds(child.pid, origin, control, port)
        unix_inode = origin.stat().st_ino
        with contextlib.ExitStack() as live:
            keep = live.enter_context(unix(origin))
            reading = live.enter_context(keep.makefile("rb"))
            held = live.enter_context(unix(origin))
            holding = live.enter_context(held.makefile("rb"))
            assert request(keep, reading) == (200, b"old\n")
            assert request(keep, reading, path="/static/asset.txt") == (200, b"static asset\n")
            with unix(origin) as limited, limited.makefile("rb") as limiting:
                start_upload(limited, 2)
                assert read_response(limiting)[0] == 413
                assert server.transfers == []
            start_upload(held, 1)
            interim = read_response(holding)
            assert interim[0] == 100, interim
            readiness(port)
            outcome = wake(control, state, 1, next_digest)
            assert outcome == b"ok 2", outcome
            committed = (state / "committed.front").read_bytes()
            assert request(keep, reading) == (200, b"new\n")
            assert wake(control, state, 1, first).startswith(b"error stale epoch")
            assert wake(control, state, 2, first).startswith(b"error epoch 1 still draining")
            held.sendall(b"x")
            held_reply = read_response(holding)
            assert held_reply == (200, b"old.example:x"), held_reply
            assert server.transfers == [("old.example", b"x")]
            with unix(origin) as admitted, admitted.makefile("rb") as receiving:
                start_upload(admitted, 2)
                assert read_response(receiving)[0] == 100
                admitted.sendall(b"xy")
                assert read_response(receiving) == (200, b"next.example:xy")
            assert wake(control, state, 2, invalid).startswith(b"error ")
            assert wake(control, state, 2, unbound).startswith(b"error file route")
            assert wake(control, state, 2, moved).startswith(b"error listener")
            assert (state / "committed.front").read_bytes() == committed
            assert wake(control, state, 2, rollback=True) == b"ok 3"
            assert request(keep, reading) == (200, b"old\n")
            assert origin.stat().st_ino == unix_inode
            assert bound_fds(child.pid, origin, control, port) == identity
            assert hashlib.sha256(binary.read_bytes()).hexdigest() == binary_digest
            readiness(port)
        manifest(state, 3, next_digest)
        child.stdin.write(b"\0" * 128)
        child.stdin.flush()
        deadline = time.monotonic() + 4
        while time.monotonic() < deadline and get(origin) != (200, b"new\n"):
            time.sleep(0.02)
        assert get(origin) == (200, b"new\n")
        assert bound_fds(child.pid, origin, control, port) == identity
        stop(child)
    finally:
        if child.poll() is None:
            stop(child)
    for endpoint in (origin, control):
        endpoint.unlink(missing_ok=True)
    child = start(binary, work, origin, control)
    try:
        assert get(origin) == (200, b"new\n")
        assert wake(control, state, 2, next_digest).startswith(b"error stale epoch")
        assert wake(control, state, 4, rollback=True) == b"ok 5"
        assert get(origin) == (200, b"old\n")
    finally:
        stop(child)
    print(f"Front native reload passed, binary sha256={binary_digest}, original Unix inode={unix_inode}")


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
