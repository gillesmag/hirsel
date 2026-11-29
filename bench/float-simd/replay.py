"""Compare compiled legalization probes to words.jsonl. No float arithmetic in the caller."""
import argparse
from collections import Counter
import ctypes as c
import json
from pathlib import Path


def replay(library, corpus, clif):
    counts = Counter()
    for line in corpus.read_text().splitlines():
        row = json.loads(line)
        op = row["op"]
        width, n = map(int, row["shape"][1:].split("x"))
        lanes = 128 // width if clif else n
        if op == "from_int" and row["integer"] == "u64" and width == 64:
            op = "from_u64"
        if op not in ("mul_add", "mul_then_add", "lt", "select", "shuffle", "from_u64"):
            continue
        if op == "shuffle":
            if n != lanes or row["indices"] != [2*n-1, *range(1,n)]:
                continue
        typ = c.c_uint64 if width == 64 else c.c_uint32
        suffix = str(width) if clif else f"{width}x{n}"
        names = [op + suffix]
        if clif and op == "from_u64":
            names.append("from_u64_lanes" + suffix)
        for name in names:
            call = getattr(library, name)
            call.argtypes = [c.c_void_p] * 4
            call.restype = None
            for offset in range(0, n, lanes):
                packet = typ * lanes
                args = [packet(*(int(w,16) for w in arg[offset:offset+lanes])) for arg in row["args"]]
                while len(args) < 3:
                    args.append(packet())
                output = packet(*([0x45] * lanes))
                call(*args, output)
                actual = [f"{v:0{width // 4}x}" for v in output]
                expected = row["want"][offset:offset+lanes]
                if actual != expected:
                    raise ValueError((name, row, offset, actual, expected))
                counts[(row["shape"],name)] += lanes
    for key, count in sorted(counts.items()):
        print(*key, count)
    print("lane words", sum(counts.values()))


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("library", type=Path)
    p.add_argument("corpus", type=Path)
    p.add_argument("--clif", action="store_true")
    args = p.parse_args()
    replay(c.CDLL(str(args.library.resolve())), args.corpus, args.clif)
