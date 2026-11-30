"""Embed the exact integer rows and reviewed per-word parity fixtures."""

from collections import defaultdict
from pathlib import Path


UNARY = ('saturating_neg', 'saturating_abs', 'wrapping_abs', 'signum', 'unsigned_abs',
         'next_power_of_two', 'reverse_bits', 'count_zeros', 'leading_ones', 'trailing_ones',
         'wrapping_neg', 'abs')
BINARY = ('div_floor', 'div_ceil', 'div_euclid', 'rem_euclid', 'midpoint', 'wrapping_div',
          'saturating_div', 'wrapping_add', 'wrapping_sub', 'wrapping_mul', 'saturating_add',
          'saturating_sub', 'saturating_mul')
OPERATOR = {'sub': '-', 'mul': '*'}
COUNT = ('wrapping_shr', 'wrapping_shl', 'pow', 'wrapping_pow', 'saturating_pow')
OPTION = ('checked_neg', 'checked_abs', 'checked_next_power_of_two', 'checked_rem', 'checked_shl',
          'checked_shr', 'checked_pow', 'checked_add', 'checked_sub', 'checked_mul', 'checked_div')
GENERIC = UNARY + BINARY + tuple(OPERATOR) + COUNT + OPTION + ('is_power_of_two',)
TYPES = tuple(f'{sign}{width}' for sign in 'iu' for width in (8, 16, 32, 64))
# Unary minus and the conversions are refused on an integer parameter for some members, so
# each concrete type visits them in its own function.
CONVERT = tuple(f'{op}_{to}' for op in ('truncate', 'try_narrow') for to in TYPES)
OPS = {op: index for index, op in enumerate(GENERIC + ('neg',) + CONVERT)}


def width(ty):
    return int(ty[1:])


def typed_ops(ty):
    ops = [f'try_narrow_{to}' for to in TYPES]
    ops += [f'truncate_{to}' for to in TYPES if width(to) <= width(ty)]
    return ops + ['neg'] * (ty[0] == 'i')


def load():
    groups = defaultdict(list)
    for line in Path(__file__).with_name('scalar.txt').read_text(encoding='ascii').splitlines():
        ty, row, op, a, b, expected, parity = line.split()
        words = parity.split(',')
        option = op in OPTION or op.startswith('try_narrow_')
        if (int(row) != len(groups[ty]) + 1 or expected != parity or op not in OPS
                or len(words) != (2 if option else 1)):
            raise ValueError(f'invalid integer fixture: {line}')
        groups[ty].append((op, a, b, words + ['0'] * (2 - len(words))))
    if groups.keys() != set(TYPES):
        raise ValueError('integer fixtures must cover all eight types')
    for ty, rows in groups.items():
        if {r[0] for r in rows} != set(GENERIC) | set(typed_ops(ty)):
            raise ValueError(f'{ty} must exercise every operation it admits')
    return groups


def emit_dispatch():
    print('''fn scalar_words[T: integer](op: u8, scalar_x: T, scalar_y: T, n: u32) -> (u64, u64) {
    match op {''')
    for op in GENERIC:
        if op == 'is_power_of_two':
            expr = 'if int.is_power_of_two(scalar_x) { (1, 0) } else { (0, 0) }'
        elif op in OPERATOR:
            expr = f'(scalar_word(scalar_x {OPERATOR[op]} scalar_y), 0)'
        else:
            args = 'scalar_x'
            if op in BINARY or op in ('checked_rem', 'checked_add', 'checked_sub', 'checked_mul',
                                      'checked_div'):
                args += ', scalar_y'
            if op in COUNT or op in ('checked_shl', 'checked_shr', 'checked_pow'):
                args += ', n'
            call = f'int.{op}({args})'
            expr = f'scalar_option_word({call})' if op in OPTION else f'(scalar_word({call}), 0)'
        print(f'        {OPS[op]} => {expr},')
    print('        _ => { fail("unknown integer fixture operation") },\n    }\n}')
    print('''
// The 1-based output word that differs from the expected words, or 0 when both agree.
fn scalar_differing_word(first: u64, second: u64, want_first: u64, want_second: u64) -> u64 {
    if first != want_first {
        1
    } else if second != want_second {
        2
    } else {
        0
    }
}''')


