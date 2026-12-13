#!/usr/bin/env python3
"""Catalog boundary law. Drive its inherited UID socket and its private launcher handoff."""
from contextlib import contextmanager
import hashlib
import os
import select
from pathlib import Path
import socket
import struct
import subprocess
import sys
import tempfile


KEY = bytes.fromhex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")


def u32(n):
    return struct.pack("<I", n)


def u64(n):
    return struct.pack("<Q", n)


def field(data):
    return u32(len(data)) + data


def write(sock, body):
    sock.sendall(field(body))


def read(sock):
    with sock.makefile("rb", buffering=0) as source:
        def exact(n):
            data = bytearray()
            while len(data) < n:
                part = source.read(n - len(data))
                assert part, "host disconnected before its reply"
                data.extend(part)
            return bytes(data)
        return exact(struct.unpack("<I", exact(4))[0])


def listener(path):
    sock = socket.socket(socket.AF_UNIX)
    sock.bind(str(path))
    sock.listen()
    sock.settimeout(30)
    return sock


def local(state):
    sock = socket.socket(socket.AF_UNIX)
    sock.connect(str(state / "operator.sock"))
    sock.settimeout(30)
    return sock


def ask(sock, request):
    write(sock, request)
    return read(sock)


def tape_capture(name, duration_ms, incarnation=None):
    selection = u32(0) if incarnation is None else u32(1) + u64(incarnation)
    return u32(25) + field(name) + selection + u64(duration_ms)


def registration_for(name, listen=b"127.0.0.1:0"):
    return (field(name) + field(b"tenant") + b"\x01"
            + field(listen) + u32(0) * 6 + field(b"") + u32(0) * 5)


def tape_refusals(state, offered, pin):
    cases = (
        (tape_capture(b"", 60_000), 7),  # Invalid group selection
        (tape_capture(b"box", 0), 7),  # Invalid duration
        (tape_capture(b"certs@1", 60_000, 42), 3),  # Stale incarnation
        (tape_capture(b"box", 60_000)[:-1], 0),  # Truncated duration
        (tape_capture(b"certs@1", 60_000), 4),  # Cold group has no Ready generation
    )
    for request, error_class in cases:
        with local(state) as uid, offered() as key:
            local_answer = ask(uid, pin(request))
            assert local_answer.startswith(u32(4) + u32(error_class)), local_answer.hex()
            assert ask(key, pin(request)) == local_answer
            assert uid.recv(1) == b"" and key.recv(1) == b""


def restore_handoff(state, offered, ctl, pin):
    request_id = field(bytes(range(16)))
    plan = (u32(37) + request_id + field(b"/backup")
            + field(b"version:main,4") + field(b"/child"))
    requests = (plan, u32(38) + request_id, u32(39) + request_id + field(bytes(32)) + b"\x01")
    answer = u32(27) + field(b'{"boundary":"held","version":"4"}')
    for open_peer in (lambda: local(state), offered):
        for request in requests:
            with open_peer() as peer:
                write(peer, pin(request))
                while True:
                    ready = select.select([peer, ctl], [], [], 30)[0]
                    assert ready, "restore did not reach the launcher"
                    if peer in ready:
                        raise AssertionError(f"restore ended before launcher handling: {read(peer).hex()}")
                    forwarded = read(ctl)
                    if forwarded[:4] == u32(27):
                        break
                    assert (forwarded[:4] in (u32(1), u32(23))
                            or forwarded.startswith(u32(3) + field(b"certs@1"))), forwarded.hex()
                assert forwarded[12:] == field(pin(request))
                write(ctl, u32(30) + forwarded[4:12] + field(answer))
                got = read(peer)
                assert got == answer, (request[:4].hex(), got.hex())
    with offered() as remote:
        assert ask(remote, plan).startswith(u32(4) + u32(0))


