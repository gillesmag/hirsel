#!/usr/bin/env python3
"""Materialize the pinned LLVM 23 tree as an ignored Buck2 toolchain input.

On Linux, the locked bootstrap archive provides clang, the LLVM tools and
headers, and their stock shared library. This script adds the independently
pinned ld.lld and engine libLLVM and flattens symlinks (Buck2 hashes a link,
not its target).

On a Mac, the `darwin_llvm` archive supplies libLLVM, the installed linker's
ld.lld, the LLVM tools and headers. The upstream `darwin_clang` archive adds
clang, its resource directory and ld64.lld for C-driver links.

The static LLVM component archives are left out: llvm-sys links libLLVM
dynamically (`force-dynamic`). Remote workers receive the tree as an action
input, so they need no LLVM installed.

Every file of the tree is this checkout's own inode (bootstrap_store `private`):
the compiler trusts these files by stat, so no other checkout may share one, and
a tree that does is stale.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import shutil
import stat
import tarfile
import subprocess
import sys
import tempfile
import urllib.request

import bootstrap_store


ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/native-toolchain"))
sys.path.insert(0, str(ROOT / "tools/toolchain-dist"))
from llvm_lock import parse_lock  # noqa: E402
import product  # noqa: E402

LOCK = ROOT / "tools/native-toolchain/llvm-23.lock"
CXX_LOCK = pathlib.Path(__file__).with_name("llvm-cxx-headers-lock.json")
NATIVE_LOCK = LOCK.with_name("native.lock.json")
DEFAULT_OUTPUT = pathlib.Path(__file__).with_name("toolchains") / "llvm-files"
RECEIPT = ".hirsel-llvm.json"
LAYOUT = 13
DARWIN = sys.platform == "darwin"
HOSTS = product.projected()["hosts"]
LINUX_TARGET = f"{os.uname().machine}-unknown-linux-gnu" if not DARWIN else "x86_64-unknown-linux-gnu"
LINUX = HOSTS[LINUX_TARGET]
MACOS = HOSTS["aarch64-apple-darwin"]
LINUX_ENGINE = product.llvm_engine(LINUX).as_posix()
LINUX_REQUIRED = (
    "bin/clang",
    "bin/clang-23",
    "bin/llvm-config",
    "bin/ld.lld",
    LINUX["llvm_library"],
    "lib/libLLVM-23.so",
    "lib/libclang-cpp.so.23.1",
    LINUX_ENGINE,
    "lib/clang/23/include/stddef.h",
    "include/llvm-c/Core.h",
    "bin/hirsel-clang",
    "bin/hirsel-clang++",
    "bin/hirsel-llvm-ar",
)
DARWIN_REQUIRED = (
    "bin/clang",
    "bin/ld64.lld",
    "bin/ld.lld",
    "bin/llvm-config",
    "bin/llvm-ar",
    "bin/llvm-objdump",
    MACOS["llvm_library"],
    "lib/libLLVM-23.dylib",
    "lib/clang/23/include/stddef.h",
    "lib/clang/23/lib/darwin/libclang_rt.osx.a",
    "include/llvm-c/Core.h",
)

def required(target):
    if DARWIN:
        return DARWIN_REQUIRED
    arch = target.split("-")[0]
    return (*LINUX_REQUIRED, "sysroot/usr/include/c++/13/vector", "sysroot/usr/include/features.h",
            f"sysroot/usr/include/{arch}-linux-gnu/c++/13/bits/c++config.h")


WRAPPER = """#!/bin/sh
tree="$(cd "${0%%/*}/.." && pwd)"
exec "$tree/bin/%s" "$@"
"""


def identity() -> dict:
    lock = LOCK.read_bytes()
    parse_lock(lock.decode("utf-8"))
    return {
        "layout": LAYOUT,
        "native_lock_sha256": hashlib.sha256(NATIVE_LOCK.read_bytes()).hexdigest(),
        "target": product.host_target(HOSTS),
        "lock_sha256": hashlib.sha256(lock).hexdigest(),
        "cxx_headers_lock_sha256": hashlib.sha256(CXX_LOCK.read_bytes()).hexdigest(),
    }


def current(output: pathlib.Path, wanted: dict) -> bool:
    try:
        installed = json.loads((output / RECEIPT).read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return False
    return installed == wanted and all((output / path).exists() for path in required(wanted["target"])) and private(output)


def private(output: pathlib.Path) -> bool:
    """Whether no file of the tree shares its inode: a tree hardlinked with another checkout is stale."""
    for directory, _, names in os.walk(output):
        for name in names:
            status = os.lstat(os.path.join(directory, name))
            if stat.S_ISREG(status.st_mode) and status.st_nlink != 1:
                return False
    return True


def place(source: pathlib.Path, target: pathlib.Path) -> None:
    """Copy one resolved file, keeping only its executable bit."""
    target.parent.mkdir(parents=True, exist_ok=True)
    real = source.resolve(strict=True)
    if not real.is_file():
        raise SystemExit(f"LLVM tree entry is not a file: {source}")
    shutil.copyfile(real, target)
    target.chmod(0o755 if os.access(real, os.X_OK) else 0o644)


def place_tree(source: pathlib.Path, target: pathlib.Path) -> None:
    for path in sorted(source.rglob("*")):
        if path.is_dir():
            continue
        place(path, target / path.relative_to(source))


def fetch(pin: dict, directory: pathlib.Path) -> pathlib.Path:
    path = directory / pin["name"]
    for url in pin["urls"]:
        try:
            # archive.ubuntu.com answers 403 to urllib's default Python-urllib agent.
            request = urllib.request.Request(url, headers={"User-Agent": "hirsel-bootstrap"})
            with urllib.request.urlopen(request, timeout=120) as response, path.open("wb") as out:
                shutil.copyfileobj(response, out)
        except OSError as error:
            print(f"{url}: {error}", file=sys.stderr)
            continue
        with path.open("rb") as downloaded:
            verified = (path.stat().st_size == pin["size"]
                        and hashlib.file_digest(downloaded, "sha256").hexdigest() == pin["sha256"])
        if verified:
            return path
        print(f"{url}: size or SHA-256 differs from the lock", file=sys.stderr)
    raise SystemExit(f"could not fetch a verified {pin['name']}")


def lock_records() -> dict[str, list[str]]:
    return parse_lock(LOCK.read_text(encoding="utf-8"))


def fetch_built(record: str, directory: pathlib.Path) -> pathlib.Path:
    """Fetch one of the binaries built from the locked source archive."""
    records = lock_records()
    sha256, size, asset = records[record]
    pool = records["asset_pool"][0]
    return fetch({"name": asset, "urls": [f"{pool}/{asset}"], "size": int(size), "sha256": sha256}, directory)


def tool_version(path: pathlib.Path) -> str:
    env = os.environ.copy()
    env.pop("LD_LIBRARY_PATH", None)
    return subprocess.check_output([path, "--version"], env=env, text=True).strip()


def build_darwin(stage: pathlib.Path) -> None:
    with tempfile.TemporaryDirectory(prefix="hirsel-llvm-") as raw:
        scratch = pathlib.Path(raw)
        tree = scratch / "tree"
        with tarfile.open(fetch_built("darwin_llvm", scratch)) as archive:
            archive.extractall(tree, filter="data")
        place_tree(tree, stage)
        records = lock_records()
        sha256, size, url = records["darwin_clang"]
        (version,) = records["llvm_version"]
        major = version.split(".", 1)[0]
        name = url.rsplit("/", 1)[-1]
        prefix = name.removesuffix(".tar.xz")
        release = fetch({"name": name, "urls": [url], "size": int(size), "sha256": sha256}, scratch)
        tools = (f"{prefix}/bin/clang-{major}", f"{prefix}/bin/lld")
        resources = f"{prefix}/lib/clang/{major}"
        with tarfile.open(release, mode="r|xz") as archive:
            members = (member for member in archive
                       if member.name in tools or member.name.startswith(resources + "/"))
            archive.extractall(scratch, members=members, filter="data")
        place(scratch / tools[0], stage / "bin/clang")
        place(scratch / tools[1], stage / "bin/ld64.lld")
        place_tree(scratch / resources, stage / "lib/clang" / major)
    for name in ("clang", "ld64.lld", "ld.lld", "llvm-config", "llvm-ar", "llvm-objdump"):
        tool_version(stage / "bin" / name)


def install_headers(stage: pathlib.Path, target: str, scratch: pathlib.Path) -> None:
    sys.path.insert(0, str(pathlib.Path(__file__).with_name("native-toolchain")))
    from deb_unpack import unpack_deb

    headers = scratch / "headers"
    package_arch = {"aarch64-unknown-linux-gnu": "arm64", "x86_64-unknown-linux-gnu": "amd64"}[target]
    pins = [json.loads(CXX_LOCK.read_text())[target]]
    kit = json.loads(NATIVE_LOCK.read_text())["link_kit"]
    for component in ("glibc-dev", "linux-headers"):
        pin = kit[f"{component}:{package_arch}"]
        pins.append(dict(pin, name=pin["url"].rsplit("/", 1)[-1], urls=[pin["url"]]))
    for pin in pins:
        unpack_deb(fetch(pin, scratch), headers, rooted_links=True)
    place_tree(headers / "usr/include", stage / "sysroot/usr/include")


def build_linux(stage: pathlib.Path, target: str) -> None:
    with tempfile.TemporaryDirectory(prefix="hirsel-llvm-") as raw:
        scratch = pathlib.Path(raw)
        bootstrap = scratch / "bootstrap"
        suffix = "" if target.startswith("x86_64-") else "_aarch64"
        with tarfile.open(fetch_built("bootstrap_llvm" + suffix, scratch)) as archive:
            archive.extractall(bootstrap, filter="data")
        place_tree(bootstrap, stage)
        linker = fetch_built("static_lld" + suffix, scratch)
        linker.chmod(0o755)
        place(linker, stage / "bin/ld.lld")
        place(linker, stage / "bin/lld")
        place(fetch_built("engine_llvm" + suffix, scratch), stage / product.llvm_engine(HOSTS[target]))
        install_headers(stage, target, scratch)
    for name in ("clang", "clang++", "llvm-ar"):
        wrapper = stage / "bin" / f"hirsel-{name}"
        wrapper.write_text(WRAPPER % name, encoding="utf-8")
        wrapper.chmod(0o755)
    if target != LINUX_TARGET:
        return
    for name in ("clang", "llvm-ar", "llvm-objcopy", "llvm-objdump", "llvm-config"):
        tool_version(stage / "bin" / name)


def build(stage: pathlib.Path, wanted: dict) -> None:
    stage.mkdir()
    if DARWIN:
        build_darwin(stage)
    else:
        build_linux(stage, wanted["target"])
    missing = [path for path in required(wanted["target"]) if not (stage / path).exists()]
    if missing:
        raise SystemExit("LLVM tree omits required paths: " + ", ".join(missing))
    (stage / RECEIPT).write_text(json.dumps(wanted, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def install(output: pathlib.Path, wanted: dict) -> None:
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".hirsel-llvm-", dir=output.parent) as raw:
        stage = pathlib.Path(raw) / "llvm-files"
        if not bootstrap_store.materialize(ROOT, "llvm", wanted, lambda tree: build(tree, wanted), stage,
                                           private=True):
            build(stage, wanted)
        old = output.with_name(output.name + ".old")
        if old.exists():
            shutil.rmtree(old)
        if output.exists():
            output.rename(old)
        stage.rename(output)
        if old.exists():
            shutil.rmtree(old)


def trees(output):
    native = product.host_target(HOSTS)
    receipt = identity()
    yield output, receipt
    if DARWIN or output != DEFAULT_OUTPUT:
        return
    for target, host in HOSTS.items():
        if target != native and host["platform"].startswith("Linux-"):
            yield output.with_name("llvm-files-" + target), dict(receipt, target=target)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--output", type=pathlib.Path, default=DEFAULT_OUTPUT)
    args = parser.parse_args()
    for output, wanted in trees(args.output):
        if current(output, wanted):
            continue
        if args.check:
            print(f"Buck2 LLVM tree is missing or stale: {output}", file=sys.stderr)
            return 1
        install(output, wanted)
        if not current(output, wanted):
            raise SystemExit(f"installed LLVM tree did not pass its receipt check: {output}")
        print(f"installed LLVM for {wanted['target']}: {output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
