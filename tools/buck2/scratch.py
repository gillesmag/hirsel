#!/usr/bin/env python3
"""Own launcher scratch, including shared compile-time CARGO_TARGET_TMPDIR.

A directory lives while one of its registered owners (pid and start time) does,
so a killed launcher's scratch is reclaimed as soon as its process is gone.
Directory flock serializes registration/removal without leaving lock files.
"""
import fcntl
import os
from pathlib import Path
import shutil
import sys
import tempfile

PREFIXES = ('hirsel-action-', 'hirsel-cache-', 'hirsel-native-inputs-', 'hirsel-report-', 'hirsel-test-')


def start_time(pid):
    return Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()[19]


def live(owner):
    try:
        pid, start = owner.split('-')
        return start_time(int(pid)) == start
    except FileNotFoundError:
        return False
    except (OSError, ValueError, IndexError):
        return True  # Unknown ownership is never authority to remove a directory.


def unused(path):
    if (path / '.hirsel-keep').exists():
        return False
    try:
        owners = list((path / '.hirsel-owners').iterdir())
        return not any(live(owner.name) for owner in owners)
    except OSError:
        # Creation can be interrupted before its first marker is installed.
        for prefix in PREFIXES:
            if path.name.startswith(prefix):
                fields = path.name[len(prefix):].split('-')
                if len(fields) == 3 and all(field.isdecimal() for field in fields[:2]):
                    return not live('-'.join(fields[:2]))
        return False


def sweep(parent, prefixes):
    try:
        for path in parent.iterdir():
            try:
                if (path.name.startswith(prefixes) and not path.is_symlink() and path.is_dir()
                        and path.stat().st_uid == os.geteuid() and unused(path)):
                    shutil.rmtree(path)
            except OSError:
                pass
    except OSError:
        pass


def locked(directory):
    # This directory itself is the lock, so no persistent lock inode is needed.
    lock = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
    fcntl.flock(lock, fcntl.LOCK_EX)
    return lock


def main():
    if sys.argv[1] == 'sweep':
        # After an interrupted run: reclaim what its killed processes owned.
        parent = Path(sys.argv[2]).absolute()
        lock = locked(parent)
        try:
            sweep(parent, PREFIXES)
        finally:
            os.close(lock)
        return
    operation, location, prefix, pid, keep = sys.argv[1:6]
    group = sys.argv[6] if len(sys.argv) > 6 else ''
    location = Path(location).absolute()
    parent = location if operation == 'create' else location.parent
    owner = f'{pid}-{start_time(int(pid))}'
    if operation == 'create':
        parent.mkdir(parents=True, exist_ok=True)
    lock = locked(parent)
    try:
        if operation == 'create':
            sweep(parent, prefix)
            shared = parent / f'{prefix}{group}' if group else None
            created = shared is None or not shared.exists()
            path = (Path(tempfile.mkdtemp(prefix=f'{prefix}{owner}-', dir=parent))
                    if created else shared)
            try:
                (path / '.hirsel-owners').mkdir(mode=0o700, exist_ok=True)
                (path / '.hirsel-owners' / owner).touch()
                if shared is not None and created:
                    path.rename(shared)
                    path = shared
            except BaseException:
                if created:
                    shutil.rmtree(path)
                raise
            print(path)
        else:
            if keep:
                (location / '.hirsel-keep').touch()
            (location / '.hirsel-owners' / owner).unlink(missing_ok=True)
            if unused(location):
                shutil.rmtree(location)
    finally:
        os.close(lock)


if __name__ == '__main__':
    main()
