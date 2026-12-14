#!/usr/bin/env python3
"""Generate the Runner wire byte oracle from frame widths."""
import argparse
import json
from pathlib import Path
from struct import pack
import subprocess


ROOT = Path(__file__).resolve().parents[2]
RUNNER = ROOT / 'core/programs/runner'
N = 0x01020304
V = 0x0102030405060708
OTHER = 0x1112131415161718
NONCE = 0x2122232425262728
POSITION = 0x3132333435363738
VERSION = 0x6162636465666768
NOW = 0x0000019A6B2C3D4E
RETENTION = 5_184_000_000
HN = '0x01020304u32'
HV = '0x0102030405060708u64'
HS = f'store.StreamId(t: {HV}, n: 0x{NONCE:016x}u64)'
HR = f'runner.Room(requested: {HV}, available: 0x1112131415161718u64)'
HD = f'runner.Done(stream: {HS}, p: {HV}, outcome: Returned(b("0000000001")))'
STORE = pack('<QQ', V, OTHER)
BRANCH = 7
DOMAIN = STORE + pack('<I', BRANCH)
APPLIED = DOMAIN + pack('<Q', NONCE)
HSTORE = f'store.StoreId(hi: {HV}, lo: 0x{OTHER:016x}u64)'
HPOSITION = f'store.Position(store: {HSTORE}, branch: {BRANCH}u32, version: 0x{NONCE:016x}u64)'
AGE = 0x4142434445464748


def u32(n):
    return pack('<I', n)


def blob(data):
    return u32(len(data)) + data


def seq(items):
    return u32(len(items)) + b''.join(items)


def optional(data):
    return u32(0) if data is None else u32(1) + data


def row(slot, key, value):
    option = u32(0) if value is None else u32(1) + blob(value)
    return pack('<H', slot) + blob(key) + option


def board_row(chunk):
    key = pack('>II', N, chunk)
    pixels = bytes(range(64)) if chunk != 1953 else bytes(range(8)) + bytes(56)
    return row(0, key, blob(pixels))


def complete(sub, value, rows, covers=()):
    return u32(0) + u32(sub) + blob(value) + seq(rows) + seq(covers)


def delta(sub, value, rows, events, covers=()):
    changed = optional(None if value is None else blob(value))
    events = seq([u32(order) + blob(payload) for order, payload in events])
    return u32(1) + u32(sub) + changed + seq(rows) + events + seq(covers)


def slot_cover(slot, spans=None, tail=None):
    if spans is None:
        return pack('<HI', slot, 0)
    bound = lambda key: optional(None if key is None else blob(key))
    covered = seq([bound(lo) + bound(hi) for lo, hi in spans]) + optional(None if tail is None else pack('<Q', tail))
    return pack('<HI', slot, 1) + covered


def batch(groups, outcomes, version=V, local=(), ordered=(), credit=None, round=None):
    return (pack('<IQIQ', 6, version, 1, AGE) + seq(groups) + seq(outcomes) + seq(local) + seq(ordered) + optional(credit)
            + optional(round))


def advance(handle, terminal):
    return pack('<Q', handle) + optional(None if terminal is None else pack('<Q', terminal))


