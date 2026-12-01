# TOML 1.0.0 vectors

`vectors.hirsel` embeds the 717 TOML documents from
[`tests/files-toml-1.0.0`](https://github.com/toml-lang/toml-test/blob/96fd088448ec0f4d9f061c730ed7854399c46faf/tests/files-toml-1.0.0)
and the 208 corresponding tagged JSON expectations. Inputs preserve the original
bytes, including malformed UTF-8 and line endings. The JSON expectations are
minified. Numbers use integer values or binary64 bits, booleans use JSON
booleans, and dates, times and offsets use arrays of numeric components.
Python's JSON and binary64 conversion produced these expectations from the
upstream JSON. The other version's vectors and the upstream runner are omitted.

`conformance.hirsel` runs both of toml-test's directions over these files:

- **Decoder.** Every invalid document is refused with a syntax-class error. Every valid
  document parses to its JSON expectation.
- **Encoder.** Each JSON expectation is built into a `Document` with `new`, `insert` and
  `append`, written with `serialize`, and parsed back. The result must equal the
  expectation. This is toml-test's `-encoder` check, with the JSON as the oracle.

`toml_output_style` holds rows that map an input to exact output bytes. They were derived
by hand from TOML 1.0.0 and the rules in README.md "Output".
`toml_random_documents_round_trip` writes 400 seeded random documents and parses each one
back to an equal tree. The documents include keys made of every special byte, nested
arrays of tables, mixed arrays, and strings containing `"""`, `'''`, CR, NUL, DEL,
U+2028 and a BOM.

Upstream distributes the vectors under the MIT license in `LICENSE-vectors`.
