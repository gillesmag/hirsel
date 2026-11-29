"""Certify destination RN and accepted words using directed MPFR and exact dyadics."""
import argparse
from fractions import Fraction
from pathlib import Path

import gmpy2 as mp

from scalar_oracle import IEEE, log2_floor, pow2
from transcendental_cases import cases


def number(f, word):
    magnitude = word % f.sign
    if magnitude >= f.inf or magnitude == 0:
        if magnitude > f.inf:
            return mp.mpfr('nan')
        return mp.mpfr(('-' if word & f.sign else '') + ('inf' if magnitude else '0'))
    x = f.value(word)
    return mp.mpfr(mp.mpq(x.numerator, x.denominator))


def dyadic(x):
    a, b = x.as_integer_ratio()
    return Fraction(int(a), int(b))


def bounds(op, x, y, precision):
    if op == 'log':
        if not mp.is_finite(y) or not y > 0 or y == 1:
            return (mp.mpfr('nan'),) * 2
        if x == y:
            return (mp.mpfr(1),) * 2
        # The denominator can be negative. Enclose both logarithms first.
        logs = []
        for mode in (mp.RoundDown, mp.RoundUp):
            with mp.context(precision=precision, round=mode):
                logs.append((mp.log(x), mp.log(y)))
        def ratio(mode):
            with mp.context(precision=precision, round=mode):
                vals = [a / b for a, _ in logs for _, b in logs]
                return (min if mode == mp.RoundDown else max)(vals)
        return ratio(mp.RoundDown), ratio(mp.RoundUp)
    def evaluate(mode):
        with mp.context(precision=precision, round=mode):
            if op in ('atan2', 'hypot'):
                return getattr(mp, op)(x, y)
            if op in ('to_radians', 'to_degrees'):
                # Multiplication by a negative x and division by pi each
                # reverse the direction needed for the constant enclosure.
                reverse = bool(mp.is_signed(x)) != (op == 'to_degrees')
                other = mp.RoundUp if mode == mp.RoundDown else mp.RoundDown
                with mp.context(precision=precision, round=other if reverse else mode):
                    pi = mp.const_pi()
                return x * pi / 180 if op == 'to_radians' else x * 180 / pi
            if op in ('pow', 'powi'):
                return x ** y
            return getattr(mp, {'ln': 'log'}.get(op, op))(x)
    return evaluate(mp.RoundDown), evaluate(mp.RoundUp)


def classify_extreme(f, op, x, y):
    # These inequalities leave over 1000 binary exponents of margin on either
    # side of the binary64 range. Never materialize a gigantic exact power.
    if op in ('exp', 'exp2', 'expm1', 'sinh', 'cosh') and mp.is_finite(x) and abs(x) > 4096:
        if op in ('sinh', 'cosh') or x > 0:
            return f.inf | (f.sign if x < 0 and op == 'sinh' else 0)
        if op != 'expm1':
            return 0
    if op in ('pow', 'powi') and mp.is_finite(x) and mp.is_finite(y) and x and abs(x) != 1:
        if x < 0 and not mp.is_integer(y):
            return f.nan
        with mp.context(precision=256, round=mp.RoundToZero):
            exponent = y * mp.log2(abs(x))
        if abs(exponent) > 4096:
            negative = x < 0 and mp.is_integer(y) and int(y) % 2
            return (f.inf if exponent > 0 else 0) | (f.sign if negative else 0)
    return None


