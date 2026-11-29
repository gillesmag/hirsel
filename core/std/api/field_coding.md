# Field coding

[API overview](../API.md). [Operations and contracts](../field_coding.hirsel).

HPACK and QPACK share RFC 7541's prefixed integers and Huffman coding.
`CodingError` is `Malformed` for an integer continuation that exceeds the
supported range, EOS inside a Huffman string, padding longer than seven bits,
or padding containing a zero bit. It is `TooLong` when the Huffman decoder
would append more bytes than the caller's limit.

`read_prefixed(input, mut at, end, bits)` advances `at` only when it returns
an integer from `input[at..end)`. `Ok(None)` means the input ends before the
integer is complete. `write_prefixed(n, bits, flags, mut out)` appends the integer with
`flags` in the bits above the prefix of the first byte. Prefix widths are one
through eight bits and integer values are at most 2^62 - 1.

`huffman_len` counts coded bytes including padding. `huffman_encode` appends
the coding most significant bit first, padded with the high bits of EOS as RFC
7541 §5.2 requires. `huffman_decode` appends decoded bytes to a caller-owned
buffer. The limit counts only bytes appended by that call. A decode error
leaves the appended prefix in the buffer.
