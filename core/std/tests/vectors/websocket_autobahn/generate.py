"""Emit the Autobahn|Testsuite client cases as a script for websocket_autobahn.hirsel.

Transcribed from Autobahn|Testsuite autobahntestsuite/autobahntestsuite/case/
(5092f41aaf9243052047a4f0cd53dbe30e1ea3ec, Apache-2.0, copyright typedef int
GmbH, see ../autobahn-LICENSE), the suite that hirsel-lang/websocket
tools/autobahn.py drives (fixtures/autobahn/cases.json at 96fc240, Autobahn
25.10.1, 300 cases). Frame bytes follow autobahn-python's sendFrame,
sendMessage and sendCloseFrame (src/autobahn/websocket/protocol.py, 5eed119):
a server frame is unmasked, payload_len repeats the payload cyclically, and
fragmentSize splits a message into opcode-then-continuation frames.

The fuzzing server runs each case against an echo client. A case's expected
list names what the client sends back: ("message", payload, binary) for an
echoed message and ("pong", payload) for a Ping's reply. finishWhenDone and
closeAfter make the server send Close(1000) once that list is matched, unless
the case suppresses it; a case with closedByMe False expects the client to fail
the connection with one of its close codes.

Each output line is one case: its id, the reads, `|`, then the decoder events.
  r<chop>                one read group; chop 0 delivers it whole, in reads of
                         at most 65536 bytes, else in reads of chop bytes
  f<head>:<pattern>:<n>  a frame: header hex, then n payload bytes repeating
                         the pattern hex
  x<count> ... y         repeat the enclosed tokens
  t<pattern>:<n>         Text of n bytes repeating the pattern
  b<pattern>:<n>         Message (binary) of n bytes repeating the pattern
  p<hex>                 Ping with that payload: the client replies Pong(hex)
  q<hex>                 Pong with that payload: the echo client ignores it
  k<hex>                 Closed with that payload: the client echoes it
  j<code>                Reject: the client fails the connection with code
"""

import struct

NORMAL = 1000
PROTOCOL_ERROR = 1002
INVALID_PAYLOAD = 1007

# Cases already in websocket.hirsel with the same frame bytes and verdict.
DUPLICATES = {
    **{f'1.1.{i}': 'autobahn_text_frame_lengths' for i in range(1, 8)},
    **{f'1.2.{i}': 'autobahn_binary_frame_lengths' for i in range(1, 8)},
    '2.5': 'rejects_large_control (89 7e)',
    **{f'3.{i}': 'autobahn_reserved_frame_headers' for i in range(1, 8)},
    '4.1.1': 'rejects_reserved_opcode',
    **{f'4.1.{i}': 'autobahn_reserved_frame_headers' for i in range(2, 6)},
    **{f'4.2.{i}': 'autobahn_reserved_frame_headers' for i in range(1, 6)},
    '5.1': 'rejects_fragmented_control (09 00)',
    '5.9': 'rejects_stray_continuation (80 00)',
    '6.1.1': 'autobahn_text_frame_lengths (81 00, case 1.1.1)',
    '6.1.2': 'autobahn_text_messages',
    '6.1.3': 'autobahn_text_messages',
    **{f'6.2.{i}': 'autobahn_text_messages' for i in range(1, 5)},
    '6.3.1': 'autobahn_text_messages',
    '6.3.2': 'autobahn_text_messages',
    **{f'6.4.{i}': 'autobahn_fails_fast_on_utf8' for i in range(1, 5)},
    '6.11.5': 'rejects_invalid_utf8 (81 04 f4 90 80 80)',
    '6.19.1': 'rejects_invalid_utf8 (81 02 c0 80)',
    '6.20.1': 'rejects_invalid_utf8 (81 03 ed a0 80)',
    '7.3.1': 'close_validation (88 00)',
    '7.3.2': 'close_validation (88 01 00)',
    '7.3.3': 'autobahn_close_frames (88 02 03 e8, case 7.7.1)',
    '7.5.1': 'autobahn_close_frames',
    **{f'7.7.{i}': 'autobahn_close_frames' for i in range(1, 14)},
    **{f'7.9.{i}': 'autobahn_close_frames' for i in range(1, 10)},
}


