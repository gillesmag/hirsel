#!/usr/bin/env python3
"""W3c laws over real sockets, with independent codec and store-version oracles."""
import argparse
from contextlib import contextmanager
import hashlib
import json
import os
import shutil
from pathlib import Path
import socket
import socketserver
import struct
import subprocess
import threading
from tempfile import TemporaryDirectory
import time
import traceback

from wire_migration import dry_run_conflict
from wire_process import accept_from, start_listening, stop_process
from wire_wsock import REQUEST, connect, credential_env, frame, head, read_frame, upgrade_request, upgrade_response, wait_ready


def u32(n):
    return struct.pack('<I', n)


def u64(n):
    return struct.pack('<Q', n)


def blob(b):
    return u32(len(b)) + b


def fingerprint(*opcodes):
    # Schema v3, no named definitions; CRC-64-AVRO, SEM-10.
    return crc64(b'\x03\0\0\0\0' + bytes(opcodes))


def crc64(data):
    value = 0xc15d213aa4d7a795
    for byte in data:
        value ^= byte
        for _ in range(8):
            value = (value >> 1) ^ (0xc15d213aa4d7a795 if value & 1 else 0)
    return value


# The query result schema contains the unit value and one named table slot.
READ_RESULT_FP = crc64(
    blob(b'\x03\0\0\0\0\x00') + u32(1) + blob(b'data') + u32(0)
    + blob(b'\x04\0\0\0\0\x06') + blob(b'\x03\0\0\0\0\x06') + blob(b'\x03\0\0\0\0\x05')
)

# The args schema of stamps_q, List[store.ExportStamp], encoded by hand from the record's
# declaration in core/programs/store/store-export.hirsel and the value schema layout of
# std.codec (codec.md "Format"; codec.hirsel `define`, `record`, `field`): version 03, one
# definition (its path, 0 type arguments, opcode 0 record, the field count, then per field
# opcode 0, its name and its type), then the root List (14) of definition reference 19, 0.
U32, U64, BYTES = b'\x05', b'\x06', b'\x0e\x03'
GENERATION = b'\x10\x12' + u32(32) + b'\x03' * 32
EXPORT_STAMP = (('attempt', BYTES), ('store_hi', U64), ('store_lo', U64), ('opened', U64), ('branch', U32), ('head', U64),
                ('next_table', U32), ('activation', U64), ('binding', BYTES), ('generation', GENERATION), ('recipe', BYTES), ('terminal', U64), ('end', U64))
STAMPS_ARGS_FP = crc64(b'\x03' + u32(1) + blob(b'store.store.ExportStamp') + u32(0) + b'\x00' + u32(len(EXPORT_STAMP))
                       + b''.join(b'\x00' + blob(name.encode()) + t for name, t in EXPORT_STAMP) + b'\x0e\x13' + u32(0))
# Recovery tag 0 (Recovered) of Option[Recovery]: transact_recovered entries' Want choice.
RECOVERED = 0

# PROG-9 encodes the entire function signature, including the transaction's
# Caller parameter. RUNNER-SPEC rule 3 puts those identity bytes in the key.
ENTRIES = {
    'put': (b'\x03hirsel%2Eai%2Fwire@1/admission/put(mut store@1/store/Tx,hirsel%2Eai%2Fwire@1/admission/H,store@1/store/Caller,take u32)->core@1/core/Result[u64,u32]', fingerprint(5), fingerprint(17, 6, 5), RECOVERED),
    'large': (b'\x03hirsel%2Eai%2Fwire@1/admission/large(mut store@1/store/Tx,hirsel%2Eai%2Fwire@1/admission/H,store@1/store/Caller,take u32)->core@1/core/Result[core@1/core/List[u8],u32]', fingerprint(5), fingerprint(17, 14, 3, 5), RECOVERED),
    'big': (b'\x03hirsel%2Eai%2Fwire@1/admission/big(take u32)->core@1/core/Result[core@1/core/List[u8],core@1/core/Capacity]', fingerprint(5), fingerprint(14, 3), None),
    'read': (b'\x03hirsel%2Eai%2Fwire@1/admission/read(store@1/store/Tx,hirsel%2Eai%2Fwire@1/admission/H,take u32)->core@1/core/Result[runner@1/runner/Answer[()],core@1/core/Capacity]', fingerprint(5), READ_RESULT_FP, None),
    'stream_q': (b'\x03hirsel%2Eai%2Fwire@1/admission/stream_q(store@1/store/Tx,hirsel%2Eai%2Fwire@1/admission/H,take store@1/store/StreamId)->core@1/core/Result[runner@1/runner/Answer[()],core@1/core/Capacity]', 0x206fba08206543bf, READ_RESULT_FP, None),
    'stamps_q': (b'\x03hirsel%2Eai%2Fwire@1/admission/stamps_q(store@1/store/Tx,hirsel%2Eai%2Fwire@1/admission/H,store@1/store/Caller,take core@1/core/List[store@1/store/ExportStamp])->core@1/core/Result[runner@1/runner/Answer[()],core@1/core/Capacity]', STAMPS_ARGS_FP, READ_RESULT_FP, None),
    'gone': (b'retired', 0, 0, None),
    'unknown': (b'unknown', 0, 0, None),
}
CREDENTIAL = bytes(16)
# Store versions are derived, never copied from a run. Each law starts its own
# fixture process over a fresh memory Store. STORE-SPEC "Create the base": the
# genesis MANIFEST puts main at version 0. The fixture declares with Migrate, and
# `seal` in Migrate is "the one schema commit" at version + 1. The fixture's
# `store.admit` only reserves: "The reservation consumes no branch version"
# (STORE-SPEC S7). So every law begins at BASE.
BASE = 1
# Commits per call, RUNNER-SPEC §1.3: a recovered transact `Returned` is "effect
# and reply in one commit", and a `Failed` (byte exhaustion after entry, `Gone`) a
# "reply-only commit at p": one each. A `Refused` and a compute call record
# nothing. A V1 refusal carries the session's last sent version (0 before any
# batch); V3 answers (`Duplicate`, `RequestMismatch`, `HistoryUnavailable`) carry
# the publisher's base, here the newest commit.
COMMIT = 1
# A published Row.key is the data-tree key: the table id as u32 big-endian, then the key
# codec bytes (RUNNER-SPEC F10, L16). The fixture declares one table, "data", and the
# first id `next_table` issues is 1 (STORE-SPEC: "the first id issued is 1"). Its key
# codec is key_u64, big-endian so that bytes order as numbers.
DATA_TABLE = 1
data_key = lambda k: struct.pack('>IQ', DATA_TABLE, k)
TEST_BIRTH = time.time_ns() // 1000000
TRACE = []
# The compiler, runtime and linker for the hirsel call laws, set by main.
CLI = {}
PORT = 0


