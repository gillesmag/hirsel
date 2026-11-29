"""Embed MPFR intervals and independently reviewed evaluator words in std contracts."""
from collections import defaultdict
from pathlib import Path

from scalar_oracle import IEEE
from transcendental_cases import BINARY, OPS

GROUPS = {'exp_log': OPS[:8], 'power': OPS[8:10], 'hyperbolic': OPS[10:]}
HERE = Path(__file__).parent


def read_cases():
    rows = defaultdict(list)
    seen = set()
    parity = (HERE / 'transcendental_parity.txt').read_text().splitlines()
    oracle = (HERE / 'transcendental.txt').read_text().splitlines()
    words = {}
    for line in parity:
        width, op, a, b, result = line.split()
        key = int(width), op, int(a, 16), int(b, 16)
        if key in words:
            raise ValueError(f'duplicate parity key {key}')
        words[key] = int(result, 16)
    for line in oracle:
        w, op, _, a, b, _, lo, hi, _, _, _ = line.split()
        width = int(w)
        a, b, lo, hi = (int(x, 16) for x in (a, b, lo, hi))
        key = width, op, a, b
        if key in seen:
            raise ValueError(f'duplicate oracle key {key}')
        seen.add(key)
        actual = words[key]
        if op == 'log':
            f = IEEE(width)
            # Each logarithm has its own certified interval and parity row.
            # Arbitrary-base log specifies a single SEM-2 division of those results.
            lo = hi = (f.nan if b == 0 or b >= f.inf or b == f.one else
                       f.divide(words[width, 'ln', a, 0], words[width, 'ln', b, 0]))
        if not lo <= actual <= hi:
            raise ValueError(f'{key}: parity {actual:x} outside [{lo:x},{hi:x}]')
        rows[width, op].append((a, b, lo, hi, actual))
    if seen != words.keys() or set(rows) != {(w, op) for w in (32, 64) for op in OPS}:
        raise ValueError('missing transcendental fixture cases')
    return rows


def emit_transcendental():
    rows = read_cases()
    for width in (32, 64):
        u = f'u{width}'
        suffix = '_f32' if width == 32 else ''
        for family, ops in GROUPS.items():
            print(f'fn {family}{width}_check() -> u64 {{\n    let mut index: u64 = 0')
            for op in ops:
                cases = rows[width, op]
                print(f'    let {op}_cases: Inline[({u}, {u}, {u}, {u}, {u}), {len(cases)}] = [')
                for row in cases:
                    print('        (' + ', '.join(f'0x{x:x}' for x in row) + '),')
                print('    ]')
                args = [f'float.from_bits{width}(a)']
                if op in BINARY:
                    args.append('int.truncate(b)' if op == 'powi' else f'float.from_bits{width}(b)')
                print(f'''    for row in {op}_cases {{
        index += 1
        let (a, b, lo, hi, parity) = row
        let got = float.to_bits{width}(float.{op}{suffix}({', '.join(args)}))''')
                for field, compare, want in ((1, '<', 'lo'), (2, '>', 'hi'), (3, '!=', 'parity')):
                    def wide(value):
                        return f'int.widen({value})' if width == 32 else value
                    print(f'        if got {compare} {want} {{ ieee_mismatch(index, {field}, {wide("got")}, {wide(want)}) }}')
                print('    }')
            print('    index\n}')
