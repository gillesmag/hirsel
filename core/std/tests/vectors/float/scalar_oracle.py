"""Generate the exact scalar corpus without host floating-point arithmetic."""

import argparse
from fractions import Fraction
from pathlib import Path
import random


def pow2(exponent):
    return Fraction(1 << max(exponent, 0), 1 << max(-exponent, 0))


def log2_floor(value):
    guess = value.numerator.bit_length() - value.denominator.bit_length()
    return guess - (value < pow2(guess))


class IEEE:
    def __init__(self, width):
        self.width = width
        self.fraction, self.bias = {32: (23, 127), 64: (52, 1023)}[width]
        self.hidden = 1 << self.fraction
        self.sign = 1 << (width - 1)
        self.inf = self.sign - self.hidden
        self.nan = self.inf | (self.hidden >> 1)
        self.one = self.bias * self.hidden

    def value(self, word):
        unbiased, mantissa = divmod(word % self.sign, self.hidden)
        significand = mantissa + (self.hidden if unbiased else 0)
        result = significand * pow2(max(unbiased, 1) - self.bias - self.fraction)
        return -result if word & self.sign else result

    def rn(self, value, zero_sign=False):
        sign = self.sign if value < 0 or (not value and zero_sign) else 0
        if not value:
            return sign
        magnitude = abs(value)
        exponent = log2_floor(magnitude)
        spacing = pow2(max(exponent, 1 - self.bias) - self.fraction)
        significand = round(magnitude / spacing)
        # Addition carries into the next binade, including across the
        # normal/subnormal and finite/infinite boundaries.
        field = max(0, exponent + self.bias - 1) * self.hidden
        return sign | min(self.inf, field + significand)

    def add(self, a, b):
        ma, mb = a % self.sign, b % self.sign
        if ma > self.inf or mb > self.inf:
            return self.nan
        if ma == mb == self.inf and a != b:
            return self.nan
        if ma == self.inf:
            return a
        if mb == self.inf:
            return b
        return self.rn(self.value(a) + self.value(b), a == b == self.sign)

    def divide(self, a, b):
        ma, mb = a % self.sign, b % self.sign
        sign = (a ^ b) & self.sign
        if ma > self.inf or mb > self.inf or ma == mb == self.inf or ma == mb == 0:
            return self.nan
        if ma == self.inf or mb == 0:
            return sign | self.inf
        if mb == self.inf:
            return sign
        return self.rn(self.value(a) / self.value(b), bool(sign))

    def remainder(self, a, b):
        ma, mb = a % self.sign, b % self.sign
        if ma >= self.inf or mb > self.inf or mb == 0:
            return self.nan
        if mb == self.inf:
            return a
        x, y = self.value(a), self.value(b)
        return self.rn(x - int(x / y) * y, bool(a & self.sign))

    def neighbor(self, word, up):
        if word % self.sign > self.inf:
            return self.nan
        if word % self.sign == 0:
            return 1 if up else self.sign | 1
        # Use a monotonically increasing encoding, including ordered zeros.
        mask = 2 * self.sign - 1
        key = mask ^ word if word & self.sign else self.sign | word
        key = min(self.sign | self.inf, max(mask ^ (self.sign | self.inf), key + (1 if up else -1)))
        return key ^ self.sign if key & self.sign else mask ^ key

    def sqrt(self, word):
        if word in (0, self.sign, self.inf):
            return word
        if word > self.inf:
            return self.nan
        x = self.value(word)
        low, high = 0, self.inf
        while high - low > 1:
            middle = (low + high) // 2
            if self.value(middle) ** 2 <= x:
                low = middle
            else:
                high = middle
        midpoint_squared = ((self.value(low) + self.value(high)) / 2) ** 2
        return high if x > midpoint_squared or (x == midpoint_squared and low & 1) else low

    def words(self, operation, inputs):
        a, *tail = inputs
        b = tail[0] if tail else 0
        sign = a & self.sign
        ma, mb = a % self.sign, b % self.sign
        finite = ma < self.inf
        x = self.value(a) if finite else None
        cls = 0 if ma == 0 else 1 if ma < self.hidden else 2 if finite else 3 if ma == self.inf else 4
        predicates = {
            'is_nan': cls == 4, 'is_infinite': cls == 3, 'is_finite': cls < 3,
            'is_normal': cls == 2, 'is_subnormal': cls == 1,
            'is_sign_positive': not sign, 'is_sign_negative': bool(sign),
        }
        if operation == 'classify':
            return cls,
        if operation in predicates:
            return int(predicates[operation]),
        if operation == 'copysign':
            return self.nan if cls == 4 else ma | (b & self.sign),
        if operation == 'signum':
            return self.nan if cls == 4 else sign | self.one,
        if operation in ('min', 'max'):
            if mb > self.inf:
                return a,
            if ma > self.inf:
                return b,
            if ma == mb == 0:
                return (a | b if operation == 'min' else a & b),
            # Signed zeros were handled above. Compare monotonically by signed magnitude.
            key = lambda w: -(w % self.sign) if w & self.sign else w
            return (min if operation == 'min' else max)((a, b), key=key),
        if operation == 'clamp':
            c = tail[1]
            key = lambda w: -(w % self.sign) if w & self.sign else w
            return (a if cls == 4 else b if key(a) < key(b) else c if key(a) > key(c) else a),
        if operation in ('next_up', 'next_down'):
            return self.neighbor(a, operation == 'next_up'),
        if operation == 'nextafter':
            if ma > self.inf or mb > self.inf:
                return self.nan,
            if a == b or ma == mb == 0:
                return b,
            key = lambda w: -(w % self.sign) if w & self.sign else w
            return self.neighbor(a, key(a) < key(b)),
        if operation in ('frexp', 'ilogb'):
            if x is None or x == 0:
                return (a, 0) if operation == 'frexp' else (0, 0)
            exponent = log2_floor(abs(x))
            if operation == 'ilogb':
                return 1, exponent % (1 << 32)
            return self.rn(x / pow2(exponent + 1)), (exponent + 1) % (1 << 32)
        if operation == 'ldexp':
            exponent = b if b < 1 << 31 else b - (1 << 32)
            if x is None or not x:
                return a,
            # The widest finite-to-subnormal distance is below 2100.
            if exponent > 2100:
                return sign | self.inf,
            if exponent < -2100:
                return sign,
            return self.rn(x * pow2(exponent)),
        if operation == 'fmod':
            return self.remainder(a, b),
        if operation in ('rem_euclid', 'div_euclid'):
            remainder = self.remainder(a, b)
            if remainder == self.nan:
                return self.nan,
            negative = bool(remainder & self.sign and remainder != self.sign)
            if operation == 'rem_euclid':
                return (self.add(remainder, mb) if negative else remainder),
            quotient = self.divide(a, b)
            if quotient % self.sign < self.inf:
                quotient = self.rn(Fraction(int(self.value(quotient))), bool(quotient & self.sign))
            return (self.add(quotient, (b ^ self.sign) & self.sign | self.one) if negative else quotient),
        if operation == 'midpoint':
            if not finite or mb >= self.inf:
                return self.add(a, b),
            return self.rn((x + self.value(b)) / 2, a == b == self.sign),
        if operation == 'recip':
            return self.divide(self.one, a),
        if operation == 'sqrt':
            return self.sqrt(a),
        if operation == 'abs':
            return (self.nan if cls == 4 else ma),
        if operation in ('floor', 'ceil', 'trunc', 'round', 'round_even'):
            if not finite:
                return a,
            truncated = int(x)
            if operation == 'floor':
                truncated = x.__floor__()
            elif operation == 'ceil':
                truncated = x.__ceil__()
            elif operation == 'round':
                truncated = int(abs(x) + Fraction(1, 2)) * (-1 if x < 0 else 1)
            elif operation == 'round_even':
                truncated = round(x)
            return self.rn(Fraction(truncated), bool(sign)),
        if operation in ('fract', 'modf'):
            if not finite:
                return (sign if cls == 3 else self.nan, a) if operation == 'modf' else (self.nan,)
            whole = int(x)
            fraction = self.rn(x - whole, operation == 'modf' and bool(sign))
            return (fraction, self.rn(Fraction(whole), bool(sign))) if operation == 'modf' else (fraction,)
        if operation in ('mul_add', 'separate'):
            c = tail[1]
            product = x * self.value(b)
            product_negative = bool((a ^ b) & self.sign)
            if operation == 'separate':
                return self.add(self.rn(product, product_negative), c),
            return self.rn(product + self.value(c), product_negative and not product and c == self.sign),
        if operation == 'bits':
            return a,
        raise ValueError(operation)