def want(name):
    identity, args_fp, result_fp, recovery = ENTRIES[name]
    choice = u32(0) if recovery is None else u32(1) + u32(recovery)
    return blob(identity) + u64(args_fp) + u64(result_fp) + choice


# The Runner's wire client asks for its whole call window in Hello: CALLS_MAX calls and the
# default 256 KiB frame less the Call header, with no queued head (wire_client.hirsel).
HELLO_DEMAND = u32(256) + u64(262144 - 12) + u32(0)


def hello(names=()):
    return u32(0) + u32(len(names)) + b''.join(map(want, names)) + HELLO_DEMAND + u32(0)


def stand_in_welcome(caller, now):
    """A Welcome granting four calls and 1 MiB, with no launch identity to check."""
    credit = u64(4) + u64(1048576) + u32(4) + u64(1048576)
    return (u32(4) + caller + u64(0) + credit + u32(1048576) + u64(1048576) + blob(b'') + blob(b'')
            + u64(0) + u64(now) + u64(5184000000) + bytes(20) + u32(1048576) + bytes(12))


def call(stream, p, slot=0, arg=b'', deadline=10000):
    """A Call frame with one complete StreamStart and no settled cursors."""
    item = u64(TEST_BIRTH) + u64(stream) + u64(p) + u32(slot) + u32(deadline) + blob(arg) + u32(0)
    return u32(1) + u32(1) + u32(0) + u32(len(arg)) + item + u32(0)


class Decode:
    def __init__(self, b):
        self.b, self.at = b, 0

    def word(self, n=4):
        assert self.at + n <= len(self.b)
        value = int.from_bytes(self.b[self.at:self.at+n], 'little')
        self.at += n
        return value

    def blob(self):
        n = self.word()
        assert self.at + n <= len(self.b)
        value = self.b[self.at:self.at+n]
        self.at += n
        return value

    def outcome(self):
        tag = self.word()
        if tag == 0:
            return ('returned', self.blob())
        if tag == 1:
            fault = self.word()
            if fault == 0:
                return ('raised', self.word())
            if fault == 1:
                return ('out_of_bytes', self.word(8), self.word(8))
            if fault == 2:
                return ('out_of_time', self.word(8))
            if fault == 4:
                return ('conflict', self.blob().decode())
            if fault == 5:
                return ('reply_max', self.word(8), self.word(8))
            assert fault == 3
            return ('gone',)
        if tag == 2:
            why = self.word()
            if why == 1:
                return ('refused', why, self.word(), self.word(8))
            if why == 4:
                return ('refused', why, self.word(8), self.word(8))
            return ('refused', why)
        assert tag in (3, 4)
        return ('abandoned' if tag == 3 else 'in_doubt',)

    def done(self):
        return ((self.word(8), self.word(8)), self.word(8), self.outcome())

    def read(self):
        tag = self.word()
        if tag in (6, 8):
            version = self.word(8)
            assert (self.word(), self.word(8)) == (0, 0)
        if tag == 4:
            # Caller, epoch, CallCredit, frame limit, budget, launch digest, target,
            # n_place, keyed time, retention, Store domain and queue limits.
            out = ('welcome', (self.word(1), self.blob()), self.word(8),
                   (self.word(8), self.word(8), self.word(), self.word(8)), self.word(), self.word(8),
                   self.blob(), self.blob(), self.word(8), self.word(8), self.word(8))
            self.word(20)
            self.word(16)
        elif tag == 5:
            entry = self.word()
            out = ('placed', entry) if entry == 2 else ('placed', entry, self.word())
            if entry == 1:
                out += (self.blob(),)
        elif tag == 6:
            groups = []
            for _ in range(self.word()):
                kind, sub = self.word(), self.word()
                assert kind in (0, 1)
                # A Complete carries its value. A Delta carries Option[value].
                value = self.blob() if kind == 0 or self.word() == 1 else None
                rows = []
                for _ in range(self.word()):
                    slot, key = self.word(2), self.blob()
                    present = self.word()
                    assert present in (0, 1)
                    rows.append((slot, key, self.blob() if present else None))
                if kind == 0:
                    groups.append(('complete', sub, value, rows))
                else:
                    events = [(self.word(), self.blob()) for _ in range(self.word())]
                    groups.append(('delta', sub, value, rows, events))
            done = [self.done() for _ in range(self.word())]
            out = ('batch', version, groups, done)
        elif tag == 7:
            out = ('ended', self.word(), self.outcome())
        elif tag == 13:
            out = ('credit', self.word(8), (self.word(8), self.word(8), self.word(), self.word(8)))
        else:
            assert tag == 8, tag
            out = ('reset', version, [self.done() for _ in range(self.word())])
        if tag in (6, 8):
            assert (self.word(), self.word()) == (0, 0), 'unexpected local or queued outcomes'
        if tag == 6 and (has_credit := self.word()):
            assert has_credit == 1 and self.word(28) >= 0, has_credit
        assert self.at == len(self.b), (out, self.at, len(self.b))
        return out


