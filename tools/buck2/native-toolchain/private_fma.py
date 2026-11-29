"""Extract the two baseline software bodies and their constants from the pinned x86 Rust compiler-builtins archive."""
from pathlib import Path
import argparse
import subprocess
import tempfile


def run(*args):
    return subprocess.check_output(args)


def extract(archive, output, tool_dir):
    ar = tool_dir / "llvm-ar"
    nm = tool_dir / "llvm-nm"
    objcopy = tool_dir / "llvm-objcopy"
    hits = {}
    for line in run(nm, "-A", "--defined-only", archive).decode().splitlines():
        if " t " in line:
            sym = line.rsplit(" ", 1)[-1]
            if "compiler_builtins" in sym and "libm_math4arch3x863fma" in sym and sym.endswith(("fma_fallback", "fmaf_fallback")):
                name = "fmaf" if sym.endswith("fmaf_fallback") else "fma"
                member = line.removeprefix(str(archive) + ":").split(":", 1)[0]
                if name in hits:
                    raise ValueError(f"duplicate software body for {name}")
                hits[name] = (member, sym)
    if set(hits) != {"fma", "fmaf"}:
        raise ValueError("runtime lacks the expected software FMA bodies")
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        objects = []
        for name, (member, sym) in hits.items():
            whole, section, renamed = [tmp / (name + ext) for ext in (".o", ".part", ".public")]
            whole.write_bytes(run(ar, "p", archive, member))
            text = ".text." + sym
            run(objcopy, "--only-section=" + text, "--only-section=.rela" + text,
                "--only-section=.rodata*", "--redefine-sym", sym + "=" + name,
                whole, section)
            run(objcopy, "--globalize-symbol=" + name, section, renamed)
            objects.append(renamed)
        run(tool_dir / "ld.lld", "-r", *objects, "-o", output)
        if run(nm, "-u", output).strip():
            raise ValueError("baseline helper requires another symbol")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("runtime", type=Path)
    p.add_argument("output", type=Path)
    p.add_argument("llvm_bin", type=Path)
    args = p.parse_args()
    extract(args.runtime, args.output, args.llvm_bin)
