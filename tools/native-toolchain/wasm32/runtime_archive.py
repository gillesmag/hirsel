"""Compile the guest math runtime from the compute kit's verified LLVM sources."""
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent


def build(tree, tools, output):
    flags = [
        "--target=wasm32-unknown-unknown", "-mcpu=mvp", "-mbulk-memory",
        "-msign-ext", "-mnontrapping-fptoint", "-ffreestanding", "-ffp-contract=off",
        "-Oz", "-flto", "-c",
    ]
    with tempfile.TemporaryDirectory(dir=output.parent) as scratch:
        work = Path(scratch)
        math = work / "float.bc"
        subprocess.run([
            tools / "clang++", *flags, "-std=c++17", "-fno-exceptions", "-fno-rtti",
            "-I", HERE, "-I", tree / "libc", HERE / "float.cpp", "-o", math,
        ], check=True)
        members = [math]
        for name in ("multi3", "ashlti3", "lshrti3"):
            member = work / (name + ".bc")
            subprocess.run([
                tools / "clang", *flags, tree / "compiler-rt/lib/builtins" / (name + ".c"),
                "-o", member,
            ], check=True)
            members.append(member)
        archive = work / output.name
        subprocess.run([tools / "llvm-ar", "rcsD", archive, *members], check=True)
        archive.replace(output)