def receive(s):
    """The next frame other than a Credit, which only raises the session's call window."""
    while True:
        value = receive_any(s)
        if value[0] != 'credit':
            return value


def receive_any(s):
    op, data = read_frame(s)
    if op == 8:
        return ('close', int.from_bytes(data[:2], 'big'), data[2:])
    assert op == 2, op
    value = Decode(data).read()
    TRACE.append(value)
    if len(TRACE) > 8:
        TRACE.pop(0)
    return value


def upgraded(tail=b'', credential=CREDENTIAL):
    s = connect(PORT)
    s.sendall(upgrade_request(credential) + tail)
    response = head(s)
    assert response.startswith(b'HTTP/1.1 101 '), response
    return s


def welcomed(names=(), credential=CREDENTIAL, calls=True):
    # Call credit is bounded across a Caller's connections by its stream quota (RUNNER-SPEC
    # §3.1 bound 3), so a second session of a Caller that holds it may get none; a session
    # that only subscribes does not ask for it.
    s = upgraded(frame(2, hello(names)), credential)
    welcome = receive(s)
    assert welcome[:1] == ('welcome',) and welcome[5] == 1048576 and (welcome[3][0] >= 1 or not calls), welcome
    assert welcome[1][0] == 2 and len(welcome[1][1]) == 16
    for slot, name in enumerate(names):
        assert receive(s) == (('placed', 2) if name in ('gone', 'unknown') else ('placed', 0, slot))
    return s, credential


def done(s, expected, version):
    answer = receive(s)
    stream, p, outcome = expected
    assert answer == ('batch', version, [], [((TEST_BIRTH, stream), p, outcome)]), answer


def store_identity_placement():
    names = ('put', 'read', 'stream_q', 'stamps_q')
    with upgraded(frame(2, hello(names))) as s:
        assert receive(s)[:1] == ('welcome',)
        for slot, name in enumerate(names):
            placed = receive(s)
            assert placed == ('placed', 0, slot), (name, placed)


def hello_order():
    names = ('put', 'gone', 'big')
    # Call credit arrives in Welcome, so the Call follows it (RUNNER-SPEC §3.1, S_c ≤ G_c).
    with upgraded(frame(2, hello(names))) as s:
        assert receive(s)[:1] == ('welcome',)
        assert receive(s) == ('placed', 0, 0)
        assert receive(s) == ('placed', 2)
        assert receive(s) == ('placed', 0, 2)
        s.sendall(frame(2, call(0, 0, arg=u32(7))))
        done(s, (0, 0, ('returned', u32(0) + u64(BASE + COMMIT))), BASE + COMMIT)
    with upgraded(frame(2, call(0, 0))) as s:
        assert receive(s)[:2] == ('close', 1008)


def slot_out_of_range():
    s, _ = welcomed(('put', 'unknown'))
    with s:
        for slot in (2, 0xffffffff, 1):
            s.sendall(frame(2, call(0, 0, slot, u32(7))))
            done(s, (0, 0, ('refused', 0)), 0)
        s.sendall(frame(2, call(0, 0, 0, u32(7))))
        done(s, (0, 0, ('returned', u32(0) + u64(BASE + COMMIT))), BASE + COMMIT)


def gone_slot_v5():
    s, _ = welcomed(('gone',))
    with s:
        # Each fresh position commits Failed(Gone); its resend is a Duplicate.
        for p, version in ((0, BASE + COMMIT), (0, BASE + COMMIT), (1, BASE + 2 * COMMIT), (1, BASE + 2 * COMMIT)):
            s.sendall(frame(2, call(77, p)))
            done(s, (77, p, ('gone',)), version)


def second_hello_closes():
    s, _ = welcomed(('put',))
    with s:
        s.sendall(frame(2, hello(('big',))))
        assert receive(s)[:2] == ('close', 1008)


def held_request_mismatch():
    s, _ = welcomed(('put',))
    with s:
        s.sendall(frame(2, call(0, 0, arg=u32(7))) + frame(2, call(0, 0, arg=u32(8))))
        assert receive(s)[:2] == ('close', 1008), TRACE


def hello_deadline():
    with upgraded() as s:
        s.settimeout(12)
        assert receive(s)[:2] == ('close', 1008)
    s, _ = welcomed(())
    s.close()


# The Front's link to its Place, the Place's answers and the Front's inbox hold about 64 frames
# each, so a Front that waits on a full link while its Place waits on its full inbox stops for
# good after a few hundred closes. Queued instead, the closes of sockets that never said Hello
# get no answer to wake the Front, which must still ask for room. A fresh session is served.
def burst_close_serves_on():
    for opened in (lambda: welcomed((), calls=False)[0], upgraded):
        held = [opened() for _ in range(300)]
        for s in held:
            s.close()
        s, _ = welcomed(())
        s.close()


def resume_unknown():
    s, _ = welcomed(('read',))
    with s:
        for sub in (1, 2):
            s.sendall(frame(2, u32(2) + u32(sub) + u32(0) + blob(u32(0)) + u32(1) + blob(b'unknown') + u32(0) + u32(0)))
            assert receive(s) == ('reset', 0, [])
        s.sendall(frame(2, u32(2) + u32(3) + u32(0) + blob(u32(0)) + u32(0) + u32(0) + u32(0)))
        assert receive(s) == ('batch', BASE, [('complete', 3, b'', [])], [])