def emit_typed(ty):
    print(f'''
fn scalar_typed_{ty}(op: u8, scalar_x: {ty}) -> (u64, u64) {{
    match op {{''')
    for op in typed_ops(ty):
        if op == 'neg':
            print(f'        {OPS[op]} => (scalar_word(-scalar_x), 0),')
            continue
        kind, to = op.rsplit('_', 1)
        if kind == 'truncate':
            value, word = to, '(scalar_word(value), 0)'
        else:
            value, word = f'Option[{to}]', 'scalar_option_word(value)'
        print(f'''        {OPS[op]} => {{
            let value: {value} = int.{kind}(scalar_x)
            {word}
        }},''')
    print('        _ => { fail("unknown integer fixture operation") },\n    }\n}')


def family(op):
    """The operation family a control row stands for."""
    if op.startswith(('truncate_', 'try_narrow_')):
        return op.rsplit('_', 1)[0]
    for name, ops in (('unary', UNARY), ('binary', BINARY), ('operator', OPERATOR),
                      ('count', COUNT), ('option', OPTION)):
        if op in ops:
            return name
    return op


def controls(rows):
    """One deliberately wrong row per operation family, derived from the family's first row.

    Value families get a wrong first word; Option families a wrong second word on a present
    value, so a comparator that skips either word lets its control through.
    """
    chosen = {}
    for op, a, b, (p, q) in rows:
        option = op in OPTION or op.startswith('try_narrow_')
        if option and p != '0000000000000001':
            continue
        chosen.setdefault(family(op), (op, a, b, (p, q), option))
    if set(chosen) != {family(op) for op, *_ in rows}:
        raise ValueError('every integer operation family needs a control row')
    for name, (op, a, b, (p, q), option) in chosen.items():
        if option:
            q = f'{int(q, 16) ^ 1:016x}'
        else:
            p = f'{int(p, 16) ^ 1:016x}'
        yield name, op, a, b, (p, q)


def emit_check(ty, rows):
    emit_typed(ty)
    wrong = list(controls(rows))
    print(f'''
fn scalar_vectors_{ty}() -> Inline[(u8, u64, u64, u64, u64), {len(rows)}] {{
    [''')
    for op, a, b, (p, q) in rows:
        print(f'        ({OPS[op]}, 0x{a}, 0x{b}, 0x{p}, 0x{q}),')
    print(f'''    ]
}}

fn scalar_controls_{ty}() -> Inline[(u8, u64, u64, u64, u64), {len(wrong)}] {{
    [''')
    for _, op, a, b, (p, q) in wrong:
        print(f'        ({OPS[op]}, 0x{a}, 0x{b}, 0x{p}, 0x{q}),')
    print(f'''    ]
}}

fn scalar_row_words_{ty}(op: u8, a: u64, b: u64) -> (u64, u64) {{
    let scalar_x: {ty} = int.truncate(a)
    let scalar_y: {ty} = int.truncate(b)
    if op < {len(GENERIC)} {{
        scalar_words(op, scalar_x, scalar_y, int.truncate(b))
    }} else {{
        scalar_typed_{ty}(op, scalar_x)
    }}
}}

fn scalar_check_{ty}() -> u64 {{
    // Each control is wrong on purpose and must be refused in the same run, so a comparator
    // that always agrees fails here instead of passing every row.
    for row in scalar_controls_{ty}() {{
        let (op, a, b, want_first, want_second) = row
        let (first, second) = scalar_row_words_{ty}(op, a, b)
        assert(scalar_differing_word(first, second, want_first, want_second) != 0)
    }}
    let mut index: u64 = 0
    for row in scalar_vectors_{ty}() {{
        index += 1
        let (op, a, b, want_first, want_second) = row
        let (first, second) = scalar_row_words_{ty}(op, a, b)
        assert(scalar_differing_word(first, second, want_first, want_second) == 0)
    }}
    index
}}''')


if __name__ == '__main__':
    emit_dispatch()
    for ty, rows in load().items():
        emit_check(ty, rows)
