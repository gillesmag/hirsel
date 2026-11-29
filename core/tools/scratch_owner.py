"""Owner-PID scratch names and orphan sweeping for tool scratch directories."""
import os
import shutil


def owner_prefix(prefix):
    return f"{prefix}{os.getpid()}-"


def sweep_orphaned(prefix, parent):
    with os.scandir(parent) as entries:
        for entry in entries:
            if not entry.name.startswith(prefix) or not entry.is_dir(follow_symlinks=False):
                continue
            owner, separator, random = entry.name[len(prefix):].partition("-")
            if not separator or not random or not owner.isascii() or not owner.isdigit():
                continue
            try:
                pid = int(owner)
            except ValueError:
                continue
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                try:
                    shutil.rmtree(entry.path)
                except FileNotFoundError:
                    pass
            except (OverflowError, PermissionError):
                pass
