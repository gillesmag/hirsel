# Float

[API overview](../API.md). [Operations and contracts](../float.hirsel).

This module extends core's float conversions with decimal parsing, formatting
and numeric helpers. Parsing at each width rounds directly to that width.
The decimal parser uses an exact fast path, Eisel-Lemire multiplication and a
bounded stack decimal fallback, with no allocation. The source gives the grammar,
range errors and formatting rules for each operation.

float's push_fixed64 builds its digits as Bytes
and passes them through `string.from_utf8`, revalidating about 20 ASCII bytes per number that
it wrote itself. That revalidation stays in std (no core entry point) until it shows in a
profile.

`push_json_f64` uses the same shortest round-trip digits as `push_f64`.
It spells them as serde_json does, with a fractional zero for finite
integers in decimal form, signed exponents in scientific form, and `null`
for nonfinite values. `std.json.write_f64` uses this formatter.

`shortest32` returns the coefficient and exponent of the shortest round-trip
decimal. The binary32 width bounds the cost of its integer products and
digit removal. It allocates nothing.

`sin`, `cos`, and `sin_cos` take radians and use Rust libm's binary64
kernels and argument reduction. `sin_cos` returns the sine first and shares
one reduction. All finite inputs, including signed zero and the largest
finite magnitudes, follow the same implementation on the evaluator,
Cranelift, and LLVM. Infinities and NaN return canonical NaN.

## Natural logarithms and powers

`ln(x: f64) -> f64` returns the natural logarithm of a positive finite
input, including a subnormal, within 0.501 ulp. It returns +0 for 1,
−∞ for either signed zero, +∞ for +∞, and canonical NaN for a negative
input or NaN.

`pow(x: f64, y: f64) -> f64` returns x raised to y. For finite results
its error is at most 0.55 ulp. Overflow yields infinity. Both bounds
use the binary64 spacing at
the exact result's magnitude, with spacing 2⁻¹⁰⁷⁴ in the subnormal range.

The special cases follow IEEE 754 `pow` and C Annex F, in this order.

| Condition | Result |
|---|---|
| y is either zero, or x is +1 | +1, including when the other operand is NaN |
| Either operand is NaN | Canonical NaN |
| y is infinite and \|x\| = 1 | +1 |
| y is +∞ | +0 for \|x\| < 1, +∞ for \|x\| > 1 |
| y is −∞ | +∞ for \|x\| < 1, +0 for \|x\| > 1 |
| x is either zero | Zero for positive y, infinity for negative y |
| x is either infinity | Infinity for positive y, zero for negative y |
| x is negative and y is nonintegral | Canonical NaN |

For finite nonzero y, a negative base gives a negative numeric result
exactly when y is an odd integer. This sign rule includes signed zero and
infinity, including results from underflow and overflow. Subnormal operands
and results follow the same rules as other binary64 values.
