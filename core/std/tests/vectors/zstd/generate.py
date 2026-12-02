#!/usr/bin/env python3
"""Print the checked-in Zstandard vectors as Hirsel. --refresh runs zstd."""
import argparse
import json
from pathlib import Path
import random
import subprocess
import tempfile

CORPUS = Path(__file__).with_name("reference.json")
CORPUS_DIR = Path(__file__).with_name("corpus")
CORPUS_FILES = ("api.json", "prose.txt", "source.txt")
# Reference-decoded frames produced by std.zstd.encode and verified with zstd 1.5.7 -d on bazelbox-03.
ENCODED_FIXTURES = (
    (0, 1, "fixture-l1.zst"),
    (1, 3, "fixture-l3.zst"),
    (2, 9, "fixture-l9.zst"),
    (1, 19, "fixture-l19.zst"),
)
# Upstream facebook/zstd (a0f279f, BSD-3-Clause) tests/golden-{compression,decompression,decompression-errors}.
GOLDEN_DIR = Path(__file__).with_name("golden")
GOLDEN_COMPRESSION = (
    "http",
    "huffman-compressed-larger",
    "large-literal-and-match-lengths",
    "PR-3517-block-splitter-corruption-test",
)
# Decoded byte lengths and SHA-256 hashes measured with zstd 1.5.7 -d on bazelbox-03.
GOLDEN_DECOMPRESSION = (
    ("block-128k.zst", 131068, "672003418993584239ec5c79232de911699178ad820cd3ca9779abbfe7f7ba7d"),
    ("empty-block.zst", 0, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
    ("rle-first-block.zst", 1048576, "30e14955ebf1352266dc2ff8067e68104607e750abb9d3b36582b8af909fcb58"),
    ("zeroSeq_2B.zst", 13, "03ba204e50d126e4674c005e04d82e84c21366780af1f43bd54a37816b6ab340"),
)
GOLDEN_DECOMPRESSION_ERRORS = (
    "off0.bin.zst",
    "truncated_huff_state.zst",
    "zeroSeq_extraneous.zst",
)


def zstd(*args, data):
    return subprocess.run(["zstd", "-q", *args], input=data, capture_output=True, check=True).stdout


def refresh():
    rng = random.Random(0x8878)
    phrase = b"window block sequence offset standard content checksum "
    binary = rng.randbytes(73)
    text = bytes(rng.choices(b"abcdefghijklmnopqrstuvwxyz ", range(1, 28), k=640))
    inputs = [b"", b"x", binary, text, phrase * 9]
    frames = []
    for level in range(1, 20):
        original = (level - 1) % len(inputs)
        plain = inputs[original]
        packed = zstd("-c", f"-{level}", f"--stream-size={len(plain)}", "--check", data=plain)
        assert zstd("-dc", data=packed) == plain
        frames.append([original, 0, packed.hex()])

    long_frame = zstd("-c", "-3", "--long=23", "--no-content-size", "--check", data=inputs[4])
    descriptor, window = long_frame[4:6]
    assert not descriptor & 32 and window >> 3 == 13
    frames.append([4, 0, long_frame.hex()])
    frames.append([4, 0, (bytes.fromhex("502a4d1803000000") + b"abc" + long_frame).hex()])

    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        samples = []
        for i in range(70):
            path = root / f"sample-{i:03}.txt"
            path.write_bytes((phrase + f"record={i} field={i*i} ".encode()) * 6)
            samples.append(str(path))
        formatted = root / "formatted"
        subprocess.run(
            ["zstd", "-q", "--train", "--maxdict=512", "--dictID=717003",
             "-o", str(formatted), *samples],
            capture_output=True, check=True,
        )
        raw = root / "raw"
        raw.write_bytes(phrase * 9)
        dictionaries = [formatted.read_bytes().hex(), raw.read_bytes().hex()]
        for index, dictionary in enumerate([formatted, raw], 1):
            packed = zstd("-c", "-3", "-D", str(dictionary), "--check", data=inputs[4])
            assert zstd("-dc", "-D", str(dictionary), data=packed) == inputs[4]
            frames.append([4, index, packed.hex()])
        packed = zstd("-c", "-3", "-D", str(formatted), "--no-dictID", "--check", data=inputs[4])
        assert packed[4] & 3 == 0
        assert zstd("-dc", "-D", str(formatted), data=packed) == inputs[4]
        frames.append([4, 1, packed.hex()])

    corpus = dict(inputs=[x.hex() for x in inputs], frames=frames, dictionaries=dictionaries)
    CORPUS.write_text(json.dumps(corpus, indent=2) + "\n")


def literal(hex_bytes):
    return 'b"' + "".join(
        fr"\x{hex_bytes[at:at + 2]}" for at in range(0, len(hex_bytes), 2)
    ) + '"'


def bytes_literal(raw):
    parts = ['b"']
    for b in raw:
        if 32 <= b <= 126 and b not in (34, 92):
            parts.append(chr(b))
        else:
            parts.append(f"\\x{b:02x}")
    parts.append('"')
    return "".join(parts)


def emit_chunked_bytes(raw, name):
    print(f"    let mut {name}: Bytes = list.with_capacity({len(raw)})")
    for at in range(0, len(raw), 4096):
        print(f"    list.append(mut {name}, {bytes_literal(raw[at:at + 4096])})")
    print(f"    list.push(mut items, take {name})")


def emit():
    corpus = json.loads(CORPUS.read_text())
    for name in ["inputs", "dictionaries"]:
        print(f"fn {name}() -> List[Bytes] {{")
        print("    let mut items: List[Bytes] = list.new()")
        for value in corpus[name]:
            print(f"    list.push(mut items, {literal(value)})")
        print("    take items\n}")
    print("fn references() -> List[(u64, u64, Bytes)] {")
    print("    let mut items: List[(u64, u64, Bytes)] = list.new()")
    for original, dictionary, packed in corpus["frames"]:
        print(f"    list.push(mut items, ({original}u64, {dictionary}u64, {literal(packed)}))")
    print("    take items\n}")
    print("fn corpus() -> List[Bytes] {")
    print("    let mut items: List[Bytes] = list.new()")
    for idx, filename in enumerate(CORPUS_FILES):
        emit_chunked_bytes((CORPUS_DIR / filename).read_bytes(), f"file_{idx}")
    print("    take items\n}")
    print("fn encoded_fixtures() -> List[(u64, u8, Bytes)] {")
    print("    let mut items: List[(u64, u8, Bytes)] = list.new()")
    for idx, (corpus_idx, level, filename) in enumerate(ENCODED_FIXTURES):
        raw = (CORPUS_DIR / filename).read_bytes()
        name = f"fix_{idx}"
        print(f"    let mut {name}: Bytes = list.with_capacity({len(raw)})")
        for at in range(0, len(raw), 4096):
            print(f"    list.append(mut {name}, {bytes_literal(raw[at:at + 4096])})")
        print(f"    list.push(mut items, ({corpus_idx}u64, {level}u8, take {name}))")
    print("    take items\n}")
    print("fn golden_compression() -> List[Bytes] {")
    print("    let mut items: List[Bytes] = list.new()")
    for idx, filename in enumerate(GOLDEN_COMPRESSION):
        emit_chunked_bytes((GOLDEN_DIR / "compression" / filename).read_bytes(), f"gc_{idx}")
    print("    take items\n}")
    print("fn golden_decompression() -> List[(u64, String, Bytes)] {")
    print("    let mut items: List[(u64, String, Bytes)] = list.new()")
    for idx, (filename, dec_len, sha) in enumerate(GOLDEN_DECOMPRESSION):
        raw = (GOLDEN_DIR / "decompression" / filename).read_bytes()
        name = f"gd_{idx}"
        print(f"    let mut {name}: Bytes = list.with_capacity({len(raw)})")
        for at in range(0, len(raw), 4096):
            print(f"    list.append(mut {name}, {bytes_literal(raw[at:at + 4096])})")
        print(f'    list.push(mut items, ({dec_len}u64, string.from("{sha}"), take {name}))')
    print("    take items\n}")
    print("fn golden_decompression_errors() -> List[Bytes] {")
    print("    let mut items: List[Bytes] = list.new()")
    for filename in GOLDEN_DECOMPRESSION_ERRORS:
        raw = (GOLDEN_DIR / "decompression-errors" / filename).read_bytes()
        print(f"    list.push(mut items, {bytes_literal(raw)})")
    print("    take items\n}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--refresh", action="store_true")
    if parser.parse_args().refresh:
        refresh()
    else:
        emit()