def request_mismatch_wire():
    s, _ = welcomed(('put', 'read'))
    with s:
        s.sendall(frame(2, call(0, 0, arg=u32(7))))
        done(s, (0, 0, ('returned', u32(0) + u64(BASE + COMMIT))), BASE + COMMIT)
        s.sendall(frame(2, call(0, 0, arg=u32(8))))
        done(s, (0, 0, ('refused', 6)), BASE + COMMIT)
        s.sendall(frame(2, u32(2) + u32(1) + u32(1) + blob(u32(0)) + u32(0) + u32(0) + u32(0)))
        answer = receive(s)
        assert answer == ('batch', BASE + COMMIT, [('complete', 1, b'', [(0, data_key(0), u32(7))])], []), answer


def resend_same_p():
    def snapshot():
        reader, _ = welcomed(('read',), calls=False)
        with reader:
            reader.sendall(frame(2, u32(2) + u32(1) + u32(0) + blob(u32(0)) + u32(0) + u32(0) + u32(0)))
            value = receive(reader)
            assert value[0] == 'batch' and [g[:2] for g in value[2]] == [('complete', 1)] and value[3] == [], value
            return value[1], [row[2] for row in value[2][0][3]]

    peer, principal = welcomed(('put',))
    request_bytes = frame(2, call(0, 0, arg=u32(7)))
    before = snapshot()
    assert before == (BASE, []), before
    with peer:
        peer.sendall(request_bytes[:-1])
        peer.shutdown(socket.SHUT_WR)
        # Reader stops without obtaining a complete application message.
        assert receive(peer)[:2] == ('close', 1001)
    assert snapshot() == before

    peer, _ = welcomed(('put',), principal)
    with peer:
        peer.sendall(request_bytes)
        assert peer.recv(1) == b'', 'the write cut did not occur before the outcome reached the client'
    committed = snapshot()
    assert committed == (BASE + COMMIT, [u32(7)]), (before, committed)

    peer, _ = welcomed(('put',), principal)
    with peer:
        peer.sendall(request_bytes)
        done(peer, (0, 0, ('returned', u32(0) + u64(committed[0]))), committed[0])
        peer.sendall(frame(2, call(0, 0, arg=u32(8))))
        done(peer, (0, 0, ('refused', 6)), committed[0])
    assert snapshot() == committed


def history_below_latest():
    s, _ = welcomed(('put',))
    with s:
        for p, version in ((0, BASE + COMMIT), (1, BASE + 2 * COMMIT)):
            s.sendall(frame(2, call(0, p, arg=u32(7))))
            done(s, (0, p, ('returned', u32(0) + u64(version))), version)
        s.sendall(frame(2, call(0, 0, arg=u32(9))))
        done(s, (0, 0, ('refused', 7)), BASE + 2 * COMMIT)


def reply_over_done_max():
    s, _ = welcomed(('large', 'big', 'read'))
    with s:
        s.sendall(frame(2, call(1, 0, 0, u32(8153))))
        done(s, (1, 0, ('reply_max', 8192, 8193)), BASE + COMMIT)
        # The compute reply records nothing and carries the session's last version.
        s.sendall(frame(2, call(2, 0, 1, u32(8157))))
        done(s, (2, 0, ('reply_max', 8192, 8193)), BASE + COMMIT)
        s.sendall(frame(2, u32(2) + u32(1) + u32(2) + blob(u32(0)) + u32(0) + u32(0) + u32(0)))
        assert receive(s) == ('batch', BASE + COMMIT, [('complete', 1, b'', [])], [])


def welcome_with_small_budget():
    with upgraded(frame(2, hello(('put',)))) as s:
        welcome = receive(s)
        caller = (2, hashlib.sha256(b'hirsel.example.credential.v1' + CREDENTIAL).digest()[:16])
        assert welcome[:2] == ('welcome', caller) and welcome[5] == 65536, welcome
        assert receive(s) == ('placed', 0, 0)
        ping = bytes(range(125))
        s.sendall(frame(9, ping))
        assert read_frame(s) == (10, ping)
        s.sendall(frame(8, b'\x03\xe8'))
        assert read_frame(s) == (8, b'\x03\xe8')


def welcome_samples_store_stream_time():
    with upgraded(frame(2, hello())) as s:
        welcome = receive(s)
        assert welcome[0] == 'welcome'
        keyed, retention = welcome[-2:]
        assert TEST_BIRTH <= keyed <= time.time_ns() // 1000000, welcome
        assert retention == 721000, welcome


def faulted_owner_releases_slot():
    """A step or user callback that fails closes only its session, 1011 (RUNNER-SPEC §3): a
    concurrent session keeps being served, and so is the next connect, by the same session
    task. Unsubscribe(1) fails the step, 3 the check; 4 and 5 fail ready and
    flush_subscriptions; 7 arms finish, which fails at the session's end."""
    def owner():
        s = connect(PORT)
        try:
            s.sendall(REQUEST)
            response = head(s)
            assert response.startswith(b'HTTP/1.1 101 '), response
        except BaseException:
            s.close()
            raise
        return s

    def served(s):
        s.sendall(frame(2, u32(3) + u32(2)))
        assert receive(s) == ('reset', 0, [])

    # (1, 1): a fault in the 2nd of 4 pipelined frames closes 1011; the 3rd and 4th never run.
    for fault, before in ((1, 0), (3, 0), (4, 0), (5, 0), (7, 0), (1, 1)):
        with owner() as faulted, owner() as other:
            served(other)
            reset = frame(2, u32(3) + u32(2))
            faulted.sendall(reset * before + frame(2, u32(3) + u32(fault)) + reset * 2 * before)
            if fault == 7:
                served(faulted)
                faulted.close()
            else:
                got = receive(faulted) if (got := receive(faulted)) == ('reset', 0, []) and before else got
                assert got[:2] == ('close', 1011), (fault, got)
            served(other)
        with owner() as s:
            served(s)


