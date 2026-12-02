# Float

[API overview](../API.md). [Operations and contracts](../float.hirsel).

This module extends core's float conversions with decimal parsing, formatting
and numeric helpers. Parsing at each width rounds directly to that width.
The decimal parser uses an exact fast path, Eisel-Lemire multiplication and a
bounded stack decimal fallback, with no allocation. The source gives the grammar,
range errors and formatting rules for each operation. Parsers, predicates,
shortest digit extraction and numeric functions declare `noalloc`.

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

## Circular functions, roots and angles

`sin`, `cos` and `tan` take radians. `sin_cos` returns sine first and
both words match the separate calls. `asin`, `acos`, `atan` and
`atan2(y,x)` return principal angles in radians. Each finite result,
including each component of the pair, is within one ulp of the mathematical
value. The same bound applies to `cbrt`, `hypot`, `to_radians` and
`to_degrees`. Here one ulp is the spacing at the exact magnitude, floored
at the minimum subnormal. The unsuffixed operations use binary64. Their
`_f32` counterparts take binary32 operands and return binary32 results.

- Odd unary operations preserve signed zero. Cosine returns one there.
  Infinite direct trig arguments give canonical NaN. Arcsine and arccosine
  accept the closed interval [−1,1] and return canonical NaN outside it.
  Arcsine returns signed π/2 at the endpoints. Arccosine returns +0 at +1,
  π at −1 and π/2 at either zero. Arctangent returns signed π/2 at infinity.
- The sign of `atan2(y,x)` follows y. At either zero y its magnitude is
  zero for positive-sign x and π for negative-sign x, including −0.
  A nonzero y on the vertical axis gives π/2 in magnitude. Infinite x with
  finite y gives zero or π in magnitude according to the sign of x. Infinite
  y with finite x gives π/2 in magnitude. Two infinite operands give π/4
  or 3π/4 in magnitude according to the sign of x. Either NaN gives NaN.
  These special angles use the nearest value at the result width.
- Cube root preserves signed infinities and returns representable cube
  roots of perfect cubes exactly. Hypotenuse returns +∞ if either operand
  is infinite, including when the other is NaN. Otherwise a NaN gives
  canonical NaN. A zero leg gives the magnitude of the other leg.
- Angle conversion uses the mathematical factors π/180 and 180/π. Both
  conversions preserve signed zero and infinities. Overflow and rounding
  to zero follow the destination format.

### Full-range reduction

Direct trig uses the same quadrant and two-part remainder at both widths.
Binary32 inputs widen exactly. Small inputs go straight to the kernel.
Near the first four quadrants the reducer subtracts split multiples of π/2.
The libm medium reducer takes a second or third split when cancellation
costs more than 16 or 49 exponent bits. Its three splits supply about 85,
118 and 151 bits, respectively. High-word shortcuts at quadrant midpoints
can select either adjacent quadrant, whose identity is valid on both sides.
The resulting kernel argument has magnitude below 0.7854.

For larger binary64 arguments write |x| = m·2^(e−52), with m a 53-bit
integer. An exact 21-limb product of m and floor(2^1280·2/π) gives the
quadrant and 159 fraction bits at binary point 1332−e. For e from 20 to
1023 this point lies between 309 and 1312. The low 159 bits requested and
the two quadrant bits therefore lie inside the product. The omitted table
tail changes 2|x|/π by less than 2^−256. Complementing the retained
fraction above one half gives the negative remainder with truncation
error at most 2^−159. Multiplication by the split π/2 retains the
product-rounding residual with fused multiply-add.

The offline reduction check encloses the table constant with directed
MPFR. For each binary exponent from −1 through 1023 it uses the last
continued-fraction convergent with denominator at most 2^53−1. Best
approximation of the second kind bounds the distance of 4|x|/π to an
integer for **every** significand in that binade. After subtracting the
table uncertainty the smallest lower bound exceeds 2^−62. Thus truncation
cannot change the large-argument quadrant or the side of a tangent pole.
The absolute truncation error is below 2^−95 relative to even the smallest
nonzero reduced fraction. [Reduction check](../tests/vectors/float/reduction_bound.py)

### Kernel accuracy

Sine and cosine retain the binary64 libm polynomials and evaluation order.
On the full reduced interval |x| ≤ 0.7854 the polynomial errors are
below 1.09·2^−58 for sine divided by its argument and 0.29·2^−58 for
cosine. Sine evaluates the correction to its linear term, cosine restores
the low part of 1−x²/2, and both include the reduction tail before
their final rounding. Tangent evaluates sine through degree 19 and cosine through degree 20.
Their first omitted terms have magnitudes at most |x|^21/21! and
|x|^22/22!. It retains the square and cubic rounding residuals and
divides the two-part values in the order selected by the quadrant. This
also avoids an intermediate rounded tangent at a pole.

Arcsine uses its positive Taylor series through degree 57 on |s| ≤ 1/2.
Successive omitted terms have ratio below 1/4, so the tail is at most
4/3 times its first term. The half-angle identity maps the endpoint region
to that interval. Fused subtraction recovers the square-root residual,
and the π/2 reconstruction carries its low part. Arccosine uses twice the
half-angle directly near +1. Arctangent uses its alternating series on
|q| ≤ 1/2 with truncation at most |q|^67/67. For ratios above one half it
subtracts the diagonal first. A fused quotient residual and split quadrant
constants carry the small angle through reconstruction. At exponent gaps
above 60 the cubic correction to the small ratio is below 2^−118 of it.

The offline error calculation subtracts exact Taylor coefficients from the
stored sine and cosine polynomials, translates the difference to the
center of each interval, and bounds the omitted Taylor terms. It propagates
binary64 rounding through the actual products, sums, fused operations
and reconstruction using magnitude bounds. This gives pre-rounding errors
below 0.311 ulp for sine, 0.429 for cosine, 0.397 for tangent, 0.285 for
the arcsine/arccosine kernels and 0.401 for the arctangent kernels. Each
has room for the final half-ulp rounding. For a tiny unreduced argument,
the odd function's first nonlinear term is already below half an ulp.
[Error calculation](../tests/vectors/float/trig_error.py)

Cube root scales the argument to [1/2,4). Its first Newton estimate is
(2+z)/3, with relative error below 0.26. Each exact step reduces
that error to at most its square. After six steps a fused cubic residual supplies the last
correction at working precision, including for perfect cubes. On this
scaled interval its two fused products retain both rounding residuals of
r³. The error in the correction is of order 2^−106 relative to r. Hypotenuse
scales the larger magnitude into [1/2,1) before forming squares, then
corrects the square root with the residual of the sum of squares. The
subtraction of the rounded major square from the rounded root square
is exact by Sterbenz when their ratio is at most two. Just above two
the subtraction error is at most half an ulp of their difference. Dividing
it by twice the root contributes at most about a quarter unit roundoff
relative to the result. When
the exponents differ by more than 28, the smaller leg changes the length
by less than 2^−57 of the larger. At the overflow boundary an integer
comparison of the exact squares distinguishes maximum finite from infinity.
The angle factors each have a high and a low word. A single fused operation
rounds the principal product plus the low-word correction.

[Oracle, outputs and corpus coverage](../tests/vectors/float/README.md#circular-functions-roots-and-angles)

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
