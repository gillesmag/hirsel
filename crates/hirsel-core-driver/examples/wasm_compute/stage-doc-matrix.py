#!/usr/bin/env python3
"""Stage the existing Wasm laws with the pinned Doc package."""
from pathlib import Path
import re
import struct
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
sys.path.insert(0, str(ROOT / "tools/tests"))
from library_root import library_root

sys.path.insert(0, str(ROOT / "tools/toolchain-dist"))
from compute_smoke import doc_binding


def native_frames(golden):
    data = golden.read_bytes()
    at = 0
    literals = []
    for _ in range(4):
        length, = struct.unpack_from("<I", data, at)
        end = at + 4 + length
        if not length or end > len(data):
            raise ValueError("invalid native Doc golden")
        literals.append('b"' + ''.join(f'\\x{byte:02x}' for byte in data[at:end]) + '"')
        at = end
    if at != len(data):
        raise ValueError("extra native Doc golden bytes")
    return ("\nfn native_doc_frames() -> (Bytes, Bytes, Bytes, Bytes) {\n    (" +
            ", ".join(literals) + ")\n}\n")


def stage(work, golden):
    manifest = Path("wasm_laws/hirsel.hcfg")
    source = (ROOT / "core/programs" / manifest).read_text()
    source, count = re.subn(
        r'^(        \("matrix_law\.hirsel", "matrix_law"\),)$',
        r'\1\n        ("docs.hirsel", "docs"),',
        source,
        flags=re.M,
    )
    assert count == 1, count
    source = source.replace('    dependencies: [\n',
                            '    dependencies: [\n' + doc_binding() + '\n', 1)
    docs = (HERE / "docs.hirsel").read_text()
    if golden is not None:
        docs += "\n" + (HERE / "doc_law.hirsel").read_text() + native_frames(golden)
    libraries = library_root(work, ("wasm_laws", "checkbox_rules", "wasm_numbers"), {
        str(manifest): source, "wasm_laws/docs.hirsel": docs,
    })
    return libraries / "programs/wasm_laws"


if __name__ == "__main__":
    print(stage(Path(sys.argv[1]), Path(sys.argv[2]) if len(sys.argv) == 3 else None))
