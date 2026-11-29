"""Destination-word inputs for the exp, log, power and hyperbolic contracts."""
from fractions import Fraction
import math
from pathlib import Path
import random

from scalar_oracle import IEEE

OPS = ('exp', 'exp2', 'expm1', 'ln', 'log2', 'log10', 'log1p', 'log', 'pow', 'powi',
       'sinh', 'cosh', 'tanh', 'asinh', 'acosh', 'atanh')
BINARY = {'log', 'pow', 'powi'}


def cases(width):
    f = IEEE(width)
    rng = random.Random(3720 + width)
    basic = [0, 1, f.hidden - 1, f.hidden, f.hidden + 1, f.one - 1, f.one, f.one + 1,
             f.inf - 2, f.inf - 1, f.inf, f.nan, f.inf + 1, f.nan + 123]
    basic += [w | f.sign for w in basic]

    def word(x):
        return f.sign if x == 0 and math.copysign(1, x) < 0 else f.rn(Fraction(x))

    def around(x):
        w = word(x)
        return (f.neighbor(w, False), w, f.neighbor(w, True))

    emin = 1 - f.bias - f.fraction
    # The log of the RN overflow midpoint. Three neighbors cover either rounding of the input.
    overflow = (f.bias + 1) * math.log(2)
    switches = {
        'exp': [-overflow, overflow, (emin-1)*math.log(2), 2**-54, 512],
        'exp2': [emin-1, emin, 1-f.bias, f.bias+1],
        'expm1': [-38, -0.5, -1e-16, 1e-16, 0.5, 512, overflow],
        'log1p': [-1, 0, -1e-16, 1e-16],
        'sinh': [0.5, 32, overflow, overflow+math.log(2), 711],
        'cosh': [0.5, 32, overflow, overflow+math.log(2), 711],
        'tanh': [1e-8, 0.25, 20],
        'asinh': [1e-8, 2**27], 'acosh': [1, 2**27], 'atanh': [1e-8, 1],
    }
    rows = {}
    for op in OPS:
        def add(family, a, b=0):
            rows.setdefault((op, a, b), family)
        if op not in BINARY:
            for a in basic:
                add('boundary', a)
            for x in switches.get(op, []):
                for a in around(x):
                    add('switch', a)
                    add('switch', a ^ f.sign)
            for i in range(32):
                expfield = i * (2*f.bias) // 31
                a = (expfield << f.fraction) | rng.randrange(f.hidden)
                add('spread', a)
                add('spread', a | f.sign)
            for x in (-11.25, -2.125, -0.73, 0.03125, 0.41, 0.73, 1.03125, 3.125, 17.5):
                add('ordinary', word(x))
        if op not in BINARY:
            # Invert midpoints of adjacent output words and straddle the
            # resulting input. Separate destination formats have different ties.
            import gmpy2 as mp
            inverse = {'exp': mp.log, 'exp2': mp.log2, 'expm1': mp.log1p,
                       'ln': mp.exp, 'log2': mp.exp2, 'log10': lambda x: mp.mpfr(10)**x,
                       'log1p': mp.expm1, 'sinh': mp.asinh, 'cosh': mp.acosh,
                       'tanh': mp.atanh, 'asinh': mp.sinh, 'acosh': mp.cosh, 'atanh': mp.tanh}
            with mp.context(precision=256):
                for z in ([1.125, 2, 3.75] if op == 'cosh' else [0.0625, 0.25, 0.8125]):
                    w = word(z)
                    halfway = (f.value(w) + f.value(w+1)) / 2
                    val = inverse[op](mp.mpfr(mp.mpq(halfway.numerator, halfway.denominator)))
                    n, d = val.as_integer_ratio()
                    center = f.rn(Fraction(int(n), int(d)))
                    for a in (center-1, center, center+1):
                        add('inverse-midpoint', a)
        if op in ('exp', 'exp2', 'expm1'):
            for i in range(-8, 9):
                for a in around((i+0.5) * (1 if op == 'exp2' else math.log(2)) / 128):
                    add('reduction', a)
        if op in ('ln', 'log2', 'log10', 'log1p'):
            for i in range(0, 128, 7):
                x = float.fromhex('0x1.69555p-1') + i / 256
                for a in around(x - 1 if op == 'log1p' else x):
                    add('reduction', a)
        if op in ('exp2', 'log2'):
            for e in (emin, emin+1, 1-f.bias, -12, -1, 0, 1, 12, f.bias):
                add('integral', word(e if op == 'exp2' else 2.0**e))
        if op == 'log':
            for a in basic + [word(0.73), word(3.25)]:
                for b in [word(0.73), word(3.25)]:
                    add('base', a, b)
            for b in basic:
                add('base', word(2.75), b)
        if op == 'pow':
            for a in basic:
                for y in (0, 0.5, -3, 4):
                    add('power-class', a, word(y))
            for b in basic:
                for x in (-1, 1, -2, 0.5):
                    add('power-class', word(x), b)
            for x, y in ((-2, 2**32+1), (2, -(2**32)), (0.5, 2**45),
                         (0.5, -(2**45)), (2, emin-1), (2, f.bias+1)):
                for b in around(y):
                    add('power-range', word(x), b)
        if op == 'powi':
            for a in basic + [word(-2), word(-0.73), word(1.03125), word(-1.000001)]:
                for n in (-(2**31), -(2**24+1), -3, 0, 3, 2**24, 2**24+1, 2**31-1):
                    add('integer-exponent', a, n & 0xffffffff)
            for n in (emin-1, emin, emin+1, f.bias, f.bias+1):
                add('power-range', word(-2), n & 0xffffffff)
    for line in Path(__file__).with_name('transcendental_upstream.txt').read_text().splitlines():
        w, op, group, *args = line.split()
        if int(w) == width:
            a, *b = [int(v, 16) for v in args]
            rows[(op, a, b[0] if b else 0)] = group
    if width == 64:
        # Give the tolerance-based exp selectors a word-by-word parity check too.
        for x in (1, -1, 0.5, 0.3, 10, -20, 100, 0.34657359027997264, 1.0397207708399179,
                  709.7, -708.5, -740, -745.1, 2**-30, 709.8, -745.2):
            rows['exp', word(x), 0] = 'legacy-exp'
        for line in Path(__file__).with_name('ln_pow.txt').read_text().splitlines():
            op, a, *words = line.split()
            rows[(op, int(a, 16), int(words[0], 16) if op == 'pow' else 0)] = '3663'
    for op, a, b in list(rows):
        if op == 'log':
            for operand in (a, b):
                rows.setdefault(('ln', operand, 0), 'base-operand')
    for (op, a, b), family in rows.items():
        yield op, family, a, b
