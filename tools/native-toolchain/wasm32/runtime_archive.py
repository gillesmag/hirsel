"""Build the freestanding compute runtime and its pinned LLVM support."""
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
UNITS = ("float", "sha", "crc", "xxh3", "argon2", "verify", "net_class")


def build(tree, tools, output):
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
        members = []
        for name in UNITS:
            member = work / (name + ".bc")
            subprocess.run([
                tools / "clang", "--driver-mode=g++", *flags, "-std=c++17", "-fno-exceptions", "-fno-rtti",
                "-I", ".", "-I", tree / "libc", f"-ffile-prefix-map={tree}=llvm", name + ".cpp", "-o", member,
            ], check=True, env=env, cwd=HERE)
            members.append(member)
        for name in ("multi3", "ashlti3", "lshrti3"):
            member = work / (name + ".bc")
            subprocess.run([
                tools / "clang", *flags, name + ".c",
                "-o", member,
            ], check=True, env=env, cwd=tree / "compiler-rt/lib/builtins")
            members.append(member)
        archive = work / output.name
        subprocess.run([tools / "llvm-ar", "rcsD", archive, *members], check=True, env=env)
        archive.replace(output)
