"""Durable replacement for the page and dated alert logs."""

from contextlib import contextmanager
import fcntl
import json
import os
from pathlib import Path
import stat
import tempfile

from perf_board.store import _sync_dir
from perf_board.wire import utc


@contextmanager
def renderer_lock(state, *, wait=True):
    """Serialize snapshot-to-publication across renderers for this store."""
    flags = fcntl.LOCK_EX if wait else fcntl.LOCK_EX | fcntl.LOCK_NB
    with (Path(state) / "renderer.lock").open("a") as lock:
        fcntl.flock(lock, flags)
        yield


def replace_file(path, content):
    path = Path(path)
    try:
        mode = stat.S_IMODE(path.stat().st_mode)
    except FileNotFoundError:
        mode = 0o600
    fd, temporary = tempfile.mkstemp(prefix=f".{path.name}.", dir=path.parent)
    try:
        with os.fdopen(fd, "wb") as stream:
            stream.write(content)
            stream.flush()
            os.fchmod(stream.fileno(), mode)
            os.fsync(stream.fileno())
        os.replace(temporary, path)
        _sync_dir(path.parent)
    finally:
        Path(temporary).unlink(missing_ok=True)


def export_alerts(directory, alerts):
    """Materialize transitions by ID. A retry after any file replacement is safe."""
    directory = Path(directory)
    directory.mkdir(exist_ok=True)
    _sync_dir(directory.parent)
    by_day = {}
    for alert in alerts:
        by_day.setdefault(utc(alert["at"])[:10], []).append(alert)
    for date, records in sorted(by_day.items()):
        path = directory / f"{date}.jsonl"
        try:
            old = [json.loads(line) for line in path.read_text().splitlines()]
        except FileNotFoundError:
            old = []
        by_id = {record["id"]: record for record in old}
        for record in records:
            by_id.setdefault(record["id"], record)
        combined = sorted(by_id.values(), key=lambda record: record["id"])
        if combined != old:
            replace_file(path, b"".join((json.dumps(record, sort_keys=True) + "\n").encode() for record in combined))
    _sync_dir(directory)
