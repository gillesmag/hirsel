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
