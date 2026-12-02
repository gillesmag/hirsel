# Int

[API overview](../API.md). [Operations and contracts](../int.hirsel).

This module extends core's integer operations. Radix parsers operate at u64
and i64, with bases 2 through 36; callers use `int.try_narrow` for narrower values.
Parsing rejects signs where disallowed, prefixes, separators and out-of-range
digits. The std parsers report the first invalid or overflowing digit. Core
`int.parse` checks the whole grammar before reporting OutOfRange.
The parsers take O(input length) time and skip per-digit overflow checks when
the decimal digit count guarantees that the value fits. They and the ASCII
helpers declare `noalloc`.

Core `int.ilog2(x)` is floor(log2(x)) for an unsigned `x`, as a `u32`; a signed
`T` is refused. It returns `Option[u32]`, `None` for 0. The unprefixed partial
operations (`int.narrow`, `int.abs`) fail with `Overflow`, but 0 overflows
nothing, so a fault would misname the cause; `None` leaves the zero case to the
caller. It allocates nothing.

## Number theory

`ilog10(x: u64)` and `ilog(x: u64, base: u64)` return the floor of the
logarithm as `Some(u32)`. Both return `None` for zero. `ilog` also
returns `None` for a base below 2. The computation takes at most 63
integer divisions, or 19 in base ten.

`isqrt(x: u64)` returns the largest integer whose square is at most x.
It uses at most 32 binary digit steps. `gcd` returns the greatest common
divisor of two u64 magnitudes, including `gcd(0, n) = n`. `lcm` and
`checked_lcm` return zero if either magnitude is zero. For nonzero
arguments they divide by the gcd before multiplying. LCM overflow gives
`Overflow` or `None`, respectively. The operations allocate nothing.
Signed callers can pass magnitudes from `int.unsigned_abs`, including
the magnitude of signed MIN.

[Core integer policies](../../../docs/spec/core.md#contracts-the-signatures-do-not-state)
describe the generic directed division, bit operations and exponentiation.