def vectors():
    cases = []

    def add(name, type_name, value, payload, derivation, wire=False):
        vector = dict(name=name, type=type_name, value=value, hex=payload.hex(), derivation=derivation)
        if wire:
            count = len(payload)
            vector['wire_bytes'] = count + (2 if count <= 125 else 4 if count <= 65535 else 10)
        cases.append(vector)

    def frame(name, value, payload, derivation, wire=False):
        add(name, 'Frame', value, payload, derivation, wire)

    identity = bytes.fromhex('aabb')
    want = blob(identity) + pack('<QQII', V, OTHER, 1, 0)
    want_expr = f'runner.Want(identity: b("aabb"), args_fp: {HV}, result_fp: 0x1112131415161718u64, recovery: Some(Recovered))'
    add('want', 'Want', want_expr, want, 'identity blob, two u64 fingerprints and the recovery option')
    empty = 'runner.WindowWant(calls: 0u32, byte_count: 0u64, head_bytes: 0u32)'
    demand = 'runner.WindowWant(calls: 2u32, byte_count: 90u64, head_bytes: 38u32)'
    demand_bytes = pack('<IQI', 2, 90, 38)
    entries = [('ready', f'Ready({HN})', pack('<II', 0, N)),
               ('resolve', 'Resolve(7u32, b("cafe"))', pack('<II', 1, 7) + blob(bytes.fromhex('cafe'))),
               ('gone', 'Gone', u32(2))]
    for name, value, payload in entries:
        add('entry_' + name, 'Entry', value, payload, 'Entry tag u32, then declared payload')
    frame('hello_empty', f'Hello(list.new(), {empty}, None)', bytes(28),
          'Hello with empty entries, demand and bookmark')
    frame('hello_entry', f'Hello(one({want_expr}), {demand}, Some({HPOSITION}))',
          u32(0) + seq([want]) + demand_bytes + optional(APPLIED),
          'Hello with entry key, demand and bookmark')
    stream = pack('<QQ', V, NONCE)
    frame('call_streamid', f'runner.single_call({HS}, 0x{POSITION:016x}u64, 0x11121314u32, 0x21222324u32, b("aabb"))',
          u32(1) + seq([pack('<II', 0, len(identity)) + stream + pack('<QII', POSITION, 0x11121314, 0x21222324) + blob(identity) + optional(None)]) + seq([]),
          'Call tag, one tagged recovered item and no cursors')
    local = 'runner.LocalItem(id: 7u64, slot: 3u32, deadline_ms: 10u32, arg: b("aabb"), trace: None)'
    frame('call_local', f'Call(one(LocalStart(2u32, {local})), list.new())',
          u32(1) + seq([pack('<IIQII', 1, 2, 7, 3, 10) + blob(identity) + optional(None)]) + seq([]),
          'Call tag, one tagged local item and no cursors')
    subscribe = pack('<III', 2, N, 7) + blob(identity)
    frame('subscribe_none', f'Subscribe({HN}, 7u32, b("aabb"), None, None, None)',
          subscribe + u32(0) * 3, 'Subscribe tag, sub, slot, argument blob and three None tags')
    frame('subscribe_some', f'Subscribe({HN}, 7u32, b("aabb"), Some(b("cafe")), Some(AtLeast({HPOSITION})), None)',
          subscribe + optional(blob(bytes.fromhex('cafe'))) + optional(u32(1) + APPLIED) + optional(None),
          'Subscribe fields with a resume blob and an AtLeast position')
    for name, value, payload in [('primary', 'Primary', u32(0)),
                                 ('stale', f'BoundedStale({HV})', pack('<IQ', 2, V))]:
        frame('subscribe_' + name, f'Subscribe({HN}, 7u32, b("aabb"), None, Some({value}), None)',
              subscribe + optional(None) + optional(payload) + optional(None), 'Subscribe with a freshness bound')
    parent = bytes.fromhex('4bf92f3577b34da6a3ce929d0e0e473600f067aa0ba902b701')
    ctx = 'Some(result.unwrap(std.telemetry.context(0x4bf92f3577b34da6u64, 0xa3ce929d0e0e4736u64, 0x00f067aa0ba902b7u64, 1u8)))'
    traced = f'runner.CallItem(stream: {HS}, p: {HV}, slot: 2u32, deadline_ms: 10u32, arg: b("cafe"), trace: {ctx})'
    traced_local = local.replace('trace: None', 'trace: ' + ctx)
    frame('call_trace', f'Call([StreamStart(2u32, {traced}), LocalStart(2u32, {traced_local})], list.new())',
          u32(1) + seq([pack('<II', 0, 2) + stream + pack('<QII', V, 2, 10) + blob(bytes.fromhex('cafe')) + optional(parent),
                        pack('<IIQII', 1, 2, 7, 3, 10) + blob(identity) + optional(parent)]) + seq([]),
          'Recovered and local calls with a W3C context per item')
    frame('subscribe_trace', f'Subscribe({HN}, 7u32, b("aabb"), None, None, {ctx})',
          subscribe + optional(None) * 2 + optional(parent), 'W3C trace id, parent id and sampled flag')
    frame('unsubscribe', f'Unsubscribe({HN})', pack('<II', 3, N), 'Unsubscribe tag and sub u32')
    subject = bytes(range(16))
    digest = bytes(range(32))
    target = 'x86_64-unknown-linux-gnu'
    caller = f'store.Caller(issuer: 2u8, subject: b("{subject.hex()}"))'
    grant = 'runner.CallCredit(calls: 4u64, byte_count: 512u64, share_calls: 3u32, share_bytes: 384u64)'
    grant_bytes = pack('<QQIQ', 4, 512, 3, 384)
    welcome = f'Welcome({caller}, 9u64, {grant}, 1048576u32, 1048576u64, b("{digest.hex()}"), "{target}", 16777216u64, 0x{NOW:016x}u64, {RETENTION}u64, {HSTORE}, {BRANCH}u32, runner.QueueLimits(item_bytes: 4194304u32, positions: 64u32, retained_bytes: 16777216u64))'
    frame('welcome_times', welcome, pack('<IB', 4, 2) + blob(subject) + pack('<Q', 9) + grant_bytes + pack('<IQ', 1048576, 1048576)
          + blob(digest) + blob(target.encode()) + pack('<QQQ', 16777216, NOW, RETENTION) + DOMAIN + pack('<IIQ', 4194304, 64, 16777216),
          'Welcome tag, Caller, epoch, grant, frame limit, budget, identity, clock and position domain', True)
    frame('open_behind', f'RefusedOpen(Behind({HPOSITION}))', pack('<II', 21, 9) + APPLIED,
          'Terminal open refusal tag and Behind with its applied position', True)
    frame('window', f'Window(9u64, {demand}, 3u64, 66u64, list.new())',
          pack('<IQ', 12, 9) + demand_bytes + pack('<QQ', 3, 66) + seq([]),
          'Window tag, epoch, demand and cumulative spend')
    cursor = 'runner.SettledCursor(handle: 7u64, epoch: 5u64, through: 11u64)'
    frame('window_cursor', f'Window(9u64, {empty}, 0u64, 0u64, one({cursor}))',
          pack('<IQ', 12, 9) + bytes(32) + seq([pack('<QQQ', 7, 5, 11)]),
          'An idle cumulative cursor independent of call credit', True)
    binding = 'store.queue_binding([1u8; 16], [2u8; 16])'
    claim = f'runner.ResumeQueue(history: {HSTORE}, branch: 7u32, stream: {HS}, binding: {binding}, epoch: 5u64, settled: None, allocated: Some(0u64), genesis: false, pending: one(runner.QueuePendingSize(slot: 7u32, argument_bytes: 4000u32, request_bytes: 4096u64)))'
    for name, tag, arm in (('numbered_start', 2, 'NumberedStart'), ('once_start', 3, 'OnceStart')):
        item = 'runner.QueueCallItem(handle: 7u64, epoch: 5u64, key: b("cafe"), position: 11u64, slot: 2u32, deadline_ms: 10u32, arg: b("aa"), trace: None)'
        body = pack('<IIQQ', tag, 257, 7, 5) + blob(bytes.fromhex('cafe')) + pack('<QII', 11, 2, 10) + blob(bytes.fromhex('aa')) + optional(None)
        frame(name, f'Call(one({arm}(257u32, {item})), one({cursor}))',
              u32(1) + seq([body]) + seq([pack('<QQQ', 7, 5, 11)]),
              'A declared argument with one initial byte and an independent settled cursor', True)
    frame('call_piece', 'CallPiece(7u64, 1u32, b("bbcc"))',
          pack('<IQI', 24, 7, 1) + blob(bytes.fromhex('bbcc')),
          'Continuation send ID, exact next offset and bytes', True)
    frame('queue_resume', f'QueueResume({claim})',
          u32(22) + DOMAIN + stream + bytes([1])*16 + bytes([2])*16 + pack('<Q', 5)
          + optional(None) + optional(bytes(8)) + bytes(1) + seq([pack('<IIQ', 7, 4000, 4096)]),
          'An existing binding declares its pending prefix', True)
    frame('queue_ready', f'QueueReady({HS}, 5u64, Owned(7u64, None, Some(0u64)))',
          u32(23) + stream + pack('<QIQ', 5, 0, 7) + optional(None) + optional(bytes(8)),
          'An owned handle with one durable position', True)
    frame('queue_capacity', f'QueueReady({HS}, 5u64, QueueCapacity(0u64, 4096u64, 1024u64))',
          u32(23) + stream + pack('<QIQQQ', 5, 6, 0, 4096, 1024),
          'Control reports the request and retained reply backing', True)
    frame('credit', f'Credit(9u64, {grant})', pack('<IQ', 13, 9) + grant_bytes,
          'Credit tag, epoch and cumulative grant')
    frame('window_refused', 'WindowRefused(9u64, 513u32, 512u32)', pack('<IQII', 14, 9, 513, 512),
          'WindowRefused tag, epoch, head bytes and maximum bytes')
    frame('subject_too_long', 'SubjectTooLong(64u64, 71u64)', pack('<IQQ', 15, 64, 71),
          'SubjectTooLong tag, limit and actual byte count', True)
    frame('ping', f'Ping({HV})', pack('<IQ', 17, V), 'Ping tag and nonce', True)
    frame('pong', f'Pong({HV})', pack('<IQ', 18, V), 'Pong tag and nonce', True)
    frame('latest', f'Latest({HS})', u32(19) + stream, 'Latest tag and StreamId')
    frame('latest_position_none', f'LatestPosition({HS}, None)', u32(20) + stream + u32(0),
          'LatestPosition tag, StreamId and None')
    frame('latest_position_some', f'LatestPosition({HS}, Some((0x{POSITION:016x}u64, b("{digest.hex()}"))))',
          u32(20) + stream + u32(1) + pack('<Q', POSITION) + blob(digest),
          'LatestPosition tag, StreamId, Some, position u64 and digest blob', True)
    for name, value, payload in entries:
        frame('placed_' + name, f'Placed({value})', u32(5) + payload, 'Placed tag and Entry bytes')

    returned = u32(0) + blob(bytes.fromhex('0000000001'))
    done = stream + pack('<Q', V) + returned
    room = pack('<QQ', V, OTHER)
    outcomes = [('returned', 'Returned(b("0000000001"))', returned)]
    faults = [('raised', 'Raised(9u32)', u32(9)), ('out_of_bytes', f'OutOfBytes({HR})', room),
              ('out_of_time', f'OutOfTime({HV})', pack('<Q', V)), ('gone', 'Gone', b''),
              ('conflict', 'Conflict("unique_value")', blob(b'unique_value')),
              ('reply_max', f'ReplyMax(runner.ReplyOver(reply_max: {HV}, size: 0x{OTHER:016x}u64))', room)]
    for tag, (name, value, payload) in enumerate(faults):
        outcomes.append(('failed_' + name, f'Failed({value})', pack('<II', 1, tag) + payload))
    refusals = [('no_entry', 'NoEntry', b''), ('malformed', f'Malformed(runner.Bad(kind: 6u32, at: {HV}))', pack('<IQ', 6, V)),
                ('overloaded', 'Overloaded', b''), ('deadline', 'Deadline', b''), ('budget', f'Budget({HR})', room),
                ('not_allowed', 'NotAllowed', b''), ('request_mismatch', 'RequestMismatch', b''),
                ('history_unavailable', 'HistoryUnavailable', b''),
                ('stream_future', f'StreamFuture(0x{NOW:016x}u64)', pack('<Q', NOW)),
                ('behind', f'Behind({HPOSITION})', APPLIED),
                ('room_membership_quota', 'RoomMembershipQuota(limit: 8u32)', u32(8))]
    for tag, (name, value, payload) in enumerate(refusals):
        outcomes.append(('refused_' + name, f'Refused({value})', pack('<II', 2, tag) + payload))
    outcomes.extend([('abandoned', 'Abandoned', u32(3)), ('in_doubt', 'InDoubt', u32(4))])
    for name, value, payload in outcomes:
        frame('ended_' + name, f'Ended({HN}, {value})', pack('<II', 7, N) + payload, 'Ended tag, sub and Outcome')

    add('done', 'Done', HD, done, 'stream timestamp and nonce, position and Outcome')
    key = pack('>II', N, 0x05060708)
    add('row_removed', 'Row', f'runner.Row(slot: 3u16, key: b("{key.hex()}"), value: None)',
        row(3, key, None), 'slot u16, key blob and None tag')
    sample = board_row(0x05060708)
    add('row', 'Row', 'row(0x05060708u32)', sample, 'slot u16, key blob, Some tag and value blob')
    frame('batch_empty', 'batch_empty()', batch([], []), 'Batch tag, version, reader, age, four empty lists, None credit and None round')
    frame('batch_round', 'batch_round()',
          batch([], [], round=seq([advance(0x1112131415161718, 0x2122232425262728), advance(0x3132333435363738, None)]) + seq([u32(0x51525354)])),
          'Round with an advance to a terminal position, an advance with no terminal and one due subscription', True)
    frame('empty_initial', 'batch_initial()', batch([complete(7, b'', [])], []),
          'one Complete group with an empty value and no rows', True)
    update = delta(7, None, [sample], [])
    frame('viewer_update', 'batch_viewer()', batch([update], []), 'one Delta group with one row and no outcomes', True)
    frame('caller_update', 'batch_caller()', batch([update], [done]), 'one Delta group with one row and one Done', True)
    local_done = u32(0) + blob(bytes.fromhex('aabb'))
    frame('local_update', f'Batch({HV}, Reader, 0x{AGE:016x}u64, list.new(), list.new(), one(runner.LocalDone(id: 7u64, outcome: Returned(b("aabb")))), list.new(), None, None)',
          batch([], [], local=[pack('<Q', 7) + local_done]), 'one local outcome with no subscription or stream outcomes')
    board = complete(7, b'', [board_row(chunk) for chunk in range(1954)])
    frame('full_board', 'batch_board()', batch([board], []), 'one Complete group with 1954 rows', True)
    moved = delta(7, pack('<I', 19), [row(0, key, None), row(2, key, b'\x07')], [])
    frame('slot_move', 'batch_move()', batch([moved], []), 'one Delta group holding the new value and both slot changes', True)
    occurred = delta(7, None, [], [(0, identity), (2, bytes.fromhex('cafe'))])
    frame('event_delta', 'batch_events()', batch([occurred], []),
          'one Delta group with an unchanged value, no rows and two ordered occurrences', True)
    replaced = [delta(7, None, [sample], []), complete(7, pack('<I', 19), [])]
    frame('delta_then_complete', 'batch_replaced()', batch(replaced, []),
          'a Delta then a Complete for the same sub, in wire order', True)
    covers = [slot_cover(0, [(bytes.fromhex('0000000a'), bytes.fromhex('00000014')), (bytes.fromhex('0000001e'), None)], 10),
              slot_cover(2)]
    frame('complete_covered', 'batch_covered()', batch([complete(7, b'', [sample], covers)], []),
          'one Complete whose slot 0 is Covered by two spans and a tail of 10, and whose slot 2 is Opaque', True)
    frame('delta_cover_only', 'batch_cover_only()', batch([delta(7, None, [], [], [slot_cover(0, [])])], []),
          'one Delta that changes no value, row or event and replaces slot 0 with Covered by no span and no tail', True)
    reset = pack('<IQIQ', 8, V, 0, 0)
    frame('revoked_send', 'Revoked(7u64)', pack('<IQ', 25, 7), 'A send retirement without an outcome')
    ordered = 'runner.QueueReply(send_id: 7u64, handle: 8u64, epoch: 9u64, position: 2u64, result: Decided(Returned(b("aabb"))))'
    frame('ordered_decision', f'Batch({HV}, Reader, 0x{AGE:016x}u64, list.new(), list.new(), list.new(), one({ordered}), None, None)',
          batch([], [], ordered=[pack('<QQQQII', 7, 8, 9, 2, 0, 0) + blob(identity)]),
          'A terminal decision names its transport send, handle, epoch and position')
    frame('ordered_decision_credit', f'Batch({HV}, Reader, 0x{AGE:016x}u64, list.new(), list.new(), list.new(), one({ordered}), Some({grant}), None)',
          batch([], [], ordered=[pack('<QQQQII', 7, 8, 9, 2, 0, 0) + blob(identity)], credit=grant_bytes),
          'A terminal decision piggybacking a cumulative CallCredit grant', True)
    frame('reset_empty', f'Reset({HV}, Holder, 0u64, list.new(), list.new(), list.new())',
          reset + seq([]) + seq([])+ seq([]), 'Pre-Welcome Reset from the holder with no outcomes')
    frame('reset_outcome', f'Reset({HV}, Reader, 0x{AGE:016x}u64, one({HD}), list.new(), list.new())',
          pack('<IQIQ', 8, V, 1, AGE) + seq([done]) + seq([])+ seq([]), 'Reader Reset with version, age and one Done')
    for tag, (name, value, _) in enumerate(refusals[6:8], 6):
        add('done_refused_' + name, 'Done', f'runner.Done(stream: {HS}, p: {HV}, outcome: Refused({value}))',
            stream + pack('<QII', V, 2, tag), 'stream timestamp and nonce, position and precise refusal')

    budget = 'Refused(Budget(runner.Room(requested: 0x4142434445464748u64, available: 0x5152535455565758u64)))'
    budget_expr = f'runner.Done(stream: {HS}, p: 0x{POSITION:016x}u64, outcome: {budget})'
    budget_done = stream + pack('<QIIQQ', POSITION, 2, 4, 0x4142434445464748, 0x5152535455565758)
    add('done_refused_budget', 'Done', budget_expr, budget_done, '48 bytes: stream, position, two tags and Room')
    frame('batch_one_refusal', f'Batch(0x{VERSION:016x}u64, Reader, 0x{AGE:016x}u64, list.new(), one({budget_expr}), list.new(), list.new(), None, None)',
          batch([], [budget_done], VERSION), '48-byte Batch envelope and one 48-byte Done', True)
    frame('reset_one_refusal', f'Reset(0x{VERSION:016x}u64, Holder, 0u64, one({budget_expr}), list.new(), list.new())',
          pack('<IQIQ', 8, VERSION, 0, 0) + seq([budget_done]) + seq([])+ seq([]), '36-byte Reset envelope and one 48-byte Done', True)
    future = f'Refused(StreamFuture(0x{NOW:016x}u64))'
    add('done_stream_future', 'Done', f'runner.Done(stream: {HS}, p: 0u64, outcome: {future})',
        stream + pack('<QIIQ', 0, 2, 8, NOW), 'stream, position, Outcome tag 2, Refusal tag 8, keyed time')

    frame('set_state', 'Set(7u32, Some(b("aabb")))', pack('<II', 9, 7) + optional(blob(identity)),
          'Set tag, sub, Some tag and state blob')
    frame('send_direct', 'Send(7u32, Some(8u32), b("aabb"))', pack('<II', 10, 7) + optional(u32(8)) + blob(identity),
          'Send tag, sub, Some tag, peer and message blob')
    incarnation = bytes.fromhex('000102030405060708090a0b0c0d0e0f')
    update_bytes = (incarnation + pack('<QB', V, 1)
                    + seq([pack('<IB', 9, 2) + blob(subject)])
                    + seq([u32(9) + optional(blob(identity))]) + seq([pack('<IB', 9, 1) + blob(b'\xca\xfe')])
                    + seq([u32(10)]) + pack('<II', 11, 12))
    update_expr = ('runner.RoomUpdate('
                   f'incarnation: (0x0706050403020100u64, 0x0f0e0d0c0b0a0908u64), revision: {HV}, snapshot: true, '
                   f'joined: one((9u32, {caller})), '
                   'states: one((9u32, Some(b("aabb")))), msgs: one((9u32, true, b("cafe"))), '
                   'left: one(10u32), gap: 11u32, lost: 12u32)')
    part = pack('<II', 1, 7) + optional(u32(8)) + update_bytes
    part_expr = f'Complete(7u32, Some(8u32), {update_expr})'
    frame('live_all_fields', f'Live(one({part_expr}))', u32(11) + seq([part]),
          'Live tag and one Complete Part: tag 1, sub, you, 16 incarnation bytes, revision, snapshot and lists', True)
    delta_part = pack('<II', 2, 7) + update_bytes
    frame('live_delta', f'Live(one(Delta(7u32, {update_expr})))', u32(11) + seq([delta_part]),
          'Live tag and one Delta Part: tag 2, sub and RoomUpdate', True)
    for tag, (name, variant) in enumerate([('room_seats', 'RoomSeats'), ('roster_bytes', 'RosterBytes'),
                                           ('peer_ids', 'PeerIds'), ('admission_ids', 'AdmissionIds')]):
        waiting = u32(11) + seq([pack('<III', 0, 7, tag)])
        assert len(waiting) == 20
        frame('live_waiting_' + name, f'Live(one(Waiting(7u32, {variant})))', waiting,
              f'20-byte Live with one Waiting Part: tag 0, sub and {variant}', True)
    max_subject = bytes(range(64))
    frame_min = (u32(11) + seq([pack('<II', 1, 7) + optional(u32(8)) + incarnation + pack('<QB', V, 1)
                 + seq([pack('<IB', 9, 2) + blob(max_subject)]) + seq([u32(9) + optional(blob(b''))])
                 + seq([pack('<IB', 9, 1) + blob(b'')]) + seq([u32(10)]) + pack('<II', 11, 12)]))
    assert len(frame_min) == 171
    expression = part_expr.replace(subject.hex(), max_subject.hex()).replace('b("aabb")', 'b("")').replace('b("cafe")', 'b("")')
    frame('live_minimum', f'Live(one({expression}))', frame_min, 'Complete with maximal Caller and zero-byte state and message', True)
    frame('send_credit', f'SendCredit({HV})', pack('<IQ', 16, V),
          'SendCredit tag and the session total as a little-endian u64', True)
    return cases


