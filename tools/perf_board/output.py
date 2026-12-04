"""Atomic replacement of PERF.md under the renderer lock."""

from contextlib import contextmanager
import fcntl
from pathlib import Path

try:
    from tools.lib.atomic import atomic_write_bytes
except ModuleNotFoundError:
    from lib.atomic import atomic_write_bytes


@contextmanager
def renderer_lock(state, *, wait=True):
    """Serialize snapshot-to-publication across renderers for this store."""
    flags = fcntl.LOCK_EX if wait else fcntl.LOCK_EX | fcntl.LOCK_NB
    with (Path(state) / "renderer.lock").open("a") as lock:
        fcntl.flock(lock, flags)
        yield


def replace_file(path, content):
    atomic_write_bytes(path, content, preserve_mode=True)
