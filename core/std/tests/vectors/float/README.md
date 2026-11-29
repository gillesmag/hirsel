# Float sources

- `more-test-cases.txt` is unchanged from Nigel Tao's
  [manually curated parse-number-fxx-test-data table](https://github.com/nigeltao/parse-number-fxx-test-data/blob/55d79b184b7d8fac2e143e89dc19b766ec4e54b8/data/more-test-cases.txt),
  Apache-2.0. All 60 inputs check the f32 and f64 columns. Hirsel has no f16
  parser. [The float contract](../../../float.hirsel#L23) returns
  `OutOfRange` where the upstream answer is signed infinity.
- `ryu_shortest64` adapts [Ryū's d2s tests](https://github.com/dtolnay/ryu/blob/75f9e707e77c89717ffb9c2a01fe2c28a016cc82/tests/d2s_test.rs),
  commit `75f9e707e77c89717ffb9c2a01fe2c28a016cc82`, Apache-2.0.
  `shortest64` returns the absolute coefficient and base-10 power, so the
  oracle normalized Ryū's expected decimal spelling to that pair.

## Exact scalar math

`scalar.txt` contains binary32 and binary64 rows for `float:ieee32` and
`float:ieee64`. Each row gives width, operation, case family and 1-based row
number, raw input words, expected kind, oracle output words and parity
words. A '-' marks an empty input list. The tuple fields follow public
return order. `ilogb` stores a presence tag followed by the exponent.
Exponents are represented as 32-bit two's-complement words. Under the
exact contract each oracle word is the only allowed parity word.

Run `python3 scalar_oracle.py --check` in this directory to reproduce the
file. The oracle decodes input words to exact Python rationals and rounds
directly to either destination width with ties to even. It computes
remainder with an unbounded truncating quotient and compares exact
squares at the rounding boundary for sqrt. For the named mathematical
constants it rounds both endpoints of a decimal enclosure. The cases use
fixed seeds 3733 and 3765 for the exponent spread. `generate.py` embeds
the checked-in words without calling the oracle. The existing decimal and
ln/pow data use the same generator as before.

| Case family | Rows per width | Input source and transformation |
|---|---:|---|
| `zig-neighbor`, `zig-ilogb` | 47 + 4 | Zig contributors, [`math/nextafter.zig` test "float"](https://codeberg.org/ziglang/zig/src/commit/eb23216dd90ef2e031498c65824858720f78082c/lib/std/math/nextafter.zig) and [`math/ilogb.zig` tests "32 special" and "64 special"](https://codeberg.org/ziglang/zig/src/commit/eb23216dd90ef2e031498c65824858720f78082c/lib/std/math/ilogb.zig). Keep the f32/f64 input encodings. Recompute neighbors and translate the ilogb sentinels to `None`. [MIT](LICENSE-zig). |
| `libm-fmod` | 4 f32, 2 f64 | Rust libm contributors, [`case_list.rs` `fmodf_cases` and `fmod_cases`](https://github.com/rust-lang/libm/blob/8f7436d260f000f054042545bb6e4c0d99fe35b2/crates/libm-test/src/generate/case_list.rs). Round the decimal input words directly to the named width and compute exact remainders. [MIT](LICENSE-libm). |
| `libm-fma` | 0 f32, 2 f64 | Rust libm contributors, [`case_list.rs` `fma_cases`](https://github.com/rust-lang/libm/blob/8f7436d260f000f054042545bb6e4c0d99fe35b2/crates/libm-test/src/generate/case_list.rs). Compute the fused result and the result with a rounded product for the underflow regression. [MIT](LICENSE-libm). |
| `compiler-builtins-fma` | 0 f32, 2 f64 | Rust compiler-builtins contributors, [`case_list.rs` `fma_cases`](https://github.com/rust-lang/compiler-builtins/blob/dd361f6d6de551a4f41db023fbc19ac7419e272a/libm-test/src/generate/case_list.rs). Use the two additional near-one product and subnormal input triples with an exact fused oracle. [MIT](LICENSE-compiler-builtins). |

The remaining cases come from Hirsel's IEEE boundary and rounding rules.
Their expected words include the input sign for zero results where required.

## Exponentials, logarithms and hyperbolic functions

The six contracts are `float:exp_log32/64`, `float:power32/64` and
`float:hyperbolic32/64`. Each checks every result against its inclusive
word interval and its reviewed evaluator word. An error identifies
the selector's one-based row, which comparison failed and both words.
The 3663 ln/pow fixture, its 49 special cases and the separate f64 exp
selectors also run with their original assertions.

Run `transcendental_oracle.py` with gmpy2 to verify the mathematical
fixture, or pass `--write` to regenerate it. The two runs start at 256
and 512 bits of MPFR precision and double as necessary. Input words are
exact dyadics. The oracle certifies the destination RN, spacing and
acceptable adjacent words using directed enclosures and rational
comparisons. For extreme exponentials and powers it classifies the
destination before evaluating an out-of-range exponential. For near-unit
saturation it bounds the residual analytically. Each line in
`transcendental.txt` gives width, operation, family, x, y (or i32 word),
RN, first and last accepted raw word, spacing exponent and two signed
residual endpoints in units of 2⁻⁶⁴ of that spacing. NaN, infinity
and exact zero have singleton words. A finite result that rounds to zero
also has a singleton word and retains its residual enclosure.

`transcendental_parity.txt` keys each reviewed evaluator word by width,
operation and operands. The fixture reader checks it against the independent
oracle before emitting Hirsel arrays. For arbitrary-base log the numeric
columns describe the mathematical real-valued log. The reader computes the
contract word by exact division of the two independently checked logarithm
words followed by one destination rounding. Normal contract execution
reads the two committed files without MPFR.

Worst measured errors below use the larger absolute endpoint of the measured
residual interval, rounded for display. The input column for powi encodes the
i32 exponent in its low 32 bits. The log row measures the composition against
the real-valued logarithm. Its acceptance condition is exact composition.

| Operation | f32 rows | f32 worst ulp and input words | f64 rows | f64 worst ulp and input words |
|---|---:|---|---:|---|
| exp | 188 | 0.499999666012 at `c2cff1b4` | 199 | 0.503790377222 at `bf93687a9f1af2b1` |
| exp2 | 189 | 0.5 at `c3160000` | 189 | 0.5 at `c090cc0000000000` |
| expm1 | 205 | 0.499999737773 at `c18aa123` | 205 | 0.5 at `c042b708872320e2` |
| ln | 169 | 0.499486609871 at `40300000` | 301 | 0.5 at `3feffffffffffffe` |
| log2 | 173 | 0.498107676108 at `3f8b5554` | 173 | 0.496652006055 at `4009000000000000` |
| log10 | 167 | 0.494104351504 at `7f7ffffe` | 167 | 0.481585879638 at `3fef555500000001` |
| log1p | 184 | 0.484377890002 at `3e12aaa0` | 184 | 0.495855399704 at `bfceaaac00000001` |
| log | 88 | 1.17754307085 at `00800001, 3f3ae148` | 88 | 1.03998442952 at `3fefffffffffffff, 400a000000000000` |
| pow | 246 | 0.5 at `40000000, c3160000` | 423 | 0.5 at `0010000000000001, 3fe0000000000000` |
| powi | 261 | 0.5 at `c0000000, ffffff6a` | 261 | 0.5 at `c000000000000000, 00000000fffffbcd` |
| sinh | 146 | 0.498161834626 at `3f3e0de4` | 146 | 0.490302593448 at `4040000000000000` |
| cosh | 146 | 0.4991117338 at `3efd67dd` | 146 | 0.527046011039 at `3fdfacfb2399e63b` |
| tanh | 137 | 0.498756160943 at `3f800001` | 136 | 0.474600737623 at `bfe75c28f5c28f5c` |
| asinh | 131 | 0.474307563301 at `3f67a71d` | 129 | 0.499071994165 at `3fec8db8bac710cb` |
| acosh | 121 | 0.494621194494 at `6e9ace24` | 121 | 0.487093578649 at `3ff00800aab05b21` |
| atanh | 120 | 0.422167572353 at `3e7acbf6` | 120 | 0.491023379899 at `3faff55997e030d8` |

The bounded sweep includes reduction boundaries, their neighbors, inverses of
output midpoints, the last finite heights, signed zeros and integer exponents
around 2²⁴ and at the i32 endpoints. Fixed-seed significands span each input
exponent range.

| Case family | Binary32 rows | Binary64 rows |
|---|---:|---:|
| 3663 | 0 | 320 |
| base | 88 | 88 |
| base-operand | 2 | 2 |
| boundary | 335 | 327 |
| integer-exponent | 256 | 256 |
| integral | 10 | 10 |
| inverse-midpoint | 117 | 117 |
| legacy-exp | 0 | 16 |
| libm-asinhf | 2 | 0 |
| libm-expf | 3 | 0 |
| libm-tanh | 0 | 1 |
| libm-tanhf | 2 | 0 |
| ordinary | 117 | 117 |
| power-class | 222 | 221 |
| power-range | 23 | 19 |
| reduction | 381 | 381 |
| spread | 832 | 832 |
| switch | 184 | 184 |
| zig-acosh | 5 | 5 |
| zig-asinh | 9 | 9 |
| zig-atanh | 7 | 7 |
| zig-cosh | 8 | 8 |
| zig-expm1 | 23 | 23 |
| zig-log1p | 22 | 22 |
| zig-pow | 6 | 6 |
| zig-sinh | 8 | 8 |
| zig-tanh | 9 | 9 |

The `zig-*` rows in `transcendental_upstream.txt` store scalar input words
from the Zig contributors' width-specific tests in `lib/std/math/`.
For `expm1.zig` and `log1p.zig`, the test names end in `special`, `sanity`
and `boundary`. For `sinh.zig`, `cosh.zig`, `tanh.zig`, `asinh.zig`,
`acosh.zig` and `atanh.zig`, they name the function and width. The
`pow.zig` inputs come from `test pow`. MPFR supplies every numerical
reference. [Zig source at eb23216d](https://codeberg.org/ziglang/zig/src/commit/eb23216dd90ef2e031498c65824858720f78082c/lib/std/math) · [MIT](LICENSE-zig)

The `libm-*` rows retain the inputs from Rust compiler-builtins contributors'
`expf_cases`, `asinhf_cases`, `tanh_cases` and `tanhf_cases`. The oracle
recomputes their outputs for the Hirsel destination format.
[Source at dd361f6d](https://github.com/rust-lang/compiler-builtins/blob/dd361f6d6de551a4f41db023fbc19ac7419e272a/libm-test/src/generate/case_list.rs) · [MIT](LICENSE-compiler-builtins)
