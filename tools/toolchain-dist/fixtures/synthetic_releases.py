#!/usr/bin/env python3
"""Create two synthetic Hirsel releases for installer tests.

These archives exercise the install protocol. They contain a Python fixture
compiler and marker resources, and must never be used for release qualification.
"""
import argparse
import gzip
import hashlib
import io
import json
from pathlib import Path
import tarfile

VERSIONS = ("1.0.0", "1.1.0-rc.10")
TARGETS = ("x86_64-unknown-linux-gnu", "aarch64-apple-darwin")
RESOURCE = "core-packages/synthetic.txt"

COMPILER = """#!/usr/bin/env python3
# SYNTHETIC RELEASE FIXTURE. This program is not a Hirsel compiler.
import json
from pathlib import Path
import sys

root = Path(__file__).resolve().parent
version = {version!r}
target = {target!r}
if sys.argv[1:] == ["--version"]:
    if {smoke_failure!r}:
        sys.exit("synthetic smoke failure")
    print("hirsel " + version)
    print("compiler synthetic-release-fixture")
    print("docs https://hirsel.ai")
elif sys.argv[1:] == ["env", "--json"]:
    print(json.dumps(dict(version=version, executable=str(root / "hirsel"),
                          installed_root=str(root), target=target,
                          products={{name: dict(registered=True, directory=str(root / "products" / name))
                                     for name in ("core", "std")}})))
elif sys.argv[1:] == ["synthetic-resource"]:
    print((root / {resource!r}).read_text(), end="")
else:
    sys.exit("unknown synthetic fixture command")
"""


def _member(archive, path, data, mode=0o644):
    info = tarfile.TarInfo(path)
    info.mode = mode
    info.size = len(data)
    archive.addfile(info, io.BytesIO(data))


def write_release(directory, version, targets=TARGETS, *,
                  reported_version=None, reported_target=None, smoke_failure=False):
    """Write the host archives and sums for one tag to an asset directory."""
    directory.mkdir(parents=True, exist_ok=True)
    rows = []
    for target in targets:
        compiler = COMPILER.format(version=reported_version or version,
                                   target=reported_target or target,
                                   smoke_failure=smoke_failure, resource=RESOURCE).encode()
        asset = directory / f"hirsel-v{version}-{target}.tar.gz"
        with asset.open("wb") as output, gzip.GzipFile(
            fileobj=output, filename="", mode="wb", mtime=0
        ) as compressed, tarfile.open(fileobj=compressed, mode="w") as archive:
            _member(archive, "hirsel", compiler, 0o755)
            _member(archive, RESOURCE, f"SYNTHETIC Hirsel {version} for {target}\n".encode())
            _member(archive, "SYNTHETIC-RELEASE-FIXTURE", b"Test data only.\n")
            build = dict(synthetic=True, commit="0" * 40,
                         hirsel_sha256=hashlib.sha256(compiler).hexdigest())
            _member(archive, "hirsel-build.json", json.dumps(build).encode())
            registration = dict(synthetic=True, products={name: f"products/{name}"
                                                         for name in ("core", "std")})
            _member(archive, "hirsel-core-toolchain.json", json.dumps(registration).encode())
            for name in ("core", "std"):
                _member(archive, f"products/{name}/SYNTHETIC", b"Test product.\n")
            if target == "aarch64-apple-darwin":
                kit = "libexec/hirsel/darwin-foreign"
                _member(archive, f"{kit}/darwin-cc", b"#!/bin/sh\nexit 0\n", 0o755)
                link = tarfile.TarInfo(f"{kit}/darwin-cxx")
                link.type = tarfile.SYMTYPE
                link.linkname = "darwin-cc"
                archive.addfile(link)
        rows.append(f"{hashlib.sha256(asset.read_bytes()).hexdigest()}  {asset.name}\n")
    sums = "".join(rows).encode()
    (directory / "SHA256SUMS").write_bytes(sums)
    return sums


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--version", choices=VERSIONS, action="append")
    parser.add_argument("--reported-version")
    parser.add_argument("--reported-target")
    parser.add_argument("--smoke-failure", action="store_true")
    options = parser.parse_args()
    for version in options.version or VERSIONS:
        write_release(options.output / f"v{version}", version,
                      reported_version=options.reported_version,
                      reported_target=options.reported_target,
                      smoke_failure=options.smoke_failure)


if __name__ == "__main__":
    main()
