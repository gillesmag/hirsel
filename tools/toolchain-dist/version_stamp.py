"""Write the release version into the linked compiler's reserved byte slot."""
import mmap
import shutil
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

from release_version import RELEASE_TAG

MAGIC = b"HIRSEL-REL-TAG\0\x01"
VERSION_BYTES = 128
EMPTY = MAGIC + bytes(VERSION_BYTES)


def stamp(compiler, tag, *, darwin=False):
    match = RELEASE_TAG.fullmatch(tag)
    if not match or any(part.isdigit() and len(part) > 1 and part.startswith("0")
                        for part in (match[2] or "").split(".")):
        raise ValueError(f"invalid compiler release tag: {tag}")
    version = tag[1:].encode("ascii")
    if len(version) >= VERSION_BYTES:
        raise ValueError("compiler release version exceeds 127 bytes")
    if compiler.is_symlink() or not compiler.is_file():
        raise ValueError(f"expected a regular compiler at {compiler}")

    # Replacing a copy preserves raw materialized Buck products and any hard links.
    with TemporaryDirectory(prefix=".release-version-", dir=compiler.parent) as raw:
        copy = Path(raw) / compiler.name
        shutil.copy2(compiler, copy)
        with copy.open("r+b") as stream, mmap.mmap(stream.fileno(), 0) as binary:
            offset = binary.find(EMPTY)
            if offset < 0 or binary.find(EMPTY, offset + len(EMPTY)) >= 0:
                raise ValueError("compiler must contain exactly one empty release version slot")
            field = offset + len(MAGIC)
            binary[field:field + VERSION_BYTES] = version.ljust(VERSION_BYTES, b"\0")
        if darwin:
            subprocess.run(["/usr/bin/codesign", "--force", "--sign", "-", "--timestamp=none",
                            "--identifier", "hirsel", copy], check=True)
            subprocess.run(["/usr/bin/codesign", "--verify", "--strict", copy], check=True)
        copy.replace(compiler)
