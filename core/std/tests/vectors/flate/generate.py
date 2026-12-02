#!/usr/bin/env python3
"""Print the checked-in codec vectors as Hirsel. --refresh uses gzip and zlib.

The infcover rows port the inflate cases of madler/zlib test/infcover.c
(commit a28e8d5acad59823917e4e556a87584a803ac15e, zlib licence, see
zlib-LICENSE). Each row keeps the upstream input bytes; its verdict and
decoded bytes come from Python's zlib, and --refresh asserts that verdict
against the one infcover.c states. The multi-member rows follow the GNU gzip
tests stdin, mixed, memcpy-abuse and trailing-nul (commit
3c44961ec300520b115a9055c30c1169bd29273e), rebuilt with the gzip CLI; their
expected bytes come from Python's gzip module.
"""
import argparse
import gzip
import hashlib
import json
from pathlib import Path
import random
import subprocess
import zlib

CORPUS = Path(__file__).with_name("reference.json")
CORPUS_DIR = Path(__file__).with_name("corpus")
# 4 KiB of English prose and 4 KiB of JSON text for the ratio floor.
TEXTS = ("english.txt", "data.json")
# std.flate.encode output for (text, level) in zlib format, checked in and verified
# by refresh with Python zlib.decompress against the text.
STD_FIXTURES = tuple((text, level) for text in range(2) for level in (1, 6, 9))

# Verdicts shared with flate.hirsel: 0 stream end, 1 needs more input,
# 2 Corrupt, 3 Header, 4 Checksum.
HEADER_ERRORS = ("unknown compression method", "unknown header flags set", "header crc mismatch",
                 "incorrect header check", "Error 2 while")
CHECKSUM_ERRORS = ("incorrect data check", "incorrect length check")

LONG_CODES = (
    "ed ef d1 92 24 49 92 24 cb 7e 2b 5e 16 35 8f ec ff ff 0 2a 80 79 d9 "
    "87 f3 9 f7 22 1d 96 55 1b 8f ce 5b fe 7f bb f7 fd fe fe fd ef bf ff "
    "df ff fd 7f ff cf ff f7 ff e1 ff f9 7f fc 7f fc 1f fe ff ff bf ff ff "
    "ff c0 ff fc ff e0 bf ff 80 0")
WIN12 = (
    "4b 4c 4a 4e 49 4d 4b cf c8 cc ca ce c9 cd cb 2f 28 2c 2a 2e 29 2d 2b "
    "af a8 ac 1a 95 19 d 9b d1 b0 1a d ab d1 b0 1a d ab d1 b0 1a 75 c3 68 "
    "58 8d 86 d5 68 cc 8f 86 d5 68 58 8d 86 d5 68 58 8d 86 d5 68 58 8d 86 "
    "db 68 58 8d c6 d5 68 58 8d 96 d3 a3 61 35 1a 56 a3 ad ae d1 b0 1a f5 "
    "e9 68 58 8d 86 ee 68 58 8d 86 d5 68 df 7d 34 ac 46 d3 e1 68 58 8d ba "
    "6d 34 ac 46 c3 6a 34 45 8c 86 d5 68 6b 66 34 ac 46 5b e6 a3 61 35 1a "
    "56 a3 e1 39 1a 56 a3 71 38 1a 56 a3 f1 3b 1a 56 a3 61 35 5a 5a 8f 86 "
    "d5 68 8 8c 86 55 6a 5e a 0")
WIN9 = (
    "4b 4c 4a 4e 49 4d 4b cf c8 cc ca ce c9 cd cb 2f 28 2c 2a 2e 29 2d 2b "
    "af a8 ac 1a 95 19 5 a3 61 35 1a e7 a3 76 8c a2 d1 f8 1f d 83 51 38 "
    "1a 1f a3 8a 46 63 70 94 1e d cc d4 bc 14 0")

