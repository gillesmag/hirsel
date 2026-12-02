"""Exec a test launcher with three named systemd descriptors."""
import fcntl
import os
import socket
import sys


def activate(address, http_port, https_port, command):
    """Supply the manager's three sockets in an order unrelated to the ingress slots."""
    def bind(kind, port):
        sock = socket.socket(socket.AF_INET, kind)
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        sock.bind((address, port))
        if kind == socket.SOCK_STREAM:
            sock.listen()
        return sock

    https = bind(socket.SOCK_STREAM, https_port)
    http = bind(socket.SOCK_STREAM, http_port)
    quic = bind(socket.SOCK_DGRAM, https.getsockname()[1])
    sockets = [quic, http, https]
    copies = [fcntl.fcntl(sock, fcntl.F_DUPFD_CLOEXEC, 10) for sock in sockets]
    for sock in sockets:
        sock.close()
    for slot, fd in enumerate(copies, 3):
        os.dup2(fd, slot, inheritable=True)
        os.close(fd)
    os.environ.update(LISTEN_PID=str(os.getpid()), LISTEN_FDS='3', LISTEN_FDNAMES='quic:http:https')
    os.execv(command[0], command)


if __name__ == '__main__':
    activate(sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), sys.argv[4:])
