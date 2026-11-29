"""Embed the exact integer rows and reviewed per-word parity fixtures."""

from collections import defaultdict
from pathlib import Path


UNARY = ('saturating_neg', 'saturating_abs', 'wrapping_abs', 'signum', 'unsigned_abs',
         'next_power_of_two', 'reverse_bits', 'count_zeros', 'leading_ones', 'trailing_ones')
BINARY = ('div_floor', 'div_ceil', 'div_euclid', 'rem_euclid', 'midpoint', 'wrapping_div',
          'saturating_div')
COUNT = ('wrapping_shr', 'pow', 'wrapping_pow', 'saturating_pow')
OPTION = ('checked_neg', 'checked_abs', 'checked_next_power_of_two', 'checked_rem', 'checked_shl',
          'checked_shr', 'checked_pow')
OPS = {op: index for index, op in enumerate(UNARY + BINARY + COUNT + OPTION + ('is_power_of_two',))}


def load():
    groups = defaultdict(list)
    for line in Path(__file__).with_name('scalar.txt').read_text(encoding='ascii').splitlines():
        ty, row, op, a, b, expected, parity = line.split()
        words = parity.split(',')
        if (int(row) != len(groups[ty]) + 1 or expected != parity or op not in OPS
                or len(words) != (2 if op in OPTION else 1)):
            raise ValueError(f'invalid integer fixture: {line}')
        groups[ty].append((op, a, b, words + ['0'] * (2 - len(words))))
    if groups.keys() != {f'{sign}{width}' for sign in 'iu' for width in (8, 16, 32, 64)}:
        raise ValueError('integer fixtures must cover all eight types')
    if any({r[0] for r in rows} != OPS.keys() for rows in groups.values()):
        raise ValueError('each integer type must exercise every operation')
    return groups


def emit_dispatch():
    print('''fn scalar_words[T: integer](op: u8, scalar_x: T, scalar_y: T, n: u32) -> (u64, u64) {
    match op {''')
    for op, code in OPS.items():
        if op == 'is_power_of_two':
            expr = 'if int.is_power_of_two(scalar_x) { (1, 0) } else { (0, 0) }'
        else:
            args = 'scalar_x'
            if op in BINARY or op == 'checked_rem':
                args += ', scalar_y'
            if op in COUNT or op in ('checked_shl', 'checked_shr', 'checked_pow'):
                args += ', n'
            call = f'int.{op}({args})'
            expr = f'scalar_option_word({call})' if op in OPTION else f'(scalar_word({call}), 0)'
        print(f'        {code} => {expr},')
    print('        _ => { fail("unknown integer fixture operation") },\n    }\n}')


def emit_check(ty, rows):
    print(f'''
fn scalar_vectors_{ty}() -> Inline[(u8, u64, u64, u64, u64), {len(rows)}] {{
    [''')
    for op, a, b, (p, q) in rows:
        print(f'        ({OPS[op]}, 0x{a}, 0x{b}, 0x{p}, 0x{q}),')
    print(f'''    ]
}}

fn scalar_check_{ty}() -> u64 {{
    let mut index: u64 = 0
    for row in scalar_vectors_{ty}() {{
        index += 1
        let (op, a, b, want_first, want_second) = row
        let scalar_x: {ty} = int.truncate(a)
        let scalar_y: {ty} = int.truncate(b)
        let (first, second) = scalar_words(op, scalar_x, scalar_y, int.truncate(b))
        if first != want_first {{
            scalar_mismatch("{ty}", index, 1, first, want_first)
        }}
        if second != want_second {{
            scalar_mismatch("{ty}", index, 2, second, want_second)
        }}
    }}
    index
}}''')


if __name__ == '__main__':
    emit_dispatch()
    for ty, rows in load().items():
        emit_check(ty, rows)
