#!/usr/bin/env python3
"""Unpack verified Buck2 downloads, resolving symlinks before they enter the CAS."""
from pathlib import Path
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile


def copy_tree(source, destination):
    shutil.copytree(source, destination, symlinks=False, dirs_exist_ok=True)


def normalize_links(tree):
    # Debian's usr-merged runtime packages can contain absolute /lib links.
    # Resolve them inside the archive namespace, never against the unpack host.
    for name in ("lib", "lib64"):
        if (tree / "usr" / name).is_dir() and not (tree / name).exists():
            (tree / name).symlink_to("usr/" + name)
    for source in tree.rglob("*"):
        if source.is_symlink():
            target = source.readlink()
            if target.is_absolute():
                source.unlink()
                source.symlink_to(os.path.relpath(tree / str(target).lstrip("/"), source.parent))
            if not source.resolve().is_relative_to(tree):
                raise ValueError(f"archive link escapes its root: {source}")


def place_runtime_debug(output):
    # Valgrind searches the ELF's adjacent .debug/ directory by .gnu_debuglink.
    # A global extra-debuginfo prefix cannot locate a relocated object's symbols.
    for library in (output / "lib/x86_64-linux-gnu").glob("*.so*"):
        if not library.is_file():
            continue
        notes = subprocess.check_output(["readelf", "-n", library], text=True, env={"PATH": "/usr/bin:/bin", "LC_ALL": "C"})
        identity = re.search(r"Build ID: ([0-9a-f]+)", notes)
        if not identity:
            continue
        build_id = identity[1]
        debug = output / "lib/debug/.build-id" / build_id[:2] / (build_id[2:] + ".debug")
        if not debug.is_file():
            continue
        section = subprocess.check_output(["readelf", "--string-dump=.gnu_debuglink", library], env={"PATH": "/usr/bin:/bin", "LC_ALL": "C"})
        # readelf also prints the binary CRC after the filename; it need not be UTF-8.
        link = re.search(rb"\[\s*0\]\s+(\S+)", section)
        if not link:
            raise ValueError(f"no debuglink for {library}")
        adjacent = library.parent / ".debug" / link[1].decode("ascii")
        adjacent.parent.mkdir(exist_ok=True)
        shutil.copyfile(debug, adjacent)


def unpack(kind, output, archives, linker=None):
    from deb_unpack import unpack_deb

    with tempfile.TemporaryDirectory(prefix="hirsel-native-unpack-") as scratch:
        tree = Path(scratch)
        if kind == "glibc-floor":
            # Each release's loader and libraries, as `<triple>/`.
            for archive in archives:
                release = tree / Path(archive).name
                unpack_deb(archive, release, rooted_links=True)
                (libraries,) = (release / "lib").glob("*-linux-gnu")
                triple = libraries.name.replace("-linux-gnu", "-unknown-linux-gnu")
                copy_tree(libraries, output / triple)
            return
        if kind == "arm":
            with tarfile.open(archives[0]) as archive:
                archive.extractall(tree, filter="tar")
            copy_tree(next(tree.iterdir()), output)
            return
        if kind == "llvm":
            with tarfile.open(archives[0]) as archive:
                archive.extractall(tree, filter="data")
            copy_tree(tree, output)
            shutil.copyfile(linker, output / "bin/ld.lld")
            (output / "bin/ld.lld").chmod(0o755)
            wrapper = output / "bin/hirsel-clang"
            wrapper.write_text('#!/bin/sh\ntree="$(cd "$(dirname "$0")/.." && pwd)"\nLD_LIBRARY_PATH="$tree/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" exec "$tree/bin/clang" --ld-path="$tree/bin/ld.lld" "$@"\n')
            wrapper.chmod(0o755)
            return
        for archive in archives:
            unpack_deb(archive, tree, rooted_links=True)
        normalize_links(tree)
        if kind == "glibc-sysroot":
            for unwind in (tree / "lib").glob("*-linux-gnu/libgcc_s.so.1"):
                unwind.with_suffix("").symlink_to(unwind.name)
            # GCC also installs development symlinks for separately packaged
            # libraries such as libasan. Those runtimes are outside this sysroot.
            for path in (tree / "usr/lib/gcc").glob("*/*/*.so"):
                if path.is_symlink() and not path.exists():
                    path.unlink()
            for name in ("lib", "lib64", "usr/include", "usr/lib"):
                if (tree / name).is_dir():
                    copy_tree(tree / name, output / name)
        elif kind == "arm-std-vm":
            for name in ("bin/busybox", "usr/bin/qemu-system-aarch64"):
                (output / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(tree / name, output / name)
            copy_tree(tree / "usr/lib/x86_64-linux-gnu", output / "usr/lib/x86_64-linux-gnu")
            (output / "boot").mkdir()
            kernel, = (tree / "boot").glob("vmlinuz-*")
            shutil.copy2(kernel, output / "boot" / kernel.name)
        elif kind == "qemu":
            output.mkdir()
            for name in ("qemu-aarch64", "qemu-x86_64"):
                shutil.copy2(tree / "usr/bin" / name, output / name)
        elif kind == "git":
            # Ubuntu noble's git: the program, the helpers it runs from its exec
            # path and its init templates. It links the image's libc, zlib and pcre2.
            (output / "bin").mkdir(parents=True)
            shutil.copy2(tree / "usr/bin/git", output / "bin/git")
            copy_tree(tree / "usr/lib/git-core", output / "libexec/git-core")
            copy_tree(tree / "usr/share/git-core/templates", output / "share/git-core/templates")
        elif kind == "valgrind":
            copy_tree(tree / "usr", output)
            place_runtime_debug(output)
        else:
            raise ValueError(kind)


if __name__ == "__main__":
    linker = [a.removeprefix("--linker=") for a in sys.argv[3:] if a.startswith("--linker=")]
    unpack(sys.argv[1], Path(sys.argv[2]), [a for a in sys.argv[3:] if not a.startswith("--linker=")], *linker)
