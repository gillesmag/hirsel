"""Reuse deterministic TAR fragments inside one gzip stream."""
import hashlib
import os
from pathlib import Path
import shutil
import struct
import subprocess
from tempfile import TemporaryDirectory
import zlib

from release_queue import read_json, sync_directory, write_json
from release_record import check, sha

END = bytes(1024)
STABLE = ("bin", "lib", "link")
GZIP_HEADER = bytes.fromhex("1f8b08000000000000ff")
DEFLATE_END = bytes.fromhex("0300")
TAR_ENV = {key: value for key, value in os.environ.items() if key != "TAR_OPTIONS"}
TAR_ENV["LC_ALL"] = "C"


def fragment(prefix, raw, names, *, recurse=True):
    options = [] if recurse else ["--no-recursion"]
    subprocess.run(["tar", "--format=gnu", "--sort=name", "--blocking-factor=1",
                    "--owner=0", "--group=0", "--numeric-owner", "--mtime=@0",
                    "--hard-dereference", *options, "-cf", raw, "-C", prefix, "--", *names],
                   env=TAR_ENV, check=True)
    with raw.open("r+b") as stream:
        end = stream.seek(-len(END), os.SEEK_END)
        check(stream.read() == END, "fragment lacks the canonical TAR end marker")
        stream.truncate(end)


def deflate(raw, output):
    # SYNC_FLUSH leaves a byte-aligned nonfinal block. The following fragment
    # starts with an empty compression dictionary and needs no previous bytes.
    compressor = zlib.compressobj(6, zlib.DEFLATED, -15)
    with raw.open("rb") as source:
        while chunk := source.read(1 << 20):
            output.write(compressor.compress(chunk))
    output.write(compressor.flush(zlib.Z_SYNC_FLUSH))


class Archive:
    def __init__(self, output):
        self.output = output
        self.checksum = 0
        self.size = 0
        self.stats = {"compressed_bytes": 0, "reused_bytes": 0}
        output.write(GZIP_HEADER)

    def add(self, raw, *, cache=None, target=None, member=None):
        digest = hashlib.sha256()
        with raw.open("rb") as source:
            while chunk := source.read(1 << 20):
                self.checksum = zlib.crc32(chunk, self.checksum)
                self.size += len(chunk)
                if cache is not None:
                    digest.update(chunk)
        if cache is None:
            deflate(raw, self.output)
            return
        version = f"{zlib.ZLIB_RUNTIME_VERSION}:raw-deflate-6-sync-flush-v1"
        key = hashlib.sha256(f"{target}\n{version}\n{digest.hexdigest()}".encode()).hexdigest()
        receipt = cache / f"{key}.json"
        if known := read_json(receipt):
            checksum = known["compressed_sha256"]
            path = cache / (checksum + ".deflate")
            check(sha(path) == checksum, f"cached archive fragment {checksum} has changed")
            self.stats["reused_bytes"] += path.stat().st_size
        else:
            with member.open("wb") as stream:
                deflate(raw, stream)
                stream.flush()
                os.fsync(stream.fileno())
            checksum = sha(member)
            path = cache / (checksum + ".deflate")
            try:
                os.link(member, path)
                sync_directory(cache)
            except FileExistsError:
                check(sha(path) == checksum, f"cached archive fragment {checksum} has changed")
            write_json(receipt, {"compressed_sha256": checksum})
            self.stats["compressed_bytes"] += path.stat().st_size
            member.unlink()
        with path.open("rb") as source:
            shutil.copyfileobj(source, self.output, length=1 << 20)

    def finish(self):
        self.output.write(DEFLATE_END + struct.pack("<II", self.checksum, self.size & 0xFFFFFFFF))
        return self.stats


def pack(prefix, destination, cache, target):
    """Reuse a fragment only when its exact canonical TAR bytes match the cache key."""
    cache.mkdir(mode=0o700, parents=True, exist_ok=True)
    entries = {entry.name for entry in prefix.iterdir()}
    with TemporaryDirectory(prefix="members-", dir=cache) as temporary, destination.open("wb") as output:
        raw = Path(temporary) / "raw.tar"
        member = Path(temporary) / "compressed"
        archive = Archive(output)
        fragment(prefix, raw, ["."], recurse=False)
        archive.add(raw)
        for name in sorted(entries.intersection(STABLE)):
            fragment(prefix, raw, ["./" + name])
            archive.add(raw, cache=cache, target=target, member=member)
        if remaining := sorted(entries.difference(STABLE)):
            fragment(prefix, raw, ["./" + name for name in remaining])
            archive.add(raw)
        raw.write_bytes(END)
        archive.add(raw)
        return archive.finish()
