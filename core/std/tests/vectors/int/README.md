# Exact number theory vectors

`number_theory.txt` contains 72 general logarithms, 60 base-ten logarithms,
44 roots and 20 factor pairs. Each row gives the operation, input words,
exact oracle words and reviewed parity words. Run
`python3 number_theory_oracle.py --check` to reproduce the checked-in
data with arbitrary-width Python integers, `math.isqrt`, `math.gcd`
and `math.lcm`. Hirsel checks square bounds and the gcd × lcm identity
with 128-bit products represented as two u64 words.

The factor group uses the Zig contributors' inputs `gcd(49865, 69811)`
and eight zero or representable magnitude pairs from the lcm test.
Signed test inputs enter as their unsigned magnitudes. Expected words
are recomputed using Hirsel's unsigned contract. [Zig gcd test](https://codeberg.org/ziglang/zig/src/commit/eb23216dd90ef2e031498c65824858720f78082c/lib/std/math/gcd.zig) · [Zig lcm test](https://codeberg.org/ziglang/zig/src/commit/eb23216dd90ef2e031498c65824858720f78082c/lib/std/math/lcm.zig) · [Zig MIT license](../float/LICENSE-zig)