def frame(opcode, payload=b'', fin=True, rsv=0, payload_len=None):
    """sendFrame's bytes, with the payload kept as a pattern and a length."""
    n = len(payload) if payload_len is None else payload_len
    if n and not payload:
        raise ValueError('a repeated payload needs a pattern')
    head = bytes([(0x80 if fin else 0) | (rsv % 8) << 4 | opcode % 128])
    if n <= 125:
        head += bytes([n])
    elif n <= 0xFFFF:
        head += bytes([126]) + struct.pack('!H', n)
    else:
        head += bytes([127]) + struct.pack('!Q', n)
    return f'f{head.hex()}:{payload.hex() if n else ""}:{n}'


def close_frame(code=None, reason=b''):
    """sendCloseFrame: the code, then the reason, as one Close frame."""
    payload = b'' if code is None else struct.pack('!H', code) + reason
    return frame(8, payload)


def message(payload, binary, fragment=None):
    """sendMessage: one frame, or fragments of fragmentSize bytes."""
    opcode = 2 if binary else 1
    if fragment is None or len(payload) <= fragment:
        return [frame(opcode, payload)]
    out = []
    for at in range(0, len(payload), fragment):
        piece = payload[at:at + fragment]
        out.append(frame(opcode if at == 0 else 0, piece, fin=at + fragment >= len(payload)))
    return out


def repeated_message(pattern, n, binary, fragment):
    """sendMessage of one octet repeated n times, in fragments of fragmentSize."""
    if len(pattern) != 1 or n % fragment:
        raise ValueError('a repeated message is one octet in whole fragments')
    opcode = 2 if binary else 1
    count = n // fragment
    if count == 1:
        return [frame(opcode, pattern, payload_len=n)]
    out = [frame(opcode, pattern, fin=False, payload_len=fragment)]
    if count > 2:
        out += [f'x{count - 2}', frame(0, pattern, fin=False, payload_len=fragment), 'y']
    return out + [frame(0, pattern, payload_len=fragment)]


def want_message(payload, binary, n=None):
    tag = 'b' if binary else 't'
    count = len(payload) if n is None else n
    return f'{tag}{payload.hex() if count else ""}:{count}'


def ping(payload=b''):
    return f'p{payload.hex()}'


def pong(payload=b''):
    return f'q{payload.hex()}'


def closed(code=NORMAL, reason=b''):
    return f'k{struct.pack("!H", code).hex()}{reason.hex()}'


def reject(code):
    return f'j{code}'


def read(chop, *frames):
    return [f'r{chop or 0}', *frames]


# The server's Close(1000) once the expected list is matched, and the echo.
FINISH_READ = read(0, close_frame(NORMAL))
FINISH = closed(NORMAL)


def finished(reads, wants):
    return reads + FINISH_READ, wants + [FINISH]


CASES = {}


def case(case_id, reads, wants):
    if case_id in CASES:
        raise ValueError(f'case {case_id} defined twice')
    CASES[case_id] = (reads, wants)


# Section 1: the two cases whose 65536-byte frame arrives in 997-byte chops.
case('1.1.8', *finished(read(997, frame(1, b'*', payload_len=65536)),
                        [want_message(b'*', False, 65536)]))
case('1.2.8', *finished(read(997, frame(2, b'\xfe', payload_len=65536)),
                        [want_message(b'\xfe', True, 65536)]))

# Section 2: Ping and Pong.
case('2.1', *finished(read(0, frame(9)), [ping()]))
case('2.2', *finished(read(0, frame(9, b'Hello, world!')), [ping(b'Hello, world!')]))
BINARY_PING = b'\x00\xff\xfe\xfd\xfc\xfb\x00\xff'
case('2.3', *finished(read(0, frame(9, BINARY_PING)), [ping(BINARY_PING)]))
case('2.4', *finished(read(0, frame(9, b'\xfe' * 125)), [ping(b'\xfe' * 125)]))
case('2.6', *finished(read(1, frame(9, b'\xfe' * 125)), [ping(b'\xfe' * 125)]))
# 2.7 and 2.8 send their own Close(1000) right after the Pong.
case('2.7', read(0, frame(10), close_frame(NORMAL)), [pong(), FINISH])
UNSOLICITED = b'unsolicited pong payload'
case('2.8', read(0, frame(10, UNSOLICITED), close_frame(NORMAL)), [pong(UNSOLICITED), FINISH])
case('2.9', *finished(read(0, frame(10, UNSOLICITED), frame(9, b'ping payload')),
                      [pong(UNSOLICITED), ping(b'ping payload')]))
