#!/usr/bin/env python3
"""Emit durable guest events and relay them to the controller receiver."""
import base64
import fcntl
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import uuid

PREFIX = b"HIRSEL_PERF_EVENT "
EVENTS = "perf-events"


def emit(source):
    wire = source.read_bytes()
    data = json.loads(wire)
    attempt = str(uuid.UUID(data["attempt_id"]))
    event = str(uuid.UUID(data["event_id"]))
    directory = Path(EVENTS)
    directory.mkdir(mode=0o700, exist_ok=True)
    with (directory / "emit.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        path = directory / f"{attempt}-{event}.json"
        if path.exists():
            if path.read_bytes() != wire:
                raise ValueError("the guest already emitted different bytes under that event ID")
        else:
            with tempfile.NamedTemporaryFile(dir=directory, delete=False) as pending:
                try:
                    pending.write(wire)
                    pending.flush()
                    os.fsync(pending.fileno())
                    os.replace(pending.name, path)
                    fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
                    try:
                        os.fsync(fd)
                    finally:
                        os.close(fd)
                finally:
                    Path(pending.name).unlink(missing_ok=True)
        sys.stdout.buffer.write(PREFIX + base64.b64encode(wire) + b"\n")
        sys.stdout.buffer.flush()


def submit(argv, wire, attempt):
    if json.loads(wire)["attempt_id"] != attempt:
        raise ValueError("guest event belongs to another attempt")
    subprocess.run(argv, input=wire, check=True, timeout=20, stdout=subprocess.DEVNULL)


def relay(argv):
    receiver = json.loads(os.environ["HIRSEL_PERF_SUBMIT"])
    attempt = os.environ["HIRSEL_PERF_ATTEMPT"]
    # A delivery error is recoverable by the final fetch. Keep reading while the guest measures.
    with subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE) as remote:
        for line in remote.stdout:
            if line.startswith(PREFIX):
                try:
                    submit(receiver, base64.b64decode(line[len(PREFIX):].strip(), validate=True), attempt)
                except (ValueError, KeyError, OSError, subprocess.SubprocessError) as error:
                    print(f"perf event relay: {error}", file=sys.stderr, flush=True)
            else:
                sys.stdout.buffer.write(line)
                sys.stdout.buffer.flush()
        return remote.wait()


if __name__ == "__main__":
    if len(sys.argv) == 2:
        emit(Path(sys.argv[1]))
    elif len(sys.argv) > 2 and sys.argv[1] in ("boat", "ssh"):
        raise SystemExit(relay(sys.argv[1:]))
    else:
        raise SystemExit("usage: perf-board-emit EVENT.json")
