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

## Exponentials, logarithms and hyperbolic functions

The unsuffixed functions return binary64. Their `_f32` counterparts return
binary32. Error is measured in ulps at the magnitude of the exact result,
with a minimum spacing of one destination subnormal. The evaluator,
Cranelift and LLVM return the same bits.

| Operations | Binary32 maximum error | Binary64 maximum error |
|---|---|---|
| `exp` | 1 ulp | 0.511 ulp |
| `ln` | 1 ulp | 0.501 ulp |
| `pow`, `powi` | 1 ulp | 0.55 ulp |
| `exp2`, `expm1`, `log2`, `log10`, `log1p` | 1 ulp | 1 ulp |
| `sinh`, `cosh`, `tanh`, `asinh`, `acosh`, `atanh` | 1 ulp | 1 ulp |

`exp2(n)` gives the exact power of two whenever it is representable.
`exp` and `exp2` return one at either zero and positive zero at negative
infinity. Both return positive infinity at positive infinity. `expm1(x)`
computes exp(x) − 1, preserves signed zero, and returns −1 or +∞ at the
respective infinities.

`log2` and `log10` follow the domain and special values of `ln`.
`log2` of a positive power of two is its exact exponent, including for
subnormals. `log1p(x)` computes ln(1+x), retains signed zero, returns −∞
at −1, and returns canonical NaN below −1. `log(x, base)` divides the two
width-specific natural logarithms using SEM-2 division. A nonfinite base,
a nonpositive base or a base of one gives canonical NaN. The contract for
`log` specifies the bits of that composition.

`pow_f32` follows the special-case precedence above. `powi(x, n: i32)`
and `powi_f32` use the exact signed integer exponent, including its parity
above 2²⁴ and at i32 MIN.

The odd hyperbolic functions preserve signed zero. `sinh` and `asinh`
preserve signed infinities. `tanh` maps the infinities to signed one.
`cosh` gives one at either zero and +∞ at either infinity. `acosh(1)`
is +0, `acosh(+∞)` is +∞, and arguments below one give canonical NaN.
`atanh` returns signed infinity at ±1 and canonical NaN outside [−1,1].
NaN inputs produce canonical NaN under the power precedence above.

The corpus publishes row counts and worst measured inputs at each width.
[Float contract vectors](../tests/vectors/float/README.md#exponentials-logarithms-and-hyperbolic-functions)

## Exact scalar operations

The unsuffixed math names take f64 and return f64 where the result is a float.
The corresponding `_f32` names take and return f32. All use the rules for
NaN, signed zero and rounding in [SEM-2](../../../docs/spec/semantics.md#sem-2-floats).
Core's `sqrt`, `mul_add`, comparisons, rounding and bit conversions already
accept both widths. `mul_add` rounds the exact product plus the addend once.

- `classify` gives `Zero`, `Subnormal`, `Normal`, `Infinite` or `Nan` at
  the input width. `is_nan`, `is_infinite`, `is_finite`, `is_normal`
  and `is_subnormal` read that encoding. `is_sign_positive` and
  `is_sign_negative` also distinguish the zeros. Canonical NaN is sign-positive.
- `copysign(x, sign)` combines the magnitude of x with the sign bit of
  sign. A NaN magnitude stays canonical. `signum` returns signed 1,
  including for zero and infinity, and canonical NaN for NaN.
- `min` and `max` choose the numeric operand when exactly one operand is
  NaN. They choose −0 for `min` and +0 for `max` when the zeros differ.
  `clamp(x, lo, hi)` returns x on equality or when x is NaN. NaN or
  inverted bounds fail with `Fail` before choosing a result.
- `next_up` and `next_down` step one representable value in numeric order.
  Both zeros step directly to the signed minimum subnormal in the chosen
  direction. Inward steps from infinity reach the signed largest finite
  magnitude and outward steps stay at infinity. `nextafter(x, toward)`
  returns toward on equality, including its zero sign.
- `frexp` returns the signed mantissa in the magnitude range [0.5, 1)
  followed by the exponent as i32. For zero, infinity or NaN it returns
  (input, 0). `ilogb` gives `Some` of the floor of log₂(abs(x)) for finite
  nonzero x, including −149 and −1074 for the minimum subnormals.
  Otherwise it gives `None`. `ldexp(x, n: i32)` rounds x × 2ⁿ once,
  including at subnormal ties, and passes zero, infinity and NaN through.
- `fract(x)` is x − trunc(x), with +0 for finite integral x and NaN
  for infinity. `modf` returns (fractional part, integral part) with the
  input sign on both. It returns signed zero and signed infinity for
  infinite x and two canonical NaNs for NaN.
- `fmod(x, y)` uses the exact truncating quotient and returns the
  remainder with x's sign, including a zero remainder. A finite dividend
  with an infinite divisor gives x. A zero divisor, infinite dividend or
  NaN operand gives canonical NaN.
- `rem_euclid` adds abs(y) to the truncating remainder when that
  remainder is negative. This can round to abs(y), including +∞.
  `div_euclid` subtracts signum(y) from trunc(x / y) in that same case.
  Both arithmetic steps use the input width. Both operations propagate the
  invalid cases of `fmod` and preserve a negative zero remainder.
- `midpoint` rounds the exact mean, including subnormal ties. Same-sign
  infinities or one infinite endpoint yield that infinity. Opposite
  infinities yield NaN. Two −0 inputs produce −0. `recip(x)` rounds 1/x
  once in the input width.

These operations allocate nothing. Only the integer reduction in `fmod`
and its Euclidean callers loops. It reduces at most the exponent span in
chunks of 40 bits for f32 or 11 bits for f64. All other algorithms use a
fixed number of scalar operations. Scaling rounds the discarded
significand bits once and can carry into the minimum normal. Midpoint
adds before halving when both magnitudes are at most half of MAX. For
larger inputs it halves the operands before adding, except that a tiny
operand stays unscaled to avoid intermediate underflow. It is too small
to move the correctly rounded result in that branch.

## Constants

The f64 names are `PI`, `TAU`, `E`, `FRAC_PI_2`, `FRAC_PI_4`, `SQRT_2`,
`LN_2`, `LN_10`, `LOG2_E`, `LOG10_E`, `MAX`, `MIN`, `MIN_POSITIVE`,
`MIN_SUBNORMAL`, `EPSILON`, `INFINITY`, `NEG_INFINITY` and `NAN`.
Add `_F32` for the f32 value. Each has the nearest representation at its
declared width. `MIN` is the most negative finite value, `MIN_POSITIVE`
is the smallest positive normal and `EPSILON` is the gap above 1.
