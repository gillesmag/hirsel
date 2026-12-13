#!/usr/bin/env python3
"""Stand-in pack host for the launcher's stderr tests."""

import os
import socket
import struct
from pathlib import Path

orders = socket.socket(fileno=3)


def tell(body):
    orders.sendall(struct.pack("<I", len(body)) + body)


while True:
    head, fds, _, _ = socket.recv_fds(orders, 4, 8)
    if not head:
        break
    size, = struct.unpack("<I", head)
    body = orders.recv(size, socket.MSG_WAITALL)
    tag, group_len = struct.unpack_from("<II", body)
    assert tag == 1 and len(fds) == 5

    offset = 8 + group_len + 8
    assembly_len, = struct.unpack_from("<I", body, offset)
    offset += 4 + assembly_len
    count, = struct.unpack_from("<I", body, offset)
    offset += 4
    for _ in range(count):
        arg_len, = struct.unpack_from("<I", body, offset)
        offset += 4 + arg_len
    mode, generation = struct.unpack_from("<IQ", body, offset)
    assert mode == 1
    child = Path(f"c{generation}").read_bytes()
    payload = {
        1: b"place: missing: streamed object link\n",
        # More than a pipe holds before Started. The retained tail drops the prefix.
        2: b"DROPPED_PREFIX\n" + b"x" * 70000 + b"\nTAIL_MARKER\n",
        3: b"grant open refused\n",
        4: b"ignored clean stderr\n",
    }[generation]
    view = memoryview(payload)
    while view:
        view = view[os.write(fds[3], view):]
    for fd in fds:
        os.close(fd)

    if generation == 3:
        why = b"grants: Startup"
        tell(struct.pack("<I", 2) + child + struct.pack("<I", len(why)) + why)
    else:
        tell(struct.pack("<I", 1) + child)
        tell(struct.pack("<I", 3) + child + struct.pack("<Ii", 0, int(generation != 4)))
