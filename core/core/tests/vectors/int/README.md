# Exact integer policy vectors

`scalar.txt` gives each concrete integer type, a 1-based row number,
operation, two input words, the exact result words and their reviewed parity
words. Words are u64 encodings, with sign extension for negative results.
Options carry a presence tag and a value. Run `python3 scalar_oracle.py --check`
to verify the file using arbitrary-width Python arithmetic. The contract
checks every word as it visits the rows.

The 860 signed and 517 unsigned rows per width cover extrema, division
signs, shift counts, powers and the integer overflow policies. The worst
exponents are computed modulo the destination width for wrapping power.
For the other policies, the oracle detects overflow once the exact
magnitude crosses the destination range.

The two exhaustive pair selectors adapt the input loops of
`midpoint_obvious_impl_i8` and `midpoint_obvious_impl_u8` from the Rust
Project Contributors, with 65,536 pairs each. Hirsel checks the midpoint
and directed division with a wider integer oracle. It also sweeps both
8-bit representations independently for reversed bits, set-bit runs and
all valid shift counts. [Rust 1.99.0 midpoint tests](https://github.com/rust-lang/rust/blob/b940084d7eb6a299eb4bfeb8e34901bc051e7ac4/library/coretests/tests/num/midpoint.rs) · [Rust MIT license](../../../../std/tests/vectors/int/LICENSE-rust)
