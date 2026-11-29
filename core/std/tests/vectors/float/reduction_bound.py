"""Bound proximity to any half quadrant for *all* finite binary64 reducer inputs."""
from fractions import Fraction
from pathlib import Path
import re

import gmpy2 as mp


def closest_multiple(a, b, max_q):
    """Minimize |q*a-p*b| for 1 <= q <= max_q by best approximations of the second kind."""
    rem, prev = a % b, b
    q, prev_q = 1, 0
    while rem:
        step, nxt = divmod(prev, rem)
        next_q = prev_q + step * q
        if next_q > max_q:
            break
        rem, prev = nxt, rem
        q, prev_q = next_q, q
    return rem, q


def reduction_bound():
    source = (Path(__file__).resolve().parents[3] / 'float.hirsel').read_text()
    # Array type ends at the first ], literals end at the second.
    limbs = source.split('const TWO_OVER_PI:', 1)[1].split(']', 1)[1].split(']', 1)[0]
    table = sum(int(w, 16) << (64*i) for i, w in enumerate(re.findall(r'0x[0-9a-f]+', limbs)))
    for mode, opposite in [(mp.RoundDown, mp.RoundUp), (mp.RoundUp, mp.RoundDown)]:
        with mp.context(precision=1536, round=opposite):
            pi = mp.const_pi()
        with mp.context(precision=1536, round=mode):
            assert int(mp.floor(mp.exp2(1281) / pi)) == table
    best = Fraction(1)
    worst = []
    for exponent in range(-1, 1024):
        # x = m * 2^(e-52). Distance of 4*x/pi from the nearest integer
        # covers both the integer and half-integer boundaries of 2*x/pi.
        denominator = 1 << (1280 + 51 - exponent)
        rem, q = closest_multiple(table, denominator, (1 << 53)-1)
        # Factor truncation changes 4*x/pi by strictly less than 2^-255.
        distance = Fraction(rem, denominator) - Fraction(1, 1 << 255)
        assert distance > Fraction(1, 1 << 62)
        best = min(distance, best)
        # Keep real, normalized mantissas from the closest convergents.
        m = q * (((1 << 52) + q - 1) // q)
        worst.append((distance, ((exponent+1023) << 52) + m - (1 << 52)))
    return best, [word for _, word in sorted(worst)[:12]]


if __name__ == '__main__':
    bound, words = reduction_bound()
    print(f'distance of 4*x/pi from an integer exceeds {float(bound):.12g}')
    print('inputs', *(f'{word:016x}' for word in words))
