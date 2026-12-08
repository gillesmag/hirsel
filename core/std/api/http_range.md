# HTTP byte ranges

[HTTP](http.md). [Declarations](../http_range.hirsel). [Specification](../../../docs/spec/http.md#http-10-outcomes).

`std.http_range` holds the byte-range rules of RFC 9110 §14.
The [`hirsel.ai/assets`](https://github.com/hirsel-lang/assets) and [`hirsel.ai/s3`](https://github.com/hirsel-lang/s3) packages both use it.

```hirsel
pub type Want: key + send = Whole | From(u64) | Span(u64, u64) | Last(u64)
pub fn range_span(want: Want, size: u64) -> Option[(u64, u64)]
pub fn parse_range(value: Bytes) -> Option[Want]
pub fn content_range(size: u64, span: Option[(u64, u64)]) -> Bytes
```

`Want` is RFC 9110 §14.1.2's byte range.
`Whole` asks for the whole representation.
`From(first)` asks for every byte from `first`.
`Span(first, last)` asks for `first` through `last`, with `last` inclusive.
`Last(n)` asks for the final `n` bytes.

`range_span(want, size)` is the half-open span `[first, end)` a range selects from a representation of `size` bytes.
It returns `None` when the range is unsatisfiable.
A `last` past the end is clamped to the final byte.

`parse_range(value)` reads a Range field value with exactly one `bytes=` range.
The unit matches in any case, and blanks around the range are allowed.
It returns `None` when the field is to be ignored: another unit, several ranges, `last` below `first`, or a malformed range.

`content_range(size, Some(span))` returns the `Content-Range` value `bytes first-last/size` for a half-open span.
`content_range(size, None)` returns `bytes */size`, the value a 416 carries.

## Serving a local body source

`serve_source(request, take source, room, random, expires_at_ms, take guard, max_ranges)`
serves an authorized, opened representation. Supply its length, strong ETag,
optional filename and pull endpoint in `Source`. Keep the same representation
available for the lifetime of the endpoint. A pull requests a byte offset and
a maximum length. Reply with a nonempty prefix, as a `stream.Slice` of a
shared backing that the writer sends without copying, or a failure. Treat closure of
the endpoint as the end of the transfer.

`max_ranges` caps the number of byte-range specs accepted in one `Range` header.
`None` uses `DEFAULT_MAX_RANGES` (16), and `Some(0)` ignores `Range`.

A matching strong `If-Match` permits the request. A false one returns 412.
A matching `If-None-Match`, using weak comparison, returns 304. Both fields
accept a tag list or `*`. Satisfiable ranges within the cap are sorted in
ascending order and overlapping or adjacent spans are coalesced. A single
merged span returns 206 with `Content-Range`. Several merged spans return a
fixed-length `multipart/byteranges` body when its total length does not exceed
the representation size. A valid range set within the cap with no satisfiable
bytes returns 416 with the representation size. Per RFC 9110 §14.2, invalid
ranges, ranges with a false `If-Range`, range headers exceeding `max_ranges`,
and multipart responses whose total length would exceed the representation size
are ignored and answered 200 with the full representation. HEAD sends the full
representation's metadata without requesting bytes.

Body-bearing responses carry `Content-Length`. Every response about the
opened representation carries its ETag, `Accept-Ranges: bytes`,
`X-Content-Type-Options: nosniff`, `Content-Disposition: attachment` and
`Content-Security-Policy: default-src 'none'; sandbox`. The optional
disposition filename is limited to 128 ASCII bytes. The helper strips leading
dots and spaces and replaces path separators, quotes, controls and other
unsafe bytes with underscores.

The stream admits one read per credit. A healthy source sends the entire
advertised length even if the transfer outlasts `Config.lease`. The stream
closes on an I/O or progress timeout, read failure, expiry or revocation.
