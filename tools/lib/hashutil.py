"""Streaming SHA-256 helpers and checksum-verified downloads."""

from __future__ import annotations

import hashlib
import json
from pathlib import Path
import shutil
import sys
import urllib.request


def sha256_file(path: str | Path) -> str:
    """Return the lowercase hex SHA-256 digest of a file using streaming I/O."""
    with open(path, "rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def sha256_bytes(data: bytes) -> str:
    """Return the lowercase hex SHA-256 digest of `data`."""
    return hashlib.sha256(data).hexdigest()


def sha256_json(value, *, compact: bool = False, trailing_newline: bool = False) -> str:
    """Return the SHA-256 hex digest of deterministically serialized JSON."""
    kwargs = {"sort_keys": True, "allow_nan": False}
    if compact:
        kwargs["separators"] = (",", ":")
    text = json.dumps(value, **kwargs)
    if trailing_newline:
        text += "\n"
    return sha256_bytes(text.encode("utf-8"))


def fetch_verified(
    urls: str | list[str] | tuple[str, ...],
    destination: Path,
    *,
    sha256: str,
    size: int | None = None,
    user_agent: str | None = "hirsel-bootstrap",
    timeout: float | None = 120,
    label: str | None = None,
) -> Path:
    """Download from the first working URL into `destination` and verify size + SHA-256."""
    candidates = [urls] if isinstance(urls, str) else list(urls)
    name = label or destination.name
    headers = {"User-Agent": user_agent} if user_agent else {}
    for url in candidates:
        try:
            request = urllib.request.Request(url, headers=headers)
            open_kwargs = {"timeout": timeout} if timeout is not None else {}
            with urllib.request.urlopen(request, **open_kwargs) as response, destination.open("wb") as out:
                shutil.copyfileobj(response, out)
        except OSError as error:
            if len(candidates) == 1:
                raise
            print(f"{url}: {error}", file=sys.stderr)
            continue
        if size is not None and destination.stat().st_size != size:
            if len(candidates) == 1:
                raise SystemExit(f"{name} asset size does not match the lock")
            print(f"{url}: size differs from the lock", file=sys.stderr)
            continue
        actual = sha256_file(destination)
        if actual == sha256:
            return destination
        if len(candidates) == 1:
            raise SystemExit(f"{name} checksum mismatch: expected {sha256}, got {actual}")
        print(f"{url}: SHA-256 differs from the lock", file=sys.stderr)
    raise SystemExit(f"could not fetch a verified {name}")
