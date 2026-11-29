"""Destination-word inputs for circular functions, roots and angle conversions."""
from fractions import Fraction
import random

from scalar_oracle import IEEE, pow2

GROUPS = {'trig': ('sin', 'cos', 'tan', 'asin', 'acos', 'atan', 'atan2'),
          'root': ('cbrt', 'hypot'), 'angle': ('to_radians', 'to_degrees')}
OPS = sum(GROUPS.values(), ())
BINARY = {'atan2', 'hypot'}


def cases(width):
    import gmpy2 as mp
    f = IEEE(width)
    rng = random.Random(3736 + width)
    rows = {}
    basic = [0, 1, 2, f.hidden-1, f.hidden, f.hidden+1, f.one-1, f.one,
             f.one+1, f.inf-2, f.inf-1, f.inf, f.nan, f.inf+1, f.nan+123]
    basic += [w | f.sign for w in basic]
    word = lambda x: f.rn(Fraction(x))
    def around(w):
        return [f.neighbor(w, False), w, f.neighbor(w, True)]
    def mpword(x):
        a, b = x.as_integer_ratio()
        return f.rn(Fraction(int(a), int(b)))
    def add(family, a, b=0):
        rows.setdefault((op, a, b), family)
    with mp.context(precision=1536):
        pi = mp.const_pi()
        from reduction_bound import reduction_bound
        hard = reduction_bound()[1] if width == 64 else []
        for op in OPS:
            if op in BINARY:
                for a in basic:
                    for b in (0, f.sign, f.one, f.sign | f.one, f.inf, f.sign | f.inf):
                        add('axis', a, b)
                        add('axis', b, a)
                    for b in around(a) if a % f.sign < f.inf else [a]:
                        add('diagonal', a, b)
                    add('exponent-gap', a, f.inf-1)
                    add('exponent-gap', f.inf-1, a)
                for i in range(32):
                    a = rng.randrange(f.inf)
                    b = rng.randrange(f.inf)
                    for sign in [0, f.sign]:
                        add('spread', a | sign, b)
                        add('spread', b, a | sign)
            else:
                for a in basic:
                    add('boundary', a)
                for i in range(32):
                    a = (i * (2*f.bias) // 31 << f.fraction) | rng.randrange(f.hidden)
                    add('spread', a)
                    add('spread', a | f.sign)
                for x in [0.2, -0.2, 0.3434, 0.5, 0.8923, 1.5, -2, 37.45, 123123.234375]:
                    add('zig-scalar', word(x))
            if op in ('sin', 'cos', 'tan'):
                for w in hard:
                    for a in around(w):
                        add('closest-quadrant', a)
                        add('closest-quadrant', a | f.sign)
                if width == 64:
                    for a in (0x3e47000000000000, 0x400921fb000fd5dd, 0x413921fb00000000,
                              0x5fe123456789abcd, 0xb87fcfc4114cc3af, 0x7cc7b935f9787110,
                              0x63330c9e7dd6fcaa, 0xdfd08564f85c148f):
                        add('libm-bits', a)
                for h in [0x3e400000, 0x3e46a09e, 0x3e500000, 0x3fe921fb, 0x4002d97c,
                          0x400921fb, 0x400f6a7a, 0x4012d97c, 0x4015fdbc, 0x401921fb,
                          0x401c463b, 0x413921fb]:
                    for edge in (h, h+1):
                        for a in around(word(IEEE(64).value(edge << 32))):
                            add('switch', a)
                            add('switch', a | f.sign)
                for k in (1, 2, 3, 4, 5, 31, 32, 33, 2**19-1, 2**20+1,
                          2**(f.fraction-1)+3, 2**(f.bias-1)+1):
                    for a in around(mpword(k*pi/2)):
                        add('quadrant', a)
                        add('quadrant', a | f.sign)
            if op in ('asin', 'acos', 'atan', 'atan2'):
                for x in [0.5, 1, 2, 2**60]:
                    for a in around(word(x)):
                        for sign in (0, f.sign):
                            if op == 'atan2':
                                add('switch', a | sign, f.one)
                                add('switch', f.one, a | sign)
                            else:
                                add('switch', a | sign)
            if op == 'hypot':
                for x, y in [(0,-1.2), (0.2,-0.34), (0.8923,2.636890), (1.5,5.25),
                             (37.45,159.835), (89.123,382.028905), (123123.234375,529428.707813),
                             (0.3,0.4)]:
                    add('zig-hypot', word(x), word(y))
                for e in [1-f.bias-f.fraction, -f.bias, -1, 0, f.bias-3, f.bias-2]:
                    for p, q in [(3,4), (5,12), (8,15)]:
                        for b in around(word(q*pow2(e))):
                            add('scaled-triple', word(p*pow2(e)), b)
                # Choose the other leg by inverting the exact overflow midpoint.
                limit = mp.exp2(f.bias+1) - mp.exp2(f.bias-f.fraction-1)
                for i in (1, 2, 3, 7, 31, 1024):
                    a = f.inf-i
                    v = f.value(a)
                    x = mp.mpfr(mp.mpq(v.numerator, v.denominator))
                    for b in around(mpword(mp.sqrt((limit-x)*(limit+x)))):
                        add('overflow-cut', a, b)
                        add('overflow-cut', b, a)
                for a in around(mpword(mp.sqrt(mp.mpfr(2)) * mp.exp2(f.bias))):
                    for b in around(a):
                        add('overflow', a, b)
                for a in around(word(pow2(-28))):
                    add('switch', f.one, a)
            if op == 'cbrt':
                for e in [-f.bias//3, -5, -1, 0, 6, (f.bias-12)//3]:
                    for m in (1,3,7,13):
                        for a in around(word((m*pow2(e))**3)):
                            add('cube', a)
                            add('cube', a | f.sign)
            if op not in BINARY:
                inverse = {'sin': mp.asin, 'cos': mp.acos, 'tan': mp.atan,
                           'asin': mp.sin, 'acos': mp.cos, 'atan': mp.tan, 'cbrt': lambda x: x**3,
                           'to_radians': lambda x: x*180/pi, 'to_degrees': lambda x: x*pi/180}
                mids = [word(0.0625), word(0.25), word(0.8125)]
                if op.startswith('to_'):
                    mids += [0, 1, f.hidden-1, f.one, f.inf-2, f.inf-1]
                for w in mids:
                    right = pow2(f.bias+1) if w+1 == f.inf else f.value(w+1)
                    midpoint = (f.value(w) + right)/2
                    center = mpword(inverse[op](mp.mpfr(mp.mpq(midpoint.numerator, midpoint.denominator))))
                    for a in around(center):
                        add('inverse-midpoint', a)
                        add('inverse-midpoint', a | f.sign)
    # Both separate calls and both tuple fields use exactly these same arguments.
    for (op, a, b), family in list(rows.items()):
        if op in ('sin', 'cos'):
            rows.setdefault(('cos' if op == 'sin' else 'sin', a, b), family)
    return [(op, family, a, b) for (op, a, b), family in rows.items()]