def bucket_adopt_handoff(state, offered, pin):
    name = b"restored-bucket"
    registration = registration_for(name, b"127.0.0.1:18080")
    location = b"".join(field(part) for part in (
        b"https://objects.example", b"us-east-1", b"recovery", b"restored/",
    ))
    # Recovery: no path for a Directory child; a Bucket child carries its location and the
    # host's absolute Bucket profile.
    proof = (u64(1) + u64(2) + u64(3) + u64(4)
             + field(b"01") + b"".join(u64(n) for n in (0, 4, 10, 4, 10, 1))
             + field(b"ab" * 32) + field(b"00" * 32) + field(b"11" * 16)
             + u32(1) + field(b"A" * 32) + u32(1) + location + field(b"/bucket.json")
             + u32(0))
    with local(state) as uid:
        subject = ask(uid, pin(u32(12) + field(name)))
        assert subject[:4] == u32(10)
    duplicate = pin(u32(7) + field(hashlib.sha256(b"dup-" + name).digest()[:16])
                    + registration_for(name) + u32(3) + proof
                    + u32(0) * 2 + subject[4:] + b"\x01")
    with local(state) as uid:
        assert ask(uid, duplicate).startswith(u32(4) + u32(4))
    request_id = hashlib.sha256(name).digest()[:16]
    request = pin(u32(7) + field(request_id) + registration + u32(3) + proof
                  + u32(0) * 2 + subject[4:] + b"\x01")
    with offered() as key, local(state) as uid:
        proposed = ask(key, request)
        assert proposed.startswith(u32(0) + field(request_id) + u32(1) + field(KEY)), proposed.hex()
        assert ask(uid, request) == proposed
    with local(state) as uid:
        assert ask(uid, pin(u32(6) + field(name))).startswith(u32(4) + u32(3))


def refused_source(state, offered, pin, key, case, submission):
    name = case.encode()
    d = hashlib.sha256(name).digest()[:16]
    digest = b"" if case == "unhashed" else hashlib.sha256(b"payload").digest()
    files = b"".join(field(path) + field(digest) + u64(7) for path in (b"a", b"b"))
    manifest = field(b"pkg") + u32(0) * 3 + u32(2) + files
    source = u32(2) + field(manifest)
    registration = registration_for(name)
    with local(state) as owner:
        subject = ask(owner, pin(u32(12) + field(name)))
        assert subject[:4] == u32(10)
    with offered() as proposer:
        held = ask(proposer, pin(u32(7) + field(d) + registration + source
                                 + u32(0) * 2 + subject[4:] + b"\x00"))
        if case == "unhashed":
            assert held.startswith(u32(4) + u32(7)), held.hex()
            with local(state) as owner:
                assert ask(owner, pin(u32(4) + field(d))).startswith(u32(4) + u32(2))
            return
        assert held.startswith(u32(0) + field(d) + u32(1) + field(key)), held.hex()
    with local(state) as owner:
        plan = ask(owner, pin(u32(13) + field(d)))
        assert plan[:4] == u32(11)
        assert plan[-36:] == field(hashlib.sha256(plan[4:-36]).digest())
    with local(state) as owner:
        need = ask(owner, pin(u32(8) + field(d) + plan[-36:] + u32(0) * 3))
        head = u32(1) + field(d)
        assert need.startswith(head), need.hex()
        attempt = need[len(head):len(head) + 16]
        assert need == head + attempt + u32(1) + u32(5) + field(digest) + b"\x01"
        active = read(owner)
        prefix = u32(0) + field(d) + u32(1) + field(key) + field(name)
        assert active.startswith(prefix), active.hex()
        state_prefix = active[:len(prefix) + 8] + source
        assert active == state_prefix + u32(0) + attempt, active.hex()
        if submission is None:
            write(owner, pin(u32(2) + field(d) + attempt))
        else:
            write(owner, pin(u32(1) + field(d) + attempt + field(submission)))
        failed = read(owner)
        assert failed.startswith(state_prefix + u32(8) + u32(7)), failed.hex()
    with offered() as observer:
        assert ask(observer, pin(u32(4) + field(d))) == failed
    with local(state) as owner:
        assert ask(owner, pin(u32(6) + field(name))).startswith(u32(4) + u32(3))
    with offered() as observer:
        assert ask(observer, pin(u32(3) + field(d) + attempt + field(digest))).startswith(u32(4) + u32(0))