def certify(f, op, a, b, start):
    x = number(f, a)
    y = mp.mpfr(b - 2**32 if b >= 2**31 else b) if op == 'powi' else number(f, b)
    def exact(w):
        return w, w, w, 0, 0, 0
    extreme = classify_extreme(f, op, x, y)
    if extreme is not None:
        if extreme % f.sign == 0:
            return extreme, extreme, extreme, 1-f.bias-f.fraction, (-1 if extreme else 0), (0 if extreme else 1)
        return exact(extreme)
    # Saturation at finite x approaches one from inside the unit interval.
    # exp(-128) and 2*exp(-256), even in units of 2^-53, are below 2^-64.
    if mp.is_finite(x) and ((op == 'expm1' and x < -128) or (op == 'tanh' and abs(x) > 128)):
        w = f.one | (f.sign if x < 0 else 0)
        return w, w-1, w, -f.fraction-1, (0 if x < 0 else -1), (1 if x < 0 else 0)

    limit = ({'ln': Fraction(501, 1000), 'exp': Fraction(511, 1000),
              'pow': Fraction(55, 100), 'powi': Fraction(55, 100)}.get(op, 1)
             if f.width == 64 else 1)
    precision = start
    while precision <= 16384:
        lo, hi = bounds(op, x, y, precision)
        if mp.is_nan(lo) and mp.is_nan(hi):
            return exact(f.nan)
        if lo == hi and (mp.is_infinite(lo) or not lo):
            return exact((f.sign if mp.is_signed(lo) else 0) | (f.inf if lo else 0))
        lo, hi = dyadic(lo), dyadic(hi)
        near = f.rn(lo)
        if near == f.rn(hi):
            if near % f.sign == f.inf:
                return exact(near)
            if near % f.sign == 0:
                exponent = 1-f.bias-f.fraction
                ticks = pow2(64-exponent)
                return near, near, near, exponent, (lo*ticks).__floor__(), (hi*ticks).__ceil__()
            min_unit = 1-f.bias-f.fraction
            def unit_exp(v):
                return max(min_unit, log2_floor(abs(v))-f.fraction)
            exponent = unit_exp(lo)
            if exponent == unit_exp(hi):
                unit = pow2(exponent)
                ref = f.value(near)
                l, h = (lo-ref)/unit, (hi-ref)/unit
                # Store residual endpoints as integer multiples of 2^-64 ulp.
                low_tick, high_tick = (l*2**64).__floor__(), (h*2**64).__ceil__()
                if high_tick-low_tick <= 2:
                    accepted = []
                    ambiguous = False
                    # Exact representable identities, signs and log's compositional
                    # RN reference get one word. For log its parity is checked separately.
                    if (lo == hi == ref or op == 'log' or
                            (op in ('acos', 'asin') and abs(x) in (0, 1)) or
                            (op == 'atan' and mp.is_infinite(x)) or
                            (op == 'atan2' and (not x or not y or mp.is_infinite(x) or mp.is_infinite(y)))):
                        accepted.append(near)
                    else:
                        for w in range(max(near - 3, near & f.sign), min(near + 3, (near & f.sign) | (f.inf-1))+1):
                            if w % f.sign == 0:
                                continue  # destination classification must match RN
                            delta = (f.value(w)-ref)/unit
                            if max(abs(delta-l), abs(delta-h)) <= limit:
                                accepted.append(w)
                            elif l-limit <= delta <= h+limit:
                                ambiguous = True
                    if accepted and not ambiguous:
                        return near, min(accepted), max(accepted), exponent, low_tick, high_tick
        precision *= 2
    raise ArithmeticError(f'uncertified {f.width} {op} {a:x} {b:x}')


def render(start, corpus=cases):
    rows = []
    for width in (32, 64):
        f = IEEE(width)
        for op, family, a, b in corpus(width):
            rn, first, last, exp, lo, hi = certify(f, op, a, b, start)
            words = ' '.join(f'{v:0{width//4}x}' for v in (a, b, rn, first, last))
            rows.append(f'{width} {op} {family} {words} {exp} {lo} {hi}')
    return '\n'.join(rows) + '\n'


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--write', action='store_true')
    parser.add_argument('--circular', action='store_true')
    args = parser.parse_args()
    from circular_cases import cases as circular
    corpus = circular if args.circular else cases
    data = render(256, corpus)
    assert data == render(512, corpus), 'directed precision runs disagree'
    path = Path(__file__).with_name('circular.txt' if args.circular else 'transcendental.txt')
    if args.write:
        path.write_text(data)
    elif data != path.read_text():
        raise SystemExit('stale transcendental oracle')