@contextmanager
def published_place():
    """Publish the fixture's actual SDK manifest and relay its wire connection."""
    import select

    described = subprocess.check_output([CLI['compiler'], 'sdk', 'json', CLI['server'],
                                         '--set', 'place.n_place=1048576'])
    # `sdk json` prints the v2 envelope; the published manifest is its result.
    manifest = json.dumps(json.loads(described)['result']).encode()
    retired = threading.Event()
    live = threading.Condition()
    live.count = 0

    class Ingress(socketserver.BaseRequestHandler):
        def handle(self):
            client = self.request
            client.settimeout(30)
            request = head(client)
            if request.startswith(b'GET /hirsel/manifest.json '):
                client.sendall(b'HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\n'
                               b'Content-Length: ' + str(len(manifest)).encode() + b'\r\n\r\n' + manifest)
                return
            assert request.startswith(b'GET /hirsel '), request
            with live:
                live.count += 1
            try:
                with socket.create_connection(('127.0.0.1', PORT), timeout=30) as place:
                    place.sendall(request)
                    while True:
                        for source in select.select([client, place], [], [], 30)[0]:
                            data = source.recv(65536)
                            if not data:
                                retired.set()
                                return
                            target = place if source is client else client
                            target.sendall(data)
            finally:
                with live:
                    live.count -= 1
                    live.notify_all()

    with socketserver.ThreadingTCPServer(('127.0.0.1', 0), Ingress) as ingress:
        task = threading.Thread(target=ingress.serve_forever)
        task.start()
        try:
            published_place.live = live
            yield f'ws://127.0.0.1:{ingress.server_address[1]}/hirsel', retired
        finally:
            ingress.shutdown()
            task.join()


def hirsel_call(url, *call, stream=None, credential=None, follow=False, published=False):
    command = [CLI['compiler'], 'call']
    if not published:
        # Describe the admission fixture at the same n_place it serves.
        command.extend([CLI['server'], '--set', 'place.n_place=1048576'])
    command.extend(['--url', url])
    if stream is not None:
        command.extend(['--stream', stream])
    env = None
    if credential is not None:
        command.extend(['--credential-env', 'WIRE_CALL_CREDENTIAL'])
        env = os.environ | {'WIRE_CALL_CREDENTIAL': credential_env(credential)}
    if follow:
        command.append('--follow')
    return subprocess.Popen(command + ['--', *call], stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            text=True, env=env)


# The admission fixture keys edit_own and own_row by the first eight bytes of
# SHA-256("hirsel.example.credential.v1" || credential).
OTHER_CREDENTIAL = bytes([1]) * 16
OWN_KEY = hashlib.sha256(b'hirsel.example.credential.v1' + CREDENTIAL).hexdigest()[:16]


def own_rows(value):
    return [{'slot': 'data', 'key': OWN_KEY, 'value': value}]


def cli_edit(credential, value):
    """Write the caller's own row with hirsel call; return the delivery version."""
    process = hirsel_call(f'ws://127.0.0.1:{PORT}/hirsel', 'admission/edit_own', '--arg', json.dumps(value),
                          credential=credential)
    try:
        out, err = process.communicate(timeout=30)
    finally:
        stop_process(process)
    assert process.returncode == 0, (out, err)
    fate = json.loads(out)
    version = fate['deliveryVersion']
    assert fate == {'tag': 'Returned', 'deliveryVersion': version,
                    'value': {'tag': 'Ok', 'value': None}}, fate
    return version


def cli_query_caller_cuts():
    # Oracle: each credential covers the one u64 key made from the first
    # eight bytes of SHA-256("hirsel.example.credential.v1" || credential).
    # Seed both callers, replace our row and delete it. The other row survives.
    import select

    other = OTHER_CREDENTIAL
    edit, rows = cli_edit, own_rows

    edit(other, {'tag': 'Some', 'value': 91})
    version = edit(CREDENTIAL, {'tag': 'Some', 'value': 17})
    with published_place() as (published_url, retired):
        once = hirsel_call(published_url, 'admission/own_row', credential=CREDENTIAL, published=True)
        try:
            out, err = once.communicate(timeout=30)
        finally:
            stop_process(once)
        assert once.returncode == 0, (out, err)
        image = json.loads(out)
        assert image == {'tag': 'Cut', 'version': version, 'complete': True, 'value': None,
                         'rows': rows({'tag': 'Some', 'value': 17})}, image
        assert retired.wait(8), 'one-shot query left its wire connection open'
        retired.clear()

        follow = hirsel_call(published_url, 'admission/own_row', credential=CREDENTIAL,
                             follow=True, published=True)
        try:
            def cut():
                assert select.select([follow.stdout], [], [], 30)[0], 'query did not print its Cut'
                line = follow.stdout.readline()
                assert line, follow.stderr.read()
                return json.loads(line)

            assert cut() == image
            update_version = edit(CREDENTIAL, {'tag': 'Some', 'value': 23})
            update = cut()
            assert update == {'tag': 'Cut', 'version': update_version, 'complete': False,
                              'rows': rows({'tag': 'Some', 'value': 23})}, update
            assert update_version > version
            delete_version = edit(CREDENTIAL, {'tag': 'None'})
            delete = cut()
            assert delete == {'tag': 'Cut', 'version': delete_version, 'complete': False,
                              'rows': rows({'tag': 'None'})}, delete
            assert delete_version > update_version
        finally:
            stop_process(follow)
        assert retired.wait(8), 'cancelled query left its wire connection open'


