# SEM-11 packet fixtures

Each line of `words.jsonl` describes one call. Read hex words in lane order,
including raw signaling NaNs. `shape` describes the float packet. For `from_int`
and `to_int`, `integer` specifies the other element type and its two's-complement
word width. Try both Inline and packet inputs to `from_int` when a packet exists
for that lane count. An `error` row has no success payload. Shuffle indices and
extraction indices are literal immediates. The `mul_then_add` rows describe two
calls. Feed raw inputs through `from_bits` wherever the operand is a float and
observe float results through `to_bits`. Integer bits, including arbitrary
selectors, pass through unchanged.

Regenerate with `python3 oracle.py > words.jsonl` using gmpy2. The generator
sets MPFR's IEEE context separately for binary32 and binary64, including the
subnormal range. Division and square root also check exact rational midpoints.
The fixture covers four shapes and records each output lane separately. For
transport, run the raw NaN words through `transported` in canonical and
scrambled modes. After t rotations the answer is the canonical word from
input lane (7 − t) modulo 8. The declarations in `refusals.hirsel` are separate
checker inputs. Equal byte sizes also require separate verifier cases for lane
kind, unsigned mask shape and literal map length.

Run `python3 memory.py` to expand the memory matrix. Words immediately outside
the view are sentinels. Replay reads against a sliced List, an odd-length Inline
backing where applicable, scalar Columns and a named record projection.
For overwrites, apply the logical base offset to a mutable owner and enforce the
view end. A range refusal preserves every word, including sentinels and the
other columns. Test an outstanding overlapping loan at check time and a disjoint
field loan separately. For the two-store scenario, write at zero, then at one on
the same n-element owner. For the exhausted scenario, consume the remaining
budget before the store. Compare the failing site and cleanup as well as the
visible prefix. The memory oracle fixes logical effects; absolute reserve
charges follow the build's List growth policy.

The native protected-page, ISA and host-state probes live in
[bench/float-simd](../../../../bench/float-simd/README.md).