# Decimal truncations of the named real constants. Verify that both ends of
# each enclosing decimal interval round to the same result.
CONSTANTS = {
    'PI': '3.14159265358979323846264338327950288419716939937510',
    'TAU': '6.28318530717958647692528676655900576839433879875021',
    'E': '2.71828182845904523536028747135266249775724709369995',
    'FRAC_PI_2': '1.57079632679489661923132169163975144209858469968755',
    'FRAC_PI_4': '0.78539816339744830961566084581987572104929234984377',
    'SQRT_2': '1.41421356237309504880168872420969807856967187537694',
    'LN_2': '0.69314718055994530941723212145817656807550013436025',
    'LN_10': '2.30258509299404568401799145468436420760110148862877',
    'LOG2_E': '1.44269504088896340735992468100189213742664595415298',
    'LOG10_E': '0.43429448190325182765112891891660508229439700580366',
}


def cases(f):
    s, h, i, o = f.sign, f.hidden, f.inf, f.one
    for name, decimal in CONSTANTS.items():
        lower = Fraction(decimal)
        answer = f.rn(lower)
        assert answer == f.rn(lower + Fraction(1, 10**50))
        yield name, 'constant', (), (answer,)
    for name, result in {
        'MAX': i - 1, 'MIN': s | (i - 1), 'MIN_POSITIVE': h, 'MIN_SUBNORMAL': 1,
        'EPSILON': f.rn(pow2(-f.fraction)), 'INFINITY': i, 'NEG_INFINITY': s | i, 'NAN': f.nan,
    }.items():
        yield name, 'constant', (), (result,)

    def case(op, family, *inputs):
        canonical = tuple(f.nan if word % s > i and not (op == 'ldexp' and index == 1) else word
                          for index, word in enumerate(inputs))
        return op, family, inputs, f.words(op, canonical)

    edges = (0, 1, h - 1, h, h + 1, o - 1, o, o + 1, i - 2, i - 1, i, i | 1, f.nan | 42)
    unary = ('bits', 'classify', 'is_nan', 'is_infinite', 'is_finite', 'is_normal', 'is_subnormal',
             'is_sign_positive', 'is_sign_negative', 'signum', 'next_up', 'next_down',
             'frexp', 'ilogb', 'fract', 'modf', 'recip', 'sqrt', 'abs', 'floor', 'ceil', 'trunc',
             'round', 'round_even')
    for word in edges:
        for sign in (0, s):
            for op in unary:
                yield case(op, 'boundary', word | sign)
    for sign in (0, s):
        for rational in (Fraction(1, 2), Fraction(3, 2), Fraction(5, 2), Fraction(13, 8)):
            for op in ('floor', 'ceil', 'trunc', 'round', 'round_even', 'fract', 'modf', 'sqrt'):
                yield case(op, 'rounding', f.rn(rational) | sign)
        for word in (0, 1, 3, h - 1, h, h + 1, o, i - 1, i, i | 3):
            for n in (-2**31, -2 - f.bias - f.fraction, -f.fraction - 1, -1, 0, 1,
                      f.bias + f.fraction, 2**31 - 1):
                yield case('ldexp', 'scale-boundary', word | sign, n % (1 << 32))
    pairs = ((0, s), (s, 0), (s, s), (1, 2), (1, 4), (s | 1, s | 4), (h - 1, h),
             (h, 1), (i - 1, i - 1), (i - 1, s | (i - 1)), (i - 1, 1),
             (1, s | (i - 1)), (i - 1, 3), (s | (i - 1), h - 1), (s | 3, i),
             (s | h, 1), (h + 1, 3), (i, i), (i, s | i), (i, s | o),
             (i | 3, o), (o, s | i | 17), (i | 1, s | i | 7), (o, 0), (s | o, s | o),
             (f.rn(Fraction(-7, 2)), f.rn(Fraction(-2))))
    for pair in pairs:
        for op in ('min', 'max', 'copysign', 'nextafter', 'fmod', 'rem_euclid', 'div_euclid', 'midpoint'):
            yield case(op, 'pair-boundary', *pair)
    for a, b, c in ((s, 0, o), (0, s | o, s), (o, o, i), (i | 1, 0, o),
                    (i, 0, o), (s | i, s | o, 0), (1, s | i, i), (i, o, o)):
        yield case('clamp', 'bounds', a, b, c)

    # Rust libm case_list.rs, original six subnormal-divisor regressions.
    fmod_inputs = {
        32: (('2.1', '8.858e-42'), ('2.1', '6.39164e-40'), ('5.5', '6.39164e-40'),
             ('-151.189', '6.39164e-40')),
        64: (('2.1', '3.123e-320'), ('2.1', '2.253547e-318')),
    }
    for a, b in fmod_inputs[f.width]:
        yield case('fmod', 'libm-fmod', f.rn(Fraction(a)), f.rn(Fraction(b)))

    # Zig math/nextafter.zig "float", all binary32 and binary64 inputs.
    normal, subnormal = {32: (0x3f80091a, 0x0000091a), 64: (0x3ff0000000001234, 0x1234)}[f.width]
    for a, goal in ((normal, o + h), (subnormal, o)):
        for word in (a, s | a):
            for toward in (goal, s | goal, word):
                yield case('nextafter', 'zig-neighbor', word, toward)
    sixteen = o + 4 * h
    for pair in ((sixteen - 1, i), (sixteen, s | i),
                 (s | (sixteen - 1), s | i), (s | sixteen, i),
                 (h, s | i), (s | h, i), (h - 1, i), (s | (h - 1), s | i)):
        yield case('nextafter', 'zig-neighbor', *pair)
    for word in (0, s):
        for toward in (0, s, i, s | i):
            yield case('nextafter', 'zig-neighbor', word, toward)
    for sign in (0, s):
        for toward in (0, s, i | (sign ^ s)):
            yield case('nextafter', 'zig-neighbor', sign | 1, toward)
        for pair in ((sign | i, sign | i), (sign | i, (sign ^ s) | i),
                     (sign | (i - 1), sign | i)):
            yield case('nextafter', 'zig-neighbor', *pair)
    for pair in ((o, f.nan), (f.nan, o), (f.nan, f.nan), (i, f.nan), (s | i, f.nan),
                 (f.nan, i), (f.nan, s | i)):
        yield case('nextafter', 'zig-neighbor', *pair)

    # Zig math/ilogb.zig "32 special" / "64 special", translating sentinels to None.
    for word in (i, s | i, 0, f.nan):
        yield case('ilogb', 'zig-ilogb', word)

    for args in ((1, s | 1, 0), (o + 1, o - 2, s | o), (i - 1, o + h, s | (i - 1))):
        for op in ('mul_add', 'separate'):
            family = 'libm-fma' if args == (1, s | 1, 0) and f.width == 64 else 'fused'
            yield case(op, family, *args)
    if f.width == 64:
        for args in ((f.rn(Fraction('0.999999999999999')), f.rn(Fraction('1.0000000000000013')), 0),
                     (0x000000000100001, 0x7feffffffffffffb, 0)):
            yield case('mul_add', 'compiler-builtins-fma', *args)

    rng = random.Random(3701 + f.width)
    exponent_fields = 2 * f.bias + 1
    for index in range(18):
        a = (index * (exponent_fields - 1) // 17) * h | rng.randrange(h) | (s if index % 2 else 0)
        b = rng.randrange(i) | (s if index % 3 else 0)
        for op in ('fmod', 'midpoint', 'nextafter'):
            yield case(op, 'exponent-spread', a, b)
        for op in ('frexp', 'ilogb', 'sqrt', 'recip'):
            yield case(op, 'exponent-spread', a)
        n = (index * 271) % (2 * f.bias + 1) - f.bias
        yield case('ldexp', 'exponent-spread', a, n % (1 << 32))


def render():
    for width in (32, 64):
        f = IEEE(width)
        for row, (op, family, inputs, answers) in enumerate(cases(f), 1):
            fields = lambda words: ','.join(f'{w:0{width // 4}x}' for w in words) or '-'
            # Each exact oracle result admits a single word. Only this word can
            # enter the parity column after evaluator review.
            want = fields(answers)
            yield f'{width} {op} {family}/{row} {fields(inputs)} exact {want} {want}\n'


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