class Drive:
    """A hirsel mcp process spoken to over stdio, as an agent would."""

    def __init__(self, url, *allow, credential=CREDENTIAL):
        command = [CLI['compiler'], 'mcp', '--url', url, '--credential-env', 'WIRE_DRIVE_CREDENTIAL',
                   *(arg for entry in allow for arg in ('--allow', entry))]
        self.process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=subprocess.PIPE, bufsize=0,
                                        env=os.environ | {'WIRE_DRIVE_CREDENTIAL': credential_env(credential)})
        self.next_id, self.notices, self._buf = 0, [], bytearray()
        assert self.request('initialize', {'protocolVersion': '2025-06-18', 'capabilities': {},
                                           'clientInfo': {'name': 'wire', 'version': '1'}})['protocolVersion'] == '2025-06-18'
        self.send({'jsonrpc': '2.0', 'method': 'notifications/initialized'})

    def send(self, message):
        self.process.stdin.write((json.dumps(message) + '\n').encode())

    def line(self, timeout=30):
        import select
        while b'\n' not in self._buf:
            assert select.select([self.process.stdout], [], [], timeout)[0], 'hirsel mcp sent nothing'
            if not (chunk := os.read(self.process.stdout.fileno(), 65536)):
                break
            self._buf.extend(chunk)
        raw, sep, rest = self._buf.partition(b'\n')
        assert sep or raw, self.process.stderr.read().decode(errors='replace')
        self._buf = bytearray(rest)
        return json.loads(raw.decode())

    def start(self, method, params):
        self.next_id += 1
        self.send({'jsonrpc': '2.0', 'id': self.next_id, 'method': method, 'params': params})
        return self.next_id

    def answer(self, id):
        while True:
            message = self.line()
            if message.get('id') == id:
                return message
            assert 'id' not in message, message
            self.notices.append(message)

    def request(self, method, params):
        reply = self.answer(self.start(method, params))
        assert 'result' in reply, reply
        return reply['result']

    def notice(self):
        return self.notices.pop(0) if self.notices else self.line()

    def close(self):
        if self.process.poll() is None:
            self.process.stdin.close()
            assert self.process.wait(timeout=30) == 0, self.process.stderr.read().decode(errors='replace')


def cli_mcp_drive():
    # Oracle: own_row and edit_own cover only the Drive credential's key
    # (OWN_KEY). Another caller's row must never appear in a Drive read.
    # Drive exposes compute and query entries, and only allowlisted mutations.
    cli_edit(OTHER_CREDENTIAL, {'tag': 'Some', 'value': 91})
    with published_place() as (url, _):
        live = published_place.live
        drive = Drive(url, 'admission/edit_own')
        try:
            tools = {tool['name'] for tool in drive.request('tools/list', {})['tools']}
            assert {'admission.shape', 'admission.edit_own'} <= tools, tools
            assert not tools & {'admission.put', 'admission.large'}, tools
            resources = {r['uri'] for r in drive.request('resources/list', {})['resources']}
            assert 'hirsel://place/admission/own_row' in resources, resources
            denied = drive.answer(drive.start('tools/call', {'name': 'admission.put', 'arguments': {'arg': 7}}))
            assert denied['error']['message'] == 'unknown tool `admission.put`', denied
            invalid = drive.request('tools/call', {'name': 'admission.edit_own',
                                                   'arguments': {'arg': {'tag': 'Some', 'value': -1}}})
            assert invalid['isError'] and invalid['structuredContent']['tag'] == 'Invalid', invalid
            written = drive.request('tools/call', {'name': 'admission.edit_own',
                                                   'arguments': {'arg': {'tag': 'Some', 'value': 17}}})
            fate = written['structuredContent']
            version = fate['deliveryVersion']
            assert written['isError'] is False and fate == {
                'tag': 'Returned', 'deliveryVersion': version, 'value': {'tag': 'Ok', 'value': None}}, written
            uri = 'hirsel://place/admission/own_row'

            def image():
                contents = drive.request('resources/read', {'uri': uri})['contents']
                assert [c['uri'] for c in contents] == [uri], contents
                return json.loads(contents[0]['text'])

            assert image() == {'tag': 'Cut', 'version': version, 'complete': True, 'value': None,
                               'rows': own_rows({'tag': 'Some', 'value': 17})}
            assert drive.request('resources/subscribe', {'uri': uri}) == {}
            update = cli_edit(CREDENTIAL, {'tag': 'Some', 'value': 23})
            assert drive.notice() == {'jsonrpc': '2.0', 'method': 'notifications/resources/updated',
                                      'params': {'uri': uri}}
            assert image() == {'tag': 'Cut', 'version': update, 'complete': True, 'value': None,
                               'rows': own_rows({'tag': 'Some', 'value': 23})}
            # Unsubscribing ends the subscription's Place session without a spurious update notice.
            assert drive.request('resources/unsubscribe', {'uri': uri}) == {}
            with live:
                assert live.wait_for(lambda: live.count == 0, 8), 'unsubscribe left its session open'
            # Closing stdin ends a held subscription too.
            assert drive.request('resources/subscribe', {'uri': uri}) == {}
            assert not drive.notices, f'unexpected notice after unsubscribe: {drive.notices}'
            with live:
                assert live.wait_for(lambda: live.count == 1, 8), live.count
            drive.close()
            assert not (bytes(drive._buf) + drive.process.stdout.read()), 'unexpected stdout after close'
            with live:
                assert live.wait_for(lambda: live.count == 0, 8), 'closing Drive left a session open'
        finally:
            stop_process(drive.process)


def cli_mcp_lost_reply():
    # The first outcome-only Batch fails at the TCP writer before any byte
    # leaves, after the write is durable.
    # Drive reports LocallyUnknown with guidance and does not send again: the
    # row holds the value written once, at the next version after the empty Store.
    with published_place() as (url, _):
        drive = Drive(url, 'admission/edit_own')
        try:
            lost = drive.request('tools/call', {'name': 'admission.edit_own',
                                                'arguments': {'arg': {'tag': 'Some', 'value': 5}}})
            fate = lost['structuredContent']
            assert lost['isError'] is True and fate['tag'] == 'LocallyUnknown', lost
            assert 'deliveryVersion' not in fate and 'Read the Place' in fate['guidance'], fate
            contents = drive.request('resources/read', {'uri': 'hirsel://place/admission/own_row'})['contents']
            cut = json.loads(contents[0]['text'])
            assert cut['version'] == BASE + COMMIT, cut
            assert cut['rows'] == own_rows({'tag': 'Some', 'value': 5}), cut
            drive.close()
        finally:
            stop_process(drive.process)


