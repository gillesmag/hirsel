"""Embed exact scalar oracle inputs and the reviewed parity words."""

from collections import defaultdict
from pathlib import Path


UNARY = ('signum', 'next_up', 'next_down', 'recip', 'sqrt', 'abs', 'floor', 'ceil',
         'trunc', 'round', 'round_even', 'fract')
CORE = {'sqrt', 'abs', 'floor', 'ceil', 'trunc', 'round', 'round_even', 'mul_add'}
BINARY = ('copysign', 'min', 'max', 'nextafter', 'fmod', 'rem_euclid', 'div_euclid', 'midpoint')
PREDICATES = ('is_nan', 'is_infinite', 'is_finite', 'is_normal', 'is_subnormal',
              'is_sign_positive', 'is_sign_negative')
CONSTANTS = ('PI', 'TAU', 'E', 'FRAC_PI_2', 'FRAC_PI_4', 'SQRT_2', 'LN_2', 'LN_10',
             'LOG2_E', 'LOG10_E', 'MAX', 'MIN', 'MIN_POSITIVE', 'MIN_SUBNORMAL',
             'EPSILON', 'INFINITY', 'NEG_INFINITY', 'NAN')
INPUTS = {
    **dict.fromkeys(CONSTANTS, 0), **dict.fromkeys(UNARY + PREDICATES, 1),
    **dict.fromkeys(BINARY, 2), 'ldexp': 2, 'clamp': 3, 'mul_add': 3, 'separate': 3,
    'modf': 1, 'frexp': 1, 'ilogb': 1, 'classify': 1, 'bits': 1,
}
OUTPUT_PAIR = {'modf', 'frexp', 'ilogb'}


def read_rows():
    groups = defaultdict(list)
    for line in Path(__file__).with_name('scalar.txt').read_text(encoding='ascii').splitlines():
        width, op, case, inputs, kind, expect, parity = line.split()
        width = int(width)

        def words(column):
            result = [] if column == '-' else column.split(',')
            if any(len(word) != width // 4 for word in result):
                raise ValueError(f'{case}: invalid width in {column}')
            return [int(word, 16) for word in result]

        inputs, expect, parity = map(words, (inputs, expect, parity))
        if (width not in (32, 64) or case.rsplit('/', 1)[1] != str(len(groups[width]) + 1)
                or kind != 'exact' or len(inputs) != INPUTS[op]
                or len(expect) != (2 if op in OUTPUT_PAIR else 1) or expect != parity):
            raise ValueError(f'invalid scalar vector: {line}')
        groups[width].append((op, inputs, parity))
    if set(groups) != {32, 64} or any({row[0] for row in rows} != INPUTS.keys() for rows in groups.values()):
        raise ValueError('each scalar width must exercise every operation')
    return groups


def implementation(width, op):
    suffix = '_f32' if width == 32 and op not in CORE else ''
    bits = f'float.to_bits{width}'
    call = f'float.{op}{suffix}'
    args = ', '.join(('x', 'y', 'z')[:INPUTS[op]])
    if op in CONSTANTS:
        return f'({bits}(float.{op}{suffix.upper()}), 0)'
    if op in PREDICATES:
        return f'(if {call}(x) {{ 1 }} else {{ 0 }}, 0)'
    if op == 'classify':
        return f'(match {call}(x) {{ Zero => 0, Subnormal => 1, Normal => 2, Infinite => 3, Nan => 4 }}, 0)'
    if op == 'bits':
        return f'({bits}(x), 0)'
    if op == 'separate':
        return f'({bits}(x * y + z), 0)'
    to_word = 'int.truncate' if width == 32 else 'int.widen'
    exponent = f'{to_word}(exponent_word)'
    if op == 'ldexp':
        return f'({bits}({call}(x, int.truncate(b))), 0)'
    if op == 'modf':
        return f'{{ let (fraction, whole) = {call}(x); ({bits}(fraction), {bits}(whole)) }}'
    if op == 'frexp':
        return (f'{{ let (mantissa, split_exponent) = {call}(x); let exponent_word: u32 = int.truncate(split_exponent); '
                f'({bits}(mantissa), {exponent}) }}')
    if op == 'ilogb':
        return (f'match {call}(x) {{ None => (0, 0), Some(split_exponent) => {{ '
                f'let exponent_word: u32 = int.truncate(split_exponent); (1, {exponent}) }} }}')
    return f'({bits}({call}({args})), 0)'


def emit(width, cases):
    u = f'u{width}'
    from_bits = f'float.from_bits{width}'
    wide = lambda name: f'int.widen({name})' if width == 32 else name
    ops = {op: index for index, op in enumerate(INPUTS)}
    print(f'''
fn ieee{width}_words(op: u8, a: {u}, b: {u}, c: {u}) -> ({u}, {u}) {{
    let x = {from_bits}(a)
    let y = {from_bits}(b)
    let z = {from_bits}(c)
    match op {{''')
    for op, code in ops.items():
        print(f'        {code} => {implementation(width, op)},')
    print('        _ => { fail("unknown scalar fixture operation") },\n    }\n}')
    print(f'''
fn ieee{width}_vectors() -> Inline[(u8, {u}, {u}, {u}, {u}, {u}), {len(cases)}] {{
    [''')
    for op, inputs, parity in cases:
        words = inputs + [0] * (3 - len(inputs)) + parity + [0] * (2 - len(parity))
        fields = ', '.join(f'0x{word:x}' for word in words)
        print(f'        ({ops[op]}, {fields}),')
    print('    ]\n}')
    print(f'''
fn ieee{width}_check() -> u64 {{
    let mut index: u64 = 0
    for row in ieee{width}_vectors() {{
        index += 1
        let (op, a, b, c, want_first, want_second) = row
        let (first, second) = ieee{width}_words(op, a, b, c)
        if first != want_first {{
            ieee_mismatch(index, 1, {wide('first')}, {wide('want_first')})
        }}
        if second != want_second {{
            ieee_mismatch(index, 2, {wide('second')}, {wide('want_second')})
        }}
    }}
    index
}}''')


def emit_scalar():
    for width, cases in sorted(read_rows().items()):
        emit(width, cases)
