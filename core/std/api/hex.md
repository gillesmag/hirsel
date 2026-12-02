# Hex

[API overview](../API.md). [Operations and contracts](../hex.hirsel).

`hex.encode(mut out, b)` appends two lower-case RFC 4648 base16 digits for each
input byte to `out`. `hex.decode(mut out, b)` accepts either case and appends the
decoded bytes to `out`. It returns `false`, with `out` unchanged, for odd lengths
or any non-hex byte, including whitespace. Both follow the
[output buffer](../API.md#output-buffers) rule: they append without reading what
`out` holds, accept empty input, and reserve their whole output before the first
write, so a Capacity failure leaves `out` unchanged. A fresh value is a new
buffer. For an `Inline[u8, 32]` digest, borrow its bytes directly.

```hirsel
fn digest_hex(digest: Inline[u8, 32]) -> String {
    let mut text = string.new()
    std.hex.encode(mut text, bytebuf.view_inline(digest, 0, 32))
    take text
}
```

`hex.encode_byte` returns the two ASCII digits of one byte without allocation.
Pass `true` for wire formats that require upper-case digits.
`hex.digit` returns the value 0 through 15 for one ASCII digit in either case
or 255 for any other byte.

`hex.append_from(mut out, n, read)` appends the encoding of `n` bytes read in
index order by a scoped callback. It reserves all output space before calling
`read`, so a caller that encodes a fixed-size digest into `out` with enough spare
capacity admits nothing. `hex.push_u64(mut out, n)` writes exactly sixteen
lower-case digits with leading zeros.