def supplied_id_never_rotates():
    given = '0000019a6b2c3d4e0102030405060708'
    t, n = int(given[:16], 16), int(given[16:], 16)
    with socket.socket() as listener:
        listener.bind(('127.0.0.1', 0))
        listener.listen(1)
        listener.settimeout(10)
        url = f'ws://127.0.0.1:{listener.getsockname()[1]}/hirsel'
        process = hirsel_call(url, 'admission/shape', '--arg', '17', stream=given)
        try:
            with accept_from(listener, process.pid, descendants=True) as s:
                s.settimeout(10)
                s.sendall(upgrade_response(head(s)))
                op, payload = read_frame(s, masked=True)
                assert op == 2 and payload[:4] == u32(0)
                welcome = stand_in_welcome(bytes([2]) + blob(b'one-caller'), t + 6000000000)
                s.sendall(frame(2, welcome, masked=False) + frame(2, u32(5) + u32(0) + u32(0), masked=False))
                op, payload = read_frame(s, masked=True)
                assert op == 2 and payload[:8] == u32(1) + u32(1), payload
                assert payload[8:12] == u32(0), payload
                assert payload[16:44] == u64(t) + u64(n) + u64(0) + u32(0), payload
                done = u64(t) + u64(n) + u64(0) + u32(2) + u32(7)
                s.sendall(frame(2, u32(6) + u64(0) + u32(0) + u64(0) + u32(0) + u32(1) + done + u32(0) + u32(0) + u32(0), masked=False))
                assert read_frame(s, masked=True)[0] == 8
            out, err = process.communicate(timeout=10)
            assert process.returncode == 1 and json.loads(out) == {
                'tag': 'Refused', 'deliveryVersion': 0, 'value': {'tag': 'HistoryUnavailable'}}, (out, err)
        finally:
            if process.poll() is None:
                stop_process(process)


def cli_call_exact_value():
    # Bug: a result decoder that goes through f64, or loses a tag or option level.
    # Oracle by hand from admission.hirsel: shape(n) returns Shape(sum: Large(n,
    # Some(n + 2)), nested: Some(None), total: n + 2). For n = 2^53 + 1 an f64
    # decoder prints 9007199254740992 and 9007199254740996 instead.
    n = 2**53 + 1
    process = hirsel_call(f'ws://127.0.0.1:{PORT}/hirsel', 'admission/shape', '--arg', str(n))
    try:
        out, err = process.communicate(timeout=120)
    finally:
        stop_process(process)
    assert process.returncode == 0, err
    fate = json.loads(out)
    assert fate == {'tag': 'Returned', 'deliveryVersion': fate['deliveryVersion'], 'value': {
        'sum': {'tag': 'Large', 'values': [n, {'tag': 'Some', 'value': n + 2}]},
        'nested': {'tag': 'Some', 'value': {'tag': 'None'}}, 'total': n + 2}}, out


def cli_call_fingerprint_mismatch():
    # Bug: hirsel call sending its Call after the server declined the entry. The
    # runner answers Placed(Gone) to a want whose identity and fingerprints it does
    # not serve (slot_out_of_range's 'unknown'); this loopback stand-in answers
    # exactly that to the CLI's Hello and records every frame the CLI sends after.
    with socket.socket() as listener:
        listener.bind(('127.0.0.1', 0))
        listener.listen(1)
        listener.settimeout(120)
        process = hirsel_call(f'ws://127.0.0.1:{listener.getsockname()[1]}/hirsel', 'admission/shape', '--arg', '1')
        try:
            s = accept_from(listener, process.pid, descendants=True)
            with s:
                s.settimeout(30)
                s.sendall(upgrade_response(head(s)))
                op, hello_bytes = read_frame(s, masked=True)
                # Hello with exactly one want.
                assert op == 2 and Decode(hello_bytes).word() == 0, hello_bytes
                assert hello_bytes[4:8] == u32(1), hello_bytes
                welcome = stand_in_welcome(bytes([1]) + blob(bytes(16)), TEST_BIRTH)
                s.sendall(frame(2, welcome, masked=False) + frame(2, u32(5) + u32(2), masked=False))
                after = []
                while not after or after[-1][0] != 8:
                    try:
                        after.append(read_frame(s, masked=True))
                    except AssertionError:
                        break
            out, err = process.communicate(timeout=60)
        finally:
            if process.poll() is None:
                stop_process(process)
    assert process.returncode == 2 and 'Placed Gone; the call was not sent' in err, (process.returncode, err)
    assert all(op != 2 for op, _ in after), after


def cli_dry_run_conflict():
    dry_run_conflict(CLI)


