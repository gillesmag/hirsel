"""Durable atomic file writes, directory fsyncs, and canonical UTC/JSON helpers."""

from datetime import datetime, timezone
import json
import os
from pathlib import Path
import stat
import tempfile


def sync_dir(path) -> None:
    """Fsync a directory so atomic renames or links inside it are durable."""
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def atomic_write_bytes(path, data: bytes, *, mode: int | None = None, preserve_mode: bool = False) -> None:
    """Write `data` to a sibling temp file, fsync, replace `path`, and fsync its directory."""
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    if preserve_mode and mode is None:
        try:
            mode = stat.S_IMODE(path.stat().st_mode)
        except FileNotFoundError:
            mode = 0o600
    fd, temporary = tempfile.mkstemp(prefix=f".{path.name}.", dir=path.parent)
    try:
        with os.fdopen(fd, "wb") as stream:
            stream.write(data)
            stream.flush()
            if mode is not None:
                os.fchmod(stream.fileno(), mode)
            os.fsync(stream.fileno())
        os.replace(temporary, path)
        sync_dir(path.parent)
    finally:
        Path(temporary).unlink(missing_ok=True)


def atomic_write_json(path, value, *, indent: int = 2, sort_keys: bool = True, allow_nan: bool = False) -> None:
    """Atomically write pretty-printed JSON with a trailing newline."""
    encoded = (json.dumps(value, sort_keys=sort_keys, indent=indent, allow_nan=allow_nan) + "\n").encode("utf-8")
    atomic_write_bytes(path, encoded)


def canonical_json(value) -> bytes:
    """Deterministic compact UTF-8 JSON bytes (no NaN/Infinity)."""
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False).encode("utf-8")


def utc_now(*, microseconds: bool = True) -> str:
    """Current RFC 3339 UTC timestamp ending with Z."""
    now = datetime.now(timezone.utc)
    text = now.isoformat(timespec="microseconds") if microseconds else now.isoformat()
    return text.replace("+00:00", "Z")


def utc_from_timestamp(timestamp: float) -> str:
    """Convert a POSIX timestamp to an ISO-8601 UTC string with microsecond precision."""
    return datetime.fromtimestamp(timestamp, timezone.utc).isoformat(timespec="microseconds")