def frame_module(root):
    vectors = json.loads((root / 'core/programs/runner/frame-vectors.json').read_text())['vectors']
    helpers = (root / 'core/programs/runner/frame-vector-helpers.hirsel').read_text()
    lines = ['// Generated from frame-vectors.json by core/tools/runner_tests.py, then',
             '// formatted; the r0 frame_vectors part refuses a stale copy.', helpers, '',
             'pub fn law_frame_vectors() -> bool {',
             '    let out = result.unwrap(std.wsock.outbound(Server, std.wsock.defaults(std.http_origin.native_origin()), None))',
             '    let c_frame: std.codec.Codec[runner.Frame] = std.codec.of()']
    for v in vectors:
        payload = bytes.fromhex(v['hex'])
        if 'wire_bytes' in v:
            header = 2 if len(payload) <= 125 else 4 if len(payload) <= 65535 else 10
            assert len(payload) + header == v['wire_bytes'], v['name']
        lines.append(f'    // {v["name"]}: {v["derivation"]}')
        if v['type'] == 'Frame':
            n = len(payload)
            size = bytes([n]) if n <= 125 else bytes([126]) + n.to_bytes(2, 'big') if n <= 65535 else bytes([127]) + n.to_bytes(8, 'big')
            framed = (bytes([0x82]) + size + payload).hex()
            lines += [f'    if !frame_vector(out, c_frame, {v["value"]}, b("{v["hex"]}"), b("{framed}")) {{ return false }}']
        else:
            lines += [f'    let c_{v["name"]}: std.codec.Codec[runner.{v["type"]}] = std.codec.of()',
                      f'    if !vector(c_{v["name"]}, {v["value"]}, b("{v["hex"]}")) {{ return false }}']
    lines += ['    true', '}', '', '@test', 'fn test_frame_vectors() -> Result[(), ()] {',
              '    if law_frame_vectors() { Ok(()) } else { Error(()) }', '}', '']
    return '\n'.join(lines), len(vectors)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--compiler', required=True, type=Path)
    args = parser.parse_args()
    document = dict(contract='RUNNER-SPEC sections 3 and 16.3, hirsel.16',
                    oracle='Derived from codec.md widths. hex is the payload; wire_bytes includes the unmasked server header.',
                    vectors=vectors())
    (RUNNER / 'frame-vectors.json').write_text(json.dumps(document, indent=2) + '\n')
    source, count = frame_module(ROOT)
    formatted = subprocess.run([args.compiler.resolve(), 'fmt', '--stdin'], input=source,
                               capture_output=True, text=True, check=True).stdout
    (RUNNER / 'runner_wire.hirsel').write_text(formatted)
    print(f'Generated {count} frame vectors.')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