TEN = [f'payload-{i}'.encode() for i in range(10)]
case('2.10', *finished(read(0, *[frame(9, p) for p in TEN]), [ping(p) for p in TEN]))
case('2.11', *finished(read(1, *[frame(9, p) for p in TEN]), [ping(p) for p in TEN]))

# Section 5: fragmentation.
F1, F2 = b'fragment1', b'fragment2'
case('5.2', read(0, frame(10, F1, fin=False), frame(0, F2)), [reject(PROTOCOL_ERROR)])
case('5.3', *finished(read(0, frame(1, F1, fin=False), frame(0, F2)),
                      [want_message(F1 + F2, False)]))
case('5.4', *finished(read(0, frame(1, F1, fin=False)) + read(0, frame(0, F2)),
                      [want_message(F1 + F2, False)]))
case('5.5', *finished(read(1, frame(1, F1, fin=False)) + read(1, frame(0, F2)),
                      [want_message(F1 + F2, False)]))
PING_PAYLOAD = b'ping payload'
INTERLEAVED = [frame(1, F1, fin=False), frame(9, PING_PAYLOAD), frame(0, F2)]
INTERLEAVED_WANTS = [ping(PING_PAYLOAD), want_message(F1 + F2, False)]
case('5.6', *finished(read(0, *INTERLEAVED), INTERLEAVED_WANTS))
case('5.7', *finished(sum((read(0, f) for f in INTERLEAVED), []), INTERLEAVED_WANTS))
case('5.8', *finished(sum((read(1, f) for f in INTERLEAVED), []), INTERLEAVED_WANTS))
NON_CONTINUATION = b'non-continuation payload'
HELLO = b'Hello, world!'
for case_id, fin, chop, sync in [('5.10', True, 0, True), ('5.11', True, 1, False),
                                 ('5.12', False, 0, False), ('5.13', False, 0, True),
                                 ('5.14', False, 1, False)]:
    frames = [frame(0, NON_CONTINUATION, fin=fin), frame(1, HELLO)]
    if sync or chop:
        reads = sum((read(chop, f) for f in frames), [])
    else:
        reads = read(0, *frames)
    case(case_id, reads, [reject(PROTOCOL_ERROR)])
F3, F4 = b'fragment3', b'fragment4'
case('5.15', read(0, frame(1, F1, fin=False), frame(0, F2), frame(0, F3, fin=False), frame(1, F4)),
     [want_message(F1 + F2, False), reject(PROTOCOL_ERROR)])
case('5.16', read(0, *[frame(0, F1, fin=False), frame(1, F2, fin=False), frame(0, F3)] * 2),
     [reject(PROTOCOL_ERROR)])
case('5.17', read(0, *[frame(0, F1), frame(1, F2, fin=False), frame(0, F3)] * 2),
     [reject(PROTOCOL_ERROR)])
case('5.18', read(0, frame(1, F1, fin=False), frame(1, F2)), [reject(PROTOCOL_ERROR)])
FIVE = [b'fragment1', b'fragment2', b'fragment3', b'fragment4', b'fragment5']
PONGME = [b'pongme 1!', b'pongme 2!']
PART1 = [frame(1, FIVE[0], fin=False), frame(0, FIVE[1], fin=False), frame(9, PONGME[0])]
PART2 = [frame(0, FIVE[2], fin=False), frame(0, FIVE[3], fin=False), frame(9, PONGME[1]),
         frame(0, FIVE[4])]
