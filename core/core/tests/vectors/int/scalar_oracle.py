"""Regenerate the exact core integer fixtures with arbitrary-width integers."""

import argparse
import math
from pathlib import Path


WIDTHS = (8, 16, 32, 64)


def cases(width, signed):
    lo = -(1 << (width - 1)) if signed else 0
    hi = (1 << (width - signed)) - 1
    modulus = 1 << width

    def fits(x):
        return lo <= x <= hi

    def wrap(x):
        return (x - lo) % modulus + lo

    def bound(x):
        return min(hi, max(lo, x))

    def option(x):
        return (1, x) if fits(x) else (0, 0)

    def trunc(a, b):
        return abs(a) // abs(b) * (-1 if (a < 0) != (b < 0) else 1)

    numbers = sorted({lo, lo + 1, 0, 1, 2, 3, hi // 2, hi // 2 + 1, hi - 1, hi})
    if signed:
        numbers += [-3, -2, -1]
    for x in numbers:
        bits = format(x % modulus, f'0{width}b')
        yield 'checked_neg', x, 0, option(-x)
        yield 'checked_abs', x, 0, option(abs(x))
        yield 'saturating_neg', x, 0, (bound(-x),)
        yield 'saturating_abs', x, 0, (bound(abs(x)),)
        yield 'wrapping_abs', x, 0, (wrap(abs(x)),)
        yield 'signum', x, 0, ((x > 0) - (x < 0),)
        yield 'unsigned_abs', x, 0, (abs(x),)
        yield 'is_power_of_two', x, 0, (int(x > 0 and bits.count('1') == 1),)
        power = 1 << (max(x, 1) - 1).bit_length()
        if fits(power):
            yield 'next_power_of_two', x, 0, (power,)
        yield 'checked_next_power_of_two', x, 0, option(power)
        yield 'reverse_bits', x, 0, (wrap(int(bits[::-1], 2)),)
        yield 'count_zeros', x, 0, (bits.count('0'),)
        yield 'leading_ones', x, 0, (width - len(bits.lstrip('1')),)
        yield 'trailing_ones', x, 0, (width - len(bits.rstrip('1')),)
        yield 'wrapping_neg', x, 0, (wrap(-x),)
        if fits(abs(x)):
            yield 'abs', x, 0, (abs(x),)
        if signed and fits(-x):
            yield 'neg', x, 0, (-x,)
        # int.truncate keeps the low bits and is accepted only into a type no wider than x's.
        for to_width in WIDTHS:
            for to_signed in (True, False):
                to = f'{"i" if to_signed else "u"}{to_width}'
                to_lo = -(1 << (to_width - 1)) if to_signed else 0
                to_hi = (1 << (to_width - to_signed)) - 1
                if to_width <= width:
                    low = x % (1 << to_width)
                    yield f'truncate_{to}', x, 0, (low - (low > to_hi) * (1 << to_width),)
                yield f'try_narrow_{to}', x, 0, (1, x) if to_lo <= x <= to_hi else (0, 0)
        for n in (0, 1, width // 2, width - 1, width, 2**32 - 1):
            yield 'wrapping_shr', x, n, (x // (1 << (n % width)),)
            yield 'wrapping_shl', x, n, (wrap(x * (1 << (n % width))),)
            yield 'checked_shl', x, n, (1, wrap(x * (1 << n))) if n < width else (0, 0)
            yield 'checked_shr', x, n, (1, x // (1 << n)) if n < width else (0, 0)
        for n in (0, 1, 2, 3, width - 1, width, 2**32 - 1):
            # Above this bound every base of magnitude at least two overflows.
            exponent = min(n, width + 1 + (n - width - 1) % 2)
            result = x ** exponent
            if fits(result):
                yield 'pow', x, n, (result,)
            yield 'checked_pow', x, n, option(result)
            yield 'wrapping_pow', x, n, (wrap(pow(x, n, modulus)),)
            yield 'saturating_pow', x, n, (bound(result),)

    # Operands around every add, subtract and multiply boundary: root is the largest square
    # root that fits, and hi // 2 + 1 or lo // 2 doubled (or negated and doubled) crosses a bound.
    root = math.isqrt(hi)
    operands = sorted({lo, lo + 1, lo // 2, 0, 1, 2, root, root + 1, hi // 2, hi // 2 + 1, hi - 1, hi}
                      | ({-2, -1} if signed else set()))
    for a in operands:
        for b in operands:
            for op, exact in (('add', a + b), ('sub', a - b), ('mul', a * b)):
                if op != 'add' and fits(exact):
                    yield op, a, b, (exact,)
                yield f'wrapping_{op}', a, b, (wrap(exact),)
                yield f'saturating_{op}', a, b, (bound(exact),)
                yield f'checked_{op}', a, b, option(exact)
            yield 'checked_div', a, b, option(trunc(a, b)) if b else (0, 0)

    pairs = [(lo, hi), (lo, lo), (hi, hi), (lo, 0), (hi, 0), (hi, 2), (lo, 2), (0, 0),
             (3, 2), (hi - 1, hi), (hi, hi - 1)]
    if signed:
        pairs += [(lo, -1), (-1, lo), (hi, lo), (lo + 1, -2), (-3, 2), (3, -2), (-3, -2)]
    for a, b in pairs:
        yield 'midpoint', a, b, (trunc(a + b, 2),)
        if not b:
            yield 'checked_rem', a, b, (0, 0)
            continue
        q = trunc(a, b)
        r = a % abs(b)
        yield 'checked_rem', a, b, (1, a - q * b)
        yield 'rem_euclid', a, b, (r,)
        yield 'wrapping_div', a, b, (wrap(q),)
        yield 'saturating_div', a, b, (bound(q),)
        if fits(q):
            yield 'div_floor', a, b, (a // b,)
            yield 'div_ceil', a, b, (-((-a) // b),)
            yield 'div_euclid', a, b, ((a - r) // b,)


def render():
    for width in WIDTHS:
        for signed in (True, False):
            ty = f'{"i" if signed else "u"}{width}'
            for row, (op, a, b, result) in enumerate(cases(width, signed), 1):
                word = lambda v: f'{v % (1 << 64):016x}'
                expected = ','.join(map(word, result))
                yield f'{ty} {row} {op} {word(a)} {word(b)} {expected} {expected}\n'


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    fixture = Path(__file__).with_name('scalar.txt')
    content = ''.join(render()).encode('ascii')
    if args.check:
        if fixture.read_bytes() != content:
            raise SystemExit(f'{fixture} differs from the exact oracle')
    else:
        fixture.write_bytes(content)
