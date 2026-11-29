# Field coding

[API overview](../API.md). [Operations and contracts](../field_coding.hirsel).

RFC 7541's field-line primitives shared by HPACK and QPACK: prefixed integers
and the Huffman coding. `CodingError` is `Malformed` for an integer continuation
that overflows the bounded integer range of 2^62 - 1, EOS inside a Huffman
string, padding longer than seven bits, or padding that is not all ones. It is `TooLong` when a
Huffman decode would grow its output past the caller's byte limit.

`read_prefixed(input, mut at, end, bits)` advances `at` past the integer it
returns from `input[at..end)`. `Ok(None)` means the input ends inside the
integer. `write_prefixed(n, bits, flags, mut out)` appends the integer with
`flags` in the bits above the prefix of the first byte. Prefix widths are one
through eight bits and integer values are at most 2^62 - 1.

`huffman_len` counts coded bytes including padding. `huffman_encode` appends
the coding most significant bit first, padded with the high bits of EOS as RFC
7541 §5.2 requires. `huffman_decode` appends the decoded bytes to a caller-owned
buffer; when it returns `TooLong`, decoding stops at the limit.
