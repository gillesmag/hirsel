#!/usr/bin/env python3
import os, socket, struct
_, rights, control = os.environ["HIRSEL_INGRESS"].split(":")
rights = socket.socket(fileno=int(rights))
control = socket.socket(fileno=int(control))
challenge = rights.recv(64)
assert challenge[:2] == b"\x01\x02" and len(challenge) == 22
assert struct.unpack("<I", challenge[2:6])[0] == os.getpid()
rights.send(b"\x01\x03" + challenge[2:])
record, fds, _, _ = socket.recv_fds(rights, 64, 4)
assert record[:2] == b"\x01\x01" and record[2:18] == challenge[6:] and len(fds) == 2
size = struct.unpack("<I", control.recv(4, socket.MSG_WAITALL))[0]
order = control.recv(size, socket.MSG_WAITALL)
assert order[:1] == b"\x01" and order[1:9] == record[18:] and len(order) >= 33
generation, sockets, role = struct.unpack("<QQQ", order[9:33])
assert role == 0
listener = socket.socket(fileno=fds[0])
place = socket.socket(fileno=fds[1])
control.sendall(struct.pack("<IB", 9, 1) + order[1:9])
client, _ = listener.accept()
place.sendall(b"generation %d, sockets %d: " % (generation, sockets) + client.recv(5, socket.MSG_WAITALL))
client.recv(1)