FIVE_WANTS = [ping(PONGME[0]), ping(PONGME[1]), want_message(b''.join(FIVE), False)]
# 5.19 sends each part at once and the second a second later.
case('5.19', *finished(read(0, *PART1) + read(0, *PART2), FIVE_WANTS))
case('5.20', *finished(sum((read(0, f) for f in PART1 + PART2), []), FIVE_WANTS))


# Section 6: case6_x_x.py's createUtf8TestSequences, from 6.5 on.
def utf8_sequences():
    vss = b'\xce\xba\xe1\xbd\xb9\xcf\x83\xce\xbc\xce\xb5'
    groups = []
    groups.append([(True, b'hello\x24world'), (True, b'hello\xc2\xa2world'),
                   (True, b'hello\xe2\x82\xacworld'), (True, b'hello\xf0\xa4\xad\xa2world'),
                   (True, vss)])
    # Autobahn's Utf8Validator accepts a prefix when it is valid and ends on a
    # code point: the prefixes of 2, 5, 7, 9 and 11 bytes.
    groups.append([(i in (2, 5, 7, 9, 11), vss[:i]) for i in range(1, len(vss) + 1)])
    groups.append([(True, b'\x00'), (True, b'\xc2\x80'), (True, b'\xe0\xa0\x80'),
                   (True, b'\xf0\x90\x80\x80')])
    groups.append([(False, b'\xf8\x88\x80\x80\x80'), (False, b'\xfc\x84\x80\x80\x80\x80')])
    groups.append([(True, b'\x7f'), (True, b'\xdf\xbf'), (True, b'\xef\xbf\xbf'),
                   (True, b'\xf4\x8f\xbf\xbf')])
    groups.append([(False, b'\xf7\xbf\xbf\xbf'), (False, b'\xfb\xbf\xbf\xbf\xbf'),
                   (False, b'\xfd\xbf\xbf\xbf\xbf\xbf')])
    groups.append([(True, b'\xed\x9f\xbf'), (True, b'\xee\x80\x80'), (True, b'\xef\xbf\xbd'),
                   (True, b'\xf4\x8f\xbf\xbf'), (False, b'\xf4\x90\x80\x80')])
    groups.append([(False, b'\x80'), (False, b'\xbf'), (False, b'\x80\xbf'),
                   (False, b'\x80\xbf\x80'), (False, b'\x80\xbf\x80\xbf'),
                   (False, b'\x80\xbf\x80\xbf\x80'), (False, b'\x80\xbf\x80\xbf\x80\xbf'),
                   (False, bytes(range(0x80, 0xbf)))])
    lonely = []
    for low, high in [(0xc0, 0xdf), (0xe0, 0xef), (0xf0, 0xf7), (0xf8, 0xfb), (0xfc, 0xfd)]:
        lonely.append((False, b''.join(bytes([i, 0x20]) for i in range(low, high))))
    groups.append(lonely)
    missing = [b'\xc0', b'\xe0\x80', b'\xf0\x80\x80', b'\xf8\x80\x80\x80',
               b'\xfc\x80\x80\x80\x80', b'\xdf', b'\xef\xbf', b'\xf7\xbf\xbf',
               b'\xfb\xbf\xbf\xbf', b'\xfd\xbf\xbf\xbf\xbf']
    groups.append([(False, k) for k in missing])
    groups.append([(False, b''.join(missing))])
    groups.append([(False, b'\xfe'), (False, b'\xff'), (False, b'\xfe\xfe\xff\xff')])
    groups.append([(False, b'\xc0\xaf'), (False, b'\xe0\x80\xaf'), (False, b'\xf0\x80\x80\xaf'),
                   (False, b'\xf8\x80\x80\x80\xaf'), (False, b'\xfc\x80\x80\x80\x80\xaf')])
    groups.append([(False, b'\xc1\xbf'), (False, b'\xe0\x9f\xbf'), (False, b'\xf0\x8f\xbf\xbf'),
                   (False, b'\xf8\x87\xbf\xbf\xbf'), (False, b'\xfc\x83\xbf\xbf\xbf\xbf')])
    groups.append([(False, b'\xc0\x80'), (False, b'\xe0\x80\x80'), (False, b'\xf0\x80\x80\x80'),
                   (False, b'\xf8\x80\x80\x80\x80'), (False, b'\xfc\x80\x80\x80\x80\x80')])
    groups.append([(False, b'\xed\xa0\x80'), (False, b'\xed\xad\xbf'), (False, b'\xed\xae\x80'),
                   (False, b'\xed\xaf\xbf'), (False, b'\xed\xb0\x80'), (False, b'\xed\xbe\x80'),
                   (False, b'\xed\xbf\xbf')])
    groups.append([(False, b'\xed\xa0\x80\xed\xb0\x80'), (False, b'\xed\xa0\x80\xed\xbf\xbf'),
                   (False, b'\xed\xad\xbf\xed\xb0\x80'), (False, b'\xed\xad\xbf\xed\xbf\xbf'),
                   (False, b'\xed\xae\x80\xed\xb0\x80'), (False, b'\xed\xae\x80\xed\xbf\xbf'),
                   (False, b'\xed\xaf\xbf\xed\xb0\x80'), (False, b'\xed\xaf\xbf\xed\xbf\xbf')])
    nonchars = [(True, b'\xef\xbf\xbe'), (True, b'\xef\xbf\xbf')]
    for z1 in [0xf0, 0xf1, 0xf2, 0xf3, 0xf4]:
        for z2 in [0x8f, 0x9f, 0xaf, 0xbf]:
            if not (z1 == 0xf4 and z2 != 0x8f):
                for z3 in [0xbe, 0xbf]:
                    zz = bytes([z1, z2, 0xbf, z3])
                    if zz not in (b'\xf0\x8f\xbf\xbe', b'\xf0\x8f\xbf\xbf'):
                        nonchars.append((True, zz))
    groups.append(nonchars)
    groups.append([(True, b'\xef\xbf' + bytes([last])) for last in range(0xb9, 0xc0)])
    return groups