@contextmanager
def session(host, state, operator, control, ingress):
    # The inherited listener is FD 3 and the runtime checks our effective UID on accept.
    assert operator.fileno() == 3
    args = ["ctl", "launcher.sock", "4", "1000", "operator.sock",
            "600000", "1000", "4194304", "1048576", "4096", "16777216", "1", "300", "60",
            "60000", "1000", "64", "64", "64", "4096", "4096", "1", "10",
            "1048576", "60000", "-", "1", "1048576", "00" * 32, str(os.geteuid()), "-",
            "1048576", "65536", "268435456", "536870912", "262144", "1048576",
            str(state), f"{os.uname().machine}-unknown-linux-gnu", "4096", "4", "1"]
    bound = os.stat(state / "operator.sock")
    env = dict(os.environ,
               HIRSEL_OPERATOR_LISTEN=f"{os.getpid()}:3:{os.geteuid()}:{bound.st_dev}:{bound.st_ino}")
    with subprocess.Popen([host, *args], cwd=state, env=env, pass_fds=(3,)) as child:
        with control.accept()[0] as ctl:
            assert read(ctl) == u32(0), "host did not send Hello"
            write(ctl, u32(0) * 4)  # empty Inventory
            slot = 0

            def offered(pairing=False, offered_key=KEY):
                nonlocal slot
                slot += 1
                write(ctl, u32(29) + u64(slot) + field(offered_key) + bytes([pairing]))
                conn = ingress.accept()[0]
                conn.settimeout(30)
                assert read(conn) == u64(slot)
                return conn
            yield offered, ctl
        assert child.wait() == 75


def law(host, state, operator, control, ingress):
    key = KEY
    with session(host, state, operator, control, ingress) as (offered, ctl):
        identify = u32(10)
        denied = u32(4) + u32(1)
        with offered() as unknown:
            assert ask(unknown, identify).startswith(denied)
        with offered(True, bytes(32)) as invalid:
            assert read(invalid).startswith(u32(4) + u32(7))
        with offered(True) as pairing:
            assert read(pairing) == u32(24) + field(key) + b"\x01"

        with local(state) as uid, offered() as remote:
            catalog = ask(uid, identify)
            assert catalog[:4] == u32(9) and ask(remote, identify) == catalog
            pin = lambda req: u32(11) + catalog[4:] + field(req)
            # Creation has no launcher effects until a decision. The request's
            # receipt must survive disconnection, replay, and a change of principal.
            subject = ask(uid, pin(u32(12) + field(b"box")))
            assert subject[:4] == u32(10)
            registration = registration_for(b"box")
            request_id = bytes(range(16))
            request = pin(u32(7) + field(request_id) + registration + u32(1)
                          + field(b"R" * 32) + u32(0) * 2 + subject[4:] + b"\x01")
            receipt = ask(remote, request)
            assert receipt.startswith(u32(0) + field(request_id) + u32(1) + field(key)), receipt.hex()
        with local(state) as replay:
            assert ask(replay, request) == receipt
        with offered() as replay:
            assert ask(replay, request) == receipt

        local_id = request_id[::-1]
        with local(state) as first:
            local_request = request.replace(request_id, local_id)
            local_receipt = ask(first, local_request)
            assert local_receipt.startswith(u32(0) + field(local_id) + u32(0) + u32(os.geteuid()))
        with offered() as remote:
            assert ask(remote, local_request) == local_receipt
        tape_refusals(state, offered, pin)
        restore_handoff(state, offered, ctl, pin)
        bucket_adopt_handoff(state, offered, pin)
        refused_source(state, offered, pin, key, "wrong", b"damaged")
        refused_source(state, offered, pin, key, "missing", None)
        refused_source(state, offered, pin, key, "unhashed", None)
        with offered() as live, local(state) as owner:
            assert ask(live, identify) == catalog
            assert ask(owner, pin(u32(33) + field(key) + b"\x00")) == u32(24) + field(key) + b"\x00"
            assert ask(live, pin(u32(4) + field(request_id))).startswith(denied)
        with offered() as revoked:
            assert ask(revoked, request).startswith(denied)
        with offered() as revoked:
            assert ask(revoked, pin(tape_capture(b"box", 60_000))).startswith(denied)
        with local(state) as owner:
            assert ask(owner, pin(u32(4) + field(request_id))) == receipt
        second_key = bytes.fromhex("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c")
        with offered(True, second_key) as pairing:
            assert read(pairing) == u32(24) + field(second_key) + b"\x01"
    # The launcher unlinks the previous host's fleet listener before a restart.
    (state / "fleet-link.sock").unlink(missing_ok=True)
    with session(host, state, operator, control, ingress) as (offered, _):
        with offered(False, second_key) as enrolled:
            assert ask(enrolled, request) == receipt
        with offered() as revoked:
            assert ask(revoked, identify).startswith(denied)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        state = Path(tmp)
        (state / "catalog").mkdir()
        with (listener(state / "operator.sock") as operator, listener(state / "launcher.sock") as ctl,
              listener(state / "launcher-operator.sock") as ingress):
            host = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(os.environ["HIRSEL_PLACE_TEST_HOST"]) / "platform_main"
            law(host.resolve(), state, operator, ctl, ingress)
