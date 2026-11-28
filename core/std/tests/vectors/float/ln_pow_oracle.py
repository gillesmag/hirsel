"""Regenerate the checked-in sweep with MPFR (requires gmpy2)."""
import math
from pathlib import Path
import struct

import gmpy2 as mp


def bits(x):
    return struct.unpack('>Q', struct.pack('>d', x))[0]


def value(b):
    return struct.unpack('>d', struct.pack('>Q', b))[0]


def arguments():
    # Straddle the 128 reduction intervals and cover the full input exponent range.
    for i in range(128):
        z = value(0x3fe6955500000000 + (i << 45) + (i % 3 - 1))
        yield 'ln', (math.ldexp(z, (37 * i) % 2027 - 1013),)
        yield 'pow', (z, (i - 61.25) * 19)
    for b in (1, 2, (1 << 52) - 1, 1 << 52, bits(1.0) - 2, bits(1.0) - 1,
              bits(1.0) + 1, bits(1.0) + 2, bits(2.0), 0x7fefffffffffffff):
        yield 'ln', (value(b),)
    for x, y in ((value(1), 1), (value(1), 0.5), (value(1), -0.5), (-value(1), 1),
                 (value(0x7fefffffffffffff), 1), (-2, 3), (-2, -3), (-2, 4), (-2, -4),
                 (2, -1074), (2, -1075), (2, math.nextafter(-1075, 0)),
                 (2, math.nextafter(-1075, -math.inf)), (2, -1022),
                 (2, math.nextafter(1024, 0)), (2, math.nextafter(-1022, 0)),
                 (2, math.nextafter(-1022, -math.inf)), (2, 2**-65), (2, -2**-65)):
        yield 'pow', (x, y)
    for step in (-17, -2, -1, 1, 2, 17):
        for exponent in (-2**52 + 1, 2**52, 2**53, 2**54 + 4):
            yield 'pow', (value(bits(1.0) + step), exponent)
    for x in (0.73, 1.03, math.pi, -1.03125):
        for y in (-701, 21, 327):
            if x == math.pi and y == -701:
                continue  # Below half the minimum subnormal.
            yield 'pow', (x, y)


def render(precision):
    rows = []
    with mp.context(precision=precision):
        for op, args in arguments():
            a = [mp.mpfr(x) for x in args]
            exact = mp.log(a[0]) if op == 'ln' else a[0] ** a[1]
            nearest = float(exact)
            unit = math.ldexp(1.0, max(-1074, mp.get_exp(abs(exact)) - 53))
            residual = float((exact - nearest) / unit)
            fields = [*args, nearest, unit, residual]
            rows.append(op + ' ' + ' '.join(f'{bits(v):016x}' for v in fields))
    return '\n'.join(rows) + '\n'


if __name__ == '__main__':
    fixture = render(256)
    assert fixture == render(512)
    Path(__file__).with_name('ln_pow.txt').write_text(fixture, encoding='ascii')