def cli_dev_restores_subscription():
    root = Path(__file__).resolve().parents[2]
    with TemporaryDirectory(prefix='hirsel-dev-law-') as tmp:
        work = Path(tmp)
        server = work / 'board'
        server.mkdir()
        (server / 'hirsel.hcfg').write_text(
            '''pkg_v1.Package(
    name: "local/board",
    version: "1.0.0",
    min_hirsel: "0.6.0",
    charge: ChargeV1,
    sources: [("main.hirsel", "main"), ("ingress_fixture.hirsel", "ingress_fixture")],
    dependencies: [
        ("std", Toolchain(package: "std", major: 1, authority: [])),
        ("store", Toolchain(package: "store", major: 1, authority: [])),
        ("runner", Toolchain(package: "runner", major: 1, authority: [])),
    ],
    program: Some(Program(exports: Some([("replay", Export(role: Replay, function: "replay"))]))),
)
''')
        source = server / 'main.hirsel'
        shutil.copyfile(root / 'core/programs/wire/dev.hirsel', source)
        shutil.copyfile(root / 'core/programs/runner/fixtures/ingress.hirsel', server / 'ingress_fixture.hirsel')
        command = [CLI['compiler'], 'dev', str(server), '--backend', 'cranelift',
                   '--set', 'place.n_place=1048576']
        if host := os.environ.get('HIRSEL_PLACE_TEST_HOST'):
            command.extend(['--platform-host', str(Path(host).resolve() / 'platform_main')])
        dev = subprocess.Popen(command, cwd=work, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        try:
            for line in dev.stdout:
                print(line, end='', flush=True)
                if line.startswith(('hirsel dev: build failed:', 'hirsel dev: start failed:')):
                    raise AssertionError(line.strip())
                if line.startswith('hirsel dev listen service=public address='):
                    port = int(line.split()[4].rsplit(':', 1)[1])
                    break
            else:
                raise AssertionError(f'dev exited before listening: {dev.poll()}')
            with connect(port) as client:
                client.settimeout(180)
                wants = (
                    blob(b'\x03local%2Fboard@1/main/current(store@1/store/Tx,(),take())->core@1/core/Result[runner@1/runner/Answer[u64],core@1/core/Capacity]')
                    + u64(fingerprint(0)) + u64(crc64(blob(b'\x03\0\0\0\0\x06') + u32(0))) + u32(0)
                )
                hello_frame = u32(0) + u32(1) + wants + HELLO_DEMAND + u32(0)
                client.sendall(upgrade_request(CREDENTIAL) + frame(2, hello_frame))
                response = head(client)
                assert response.startswith(b'HTTP/1.1 101 '), response
                welcome = receive(client)
                assert welcome[0] == 'welcome', welcome
                placed = receive(client)
                assert placed == ('placed', 0, 0), placed
                client.sendall(frame(2, u32(2) + u32(7) + u32(0) + blob(b'') + u32(0) + u32(0) + u32(0)))
                before = receive(client)
                assert before[0] == 'batch' and before[2:] == ([('complete', 7, u64(41), [])], []), before
                # A changed Hello Want closes the session with 1012. Edit only the query body.
                source.write_text(source.read_text().replace('41u64', '42u64'))
                after = receive(client)
                assert after[0] == 'batch' and after[2:] == ([('complete', 7, u64(42), [])], []), after
                assert after[1] > before[1], (before, after)
        finally:
            stop_process(dev)
            print(dev.stdout.read(), end='')


CASES = {f.__name__: f for f in (store_identity_placement, hello_order, slot_out_of_range, gone_slot_v5, second_hello_closes,
         request_mismatch_wire, resend_same_p, held_request_mismatch, hello_deadline, resume_unknown,
         history_below_latest, reply_over_done_max, faulted_owner_releases_slot, welcome_with_small_budget, welcome_samples_store_stream_time,
         burst_close_serves_on,          cli_call_exact_value, cli_call_fingerprint_mismatch, supplied_id_never_rotates, cli_query_caller_cuts,
         cli_mcp_drive, cli_mcp_lost_reply)}
STANDALONE_CASES = {f.__name__: f for f in (cli_dry_run_conflict, cli_dev_restores_subscription,
                                           supplied_id_never_rotates)}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--server', type=Path)
    p.add_argument('--case', action='append', choices=CASES | STANDALONE_CASES)
    p.add_argument('--report', type=Path)
    p.add_argument('--compiler', type=Path, help='hirsel, for the hirsel call laws')
    p.add_argument('--runtime', type=Path)
    p.add_argument('--cc', type=Path)
    args = p.parse_args()
    CLI.update({k: str(v.resolve()) for k, v in (('compiler', args.compiler), ('runtime', args.runtime), ('cc', args.cc), ('server', args.server)) if v})
    rows = []
    selected = args.case or CASES
    for name in selected:
        if standalone := STANDALONE_CASES.get(name):
            standalone()
            rows.append({'law': name, 'passed': True})
            print(f'{name}: PASS', flush=True)
            continue
        if args.server is None:
            p.error('--server is required for the admission cases')
        fault = 'outcome' if name in ('resend_same_p', 'cli_mcp_lost_reply') else None
        global PORT
        process, PORT = start_listening(args.server, name, str(TEST_BIRTH), fault=fault)
        try:
            wait_ready(process, PORT)
            TRACE.clear()
            CASES[name]()
            if name == 'welcome_with_small_budget':
                stop_process(process)
                refused, _ = start_listening(args.server, 'wire_control_budget_too_small')
                try:
                    assert refused.wait(timeout=8) == 0, 'mandatory control budget was not refused at serve'
                finally:
                    stop_process(refused)
            if fault:
                stop_process(process, grace=30)
            rows.append({'law': name, 'passed': True})
            print(f'{name}: PASS', flush=True)
        except Exception as error:
            rows.append({'law': name, 'passed': False, 'error': str(error)})
            print(f'{name}: FAIL {error}; received {repr(TRACE)[-3000:]}', flush=True)
            traceback.print_exc()
        finally:
            # A server that stopped reading ignores SIGTERM too; its law has already failed.
            stop_process(process, grace=30)
            stderr = process.stderr.read().decode(errors='replace')
            if stderr:
                print(stderr[-3000:], flush=True)
    if args.report:
        args.report.write_text(json.dumps(rows, indent=2) + '\n')
    return int(any(not row['passed'] for row in rows))


if __name__ == '__main__':
    raise SystemExit(main())
