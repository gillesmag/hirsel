# Base64

[API overview](../API.md). [Operations and contracts](../base64.hirsel).

Every operation appends to a caller-owned buffer under the
[output-buffer rule](../API.md#output-buffers) and reserves its whole output before
the first write.

`encode(mut out, bytes)` appends RFC 4648's standard alphabet and padding to a
`String`; `encode_bytes(mut out, bytes)` appends the same encoding to `Bytes`.
Capacity leaves the buffer unchanged. `decode(mut out, text)` appends the decoded
bytes and returns `true`, or returns `false` with `out` at its entry length for
malformed input. A memory refusal can occur before malformed input is detected.
Whitespace, missing or misplaced padding, and nonzero pad bits are rejected.

Full blocks use portable SIMD vectors. The encoder writes only ASCII, so it appends
to a `String` without a UTF-8 check. Tail padding follows Goose's Base64
codec, with RFC 4648's zero pad bits required for a canonical spelling.

`encode_url(mut out, bytes, padded)` appends RFC 4648 section 5's `-` and `_`
alphabet to a `String`. `decode_url(mut out, text, padded)` takes that same alphabet.
Pass `true` to require canonical padding or `false` to omit it. Decoding
rejects the standard alphabet's `+` and `/`, misplaced or unexpected padding,
whitespace, and nonzero pad bits, returning `false` with `out` at its entry length.
Both operations can raise Capacity, including when a memory refusal precedes
detection of malformed input.