for group_index, group in enumerate(utf8_sequences(), start=5):
    for item_index, (valid, payload) in enumerate(group, start=1):
        try:
            payload.decode('utf-8')
            decodes = True
        except UnicodeDecodeError:
            decodes = False
        if decodes != valid:
            raise ValueError(f'6.{group_index}.{item_index}: transcribed verdict differs')
        case_id = f'6.{group_index}.{item_index}'
        if case_id in DUPLICATES:
            continue
        reads = read(0, *message(payload, False))
        if valid:
            case(case_id, *finished(reads, [want_message(payload, False)]))
        else:
            case(case_id, reads, [reject(INVALID_PAYLOAD)])

# Section 7: the closing handshake.
HELLO_WORLD = b'Hello World!'
case('7.1.1', *finished(read(0, frame(1, HELLO_WORLD)), [want_message(HELLO_WORLD, False)]))
case('7.1.2', read(0, close_frame(NORMAL), frame(8)), [closed()])
case('7.1.3', read(0, close_frame(NORMAL), frame(9)), [closed()])
case('7.1.4', read(0, close_frame(NORMAL), frame(1, HELLO_WORLD)), [closed()])
case('7.1.5', read(0, frame(1, F1, fin=False), close_frame(NORMAL), frame(0, F2)), [closed()])
LONG = b'BAsd7&jh23'
case('7.1.6', read(0, frame(1, LONG, payload_len=256 * 2**10), frame(1, HELLO_WORLD),
                   close_frame(NORMAL), frame(9)),
     [want_message(LONG, False, 256 * 2**10), want_message(HELLO_WORLD, False), closed()])
case('7.3.4', read(0, close_frame(NORMAL, HELLO_WORLD)), [closed(NORMAL, HELLO_WORLD)])
case('7.3.5', read(0, close_frame(NORMAL, b'*' * 123)), [closed(NORMAL, b'*' * 123)])
case('7.3.6', read(0, close_frame(NORMAL, b'*' * 124)), [reject(PROTOCOL_ERROR)])
case('7.13.1', read(0, close_frame(5000)), [reject(PROTOCOL_ERROR)])
case('7.13.2', read(0, close_frame(65535)), [reject(PROTOCOL_ERROR)])

