#!/usr/bin/env python3
"""Enforce a Linux test action's execution deadline on its owned process tree."""

import argparse
import ctypes
import os
from pathlib import Path
import signal
import subprocess
import sys
import time


TIMED_OUT = 124
INFRASTRUCTURE = 125
POLL_SECONDS = 0.05
TERM_GRACE_SECONDS = 2
REAP_GRACE_SECONDS = 5


def become_subreaper():
    # Linux PR_SET_CHILD_SUBREAPER makes orphaned grandchildren our children
    # even when they start a new session. Keep the executor's process group.
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.prctl(36, 1, 0, 0, 0) != 0:
        raise OSError(ctypes.get_errno(), "cannot establish test descendant ownership")


def reap_tree(child):
    deadline = time.monotonic() + REAP_GRACE_SECONDS
    children = Path(f"/proc/self/task/{os.getpid()}/children")
    while True:
        child.poll()
        try:
            os.waitid(os.P_ALL, 0, os.WEXITED | os.WNOHANG | os.WNOWAIT)
        except ChildProcessError:
            return
        # A child can exit while procfs enumerates the list. Only waitid's
        # ECHILD establishes emptiness. No other thread waits for these PIDs,
        # so they cannot be reused between the read and the signal.
        for pid in map(int, children.read_text().split()):
            try:
                os.kill(pid, signal.SIGKILL)
                if pid != child.pid:
                    os.waitpid(pid, os.WNOHANG)
            except (ChildProcessError, ProcessLookupError):
                pass
        if time.monotonic() >= deadline:
            raise TimeoutError("owned test processes did not exit after SIGKILL")
        time.sleep(POLL_SECONDS)


def diagnostic(message):
    print(f"HIRSEL_TEST_SUPERVISOR {message}", file=sys.stderr, flush=True)


def supervise(command, seconds):
    become_subreaper()
    interrupted = None

    def remember_signal(signum, _frame):
        nonlocal interrupted
        interrupted = signum

    signals = (signal.SIGTERM, signal.SIGINT, signal.SIGHUP)
    previous = {sig: signal.signal(sig, remember_signal) for sig in signals}
    try:
        deadline = time.monotonic() + seconds
        child = subprocess.Popen(command)
        try:
            while True:
                remaining = deadline - time.monotonic()
                if interrupted or remaining <= 0:
                    child.terminate()
                    try:
                        child.wait(timeout=TERM_GRACE_SECONDS)
                    except subprocess.TimeoutExpired:
                        pass
                    if interrupted:
                        diagnostic(f"infrastructure interrupted by signal {interrupted}")
                        return INFRASTRUCTURE
                    diagnostic(f"execution timed out after {seconds} s")
                    return TIMED_OUT
                try:
                    status = child.wait(timeout=min(remaining, POLL_SECONDS))
                except subprocess.TimeoutExpired:
                    continue
                if status in (TIMED_OUT, INFRASTRUCTURE):
                    diagnostic(f"child returned reserved status {status}")
                    return 1
                return status if status >= 0 else 128 - status
        finally:
            reap_tree(child)
    finally:
        for sig, handler in previous.items():
            signal.signal(sig, handler)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--timeout", type=int, required=True)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args(argv)
    if args.timeout <= 0 or len(args.command) < 2 or args.command[0] != "--":
        parser.error("expected a positive --timeout and -- COMMAND")
    try:
        return supervise(args.command[1:], args.timeout)
    except OSError as error:
        diagnostic(f"infrastructure {error}")
        return INFRASTRUCTURE


if __name__ == "__main__":
    sys.exit(main())