# (infcover.c id, input, std format, upstream verdict: "end", "more" or "error").
# Format 0 is raw deflate with its 32 KiB window: the rows infcover.c runs at
# raw window bits 8, 9 or 12 reach the same verdict at 15, which refresh asserts.
# The first inflate() call's Z_OK only says the output buffer filled; "more"
# rows are those zlib leaves waiting for input after all of it.
# Not ported: "bad zlib window size" and "bad window size" configure an
# inflate window, which std decoders do not take; inflatePrime, inflateSync,
# inflateSetDictionary, inflateCopy, inflateBack and the memory-limit cases
# exercise zlib APIs std has no counterpart for. "invalid block type" ("6"),
# "stored" and "too many length or distance symbols" ("fc 0 0") duplicate
# hostile_decode and differential_decode.
INFCOVER = (
    ("force window allocation", "63 0", 0, "more"),
    ("force window replacement", "63 18 5", 0, "more"),
    ("force split window update", "63 18 68 30 d0 0 0", 0, "end"),
    ("use fixed blocks", "3 0", 0, "end"),
    ("bad gzip method", "1f 8b 0 0", 2, "error"),
    ("bad gzip flags", "1f 8b 8 80", 2, "error"),
    ("bad zlib method", "77 85", 1, "error"),
    ("set window size from header", "8 99", 1, "more"),
    ("check adler32", "78 9c 63 0 0 0 1 0 1", 1, "end"),
    ("bad header crc", "1f 8b 8 1e 0 0 0 0 0 0 1 0 0 0 0 0 0", 2, "error"),
    ("check gzip length", "1f 8b 8 2 0 0 0 0 0 0 1d 26 3 0 0 0 0 0 0 0 0 0", 2, "end"),
    ("bad zlib header check", "78 90", 1, "error"),
    ("need dictionary", "8 b8 0 0 0 1", 1, "error"),
    ("compute adler32", "78 9c 63 0", 1, "more"),
    ("invalid stored block lengths", "0 0 0 0 0", 0, "error"),
    ("invalid code lengths set", "4 0 fe ff", 0, "error"),
    ("invalid bit length repeat", "4 0 24 49 0", 0, "error"),
    ("invalid bit length repeat", "4 0 24 e9 ff ff", 0, "error"),
    ("invalid code -- missing end-of-block", "4 0 24 e9 ff 6d", 0, "error"),
    ("invalid literal/lengths set", "4 80 49 92 24 49 92 24 71 ff ff 93 11 0", 0, "error"),
    ("invalid distances set", "4 80 49 92 24 49 92 24 f b4 ff ff c3 84", 0, "error"),
    ("invalid literal/length code", "4 c0 81 8 0 0 0 0 20 7f eb b 0 0", 0, "error"),
    ("invalid distance code", "2 7e ff ff", 0, "error"),
    ("invalid distance too far back", "c c0 81 0 0 0 0 0 90 ff 6b 4 0", 0, "error"),
    ("incorrect data check", "1f 8b 8 0 0 0 0 0 0 0 3 0 0 0 0 1", 2, "error"),
    ("incorrect length check", "1f 8b 8 0 0 0 0 0 0 0 3 0 0 0 0 0 0 0 0 1", 2, "error"),
    ("pull 17", "5 c0 21 d 0 0 0 80 b0 fe 6d 2f 91 6c", 0, "end"),
    ("long code", "5 e0 81 91 24 cb b2 2c 49 e2 f 2e 8b 9a 47 56 9f fb fe ec d2 ff 1f", 0, "end"),
    ("length extra", "ed c0 1 1 0 0 0 40 20 ff 57 1b 42 2c 4f", 0, "end"),
    ("long distance and extra",
     "ed cf c1 b1 2c 47 10 c4 30 fa 6f 35 1d 1 82 59 3d fb be 2e 2a fc f c", 0, "end"),
    ("window end", "ed c0 81 0 0 0 0 80 a0 fd a9 17 a9" + " 0" * 32 + " 6", 0, "end"),
    ("inflate_fast TYPE return", "2 8 20 80 0 3 0", 0, "end"),
    ("window wrap", "63 18 5 40 c 0", 0, "end"),
    ("fast length extra bits", "e5 e0 81 ad 6d cb b2 2c c9 01 1e 59 63 ae 7d ee fb 4d fd b5 35 41 68"
     " ff 7f 0f 0 0 0", 0, "error"),
    ("fast distance extra bits", "25 fd 81 b5 6d 59 b6 6a 49 ea af 35 6 34 eb 8c b9 f6 b9 1e ef 67 49"
     " 50 fe ff ff 3f 0 0", 0, "error"),
    ("fast invalid distance code", "3 7e 0 0 0 0 0", 0, "error"),
    ("fast invalid literal/length code", "1b 7 0 0 0 0 0", 0, "error"),
    ("fast 2nd level codes and too far back",
     "d c7 1 ae eb 38 c 4 41 a0 87 72 de df fb 1f b8 36 b1 38 5d ff ff 0", 0, "error"),
    ("very common case", "63 18 5 8c 10 8 0 0 0 0", 0, "end"),
    ("contiguous and wrap around window", "63 60 60 18 c9 0 8 18 18 18 26 c0 28 0 29 0 0 0", 0, "end"),
    ("copy direct from output", "63 0 3 0 0 0 0 0", 0, "end"),
    ("fast long codes", LONG_CODES, 0, "end"),
    ("fast end of block", "4a 4c 4a 6 2c 25 35 2d 3d 23 33 2b 3b 27 37 2f bf a0 b0 a8 b8 a4 b4 "
     "ac bc a2 b2 2a 31 29 39 25 35 2d 3d 23 33 2b 3b 27 37 2f bf 0 0", 0, "end"),
    ("fast window copies", WIN12, 0, "end"),
    ("fast window write index zero", WIN9, 0, "end"),
    ("fast too far back", "4b 4c 4a 4e 49 4d 4b cf c8 cc ca ce c9 cd cb 2f 40 d8 91 98 94 9c 92 "
     "9a 96 9e 91 99 95 9d 93 9b 97 5f 50 58 54 5c 52 5a 56 5e 51 59 95 98 94 9c 92 9a 6 0", 0, "error"),
    ("fast invalid literal/length code", "4b 4c 4a 4e 49 4d 4b cf c8 cc ca ce c9 cd cb 2f 18 4b 4c 4a "
     "4e 49 4d 4b cf c8 cc ca ce c9 cd cb 2f 28 2c 2a 2e 29 2d 2b af a8 ac 4a 4c 4a 4e 49 4d 3 0",
     0, "error"),
    ("fast invalid distance code", "4b 4c 4a 4e 49 4d 4b cf c8 cc ca ce c9 cd cb 2f 0 be c4 a4 e4 94 "
     "d4 b4 f4 8c cc ac ec 9c dc bc fc 82 c2 a2 e2 92 d2 b2 f2 8a ca aa c4 a4 e4 94 d4 34 0",
     0, "error"),
)


