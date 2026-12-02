"""Build the freestanding compute runtime and its pinned LLVM support."""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
UNITS = ("float", "sha", "crc", "xxh3", "argon2", "verify", "net_class")

RUNTIME_SOURCE_PREFIXES = ("libc/", "compiler-rt/lib/builtins/")
RUNTIME_SOURCE_FILES = frozenset({
    "llvm/LICENSE.TXT",
    "lld/LICENSE.TXT",
    "libc/LICENSE.TXT",
    "compiler-rt/LICENSE.TXT",
})

def fetch(path, url, checksum):
    if not path.exists():
        with tempfile.TemporaryDirectory(dir=path.parent) as staging:
            candidate = Path(staging) / path.name
            with urllib.request.urlopen(url, timeout=120) as response, candidate.open("wb") as output:
                shutil.copyfileobj(response, output)
            verify(candidate, checksum)
            candidate.replace(path)
    else:
        verify(path, checksum)


def verify(path, checksum, size=None):
    if size is not None and path.stat().st_size != size:
        raise SystemExit(f"{path}: byte size differs from the pinned build input")
    with path.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != checksum:
            raise SystemExit(f"{path}: SHA-256 differs from the pinned build input")


def extract_source(archive, extracted, *, full):
    """Extract the full LLVM tree (for Bazel wasm-ld builds) or only the ~28 MiB
    guest-runtime headers, builtins and licenses needed when wasm-ld is pinned."""
    with tarfile.open(archive) as tar:
        if full:
            tar.extractall(extracted, filter="tar")
            return
        for member in tar:
            parts = member.name.split("/", 1)
            relative = parts[1] if len(parts) > 1 else ""
            if relative in RUNTIME_SOURCE_FILES or relative.startswith(RUNTIME_SOURCE_PREFIXES):
                tar.extract(member, extracted, filter="tar")


def build(tree, tools, output, jobs=1):
    tools, tree, output = tools.resolve(), tree.resolve(), output.resolve()
    flags = [
        "--no-default-config", "--target=wasm32-unknown-unknown", "-mcpu=mvp", "-mbulk-memory",
        "-msign-ext", "-mnontrapping-fptoint", "-ffreestanding", "-ffp-contract=off",
        "-Oz", "-flto=full", "-c",
    ]
    # Clang records the source argument in LTO bitcode. Compile from each
    # source directory so checkout and extraction paths never enter a member.
    env = {"TMPDIR": str(output.parent)}
    if sys.platform == "linux":
        env["LD_LIBRARY_PATH"] = str(tools.parent / "lib")
    with tempfile.TemporaryDirectory(dir=output.parent) as scratch:
        work = Path(scratch)
        commands = []
        members = []
        for name in UNITS:
            member = work / (name + ".bc")
            commands.append(([
                tools / "clang", "--driver-mode=g++", *flags, "-std=c++17", "-fno-exceptions", "-fno-rtti",
                "-I", ".", "-I", tree / "libc", f"-ffile-prefix-map={tree}=llvm", name + ".cpp", "-o", member,
            ], HERE))
            members.append(member)
        for name in ("multi3", "ashlti3", "lshrti3"):
            member = work / (name + ".bc")
            commands.append(([
                tools / "clang", *flags, name + ".c",
                "-o", member,
            ], tree / "compiler-rt/lib/builtins"))
            members.append(member)
        def compile_member(command):
            args, cwd = command
            subprocess.run(args, check=True, env=env, cwd=cwd)

        with ThreadPoolExecutor(jobs) as pool:
            list(pool.map(compile_member, commands))
        archive = work / output.name
        subprocess.run([tools / "llvm-ar", "rcsD", archive, *members], check=True, env=env)
        archive.replace(output)
