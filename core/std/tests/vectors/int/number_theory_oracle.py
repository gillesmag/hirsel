"""Generate unsigned magnitude cases using Python's arbitrary-width integers."""

import argparse
import math
from pathlib import Path


MAX = (1 << 64) - 1


def logarithm(value, base):
    if value == 0 or base < 2:
        return 0, 0
    exponent = 0
    while base ** (exponent + 1) <= value:
        exponent += 1
    return 1, exponent


def cases():
    for value in (0, 1, 2, 3, MAX):
        for base in (0, 1, 2, 3, 10, MAX):
            yield 'ilog', (value, base), logarithm(value, base)
    for base, exponents in ((2, (7, 15, 16, 31, 32, 63)), (3, (7, 20, 40)), (10, (1, 2, 9, 18, 19))):
        for exponent in exponents:
            for delta in (-1, 0, 1):
                value = base ** exponent + delta
                yield 'ilog', (value, base), logarithm(value, base)
    for value in (0, 1, MAX):
        yield 'ilog10', (value,), logarithm(value, 10)
    for exponent in range(1, 20):
        for delta in (-1, 0, 1):
            value = 10 ** exponent + delta
            yield 'ilog10', (value,), logarithm(value, 10)
    for value in (0, 1, 2, 3, MAX):
        yield 'isqrt', (value,), (math.isqrt(value),)
    for root in (2, 3, 10, 255, 256, 257, 65535, 65536, 65537,
                 2147483647, 2147483648, 4294967294, 4294967295):
        for delta in (-1, 0, 1):
            value = root ** 2 + delta
            yield 'isqrt', (value,), (math.isqrt(value),)
    for a, b in ((0, 0), (0, MAX), (MAX, 0), (1, MAX), (MAX, MAX), (MAX, MAX - 1),
                 (49865, 69811), (69811, 49865), (30, 42), (1 << 63, 1 << 31),
                 (1, 0), (0, 1), (7, 1), (8, 12), (23, 15), (120, 84), (84, 120),
                 (1 << 63, (1 << 63) - 1), (12200160415121876738, 7540113804746346429),
                 (65536, 65535)):
        divisor, multiple = math.gcd(a, b), math.lcm(a, b)
        yield 'factors', (a, b), (divisor, int(multiple <= MAX), multiple if multiple <= MAX else 0)


def render():
    for op, args, result in cases():
        words = lambda values: ','.join(f'{word:016x}' for word in values)
        yield f'{op} {words(args)} {words(result)} {words(result)}\n'


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    fixture = Path(__file__).with_name('number_theory.txt')
    content = ''.join(render()).encode('ascii')
    if args.check:
        if fixture.read_bytes() != content:
            raise SystemExit(f'{fixture} differs from the exact oracle')
    else:
        fixture.write_bytes(content)