def hdist_block(ndist):
    """A final dynamic block holding "a" whose header declares ndist distance codes.

    zlib inflate.c:800 refuses more than 30 (RFC 1951 3.2.7 has 30 distance codes)."""
    bits = []

    def put(value, n):
        bits.extend((value >> i) & 1 for i in range(n))

    put(1, 1)
    put(2, 2)
    put(0, 5)
    put(ndist - 1, 5)
    put(18 - 4, 4)
    for symbol in (16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1):
        put(1 if symbol in (0, 1) else 0, 3)
    lengths = [0] * (257 + ndist)
    for symbol in (97, 256, 255 + ndist, 256 + ndist):
        lengths[symbol] = 1
    bits.extend(lengths)  # Code-length symbol 0 is the code 0, symbol 1 the code 1.
    bits.extend([0, 1])  # "a", end of block
    packed = bytearray((len(bits) + 7) // 8)
    for at, bit in enumerate(bits):
        packed[at // 8] |= bit << (at % 8)
    return bytes(packed)


def inflate(data, wbits):
    """(verdict, trailing bytes, decoded bytes) from Python's zlib."""
    d = zlib.decompressobj(wbits)
    try:
        out = d.decompress(data)
    except zlib.error as error:
        message = str(error)
        verdict = 3 if any(m in message for m in HEADER_ERRORS) else 4 if any(
            m in message for m in CHECKSUM_ERRORS) else 2
        return verdict, 0, b""
    return (0, len(d.unused_data), out) if d.eof else (1, 0, out)


def row(fmt, wire, verdict, trailing, out):
    return [fmt, wire.hex(), verdict, trailing, len(out), hashlib.sha256(out).hexdigest()]


def gzip_cli(data, level):
    return subprocess.run(["gzip", "-n", "-c", f"-{level}"], input=data, capture_output=True,
                          check=True).stdout


def gzip_member(raw_deflate, data):
    return (bytes.fromhex("1f8b0800000000000003") + raw_deflate
            + zlib.crc32(data).to_bytes(4, "little") + len(data).to_bytes(4, "little"))


def members():
    window = b"wxy" + b"0" * 32767  # tests/memcpy-abuse: printf wxy%032767d 0
    ab = gzip_cli(b"xxx\n", 6) + gzip_cli(b"yyy\n", 6)  # tests/mixed
    rows = [
        gzip_cli(b"a", 6) * 3,  # tests/stdin: gzip -dc in - in
        ab,
        gzip_cli(b"x", 1) + gzip_cli(b"", 6) + gzip_cli(window, 9) + gzip_cli(window, 1),
        gzip_cli(b"1\n", 6) + b"\x01",  # tests/trailing-nul: a non-NUL suffix fails
    ]
    # A second member may not copy from the first: its window starts empty.
    first = b"shared prefix for both members"
    compressor = zlib.compressobj(9, wbits=-15, zdict=first)
    rows.append(gzip_cli(first, 9) + gzip_member(compressor.compress(first) + compressor.flush(), first))
    out = []
    for wire in rows:
        try:
            plain = gzip.decompress(wire)
            out.append([wire.hex(), 0, len(plain), hashlib.sha256(plain).hexdigest()])
        except (OSError, EOFError, zlib.error) as error:
            verdict = 2 if "invalid distance" in str(error) else 3
            out.append([wire.hex(), verdict, 0, hashlib.sha256(b"").hexdigest()])
    nul = gzip_cli(b"0\n", 6) + b"\x00"  # tests/trailing-nul: GNU gzip and Python skip NUL padding
    assert gzip.decompress(nul) == b"0\n"
    return out, nul.hex()


def refresh():
    rng = random.Random(0x1951)
    dynamic = bytes(rng.choices(b"abcdefghijklmnopqrstuvwxyz ", range(1, 28), k=640))
    binary = rng.randbytes(73)
    originals = [b"", b"x", binary, dynamic, b"window wrap above 32k\n" * 1700]
    rows = []

    def add(fmt, original, packed):
        rows.append([fmt, original, packed.hex()])

    for level in range(1, 10):
        original = [0, 1, 2, 3][(level - 1) % 4]
        data = originals[original]
        add(2, original, subprocess.run(
            ["gzip", "-n", "-c", f"-{level}"], input=data, capture_output=True, check=True
        ).stdout)
        for fmt, window in [(0, -15), (1, 15)]:
            compressor = zlib.compressobj(level, wbits=window)
            add(fmt, original, compressor.compress(data) + compressor.flush())

    for fmt, window in [(0, -15), (1, 15)]:
        compressor = zlib.compressobj(0, wbits=window)
        add(fmt, 2, compressor.compress(binary) + compressor.flush())
    add(2, 4, subprocess.run(
        ["gzip", "-n", "-9", "-c"], input=originals[4], capture_output=True, check=True
    ).stdout)
    prefix = bytes.fromhex("1f8b081e0000000000ff") + b"\x03\x00abcname\x00comment\x00"
    packed = prefix + (zlib.crc32(prefix) & 0xffff).to_bytes(2, "little")
    compressor = zlib.compressobj(6, wbits=-15)
    packed += compressor.compress(binary) + compressor.flush()
    packed += zlib.crc32(binary).to_bytes(4, "little") + len(binary).to_bytes(4, "little")
    assert zlib.decompress(packed, wbits=31) == binary
    add(2, 2, packed)

    infcover = []
    window_bits = {0: -15, 1: 15, 2: 31}
    for name, hex_bytes, fmt, upstream in INFCOVER:
        wire = bytes(int(x, 16) for x in hex_bytes.split())
        verdict, trailing, out = inflate(wire, window_bits[fmt])
        assert verdict == {"end": 0, "more": 1}.get(upstream, verdict if verdict >= 2 else -1), name
        infcover.append(row(fmt, wire, verdict, trailing, out))
    for ndist in (30, 32):
        wire = hdist_block(ndist)
        infcover.append(row(0, wire, *inflate(wire, -15)))
    assert infcover[-1][2] == 2 and infcover[-2][2] == 0

    texts = [(CORPUS_DIR / name).read_bytes() for name in TEXTS]
    for text, level in STD_FIXTURES:
        path = CORPUS_DIR / f"std-{text}-{level}.zz"
        assert zlib.decompress(path.read_bytes()) == texts[text]
    member_rows, nul = members()
    corpus = dict(inputs=[x.hex() for x in originals[:4]], rows=rows, infcover=infcover,
                  members=member_rows, trailing_nul=nul)
    CORPUS.write_text(json.dumps(corpus, indent=2) + "\n")


def literal(hex_bytes):
    return 'b"' + "".join(
        fr"\x{hex_bytes[at:at + 2]}" for at in range(0, len(hex_bytes), 2)
    ) + '"'


def chunked(name, raw):
    print(f"    let mut {name}: Bytes = list.with_capacity({len(raw)})")
    for at in range(0, len(raw), 2048):
        print(f"    list.append(mut {name}, {literal(raw[at:at + 2048].hex())})")


def emit():
    corpus = json.loads(CORPUS.read_text())
    print("fn originals() -> List[Bytes] {")
    print("    let mut items: List[Bytes] = list.new()")
    for plain in corpus["inputs"]:
        print(f"    list.push(mut items, {literal(plain)})")
    print("    let mut repeated: Bytes = list.new()")
    print("    for i in 0u64 .. 1700 {")
    print('        list.append(mut repeated, string.as_bytes("window wrap above 32k\\n"))')
    print("    }")
    print("    list.push(mut items, take repeated)")
    print("    take items\n}")
    print("fn references() -> List[(u8, u64, Bytes)] {")
    print("    let mut items: List[(u8, u64, Bytes)] = list.new()")
    for fmt, original, packed in corpus["rows"]:
        print(f"    list.push(mut items, ({fmt}u8, {original}u64, {literal(packed)}))")
    print("    take items\n}")
    print("fn infcover() -> List[(u8, Bytes, u8, u64, u64, String)] {")
    print("    let mut items: List[(u8, Bytes, u8, u64, u64, String)] = list.new()")
    for fmt, wire, verdict, trailing, length, digest in corpus["infcover"]:
        print(f"    list.push(mut items, ({fmt}u8, {literal(wire)}, {verdict}u8, {trailing}u64, "
              f'{length}u64, string.from("{digest}")))')
    print("    take items\n}")
    print("fn gzip_members() -> List[(Bytes, u8, u64, String)] {")
    print("    let mut items: List[(Bytes, u8, u64, String)] = list.new()")
    for index, (wire, verdict, length, digest) in enumerate(corpus["members"]):
        chunked(f"member_{index}", bytes.fromhex(wire))
        print(f'    list.push(mut items, (take member_{index}, {verdict}u8, {length}u64, string.from("{digest}")))')
    print("    take items\n}")
    print(f"fn gzip_trailing_nul() -> Bytes {{\n    {literal(corpus['trailing_nul'])}\n}}")
    print("fn texts() -> List[Bytes] {")
    print("    let mut items: List[Bytes] = list.new()")
    for index, name in enumerate(TEXTS):
        chunked(f"text_{index}", (CORPUS_DIR / name).read_bytes())
        print(f"    list.push(mut items, take text_{index})")
    print("    take items\n}")
    print("fn std_fixtures() -> List[(u64, u8, Bytes)] {")
    print("    let mut items: List[(u64, u8, Bytes)] = list.new()")
    for index, (text, level) in enumerate(STD_FIXTURES):
        path = CORPUS_DIR / f"std-{text}-{level}.zz"
        chunked(f"fixture_{index}", path.read_bytes())
        print(f"    list.push(mut items, ({text}u64, {level}u8, take fixture_{index}))")
    print("    take items\n}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--refresh", action="store_true")
    if parser.parse_args().refresh:
        refresh()
    else:
        emit()
