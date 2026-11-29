"""Write the SEM-11 word corpus to stdout. Requires gmpy2 (MPFR)."""
from fractions import Fraction
from itertools import product
import json
import operator
import struct

import gmpy2 as mp


def exact_fraction(value):
    numerator, denominator = value.as_integer_ratio()
    return Fraction(int(numerator), int(denominator))


class Format:
    def __init__(self, width):
        self.width = width
        self.fraction = {32: 23, 64: 52}[width]
        self.code = {32: ">f", 64: ">d"}[width]
        self.sign = 1 << (width - 1)
        self.inf = self.sign - (1 << self.fraction)
        self.nan = self.inf + (1 << (self.fraction - 1))
        self.one = ((self.inf >> self.fraction) // 2) << self.fraction
        self.mask = (1 << width) - 1

    def value(self, word):
        value, = struct.unpack(self.code, word.to_bytes(self.width // 8, "big"))
        return mp.mpfr(value)

    def word(self, value):
        if mp.is_nan(value):
            return self.nan
        return int.from_bytes(struct.pack(self.code, float(value)), "big")

    def canonical(self, word):
        return self.nan if word % self.sign > self.inf else word

    def extremum(self, a, b, maximum):
        if self.canonical(a) == self.nan:
            return self.canonical(b)
        if self.canonical(b) == self.nan:
            return a
        if a % self.sign == b % self.sign == 0:
            return (a & b) if maximum else (a | b)
        greater = self.value(a) > self.value(b)
        return a if greater == maximum else b

    def certify(self, word, exact, sqrt=False):
        """Check the two nearest-even midpoint inequalities using exact rationals."""
        word %= self.sign
        if word == self.inf:
            largest = exact_fraction(self.value(word - 1))
            neighbor = exact_fraction(self.value(word - 2))
            assert abs(exact) >= largest + (largest - neighbor) / 2
            return
        middle = exact_fraction(self.value(word))
        previous = exact_fraction(self.value(word - 1)) if word else -exact_fraction(self.value(1))
        following = (exact_fraction(self.value(word + 1)) if word + 1 < self.inf
                     else middle + middle - previous)
        low, high = (middle + previous) / 2, (middle + following) / 2
        if sqrt:
            low, high = max(low, 0) ** 2, high ** 2
        x = abs(exact)
        assert low <= x <= high and (word % 2 == 0 or x not in (low, high))

    def arithmetic(self, op, words):
        args = [self.value(w) for w in words]
        operators = dict(add=mp.add, sub=mp.sub, mul=mp.mul, div=mp.div,
                         sqrt=mp.sqrt, mul_add=mp.fma, neg=operator.neg, abs=abs)
        result = self.word(operators[op](*args))
        if all(mp.is_finite(x) for x in args):
            if op == "div" and args[1] != 0:
                self.certify(result, exact_fraction(args[0]) / exact_fraction(args[1]))
            if op == "sqrt" and args[0] >= 0:
                self.certify(result, exact_fraction(args[0]), sqrt=True)
        return result

    def hex(self, words):
        return [f"{w:0{self.width // 4}x}" for w in words]


def corpus(f, n):
    def row(op, operands, result, *, out=f, **extra):
        print(json.dumps(dict(shape=f"f{f.width}x{n}", op=op,
                              args=[f.hex(arg) for arg in operands],
                              want=out.hex(result), **extra), separators=(",", ":")))

    def packets(samples):
        for start in range(0, len(samples), n):
            yield [samples[(start + i) % len(samples)] for i in range(n)]

    unit = 1 << f.fraction
    nz = f.sign
    one, inf, nan = f.one, f.inf, f.nan
    values = [0, nz, 1, nz + 1, unit - 1, unit, unit + 1, one - 1,
              one, one + 1, one | nz, inf - 1, (inf - 1) | nz, inf,
              inf | nz, nan, nan + 7, (nan + 2) | nz, inf + 1, (inf + 9) | nz]
    for xs in packets(values):
        row("from", [xs], [f.canonical(x) for x in xs])
        for x in xs:
            row("splat", [[x]], [f.canonical(x)] * n)
        for op in ("neg", "abs", "sqrt"):
            row(op, [xs], [f.arithmetic(op, [x]) for x in xs])
        for op in ("from_bits", "to_bits"):
            row(op, [xs], [f.canonical(x) for x in xs])
        for op, classify in (("is_nan", mp.is_nan), ("is_finite", mp.is_finite)):
            row(op, [xs], [f.mask if classify(f.value(x)) else 0 for x in xs])

    # Permute the Cartesian product so adjacent lanes include different classes.
    pairs = list(product(values, repeat=2))
    pairs = [pairs[i * 37 % len(pairs)] for i in range(len(pairs))]
    for packet in packets(pairs):
        xs, ys = zip(*packet)
        for op in ("add", "sub", "mul", "div"):
            row(op, [xs, ys], [f.arithmetic(op, pair) for pair in packet])
        for op in ("min", "max"):
            row(op, [xs, ys], [f.extremum(a, b, op == "max") for a, b in packet])
        for op in ("eq", "ne", "lt", "le", "gt", "ge"):
            predicate = getattr(operator, op)
            row(op, [xs, ys], [f.mask if predicate(f.value(a), f.value(b)) else 0
                               for a, b in packet])

    # The first three triples separate fused rounding from a rounded product.
    triples = [(one + 1, one - 2, one | nz), (inf - 1, one + unit, (inf - 1) | nz),
               (nz + 1, one - unit, nz), (inf, 0, one), (one, inf, inf | nz),
               (nan + 3, one, one), (unit, one - 1, nz + unit)]
    residual = f.word(-(mp.mpfr(2) ** (-2 * f.fraction)))
    assert f.arithmetic("mul_add", triples[0]) == residual
    assert f.arithmetic("mul_add", triples[1]) == inf - 1
    assert f.arithmetic("mul_add", triples[2]) == nz
    for packet in packets(triples):
        operands = list(zip(*packet))
        row("mul_add", operands, [f.arithmetic("mul_add", t) for t in packet])
        products = [f.arithmetic("mul", [a, b]) for a, b, _ in packet]
        row("mul_then_add", operands, [f.arithmetic("add", [p, c])
                                       for p, c in zip(products, operands[2])])

    def tree(xs, combine):
        while len(xs) > 1:
            xs = [combine(a, b) for a, b in zip(xs[::2], xs[1::2])]
        return xs[0]

    large = f.word(mp.mpfr(2) ** (f.fraction + 2))
    patterns = [[large, one, large | nz, one], [nz], [inf, inf | nz],
                [nan, nan | nz], [one] + [nan] * (n - 1)]
    if n == 8:
        patterns.append([large, one, large | nz, one, large | nz, one, large, one])
    for pattern in patterns:
        xs = [pattern[i % len(pattern)] for i in range(n)]
        row("sum", [xs], [tree(xs, lambda a, b: f.arithmetic("add", [a, b]))])
        for op in ("reduce_min", "reduce_max"):
            row(op, [xs], [tree(xs, lambda a, b: f.extremum(a, b, op == "reduce_max"))])
    xs = [one + 1, one | nz] + [0] * (n - 2)
    ys = [one - 2, one] + [one] * (n - 2)
    # A serial fused accumulator also differs when the -1 product comes first.
    for left, right in ((xs, ys), (xs[::-1], ys[::-1])):
        products = [f.arithmetic("mul", p) for p in zip(left, right)]
        row("dot", [left, right], [tree(products, lambda a, b: f.arithmetic("add", [a, b]))])
    a = [f.word(mp.mpfr(i + 1)) for i in range(n)]
    b = [f.word(mp.mpfr(n + i + 1)) for i in range(n)]
    for i in range(n):
        row("extract", [a], [a[i]], index=i)
        mask = [1] * n
        mask[i] = nz
        row("select", [mask, a, b], b[:i] + [a[i]] + b[i + 1:])
        row("bitmask", [mask], [1 << i], out=Format(64))
    def shuffle(indices):
        row("shuffle", [a, b], [(a + b)[i] for i in indices], indices=indices)
    for start in range(2 * n):
        shuffle([(start + i) % (2 * n) for i in range(n)])
    shuffle([2 * n - 1] * n)
    for stride in [1 << d for d in range(n.bit_length() - 1)]:
        shuffle([n + j - stride if j & stride else j for j in range(n)])
        shuffle([n + j if j & stride else j + stride for j in range(n)])
    shuffle([2 * n - 1] + list(range(1, n)))
    for side in range(2):
        shuffle([i // 2 + (n if i % 2 else 0) + side * (n // 2) for i in range(n)])
        shuffle([2 * i + side for i in range(n)])

    for signed, width in product((False, True), (8, 16, 32, 64)):
        high = 1 << (width - signed)
        low = -high if signed else 0
        kind = ("i" if signed else "u") + str(width)
        boundary = [nan, inf, inf | nz, f.word(mp.mpfr("-0.75")), one | nz, nz]
        for bound in (low, high, low - 1):
            center = f.word(mp.mpfr(bound))
            boundary.extend(w for w in (center - 1, center, center + 1) if 0 <= w <= f.mask)
        for xs in list(packets(boundary)) + [[x] * n for x in boundary] + [
                [a, b] + [0] * (n - 2) for a, b in ((inf, nan), (nan, inf))]:
            result = []
            for word in xs:
                x = f.value(word)
                if mp.is_nan(x) or mp.is_infinite(x) or not low <= mp.trunc(x) < high:
                    error = "NaN" if mp.is_nan(x) else "OutOfRange"
                    row("to_int", [xs], [], integer=kind, error=error)
                    break
                result.append(f"{int(mp.trunc(x)) % (1 << width):0{width // 4}x}")
            else:
                print(json.dumps(dict(shape=f"f{f.width}x{n}", op="to_int", args=[f.hex(xs)],
                                      integer=kind, want=result), separators=(",", ":")))
        ties = (1 << (f.fraction + 1)) + 1
        midpoint = (1 << 63) + (1 << 39)
        inputs = [i for i in [low, high - 1, -ties, ties, ties + 2, midpoint - 1,
                              midpoint, midpoint + 1, 0, 1] if low <= i < high]
        for xs in packets(inputs):
            words = [f"{x % (1 << width):0{width // 4}x}" for x in xs]
            print(json.dumps(dict(shape=f"f{f.width}x{n}", op="from_int", integer=kind,
                                  args=[words], want=f.hex([f.word(mp.mpfr(x)) for x in xs])),
                             separators=(",", ":")))

    dst = Format(96 - f.width)
    if f.width == 64:
        for value in (mp.mpfr(1) + mp.mpfr(2) ** -24, mp.mpfr(2) ** -150,
                      mp.mpfr(2) ** 128 - mp.mpfr(2) ** 103):
            center = f.word(value)
            values.extend([center - 1, center, center + 1, center | nz])
    def converted(xs):
        decoded = [f.value(x) for x in xs]
        with mp.context(mp.ieee(dst.width)):
            return [dst.word(+x) for x in decoded]
    for xs in packets(values):
        if n == 4:
            row("widen" if f.width == 32 else "narrow", [xs], converted(xs), out=dst)
        if f.width == 32:
            row("widen_low", [xs], converted(xs[:n // 2]), out=dst)
            row("widen_high", [xs], converted(xs[n // 2:]), out=dst)
        else:
            ys = xs[::-1]
            row("narrow_pair", [xs, ys], converted(xs + ys), out=dst)


if __name__ == "__main__":
    for width, n in ((32, 4), (32, 8), (64, 2), (64, 4)):
        with mp.context(mp.ieee(width)):
            corpus(Format(width), n)
