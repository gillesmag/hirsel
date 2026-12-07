"""Render the 9310 oracle's HSE1 chunked fixture (wire_oracle.py `chunked`, a copy of
hirsel-core-net's hse1 testdata) as Bytes literals."""

from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))

from signature_vectors import literal

DATA = HERE
CHUNK = 65536


def emit(name, value):
    print(f'fn {name}() -> Bytes {{ {literal(value)} }}')


def main():
    lines = dict(line.split(' ', 1) for line in (DATA / 'hse1-chunks.txt').read_text().splitlines())
    lines = {name: bytes.fromhex(value) for name, value in lines.items()}
    sealed = (DATA / 'hse1-chunks.bin').read_bytes()
    split = int.from_bytes(lines.pop('headers'), 'big')
    headers, chunks = sealed[:split], sealed[split:]
    if len(chunks) != 2 * (CHUNK + 16) + 17:
        raise ValueError('expected chunks of 65,552, 65,552 and 17 bytes')
    emit('fixture_headers', headers)
    for index in range(3):
        start = index * (CHUNK + 16)
        emit(f'fixture_chunk{index}', chunks[start:start + CHUNK + 16])
    emit('fixture_b1', (DATA / 'hse1-chunks-b1.bin').read_bytes())
    emit('fixture_wrong_headers', (DATA / 'hse1-wrong-wrap.bin').read_bytes())
    for name, value in lines.items():
        emit(f'fixture_{name}', value)


main()