# Section 9: limits and performance. Each case closes once its message
# arrives, so the server's Close(1000) follows.
TEXT9, BINARY9 = b'BAsd7&jh23', b'\x00\xfe\x23\xfa\xf0'
SIZES = [64 * 2**10, 256 * 2**10, 2**20, 4 * 2**20, 8 * 2**20, 16 * 2**20]
for i, n in enumerate(SIZES, start=1):
    case(f'9.1.{i}', *finished(read(0, frame(1, TEXT9, payload_len=n)),
                               [want_message(TEXT9, False, n)]))
    case(f'9.2.{i}', *finished(read(0, frame(2, BINARY9, payload_len=n)),
                               [want_message(BINARY9, True, n)]))
FRAGMENTS = [64, 256, 2**10, 4 * 2**10, 16 * 2**10, 64 * 2**10, 256 * 2**10, 2**20, 4 * 2**20]
for i, size in enumerate(FRAGMENTS, start=1):
    n = 4 * 2**20
    case(f'9.3.{i}', *finished(read(0, *repeated_message(b'*', n, False, size)),
                               [want_message(b'*', False, n)]))
    # 9.4.1 sends 0xfe octets; 9.4.2 to 9.4.9 send '*' octets as binary.
    fill = b'\xfe' if i == 1 else b'*'
    case(f'9.4.{i}', *finished(read(0, *repeated_message(fill, n, True, size)),
                               [want_message(fill, True, n)]))
for i, chop in enumerate([64, 128, 256, 512, 1024, 2048], start=1):
    n = 2**20
    case(f'9.5.{i}', *finished(read(chop, frame(1, TEXT9, payload_len=n)),
                               [want_message(TEXT9, False, n)]))
    case(f'9.6.{i}', *finished(read(chop, frame(2, BINARY9, payload_len=n)),
                               [want_message(BINARY9, True, n)]))
# 9.7 and 9.8 send each of 1000 messages after the echo of the last.
for i, n in enumerate([0, 16, 64, 256, 1024, 4096], start=1):
    for section, opcode, fill, binary in [(7, 1, b'*', False), (8, 2, b'\xfe', True)]:
        case(f'9.{section}.{i}', *finished(
            ['x1000', *read(0, frame(opcode, fill, payload_len=n)), 'y'],
            ['x1000', want_message(fill, binary, n), 'y']))


def main():
    inventory = []
    for section, groups in [(1, [(1, 8), (2, 8)]), (2, [(None, 11)]), (3, [(None, 7)]),
                            (4, [(1, 5), (2, 5)]), (5, [(None, 20)])]:
        for group, count in groups:
            for i in range(1, count + 1):
                inventory.append(f'{section}.{i}' if group is None else f'{section}.{group}.{i}')
    sizes = {1: 3, 2: 4, 3: 2, 4: 4}
    sizes.update({group: len(items) for group, items in enumerate(utf8_sequences(), start=5)})
    for group, count in sizes.items():
        inventory.extend(f'6.{group}.{i}' for i in range(1, count + 1))
    for group, count in [(1, 6), (3, 6), (5, 1), (7, 13), (9, 9), (13, 2)]:
        inventory.extend(f'7.{group}.{i}' for i in range(1, count + 1))
    for group, count in [(1, 6), (2, 6), (3, 9), (4, 9), (5, 6), (6, 6), (7, 6), (8, 6)]:
        inventory.extend(f'9.{group}.{i}' for i in range(1, count + 1))
    if len(inventory) != 300 or set(inventory) != set(CASES) | set(DUPLICATES) or (
            set(CASES) & set(DUPLICATES)):
        raise ValueError('the cases and duplicates must partition the 300 Autobahn cases')
    rows = [f'{case_id} {" ".join(reads)} | {" ".join(wants)}'
            for case_id in inventory if case_id in CASES
            for reads, wants in [CASES[case_id]]]
    # One static string, as in vectors/json, keeps the rows out of owned allocations.
    print('fn autobahn_cases() -> String {')
    print('    "' + '\\n'.join(rows) + '\\n"')
    print('}')


if __name__ == '__main__':
    main()
