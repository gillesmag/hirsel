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
import subprocess
import tarfile

VERSIONS = ("1.0.0", "1.1.0-rc.10")
TARGETS = ("x86_64-unknown-linux-gnu", "aarch64-apple-darwin")
RESOURCE = "core-packages/synthetic.txt"

COMPILER = """#!/usr/bin/env python3
# SYNTHETIC RELEASE FIXTURE. This program is not a Hirsel compiler.
import json
from pathlib import Path
import sys
import time

root = Path(__file__).resolve().parent
version = {version!r}
target = {target!r}
if sys.argv[1:] == ["--version"]:
    if {smoke_failure!r}:
        sys.exit("synthetic smoke failure")
    if not (root / "lib/libLLVM.so").is_file():
        sys.exit("hirsel: error while loading shared libraries: libLLVM.so")
    print("hirsel " + version)
    print("compiler synthetic-release-fixture")
    print("docs https://hirsel.ai")
elif sys.argv[1:] == ["env", "--json"]:
    print(json.dumps(dict(version=version, executable=str(root / "hirsel"),
                          installed_root=str(root), target=target,
                          products={{name: dict(registered=True, directory=str(root / "products" / name))
                                     for name in ("core", "std")}})))
elif sys.argv[1:2] in (["serve"], ["build"]) and (root / "native/hirsel").is_file():
    import os
    os.execv(root / "native/hirsel", [str(root / "native/hirsel"), *sys.argv[1:]])
elif sys.argv[1:] == ["synthetic-read-after"]:
    import os
    # The direct compiler exits. Only its child retains the inherited lease.
    child = os.fork()
    if child:
        os._exit(0)
    print(root, flush=True)
    input()
    print((root / {resource!r}).read_text(), end="")
elif sys.argv[1:2] == ["synthetic-resource"]:
    # Resolve the root once, then open a sibling late, as a running compiler does.
    # The generation name comes from that root, not from this script's text, so
    # one process reports exactly one tree.
    time.sleep(float(sys.argv[2]) if len(sys.argv) > 2 else 0)
    print(root.name, (root / {resource!r}).read_text(), end="")
else:
    sys.exit("unknown synthetic fixture command")
"""


def _member(archive, path, data, mode=0o644):
    info = tarfile.TarInfo(path)
    info.mode = mode
    info.size = len(data)
    archive.addfile(info, io.BytesIO(data))


def _link(archive, path, target):
    link = tarfile.TarInfo(path)
    link.type = tarfile.SYMTYPE
    link.linkname = target
    archive.addfile(link)


def write_release(directory, version, targets=TARGETS, *, reported_version=None,
                  reported_target=None, smoke_failure=False, omit=(), extra=None, inventory_members=0):
    """Write the host archives and sums for one tag to an asset directory.

    `omit` drops members by path; `extra(archive)` appends raw members.
    """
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
            def member(path, data, mode=0o644):
                if path not in omit:
                    _member(archive, path, data, mode)
            member("hirsel", compiler, 0o755)
            member(RESOURCE, f"SYNTHETIC Hirsel {version} for {target}\n".encode())
            member("SYNTHETIC-RELEASE-FIXTURE", b"Test data only.\n")
            build = dict(synthetic=True, commit="0" * 40,
                         hirsel_sha256=hashlib.sha256(compiler).hexdigest())
            member("hirsel-build.json", json.dumps(build).encode())
            registration = dict(version=9, prepared={}, synthetic=True, source_targets=[], runtimes=[],
                                products={name: f"products/{name}" for name in ("core", "std")},
                                exec_helpers={}, links={})
            member("hirsel-core-toolchain.json", json.dumps(registration).encode())
            for name in ("core", "std"):
                member(f"products/{name}/SYNTHETIC", b"Test product.\n")
            # The original installer checks these bundle paths before laying out v0.
            for name in ("bin/ld.lld", "compute/bin/clang", "compute/bin/wasm-ld"):
                member(name, b"#!/bin/sh\nexit 0\n", 0o755)
            member("link/kit/SYNTHETIC", b"SYNTHETIC old-installer fixture\n", 0o664)
            for name in ("compute/compute-rt.a", "lib/libLLVM.so.23.1", "lib/libLLVM.23.1.dylib"):
                member(name, b"SYNTHETIC old-installer fixture\n")
            member("lib/libLLVM.so.23", b"SYNTHETIC LLVM\n")
            _link(archive, "lib/libLLVM.so", "libLLVM.so.23")
            if target == "aarch64-apple-darwin":
                kit = "libexec/hirsel/darwin-foreign"
                member(f"{kit}/darwin-cc", b"#!/bin/sh\nexit 0\n", 0o755)
                _link(archive, f"{kit}/darwin-cxx", "darwin-cc")
            for index in range(inventory_members):
                member(f"inventory/{'member-' * 28}{index:06}", b"")
            if extra:
                extra(archive)
        rows.append(f"{hashlib.sha256(asset.read_bytes()).hexdigest()}  {asset.name}\n")
    sums = "".join(rows).encode()
    (directory / "SHA256SUMS").write_bytes(sums)
    return sums


def write_v0_tree(prefix, release, version, target, *, umask=0o022):
    """Create the original installer's on-disk layout from the original tar bytes."""
    tree = prefix / "versions" / version
    tree.mkdir(parents=True)
    archive = release / f"hirsel-v{version}-{target}.tar.gz"
    subprocess.run(["tar", "-xzf", str(archive), "-C", str(tree)], check=True, umask=umask)
    (prefix / "bin").mkdir()
    (prefix / "bin/hirsel").symlink_to("../current/hirsel")
    (prefix / "current").symlink_to(f"versions/{version}")
    bin_path = "'" + str(prefix / "bin").replace("'", "'\\''") + "'"
    (prefix / "env").write_text(
        'case ":${PATH:-}:" in\n'
        f"    *:{bin_path}:*) ;;\n"
        f'    *) export PATH={bin_path}${{PATH:+":$PATH"}} ;;\n'
        "esac\n"
    )
    return tree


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
