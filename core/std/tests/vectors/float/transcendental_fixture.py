"""Embed MPFR intervals and independently reviewed evaluator words in std contracts."""
from collections import defaultdict
from pathlib import Path

from circular_cases import BINARY as CIRCULAR_BINARY, GROUPS as CIRCULAR_GROUPS
from scalar_oracle import IEEE
from transcendental_cases import BINARY, OPS

GROUPS = {'exp_log': OPS[:8], 'power': OPS[8:10], 'hyperbolic': OPS[10:]}
HERE = Path(__file__).parent


def read_cases(stem, groups):
    rows = defaultdict(list)
    seen = set()
    parity = (HERE / f'{stem}_parity.txt').read_text().splitlines()
    oracle = (HERE / f'{stem}.txt').read_text().splitlines()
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
    if seen != words.keys() or set(rows) != {(w, op) for w in (32, 64) for ops in groups.values() for op in ops}:
        raise ValueError(f'missing {stem} fixture cases')
    return rows


def emit_transcendental():
    emit_groups('transcendental', GROUPS, BINARY)
    emit_groups('circular', CIRCULAR_GROUPS, CIRCULAR_BINARY)


def emit_groups(stem, groups, binary):
    rows = read_cases(stem, groups)
    for width in (32, 64):
        def wide(value):
            return f'int.widen({value})' if width == 32 else value

        u = f'u{width}'
        suffix = '_f32' if width == 32 else ''
        for family, ops in groups.items():
            print(f'fn {family}{width}_check() -> u64 {{\n    let mut index: u64 = 0')
            for op in ops:
                cases = rows[width, op]
                print(f'    let {op}_cases: Inline[({u}, {u}, {u}, {u}, {u}), {len(cases)}] = [')
                for row in cases:
                    print('        (' + ', '.join(f'0x{x:x}' for x in row) + '),')
                print('    ]')
                args = [f'float.from_bits{width}(a)']
                if op in binary:
                    args.append('int.truncate(b)' if op == 'powi' else f'float.from_bits{width}(b)')
                print(f'''    for row in {op}_cases {{
        index += 1
        let (a, b, lo, hi, parity) = row
        let got = float.to_bits{width}(float.{op}{suffix}({', '.join(args)}))''')
                for field, compare, want in ((1, '<', 'lo'), (2, '>', 'hi'), (3, '!=', 'parity')):
                    print(f'        if got {compare} {want} {{ ieee_mismatch(index, {field}, {wide("got")}, {wide(want)}) }}')
                if op in ('sin', 'cos'):
                    field = 's' if op == 'sin' else 'c'
                    print(f'        let (s, c) = float.sin_cos{suffix}(float.from_bits{width}(a))')
                    print(f'        let paired = float.to_bits{width}({field})')
                    print(f'        if paired != parity {{ ieee_mismatch(index, 4, {wide("paired")}, {wide("parity")}) }}')
                print('    }')
            print('    index\n}')
